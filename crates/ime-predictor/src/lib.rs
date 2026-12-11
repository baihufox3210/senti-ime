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
    pub tie_cost: f32,
    pub tie_margin: f32,
    pub ghost_max_chars: usize,
    pub ghost_min_prob: f32,
    pub completion_weight: f32,
    pub completion_floor: f32,
    pub max_context_chars: usize,
    pub debounce: Duration,
}

impl Default for PredictorConfig {
    fn default() -> Self {
        PredictorConfig {
            switch_margin: 4.0,
            min_switch_margin: 4.0,
            cost_weight: 0.5,
            tie_cost: 0.2,
            tie_margin: 3.0,
            ghost_max_chars: 8,
            ghost_min_prob: 0.5,
            completion_weight: 0.45,
            completion_floor: -5.5,
            max_context_chars: 200,
            debounce: Duration::from_millis(15),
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
        self.cfg.debounce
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
            (Some(c0), Some(ci)) if (ci - c0).abs() <= self.cfg.tie_cost => self.cfg.tie_margin,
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

    fn reload(&mut self) -> Option<Box<dyn LanguageModel>> {
        self.load()
    }

    fn unloaded(&mut self) {}
}

enum Next {
    Job(LlmJob),
    Idle,
    Wanted,
    Reload,
}

#[derive(Default)]
struct Queue {
    pending: HashMap<CtxId, (LlmJob, Instant)>,
    order: Vec<CtxId>,
    latest: HashMap<CtxId, u64>,
    reload: bool,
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
        Self::start(predictor, None, None)
    }

    pub fn spawn_unloading(
        predictor: Predictor,
        idle: Duration,
        source: Box<dyn ModelSource>,
    ) -> Self {
        Self::start(predictor, Some(idle), Some(source))
    }

    pub fn spawn_reloadable(
        predictor: Predictor,
        idle: Option<Duration>,
        source: Box<dyn ModelSource>,
    ) -> Self {
        Self::start(predictor, idle, Some(source))
    }

    fn start(
        mut predictor: Predictor,
        idle: Option<Duration>,
        mut source: Option<Box<dyn ModelSource>>,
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
                let idle_after = || idle.map(|idle| Instant::now() + idle);
                let mut idle_at = idle_after();
                loop {
                    match worker.next(debounce, idle_at.filter(|_| loaded), !loaded) {
                        None => break,
                        Some(Next::Idle) => {
                            predictor.model = Box::new(NullModel);
                            loaded = false;
                            if let Some(source) = source.as_mut() {
                                source.unloaded();
                            }
                        }
                        Some(Next::Wanted) => {
                            if let Some(source) = source.as_mut()
                                && let Some(mut model) = source.load()
                            {
                                model.warm_up();
                                predictor.model = model;
                                debounce = predictor.debounce();
                            }
                            loaded = true;
                            idle_at = idle_after();
                        }
                        Some(Next::Reload) => {
                            if let Some(source) = source.as_mut()
                                && let Some(mut model) = source.reload()
                            {
                                model.warm_up();
                                predictor.model = model;
                                debounce = predictor.debounce();
                                loaded = true;
                                idle_at = idle_after();
                            }
                        }
                        Some(Next::Job(job)) => {
                            let stale = || !worker.is_current(&job);
                            let send = |res| tx.send(res).is_ok();
                            predictor.work(&job, &stale, &send);
                            worker.finish(&job);
                            if !job.is_priming() {
                                idle_at = idle_after();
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

    pub fn reload(&self) {
        self.shared.reload();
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

    fn reload(&self) {
        self.lock().reload = true;
        self.ready.notify_one();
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
            if q.reload {
                q.reload = false;
                return Some(Next::Reload);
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
mod tests;
