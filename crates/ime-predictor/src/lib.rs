use ime_core::llm::{CompletionHint, LlmJob, LlmResult};
use ime_protocol::CtxId;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(feature = "llama")]
pub mod llama;
#[cfg(feature = "llama")]
mod softmax;

pub trait LanguageModel: Send {
    fn score(&mut self, context: &str, candidates: &[String]) -> Option<Vec<f32>>;
    fn predict(
        &mut self,
        text: &str,
        max_chars: usize,
        min_prob: f32,
        stop: &dyn Fn() -> bool,
    ) -> Option<String>;
    fn name(&self) -> &str;

    fn word_breaks(&mut self, _text: &str) -> Vec<usize> {
        Vec::new()
    }

    fn warm_up(&mut self) {}

    fn accelerated(&self) -> bool {
        false
    }
}

pub struct NullModel;

impl LanguageModel for NullModel {
    fn score(&mut self, _: &str, _: &[String]) -> Option<Vec<f32>> {
        None
    }

    fn predict(&mut self, _: &str, _: usize, _: f32, _: &dyn Fn() -> bool) -> Option<String> {
        None
    }

    fn name(&self) -> &str {
        "null"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PredictorConfig {
    pub switch_margin: f32,
    pub min_switch_margin: f32,
    pub cost_weight: f32,
    pub ghost_max_chars: usize,
    pub ghost_min_prob: f32,
    pub completion_weight: f32,
    pub completion_floor: f32,
    pub max_context_chars: usize,
    pub debounce: Duration,
    pub gpu_debounce: Duration,
}

impl Default for PredictorConfig {
    fn default() -> Self {
        PredictorConfig {
            switch_margin: 4.0,
            min_switch_margin: 4.0,
            cost_weight: 0.5,
            ghost_max_chars: 8,
            ghost_min_prob: 0.5,
            completion_weight: 0.45,
            completion_floor: -5.5,
            max_context_chars: 200,
            debounce: Duration::from_millis(15),
            gpu_debounce: Duration::from_millis(15),
        }
    }
}

const NEUTRAL_CONTEXT: &str = "說：「";
const STOP_AFTER: &[char] = &['。', '！', '？', '!', '?', '…'];
const STOP_BEFORE: &[char] = &['\n', '\r', '，', '、', '；', '：', ',', ';', ':'];

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '\''
}

pub fn drop_partial_word(text: &mut String) {
    let keep = text.trim_end_matches(is_word_char).len();
    text.truncate(keep);
}

pub fn trim_prediction(raw: &str, max_units: usize) -> Option<String> {
    let mut out = String::new();
    let mut units = 0;
    let mut in_word = false;
    for (i, c) in raw.chars().enumerate() {
        if c.is_control() && c != '\n' && c != '\r' {
            break;
        }
        if STOP_BEFORE.contains(&c) && (i > 0 || c == '\n' || c == '\r') {
            break;
        }
        let word = is_word_char(c);
        if !c.is_whitespace() && !(word && in_word) {
            units += 1;
        }
        if units > max_units {
            break;
        }
        in_word = word;
        out.push(c);
        if STOP_AFTER.contains(&c) {
            break;
        }
    }
    (!out.trim().is_empty()).then_some(out)
}

fn tail_start(text: &str, max_chars: usize) -> usize {
    let skip = text.chars().count().saturating_sub(max_chars);
    text.char_indices()
        .nth(skip)
        .map_or(if skip == 0 { 0 } else { text.len() }, |(i, _)| i)
}

const ANCHOR_CHARS: usize = 24;

pub struct Predictor {
    model: Box<dyn LanguageModel>,
    cfg: PredictorConfig,
    anchor: String,
}

impl Predictor {
    pub fn new(model: Box<dyn LanguageModel>, cfg: PredictorConfig) -> Self {
        Predictor {
            model,
            cfg,
            anchor: String::new(),
        }
    }

    pub fn config(&self) -> &PredictorConfig {
        &self.cfg
    }

    pub fn debounce(&self) -> Duration {
        if self.model.accelerated() {
            self.cfg.gpu_debounce
        } else {
            self.cfg.debounce
        }
    }

    pub fn model_name(&self) -> &str {
        self.model.name()
    }

    fn window<'a>(&mut self, context: &'a str) -> &'a str {
        let max = self.cfg.max_context_chars;
        if max == 0 {
            return "";
        }
        let kept = (!self.anchor.is_empty())
            .then(|| context.find(&self.anchor))
            .flatten();
        let start = match kept {
            Some(i) if context[i..].chars().count() <= max => i,
            Some(_) => tail_start(context, max / 2),
            None => tail_start(context, max),
        };
        let window = &context[start..];
        self.anchor = window.chars().take(ANCHOR_CHARS).collect();
        window
    }

    pub fn confirms_completion(
        &mut self,
        context: &str,
        shown: &str,
        hint: &CompletionHint,
    ) -> bool {
        let text = format!("{}{shown}", self.window(context));
        self.model
            .score(&text, std::slice::from_ref(&hint.rest))
            .and_then(|s| s.first().copied())
            .is_some_and(|lp| {
                hint.conf.ln() + self.cfg.completion_weight * lp >= self.cfg.completion_floor
            })
    }

    fn margin(&self, job: &LlmJob, i: usize) -> f32 {
        match (job.cost(0), job.cost(i)) {
            (Some(c0), Some(ci)) => {
                self.cfg.min_switch_margin + self.cfg.cost_weight * (ci - c0).max(0.0)
            }
            _ => self.cfg.switch_margin,
        }
    }

    fn pick(&mut self, context: &str, job: &LlmJob) -> Option<usize> {
        let candidates = &job.candidates;
        if candidates.len() < 2 {
            return None;
        }
        let scores = self.model.score(context, candidates)?;
        if scores.len() != candidates.len() || !scores[0].is_finite() {
            return None;
        }
        scores
            .iter()
            .enumerate()
            .skip(1)
            .filter(|&(i, s)| s.is_finite() && s - scores[0] >= self.margin(job, i))
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
    }

    pub fn run(&mut self, job: &LlmJob) -> LlmResult {
        self.run_until(job, &|| false)
            .unwrap_or_else(|| LlmResult::empty(job))
    }

    pub fn run_until(&mut self, job: &LlmJob, stale: &dyn Fn() -> bool) -> Option<LlmResult> {
        let merged: RefCell<Option<LlmResult>> = RefCell::new(None);
        self.work(job, stale, &|res| {
            let mut merged = merged.borrow_mut();
            match merged.as_mut() {
                Some(m) => {
                    m.ghost = res.ghost;
                    m.ghost_breaks = res.ghost_breaks;
                }
                None => *merged = Some(res),
            }
            true
        });
        merged.into_inner()
    }

    fn rerank(&mut self, job: &LlmJob) -> Option<usize> {
        let context = self.window(&job.context);
        let scoring = if context.trim().is_empty() {
            NEUTRAL_CONTEXT
        } else {
            context
        };
        self.pick(scoring, job)
    }

    fn wants_ghost(&self, job: &LlmJob) -> bool {
        job.want_prediction && self.cfg.ghost_max_chars > 0
    }

    fn ghost(
        &mut self,
        job: &LlmJob,
        best: Option<usize>,
        stale: &dyn Fn() -> bool,
    ) -> Option<Option<(String, Vec<usize>)>> {
        if !self.wants_ghost(job) {
            return Some(None);
        }
        let context = self.window(&job.context);
        let ghost = job
            .candidates
            .get(best.unwrap_or(0))
            .and_then(|shown| {
                let text = format!("{context}{shown}");
                let raw = self.model.predict(
                    &text,
                    self.cfg.ghost_max_chars,
                    self.cfg.ghost_min_prob,
                    stale,
                )?;
                trim_prediction(&raw, self.cfg.ghost_max_chars)
            })
            .map(|g| g.trim_end().to_string())
            .filter(|g| g.chars().any(char::is_alphanumeric))
            .map(|g| {
                let breaks = self.model.word_breaks(&g);
                (g, breaks)
            });
        (!stale()).then_some(ghost)
    }

    fn prime(&mut self, context: &str) {
        let window = self.window(context);
        if !window.trim().is_empty() {
            self.model.score(window, &[String::new()]);
        }
    }

    fn work(&mut self, job: &LlmJob, stale: &dyn Fn() -> bool, send: &dyn Fn(LlmResult) -> bool) {
        if job.is_priming() {
            self.prime(&job.context);
            return;
        }
        let best = self.rerank(job);
        if stale() {
            return;
        }
        let result = |best, ghost: Option<(String, Vec<usize>)>| {
            let (ghost, ghost_breaks) = ghost.map_or((None, Vec::new()), |(g, b)| (Some(g), b));
            LlmResult {
                best,
                ghost,
                ghost_breaks,
                ..LlmResult::empty(job)
            }
        };
        if best.is_none()
            && let Some(hint) = &job.completion
            && let Some(shown) = job.candidates.first()
            && self.confirms_completion(&job.context, shown, hint)
        {
            if !stale() {
                send(result(None, Some((hint.rest.clone(), Vec::new()))));
            }
            return;
        }
        if !self.wants_ghost(job) {
            send(result(best, None));
            return;
        }
        if best.is_some() && !send(result(best, None)) {
            return;
        }
        if let Some(ghost) = self.ghost(job, best, stale)
            && (best.is_none() || ghost.is_some())
        {
            send(result(None, ghost));
        }
    }
}

pub trait ModelSource: Send {
    fn load(&mut self) -> Option<Box<dyn LanguageModel>>;

    fn unloaded(&mut self) {}
}

enum Next {
    Job(LlmJob),
    Idle,
    Wanted,
}

#[derive(Default)]
struct Queue {
    pending: HashMap<CtxId, (LlmJob, Instant)>,
    order: Vec<CtxId>,
    latest: HashMap<CtxId, u64>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

pub struct PredictorWorker {
    shared: Arc<Shared>,
    results: Receiver<LlmResult>,
    handle: Option<JoinHandle<()>>,
}

impl PredictorWorker {
    pub fn spawn(predictor: Predictor) -> Self {
        Self::start(predictor, None)
    }

    pub fn spawn_unloading(
        predictor: Predictor,
        idle: Duration,
        source: Box<dyn ModelSource>,
    ) -> Self {
        Self::start(predictor, Some((idle, source)))
    }

    fn start(
        mut predictor: Predictor,
        mut unload: Option<(Duration, Box<dyn ModelSource>)>,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let (tx, results): (Sender<LlmResult>, _) = mpsc::channel();
        let worker = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("ime-predictor".into())
            .spawn(move || {
                predictor.model.warm_up();
                let mut debounce = predictor.debounce();
                let mut loaded = true;
                let idle_after = |unload: &Option<(Duration, _)>| {
                    unload.as_ref().map(|(idle, _)| Instant::now() + *idle)
                };
                let mut idle_at = idle_after(&unload);
                loop {
                    match worker.next(debounce, idle_at.filter(|_| loaded), !loaded) {
                        None => break,
                        Some(Next::Idle) => {
                            predictor.model = Box::new(NullModel);
                            loaded = false;
                            if let Some((_, source)) = unload.as_mut() {
                                source.unloaded();
                            }
                        }
                        Some(Next::Wanted) => {
                            if let Some((_, source)) = unload.as_mut()
                                && let Some(mut model) = source.load()
                            {
                                model.warm_up();
                                predictor.model = model;
                                debounce = predictor.debounce();
                            }
                            loaded = true;
                            idle_at = idle_after(&unload);
                        }
                        Some(Next::Job(job)) => {
                            let stale = || !worker.is_current(&job);
                            let send = |res| tx.send(res).is_ok();
                            predictor.work(&job, &stale, &send);
                            worker.finish(&job);
                            if !job.is_priming() {
                                idle_at = idle_after(&unload);
                            }
                        }
                    }
                }
            })
            .expect("無法建立預測執行緒");
        PredictorWorker {
            shared,
            results,
            handle: Some(handle),
        }
    }

    pub fn handle(&self) -> PredictorHandle {
        PredictorHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn submit(&self, job: LlmJob) {
        self.shared.submit(job);
    }

    pub fn cancel(&self, ctx: CtxId) {
        self.shared.cancel(ctx);
    }

    pub fn results(&self) -> &Receiver<LlmResult> {
        &self.results
    }

    pub fn try_results(&self) -> Vec<LlmResult> {
        self.results.try_iter().collect()
    }
}

#[derive(Clone)]
pub struct PredictorHandle {
    shared: Arc<Shared>,
}

impl PredictorHandle {
    pub fn submit(&self, job: LlmJob) {
        self.shared.submit(job);
    }

    pub fn cancel(&self, ctx: CtxId) {
        self.shared.cancel(ctx);
    }
}

impl Shared {
    fn submit(&self, job: LlmJob) {
        let mut q = self.lock();
        if q.closed {
            return;
        }
        let ctx = job.ctx;
        q.latest.insert(ctx, job.generation);
        if q.pending.insert(ctx, (job, Instant::now())).is_none() {
            q.order.push(ctx);
        }
        drop(q);
        self.ready.notify_one();
    }

    fn cancel(&self, ctx: CtxId) {
        let mut q = self.lock();
        q.pending.remove(&ctx);
        q.order.retain(|c| *c != ctx);
        q.latest.remove(&ctx);
    }

    fn finish(&self, job: &LlmJob) {
        let mut q = self.lock();
        if q.latest.get(&job.ctx) == Some(&job.generation) && !q.pending.contains_key(&job.ctx) {
            q.latest.remove(&job.ctx);
        }
    }

    fn is_current(&self, job: &LlmJob) -> bool {
        self.lock().latest.get(&job.ctx) == Some(&job.generation)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next(&self, debounce: Duration, idle_at: Option<Instant>, eager: bool) -> Option<Next> {
        let mut q = self.lock();
        loop {
            if q.closed {
                return None;
            }
            if eager && q.pending.values().any(|(job, _)| !job.is_priming()) {
                return Some(Next::Wanted);
            }
            let now = Instant::now();
            let mut wait: Option<Duration> = None;
            let due = q.order.iter().position(|c| {
                let Some((_, at)) = q.pending.get(c) else {
                    return false;
                };
                let left = (*at + debounce).saturating_duration_since(now);
                if left.is_zero() {
                    return true;
                }
                wait = Some(wait.map_or(left, |w| w.min(left)));
                false
            });
            if let Some(pos) = due {
                let ctx = q.order.remove(pos);
                if let Some((job, _)) = q.pending.remove(&ctx) {
                    return Some(Next::Job(job));
                }
                continue;
            }
            if let Some(at) = idle_at.filter(|_| q.pending.is_empty()) {
                let left = at.saturating_duration_since(now);
                if left.is_zero() {
                    return Some(Next::Idle);
                }
                wait = Some(wait.map_or(left, |w| w.min(left)));
            }
            q = match wait {
                Some(d) => {
                    self.ready
                        .wait_timeout(q, d)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self.ready.wait(q).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

impl Drop for PredictorWorker {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.ready.notify_all();
        if let Some(h) = self.handle.take() {
            h.join().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct FakeModel {
        prefer: Vec<(String, f32)>,
        ghost: Option<String>,
    }

    impl LanguageModel for FakeModel {
        fn score(&mut self, _: &str, cands: &[String]) -> Option<Vec<f32>> {
            Some(
                cands
                    .iter()
                    .map(|c| {
                        self.prefer
                            .iter()
                            .filter(|(w, _)| c.contains(w.as_str()))
                            .map(|(_, s)| s)
                            .sum()
                    })
                    .collect(),
            )
        }

        fn predict(&mut self, _: &str, _: usize, _: f32, _: &dyn Fn() -> bool) -> Option<String> {
            self.ghost.clone()
        }

        fn name(&self) -> &str {
            "fake"
        }
    }

    fn job(c: &[&str]) -> LlmJob {
        LlmJob {
            ctx: 1,
            generation: 3,
            context: String::new(),
            candidates: c.iter().map(|s| s.to_string()).collect(),
            costs: vec![],
            want_prediction: false,
            completion: None,
        }
    }

    fn fake(prefer: &[(&str, f32)], ghost: Option<&str>) -> Predictor {
        Predictor::new(
            Box::new(FakeModel {
                prefer: prefer.iter().map(|(w, s)| (w.to_string(), *s)).collect(),
                ghost: ghost.map(String::from),
            }),
            PredictorConfig::default(),
        )
    }

    struct Scripted {
        scores: Option<Vec<f32>>,
        seen: Arc<Mutex<Vec<String>>>,
        ghost: Option<String>,
    }

    impl LanguageModel for Scripted {
        fn score(&mut self, context: &str, _: &[String]) -> Option<Vec<f32>> {
            self.seen.lock().unwrap().push(format!("score:{context}"));
            self.scores.clone()
        }

        fn predict(
            &mut self,
            text: &str,
            _: usize,
            _: f32,
            _: &dyn Fn() -> bool,
        ) -> Option<String> {
            self.seen.lock().unwrap().push(format!("predict:{text}"));
            self.ghost.clone()
        }

        fn word_breaks(&mut self, text: &str) -> Vec<usize> {
            self.seen.lock().unwrap().push(format!("breaks:{text}"));
            vec![2]
        }

        fn name(&self) -> &str {
            "scripted"
        }
    }

    fn scripted(
        scores: Option<Vec<f32>>,
        ghost: Option<&str>,
    ) -> (Predictor, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let model = Scripted {
            scores,
            seen: Arc::clone(&seen),
            ghost: ghost.map(String::from),
        };
        (
            Predictor::new(Box::new(model), PredictorConfig::default()),
            seen,
        )
    }

    fn completion_job(context: &str) -> LlmJob {
        LlmJob {
            context: context.into(),
            want_prediction: true,
            completion: Some(CompletionHint {
                rest: "謝".into(),
                conf: 0.5,
            }),
            ..job(&["謝"])
        }
    }

    #[test]
    fn a_completion_the_model_finds_likely_becomes_the_ghost_without_generating() {
        let (mut p, seen) = scripted(Some(vec![-1.0]), Some("好"));
        let r = p.run(&completion_job("你好"));
        assert_eq!(r.ghost.as_deref(), Some("謝"));
        assert!(r.ghost_breaks.is_empty());
        assert_eq!(*seen.lock().unwrap(), vec!["score:你好謝".to_string()]);
    }

    #[test]
    fn a_completion_the_model_finds_unlikely_falls_back_to_generating() {
        let (mut p, seen) = scripted(Some(vec![-20.0]), Some("好"));
        let r = p.run(&completion_job("你好"));
        assert_eq!(r.ghost.as_deref(), Some("好"));
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("predict:"))
        );
    }

    #[test]
    fn a_completion_is_not_confirmed_when_the_model_cannot_score() {
        let (mut p, _) = scripted(None, Some("好"));
        assert_eq!(p.run(&completion_job("")).ghost.as_deref(), Some("好"));
    }

    #[test]
    fn switches_only_beyond_the_margin() {
        assert_eq!(
            fake(&[("敢", 1.0)], None).run(&job(&["感", "敢"])).best,
            None
        );
        assert_eq!(
            fake(&[("敢", 5.0)], None).run(&job(&["感", "敢"])).best,
            Some(1)
        );
    }

    #[test]
    fn decoder_cost_gap_raises_the_margin() {
        let scores = Some(vec![-28.5, -23.0, -22.0]);
        let mut j = job(&["片你的", "騙你的", "遍你的"]);
        let cases = [
            (vec![Some(10.0), Some(10.1), Some(16.0)], Some(1)),
            (vec![Some(10.0), Some(13.5), Some(16.0)], None),
            (vec![Some(10.0), Some(10.1), Some(11.0)], Some(2)),
        ];
        for (costs, want) in cases {
            j.costs = costs;
            let (mut p, _) = scripted(scores.clone(), None);
            assert_eq!(p.run(&j).best, want, "{:?}", j.costs);
        }

        j.costs = vec![Some(10.0), None, None];
        let (mut p, _) = scripted(Some(vec![-28.5, -26.0, -27.0]), None);
        assert_eq!(p.run(&j).best, None);
    }

    #[test]
    fn keeps_current_when_it_scores_best() {
        let (mut p, _) = scripted(Some(vec![9.0, 1.0, 2.0]), None);
        assert_eq!(p.run(&job(&["a", "b", "c"])).best, None);
    }

    #[test]
    fn invalid_scores_change_nothing() {
        for scores in [
            Some(vec![0.0]),
            Some(vec![f32::NAN, 9.0]),
            Some(vec![0.0, f32::NAN]),
            Some(vec![0.0, f32::INFINITY]),
            None,
        ] {
            let (mut p, _) = scripted(scores.clone(), None);
            assert_eq!(p.run(&job(&["a", "b"])).best, None, "{scores:?}");
        }
    }

    #[test]
    fn nan_candidate_is_skipped_but_others_still_compete() {
        let (mut p, _) = scripted(Some(vec![0.0, f32::NAN, 5.0]), None);
        assert_eq!(p.run(&job(&["a", "b", "c"])).best, Some(2));
    }

    #[test]
    fn single_candidate_is_not_scored() {
        let (mut p, seen) = scripted(Some(vec![0.0]), None);
        p.run(&job(&["a"]));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn ghost_follows_the_chosen_candidate_and_is_trimmed() {
        let (mut p, seen) = scripted(Some(vec![0.0, 5.0]), Some("適合出門，帶傘"));
        let mut j = job(&["很糟", "很好"]);
        j.context = "今天天氣".into();
        j.want_prediction = true;
        let r = p.run(&j);
        assert_eq!(r.best, Some(1));
        assert_eq!(r.ghost.as_deref(), Some("適合出門"));
        assert_eq!(r.ghost_breaks, vec![2]);
        assert!(
            seen.lock()
                .unwrap()
                .contains(&"breaks:適合出門".to_string())
        );
        assert!(
            seen.lock()
                .unwrap()
                .contains(&"predict:今天天氣很好".to_string())
        );
    }

    #[test]
    fn ghost_is_skipped_unless_requested() {
        let (mut p, seen) = scripted(None, Some("x"));
        assert_eq!(p.run(&job(&["a"])).ghost, None);
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn blank_ghost_is_dropped() {
        let (mut p, _) = scripted(None, Some("   "));
        let mut j = job(&["a"]);
        j.want_prediction = true;
        assert_eq!(p.run(&j).ghost, None);
    }

    #[test]
    fn context_is_limited_to_recent_characters() {
        let (mut p, seen) = scripted(Some(vec![0.0, 0.0]), None);
        let mut j = job(&["a", "b"]);
        j.context = "舊".repeat(300) + "新";
        p.run(&j);
        let call = seen.lock().unwrap()[0].clone();
        let ctx = call.strip_prefix("score:").unwrap();
        assert_eq!(ctx.chars().count(), 200);
        assert!(ctx.ends_with('新'));
    }

    #[test]
    fn punctuation_only_ghost_is_dropped() {
        let mut j = job(&["你好"]);
        j.want_prediction = true;
        assert_eq!(fake(&[], Some("，")).run(&j).ghost, None);
        assert_eq!(
            fake(&[], Some("，我是")).run(&j).ghost.as_deref(),
            Some("，我是")
        );
    }

    #[test]
    fn ghost_threshold_is_passed_to_the_model() {
        struct Probe(Arc<Mutex<Option<f32>>>);
        impl LanguageModel for Probe {
            fn score(&mut self, _: &str, _: &[String]) -> Option<Vec<f32>> {
                None
            }
            fn predict(
                &mut self,
                _: &str,
                _: usize,
                min_prob: f32,
                _: &dyn Fn() -> bool,
            ) -> Option<String> {
                *self.0.lock().unwrap() = Some(min_prob);
                None
            }
            fn name(&self) -> &str {
                "probe"
            }
        }
        let seen = Arc::new(Mutex::new(None));
        let cfg = PredictorConfig {
            ghost_min_prob: 0.42,
            ..PredictorConfig::default()
        };
        let mut p = Predictor::new(Box::new(Probe(Arc::clone(&seen))), cfg);
        let mut j = job(&["你好"]);
        j.want_prediction = true;
        p.run(&j);
        assert_eq!(*seen.lock().unwrap(), Some(0.42));
    }

    #[test]
    fn empty_job_does_not_panic() {
        let (mut p, _) = scripted(None, Some("x"));
        let mut j = job(&[]);
        j.want_prediction = true;
        let r = p.run(&j);
        assert_eq!((r.best, r.ghost.as_deref()), (None, None));
        assert!(r.is_for(&j));
    }

    #[test]
    fn null_model_changes_nothing() {
        let mut p = Predictor::new(Box::new(NullModel), PredictorConfig::default());
        let mut j = job(&["a", "b"]);
        j.want_prediction = true;
        assert_eq!(p.run(&j), LlmResult::empty(&j));
        assert_eq!(p.model_name(), "null");
    }

    #[test]
    fn trim_prediction_stops_at_punctuation_and_length() {
        let cases = [
            ("適合出門，帶傘", 8, Some("適合出門")),
            ("，適合出門", 8, Some("，適合出門")),
            ("好！再見", 8, Some("好！")),
            ("第一行\n第二行", 8, Some("第一行")),
            ("一二三四五六七八九十", 4, Some("一二三四")),
            ("\n開頭換行", 8, None),
            ("  ", 8, None),
            ("abc\u{0}def", 8, Some("abc")),
            ("任何", 0, None),
            (" know how are you", 2, Some(" know how ")),
            (" questions about it", 1, Some(" questions ")),
            ("你好 hello world", 3, Some("你好 hello ")),
            (" don't know", 1, Some(" don't ")),
        ];
        for (raw, n, want) in cases {
            assert_eq!(trim_prediction(raw, n).as_deref(), want, "{raw:?}");
        }
    }

    #[test]
    fn drop_partial_word_removes_only_trailing_latin_letters() {
        for (raw, want) in [
            (" know ho", " know "),
            (" questio", " "),
            ("你好", "你好"),
            ("it's", ""),
        ] {
            let mut s = raw.to_string();
            drop_partial_word(&mut s);
            assert_eq!(s, want, "{raw:?}");
        }
    }

    #[test]
    fn ghost_trailing_spaces_are_trimmed() {
        let mut j = job(&["I don't"]);
        j.want_prediction = true;
        assert_eq!(
            fake(&[], Some(" know how are")).run(&j).ghost.as_deref(),
            Some(" know how are")
        );
        let mut p = Predictor::new(
            Box::new(FakeModel {
                prefer: vec![],
                ghost: Some(" know how are you".into()),
            }),
            PredictorConfig {
                ghost_max_chars: 2,
                ..PredictorConfig::default()
            },
        );
        assert_eq!(p.run(&j).ghost.as_deref(), Some(" know how"));
    }

    fn tail(text: &str, max_chars: usize) -> &str {
        &text[tail_start(text, max_chars)..]
    }

    #[test]
    fn tail_keeps_the_last_characters() {
        assert_eq!(tail("一二三", 2), "二三");
        assert_eq!(tail("一二三", 5), "一二三");
        assert_eq!(tail("一二三", 0), "");
        assert_eq!(tail("", 3), "");
    }

    struct Slow {
        gate: Arc<(Mutex<bool>, Condvar)>,
    }

    impl LanguageModel for Slow {
        fn score(&mut self, _: &str, c: &[String]) -> Option<Vec<f32>> {
            let (lock, cv) = &*self.gate;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            Some(vec![0.0; c.len()])
        }

        fn predict(&mut self, _: &str, _: usize, _: f32, _: &dyn Fn() -> bool) -> Option<String> {
            None
        }

        fn name(&self) -> &str {
            "slow"
        }
    }

    #[test]
    fn worker_keeps_only_the_latest_job_per_context() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(Slow {
                gate: Arc::clone(&gate),
            }),
            PredictorConfig {
                debounce: Duration::ZERO,
                ..PredictorConfig::default()
            },
        ));
        let mk = |ctx, generation| LlmJob {
            ctx,
            generation,
            ..job(&["a", "b"])
        };
        worker.submit(mk(1, 1));
        std::thread::sleep(Duration::from_millis(50));
        for g in 2..=5 {
            worker.submit(mk(1, g));
        }
        worker.submit(mk(2, 1));
        worker.submit(mk(3, 1));
        worker.cancel(3);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();

        let got: Vec<(CtxId, u64)> = (0..2)
            .map(|_| {
                let r = worker
                    .results()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                (r.ctx, r.generation)
            })
            .collect();
        assert_eq!(got, [(1, 5), (2, 1)]);
        assert!(
            worker
                .results()
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );
    }

    #[test]
    fn worker_sends_the_correction_before_the_ghost() {
        struct Gated(Arc<(Mutex<bool>, Condvar)>);
        impl LanguageModel for Gated {
            fn score(&mut self, _: &str, c: &[String]) -> Option<Vec<f32>> {
                Some((0..c.len()).map(|i| i as f32 * 5.0).collect())
            }
            fn predict(
                &mut self,
                _: &str,
                _: usize,
                _: f32,
                _: &dyn Fn() -> bool,
            ) -> Option<String> {
                let (lock, cv) = &*self.0;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
                Some("出門".into())
            }
            fn name(&self) -> &str {
                "gated"
            }
        }
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(Gated(Arc::clone(&gate))),
            PredictorConfig {
                debounce: Duration::ZERO,
                ..PredictorConfig::default()
            },
        ));
        let mut j = job(&["很糟", "很好"]);
        j.want_prediction = true;
        worker.submit(j);
        let first = worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!((first.best, first.ghost.as_deref()), (Some(1), None));
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        let second = worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!((second.best, second.ghost.as_deref()), (None, Some("出門")));
    }

    #[test]
    fn worker_sends_one_result_when_nothing_changes() {
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(NullModel),
            PredictorConfig {
                debounce: Duration::ZERO,
                ..PredictorConfig::default()
            },
        ));
        let mut j = job(&["a", "b"]);
        j.want_prediction = true;
        worker.submit(j.clone());
        let r = worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(r, LlmResult::empty(&j));
        assert!(
            worker
                .results()
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );
    }

    #[test]
    fn worker_waits_for_typing_to_pause() {
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(NullModel),
            PredictorConfig {
                debounce: Duration::from_millis(200),
                ..PredictorConfig::default()
            },
        ));
        for g in 1..=4 {
            worker.submit(LlmJob {
                generation: g,
                ..job(&["a"])
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        let r = worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(r.generation, 4);
        assert!(
            worker
                .results()
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        );
    }

    #[test]
    fn stale_ghost_stops_early() {
        struct Counting(Arc<Mutex<usize>>);
        impl LanguageModel for Counting {
            fn score(&mut self, _: &str, _: &[String]) -> Option<Vec<f32>> {
                None
            }
            fn predict(
                &mut self,
                _: &str,
                _: usize,
                _: f32,
                stop: &dyn Fn() -> bool,
            ) -> Option<String> {
                while !stop() {
                    *self.0.lock().unwrap() += 1;
                }
                Some("x".into())
            }
            fn name(&self) -> &str {
                "counting"
            }
        }
        let steps = Arc::new(Mutex::new(0));
        let mut p = Predictor::new(
            Box::new(Counting(Arc::clone(&steps))),
            PredictorConfig::default(),
        );
        let mut j = job(&["a"]);
        j.want_prediction = true;
        let calls = Mutex::new(0);
        let stale = || {
            let mut n = calls.lock().unwrap();
            *n += 1;
            *n > 3
        };
        assert_eq!(p.run_until(&j, &stale), None);
        assert!(*steps.lock().unwrap() <= 3);
    }

    #[test]
    fn finished_contexts_are_forgotten() {
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(NullModel),
            PredictorConfig {
                debounce: Duration::ZERO,
                ..PredictorConfig::default()
            },
        ));
        worker.submit(job(&["a"]));
        worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.shared.lock().latest.is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn accelerated_models_wait_less() {
        struct Gpu;
        impl LanguageModel for Gpu {
            fn score(&mut self, _: &str, _: &[String]) -> Option<Vec<f32>> {
                None
            }
            fn predict(
                &mut self,
                _: &str,
                _: usize,
                _: f32,
                _: &dyn Fn() -> bool,
            ) -> Option<String> {
                None
            }
            fn name(&self) -> &str {
                "gpu"
            }
            fn accelerated(&self) -> bool {
                true
            }
        }
        let cfg = PredictorConfig::default();
        assert_eq!(
            Predictor::new(Box::new(Gpu), cfg.clone()).debounce(),
            cfg.gpu_debounce
        );
        assert_eq!(
            Predictor::new(Box::new(NullModel), cfg.clone()).debounce(),
            cfg.debounce
        );
    }

    #[test]
    fn idle_model_is_unloaded_and_reloaded_on_demand() {
        struct Source(Arc<Mutex<Vec<&'static str>>>);
        impl ModelSource for Source {
            fn load(&mut self) -> Option<Box<dyn LanguageModel>> {
                self.0.lock().unwrap().push("load");
                Some(Box::new(FakeModel {
                    prefer: vec![("b".into(), 9.0)],
                    ghost: None,
                }))
            }
            fn unloaded(&mut self) {
                self.0.lock().unwrap().push("unload");
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let worker = PredictorWorker::spawn_unloading(
            Predictor::new(
                Box::new(FakeModel {
                    prefer: vec![("b".into(), 9.0)],
                    ghost: None,
                }),
                PredictorConfig {
                    debounce: Duration::ZERO,
                    ..PredictorConfig::default()
                },
            ),
            Duration::from_millis(50),
            Box::new(Source(Arc::clone(&events))),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while events.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.submit(job(&["a", "b"]));
        let r = worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(r.best, Some(1));
        assert_eq!(*events.lock().unwrap(), ["unload", "load"]);
    }

    #[test]
    fn priming_scores_the_window_and_sends_nothing() {
        let (mut p, seen) = scripted(Some(vec![0.0]), Some("好"));
        let r = p.run(&LlmJob::priming(1, 4, "你好".into()));
        assert_eq!((r.best, r.ghost), (None, None));
        assert_eq!(*seen.lock().unwrap(), vec!["score:你好".to_string()]);

        let (mut p, seen) = scripted(Some(vec![0.0]), None);
        p.run(&LlmJob::priming(1, 4, "  ".into()));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn priming_does_not_wake_an_unloaded_model() {
        struct Source(Arc<Mutex<Vec<&'static str>>>);
        impl ModelSource for Source {
            fn load(&mut self) -> Option<Box<dyn LanguageModel>> {
                self.0.lock().unwrap().push("load");
                Some(Box::new(NullModel))
            }
            fn unloaded(&mut self) {
                self.0.lock().unwrap().push("unload");
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let worker = PredictorWorker::spawn_unloading(
            Predictor::new(
                Box::new(NullModel),
                PredictorConfig {
                    debounce: Duration::ZERO,
                    ..PredictorConfig::default()
                },
            ),
            Duration::from_millis(30),
            Box::new(Source(Arc::clone(&events))),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while events.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.submit(LlmJob::priming(1, 1, "你好".into()));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*events.lock().unwrap(), ["unload"]);
        worker.submit(job(&["a", "b"]));
        worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(*events.lock().unwrap(), ["unload", "load"]);
    }

    #[test]
    fn the_context_window_slides_in_halves_so_the_cache_survives() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut p = Predictor::new(
            Box::new(Scripted {
                scores: Some(vec![0.0, 0.0]),
                seen: Arc::clone(&seen),
                ghost: None,
            }),
            PredictorConfig {
                max_context_chars: 10,
                ..PredictorConfig::default()
            },
        );
        let alphabet = "abcdefghijklmnopqrstuvwxyz";
        for n in 8..=17 {
            p.run(&LlmJob {
                context: alphabet[..n].into(),
                ..job(&["x", "y"])
            });
        }
        p.run(&LlmJob {
            context: "ZZZZZZZZZZZZZZZZZZ".into(),
            ..job(&["x", "y"])
        });
        let windows: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|l| l.strip_prefix("score:").map(String::from))
            .collect();
        assert_eq!(
            windows,
            [
                "abcdefgh",
                "abcdefghi",
                "abcdefghij",
                "ghijk",
                "ghijkl",
                "ghijklm",
                "ghijklmn",
                "ghijklmno",
                "ghijklmnop",
                "mnopq",
                "ZZZZZZZZZZ",
            ]
        );
    }

    #[test]
    fn dropping_the_worker_stops_the_thread() {
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(NullModel),
            PredictorConfig::default(),
        ));
        worker.submit(job(&["a"]));
        worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        drop(worker);
    }

    #[test]
    fn handle_submits_from_other_threads() {
        let worker = PredictorWorker::spawn(Predictor::new(
            Box::new(NullModel),
            PredictorConfig::default(),
        ));
        let handle = worker.handle();
        std::thread::spawn(move || handle.submit(job(&["a"])))
            .join()
            .unwrap();
        let r = worker
            .results()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!((r.ctx, r.generation), (1, 3));
    }
}
