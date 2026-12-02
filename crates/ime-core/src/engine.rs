use crate::context::ContextBuffer;
use crate::decoder::{Decoder, Lock, SegKind, Segment};
use crate::keymap::Keymap;
use crate::lexicon::{EnglishLexicon, Lexicon};
use crate::llm::{LlmJob, LlmResult};
use crate::segment::{Costs, SpanKind, segment};
use crate::{LangHint, RawKey};
use ime_protocol::{
    Action, CtxId, KeyEvent, NamedKey, PreeditSeg, Response, ShellMsg, caps, mods, style,
};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub max_raw_keys: usize,
    pub context_chars: usize,
    pub costs: Costs,
    pub enable_llm: bool,
    pub max_llm_candidates: usize,
    pub page_size: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            max_raw_keys: 80,
            context_chars: 400,
            costs: Costs::default(),
            enable_llm: true,
            max_llm_candidates: 5,
            page_size: 9,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Effect {
    Committed {
        ctx: CtxId,
        program: String,
        raw: String,
        text: String,
        record: bool,
    },
    CandidateChosen {
        ctx: CtxId,
        program: String,
        zhuyin: String,
        chosen: String,
        record: bool,
    },
    LangToggled {
        ctx: CtxId,
        program: String,
        raw: String,
        to_english: bool,
        record: bool,
    },
    AutoCorrectionReverted {
        ctx: CtxId,
        program: String,
        from: String,
        to: String,
        record: bool,
    },
    Llm(LlmJob),
}

#[derive(Debug, Clone)]
struct Override {
    text: String,
    locked: bool,
    auto: bool,
}

#[derive(Debug, Clone)]
struct CandMode {
    seg: usize,
    selected: usize,
}

#[derive(Default)]
struct CtxState {
    program: String,
    caps: u32,
    raw: Vec<RawKey>,
    cursor: usize,
    stops: Vec<usize>,
    overrides: HashMap<(usize, usize), Override>,
    segments: Vec<Segment>,
    generation: u64,
    ghost: Option<String>,
    cand: Option<CandMode>,
    context: ContextBuffer,
    last_auto: Option<(Range<usize>, String)>,
    job_alts: Vec<Option<(Range<usize>, String)>>,
    decoder: Decoder,
}

impl CtxState {
    fn disabled(&self) -> bool {
        self.caps & caps::PASSWORD != 0
    }

    fn record(&self) -> bool {
        self.caps & (caps::PASSWORD | caps::SENSITIVE) == 0
    }

    fn meta(&self) -> (String, bool) {
        (self.program.clone(), self.record())
    }

    fn at_end(&self) -> bool {
        self.cursor == self.raw.len()
    }

    fn text(&self) -> String {
        self.segments.iter().map(|g| self.seg_text(g)).collect()
    }

    fn seg_text(&self, g: &Segment) -> String {
        if g.locked || g.kind != SegKind::Zh {
            return g.text.clone();
        }
        if let [y] = g.syllables.as_slice()
            && g.text == y.to_string()
        {
            return self.raw[g.raw.clone()].iter().map(|k| k.ch).collect();
        }
        if !g.pending {
            return g.text.clone();
        }
        let n = g.syllables.last().map_or(0, |y| y.base().chars().count());
        let tail = g.raw.end.saturating_sub(n).max(g.raw.start);
        let mut t: String = g
            .text
            .chars()
            .take(g.syllables.len().saturating_sub(1))
            .collect();
        t.extend(self.raw[tail..g.raw.end].iter().map(|k| k.ch));
        t
    }

    fn raw_str(&self) -> String {
        self.raw.iter().map(|k| k.ch).collect()
    }

    fn insert_key(&mut self, key: RawKey) {
        let at = self.cursor;
        self.raw.insert(at, key);
        self.overrides = std::mem::take(&mut self.overrides)
            .into_iter()
            .filter_map(|((b, e), o)| {
                if e <= at {
                    Some(((b, e), o))
                } else if b >= at {
                    Some(((b + 1, e + 1), o))
                } else {
                    None
                }
            })
            .collect();
        self.cursor += 1;
    }

    fn remove_key(&mut self, at: usize) {
        self.raw.remove(at);
        self.overrides = std::mem::take(&mut self.overrides)
            .into_iter()
            .filter_map(|((b, e), o)| {
                if e <= at {
                    Some(((b, e), o))
                } else if b > at {
                    Some(((b - 1, e - 1), o))
                } else {
                    None
                }
            })
            .collect();
        if self.cursor > at {
            self.cursor -= 1;
        }
    }

    fn prev_stop(&self) -> usize {
        self.stops
            .iter()
            .rev()
            .find(|&&p| p < self.cursor)
            .copied()
            .unwrap_or(0)
    }

    fn next_stop(&self) -> usize {
        self.stops
            .iter()
            .find(|&&p| p > self.cursor)
            .copied()
            .unwrap_or(self.raw.len())
    }

    fn seg_before_cursor(&self, pred: impl Fn(&Segment) -> bool) -> Option<usize> {
        self.segments
            .iter()
            .rposition(|g| g.raw.start < self.cursor && pred(g))
    }

    fn cursor_chars_in(&self, g: &Segment, text: &str) -> usize {
        let len = text.chars().count();
        let rel = self.cursor - g.raw.start;
        if g.kind != SegKind::Zh || len == g.raw.len() {
            return rel.min(len);
        }
        let inner = |p: &&usize| **p > g.raw.start && **p < g.raw.end;
        let done = self
            .stops
            .iter()
            .filter(inner)
            .filter(|&&p| p <= self.cursor)
            .count();
        let in_last = !self.stops.iter().filter(inner).any(|&p| p > self.cursor);
        let partial = if g.pending && !g.locked && in_last {
            let from = self
                .stops
                .iter()
                .rev()
                .find(|&&p| p <= self.cursor)
                .copied()
                .unwrap_or(g.raw.start)
                .max(g.raw.start);
            self.cursor - from
        } else {
            0
        };
        (done + partial).min(len)
    }
}

pub struct Engine {
    keymap: Box<dyn Keymap>,
    lex: Arc<dyn Lexicon>,
    en: Arc<EnglishLexicon>,
    cfg: EngineConfig,
    ctxs: HashMap<CtxId, CtxState>,
    effects: Vec<Effect>,
}

fn pass() -> Response {
    Response {
        handled: false,
        actions: vec![],
    }
}

fn eat(actions: Vec<Action>) -> Response {
    Response {
        handled: true,
        actions,
    }
}

fn pass_with(actions: Vec<Action>) -> Response {
    Response {
        handled: false,
        actions,
    }
}

impl Engine {
    pub fn new(
        keymap: Box<dyn Keymap>,
        lex: Arc<dyn Lexicon>,
        en: Arc<EnglishLexicon>,
        cfg: EngineConfig,
    ) -> Self {
        Engine {
            keymap,
            lex,
            en,
            cfg,
            ctxs: HashMap::new(),
            effects: vec![],
        }
    }

    pub fn set_lexicon(&mut self, lex: Arc<dyn Lexicon>) {
        self.lex = lex;
        for s in self.ctxs.values_mut() {
            s.decoder.invalidate();
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub fn composition(&self, ctx: CtxId) -> String {
        self.ctxs.get(&ctx).map(|s| s.text()).unwrap_or_default()
    }

    fn state_mut(&mut self, ctx: CtxId) -> &mut CtxState {
        let cc = self.cfg.context_chars;
        self.ctxs.entry(ctx).or_insert_with(|| CtxState {
            context: ContextBuffer::new(cc),
            ..Default::default()
        })
    }

    pub fn handle(&mut self, msg: ShellMsg) -> Response {
        match msg {
            ShellMsg::FocusIn { ctx, program, caps } => {
                let s = self.state_mut(ctx);
                s.program = program;
                s.caps = caps;
                pass_with(self.render(ctx))
            }
            ShellMsg::FocusOut { ctx } => {
                if self.ctxs.get(&ctx).is_some_and(|s| !s.raw.is_empty()) {
                    pass_with(self.commit(ctx, None))
                } else {
                    pass()
                }
            }
            ShellMsg::Destroy { ctx } => {
                self.ctxs.remove(&ctx);
                pass()
            }
            ShellMsg::Surrounding { ctx, text, cursor } => {
                if let Some(s) = self.ctxs.get_mut(&ctx) {
                    let end = text.floor_char_boundary(cursor as usize);
                    let chars = text[..end].chars().count();
                    s.context.set_surrounding(&text, chars);
                }
                pass()
            }
            ShellMsg::Reset { ctx } => {
                if let Some(s) = self.ctxs.get_mut(&ctx) {
                    Self::clear(s);
                }
                pass_with(self.render(ctx))
            }
            ShellMsg::Key { ctx, key } => self.key(ctx, key),
        }
    }

    fn key(&mut self, ctx: CtxId, key: KeyEvent) -> Response {
        let s = self.state_mut(ctx);
        if s.disabled() {
            return pass();
        }
        let empty = s.raw.is_empty();

        if key.mods & (mods::CTRL | mods::ALT | mods::SUPER) != 0 {
            return if empty {
                pass()
            } else {
                pass_with(self.commit(ctx, None))
            };
        }
        if s.cand.is_some() {
            return self.cand_key(ctx, key);
        }

        match key.named {
            NamedKey::None => {}
            _ if empty => return pass(),
            NamedKey::Enter => return eat(self.commit(ctx, None)),
            NamedKey::Escape => {
                Self::clear(s);
                return eat(self.render(ctx));
            }
            NamedKey::Backspace => {
                if let Some((range, original)) = s.last_auto.take() {
                    let from = s
                        .overrides
                        .get(&(range.start, range.end))
                        .map(|o| o.text.clone())
                        .unwrap_or_default();
                    s.overrides.insert(
                        (range.start, range.end),
                        Override {
                            text: original.clone(),
                            locked: true,
                            auto: false,
                        },
                    );
                    let (program, record) = s.meta();
                    self.effects.push(Effect::AutoCorrectionReverted {
                        ctx,
                        program,
                        from,
                        to: original,
                        record,
                    });
                } else if s.cursor > 0 {
                    let at = s.cursor - 1;
                    s.remove_key(at);
                } else {
                    return eat(vec![]);
                }
                return eat(self.changed(ctx));
            }
            NamedKey::Delete => {
                if s.at_end() {
                    return eat(vec![]);
                }
                s.last_auto = None;
                let at = s.cursor;
                s.remove_key(at);
                return eat(self.changed(ctx));
            }
            NamedKey::Tab => return eat(self.toggle_lang(ctx)),
            NamedKey::Down => {
                if let Some(i) =
                    s.seg_before_cursor(|g| g.kind == SegKind::Zh && !g.alternatives.is_empty())
                {
                    s.cand = Some(CandMode {
                        seg: i,
                        selected: 0,
                    });
                }
                return eat(self.render(ctx));
            }
            NamedKey::Right if s.at_end() && s.ghost.is_some() => {
                let ghost = s.ghost.take();
                return eat(self.commit(ctx, ghost));
            }
            NamedKey::Left | NamedKey::Right | NamedKey::Home | NamedKey::End => {
                s.cursor = match key.named {
                    NamedKey::Left => s.prev_stop(),
                    NamedKey::Right => s.next_stop(),
                    NamedKey::Home => 0,
                    _ => s.raw.len(),
                };
                s.last_auto = None;
                return eat(self.render(ctx));
            }
            _ => return eat(vec![]),
        }

        let Some(c) = key.ch else { return pass() };
        if c.is_control() {
            return pass();
        }
        if !c.is_ascii() {
            return if empty {
                pass()
            } else {
                pass_with(self.commit(ctx, None))
            };
        }
        if empty && (c == ' ' || (self.keymap.map(c).is_none() && !c.is_ascii_alphanumeric())) {
            return pass();
        }

        let s = self.ctxs.get_mut(&ctx).unwrap();
        let hint = if c.is_ascii_uppercase() {
            LangHint::En
        } else {
            LangHint::Auto
        };
        s.insert_key(RawKey { ch: c, hint });
        s.last_auto = None;

        if s.raw.len() > self.cfg.max_raw_keys {
            let mut acts = self.commit_prefix(ctx);
            if acts.is_empty() {
                return eat(self.commit(ctx, None));
            }
            acts.extend(self.changed(ctx));
            return eat(acts);
        }
        eat(self.changed(ctx))
    }

    fn cand_key(&mut self, ctx: CtxId, key: KeyEvent) -> Response {
        let page = self.cfg.page_size;
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let cm = s.cand.clone().unwrap();
        let n_alts = s.segments.get(cm.seg).map_or(0, |g| g.alternatives.len());
        let choose = |idx: usize| Some(idx).filter(|&i| i < n_alts);

        let pick = match (key.named, key.ch) {
            (NamedKey::Escape, _) => {
                s.cand = None;
                return eat(self.render(ctx));
            }
            (NamedKey::Down, _) => {
                s.cand.as_mut().unwrap().selected = (cm.selected + 1).min(n_alts.saturating_sub(1));
                return eat(self.render(ctx));
            }
            (NamedKey::Up, _) => {
                s.cand.as_mut().unwrap().selected = cm.selected.saturating_sub(1);
                return eat(self.render(ctx));
            }
            (NamedKey::Left | NamedKey::Right, _) => {
                let next = if key.named == NamedKey::Left {
                    s.segments[..cm.seg]
                        .iter()
                        .rposition(|g| g.kind == SegKind::Zh)
                } else {
                    s.segments
                        .iter()
                        .skip(cm.seg + 1)
                        .position(|g| g.kind == SegKind::Zh)
                        .map(|p| p + cm.seg + 1)
                };
                if let Some(i) = next {
                    s.cand = Some(CandMode {
                        seg: i,
                        selected: 0,
                    });
                }
                return eat(self.render(ctx));
            }
            (NamedKey::Enter, _) | (NamedKey::None, Some(' ')) => choose(cm.selected),
            (NamedKey::None, Some(c @ '1'..='9')) => {
                let base = cm.selected / page * page;
                choose(base + (c as usize - '1' as usize))
            }
            _ => None,
        };

        if let Some(idx) = pick {
            let seg = &s.segments[cm.seg];
            let chosen = seg.alternatives[idx].clone();
            let zhuyin = seg
                .syllables
                .iter()
                .map(|y| y.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            s.overrides.insert(
                (seg.raw.start, seg.raw.end),
                Override {
                    text: chosen.clone(),
                    locked: true,
                    auto: false,
                },
            );
            s.cand = None;
            s.last_auto = None;
            let (program, record) = s.meta();
            self.effects.push(Effect::CandidateChosen {
                ctx,
                program,
                zhuyin,
                chosen,
                record,
            });
            return eat(self.changed(ctx));
        }
        eat(vec![])
    }

    fn toggle_lang(&mut self, ctx: CtxId) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let Some(i) = s.seg_before_cursor(|_| true) else {
            return vec![];
        };
        let target = s.segments[i].clone();
        let to_english = target.kind == SegKind::Zh;
        let hint = if to_english {
            LangHint::En
        } else {
            LangHint::Zh
        };
        for k in &mut s.raw[target.raw.clone()] {
            k.hint = hint;
        }
        s.overrides
            .retain(|(b, e), _| *e <= target.raw.start || *b >= target.raw.end);
        s.last_auto = None;
        let raw: String = s.raw[target.raw.clone()].iter().map(|k| k.ch).collect();
        let (program, record) = s.meta();
        self.effects.push(Effect::LangToggled {
            ctx,
            program,
            raw,
            to_english,
            record,
        });
        self.changed(ctx)
    }

    fn changed(&mut self, ctx: CtxId) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        s.generation += 1;
        s.ghost = None;
        Self::recompute(s, &*self.keymap, &*self.lex, &self.en, &self.cfg.costs);
        if self.cfg.enable_llm && s.record() && !s.raw.is_empty() {
            let job = Self::make_job(ctx, s, &*self.lex, self.cfg.max_llm_candidates);
            self.effects.push(Effect::Llm(job));
        }
        self.render(ctx)
    }

    fn recompute(
        s: &mut CtxState,
        km: &dyn Keymap,
        lex: &dyn Lexicon,
        en: &EnglishLexicon,
        costs: &Costs,
    ) {
        let spans = segment(&s.raw, km, en, costs);
        let locks: Vec<Lock> = s
            .overrides
            .iter()
            .filter(|(_, o)| o.locked)
            .map(|(&(b, e), o)| Lock {
                raw: b..e,
                text: o.text.clone(),
            })
            .collect();
        let mut segs = s.decoder.decode(&spans, lex, &locks);
        for g in &mut segs {
            if let Some(o) = s.overrides.get(&(g.raw.start, g.raw.end)) {
                g.text = o.text.clone();
                g.locked = o.locked;
                g.auto_corrected = o.auto;
            }
        }
        s.segments = segs;

        let n = s.raw.len();
        let mut inside = vec![false; n + 1];
        for sp in spans
            .iter()
            .filter(|sp| matches!(sp.kind, SpanKind::Zhuyin(_)))
        {
            for flag in &mut inside[sp.start + 1..sp.end] {
                *flag = true;
            }
        }
        s.stops = (0..=n).filter(|&i| !inside[i]).collect();
        s.cursor = s.cursor.min(n);

        if let Some(c) = &mut s.cand {
            match s.segments.get(c.seg) {
                Some(g) if g.kind == SegKind::Zh && !g.alternatives.is_empty() => {
                    c.selected = c.selected.min(g.alternatives.len() - 1);
                }
                _ => s.cand = None,
            }
        }
    }

    fn make_job(ctx: CtxId, s: &mut CtxState, lex: &dyn Lexicon, max: usize) -> LlmJob {
        let parts: Vec<String> = s.segments.iter().map(|g| s.seg_text(g)).collect();

        let mut edits: Vec<(f32, usize, &str)> = Vec::new();
        for (i, g) in s.segments.iter().enumerate() {
            if g.kind != SegKind::Zh || g.locked || g.pending {
                continue;
            }
            let entries = lex.lookup(&g.syllables);
            let cost_of = |t: &str| entries.iter().find(|e| e.text == t).map(|e| e.cost);
            let current = cost_of(&g.text);
            for (rank, alt) in g.alternatives.iter().enumerate() {
                if *alt == g.text {
                    continue;
                }
                let delta = match (cost_of(alt), current) {
                    (Some(a), Some(c)) => a - c,
                    _ => rank as f32,
                };
                edits.push((delta, i, alt));
            }
        }
        edits.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));

        let mut candidates = vec![parts.concat()];
        let mut job_alts = vec![None];
        for (_, i, alt) in edits.into_iter().take(max.saturating_sub(1)) {
            let mut sentence = String::new();
            for (j, p) in parts.iter().enumerate() {
                sentence.push_str(if j == i { alt } else { p });
            }
            candidates.push(sentence);
            job_alts.push(Some((s.segments[i].raw.clone(), alt.to_owned())));
        }
        s.job_alts = job_alts;

        LlmJob {
            ctx,
            generation: s.generation,
            context: s.context.text().to_string(),
            candidates,
            want_prediction: s.at_end(),
        }
    }

    pub fn apply_llm(&mut self, res: LlmResult) -> Option<Vec<Action>> {
        let s = self.ctxs.get_mut(&res.ctx)?;
        if res.generation != s.generation || s.raw.is_empty() {
            return None;
        }
        let mut changed = false;
        if let Some(Some((range, alt))) = res
            .best
            .filter(|&b| b > 0)
            .and_then(|b| s.job_alts.get(b).cloned())
        {
            let key = (range.start, range.end);
            if !s.overrides.get(&key).is_some_and(|o| o.locked) {
                let original = s
                    .segments
                    .iter()
                    .find(|g| g.raw == range)
                    .map(|g| g.text.clone())
                    .unwrap_or_default();
                s.overrides.insert(
                    key,
                    Override {
                        text: alt,
                        locked: false,
                        auto: true,
                    },
                );
                s.last_auto = Some((range, original));
                changed = true;
            }
        }
        if s.at_end()
            && let Some(ghost) = res.ghost.filter(|g| !g.is_empty())
        {
            s.ghost = Some(ghost);
            changed = true;
        }
        if !changed {
            return None;
        }
        Self::recompute(s, &*self.keymap, &*self.lex, &self.en, &self.cfg.costs);
        Some(self.render(res.ctx))
    }

    fn render(&self, ctx: CtxId) -> Vec<Action> {
        let Some(s) = self.ctxs.get(&ctx) else {
            return vec![];
        };
        let mut segments = Vec::new();
        let mut cursor = 0usize;
        for (i, g) in s.segments.iter().enumerate() {
            let mut st = style::UNDERLINE;
            if g.auto_corrected {
                st |= style::AUTO_CORRECTED;
            }
            if s.cand.as_ref().is_some_and(|c| c.seg == i) {
                st |= style::HIGHLIGHT;
            }
            let text = s.seg_text(g);
            if g.raw.end <= s.cursor {
                cursor += text.len();
            } else if g.raw.start < s.cursor {
                let k = s.cursor_chars_in(g, &text);
                cursor += text.chars().take(k).map(char::len_utf8).sum::<usize>();
            }
            segments.push(PreeditSeg { text, style: st });
        }
        if s.at_end()
            && let Some(gh) = &s.ghost
        {
            segments.push(PreeditSeg {
                text: gh.clone(),
                style: style::GHOST,
            });
        }
        let open = s
            .cand
            .as_ref()
            .and_then(|c| Some((c, s.segments.get(c.seg)?)));
        let cands = match open {
            Some((c, g)) => {
                let base = c.selected / self.cfg.page_size * self.cfg.page_size;
                Action::Candidates {
                    items: g
                        .alternatives
                        .iter()
                        .skip(base)
                        .take(self.cfg.page_size)
                        .cloned()
                        .collect(),
                    selected: (c.selected - base) as u32,
                }
            }
            None => Action::Candidates {
                items: vec![],
                selected: 0,
            },
        };
        vec![
            Action::Preedit {
                segments,
                cursor: cursor as u32,
            },
            cands,
        ]
    }

    fn commit(&mut self, ctx: CtxId, extra: Option<String>) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let mut text = s.text();
        if let Some(e) = extra {
            text.push_str(&e);
        }
        let raw = s.raw_str();
        s.context.push_committed(&text);
        let (program, record) = s.meta();
        Self::clear(s);
        let mut acts = vec![];
        if !text.is_empty() {
            self.effects.push(Effect::Committed {
                ctx,
                program,
                raw,
                text: text.clone(),
                record,
            });
            acts.push(Action::Commit(text));
        }
        acts.extend(self.render(ctx));
        acts
    }

    fn commit_prefix(&mut self, ctx: CtxId) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        Self::recompute(s, &*self.keymap, &*self.lex, &self.en, &self.cfg.costs);
        let Some((last, prefix)) = s.segments.split_last() else {
            return vec![];
        };
        if prefix.is_empty() {
            return vec![];
        }
        let cut = last.raw.start;
        let text: String = prefix.iter().map(|g| s.seg_text(g)).collect();
        let raw: String = s.raw[..cut].iter().map(|k| k.ch).collect();
        s.raw.drain(..cut);
        s.cursor = s.cursor.saturating_sub(cut);
        s.overrides = s
            .overrides
            .drain()
            .filter(|((b, _), _)| *b >= cut)
            .map(|((b, e), o)| ((b - cut, e - cut), o))
            .collect();
        s.last_auto = None;
        s.cand = None;
        s.decoder.invalidate();
        s.context.push_committed(&text);
        let (program, record) = s.meta();
        self.effects.push(Effect::Committed {
            ctx,
            program,
            raw,
            text: text.clone(),
            record,
        });
        vec![Action::Commit(text)]
    }

    fn clear(s: &mut CtxState) {
        s.raw.clear();
        s.cursor = 0;
        s.stops.clear();
        s.overrides.clear();
        s.segments.clear();
        s.cand = None;
        s.ghost = None;
        s.last_auto = None;
        s.job_alts.clear();
        s.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Dachen;
    use crate::lexicon::MemLexicon;

    const CTX: CtxId = 1;
    const LEX: &str = "你\tㄋㄧˇ\t10\n妳\tㄋㄧˇ\t5\n好\tㄏㄠˇ\t10\n你好\tㄋㄧˇ ㄏㄠˇ\t50\n";
    const LEX_SPLIT: &str = "你\tㄋㄧˇ\t10\n妳\tㄋㄧˇ\t5\n好\tㄏㄠˇ\t10\n郝\tㄏㄠˇ\t1\n";

    fn lex(src: &str) -> Arc<dyn Lexicon> {
        Arc::new(MemLexicon::from_tsv(src).unwrap())
    }

    fn engine_with(src: &str, cfg: EngineConfig) -> Engine {
        let mut e = Engine::new(
            Box::new(Dachen),
            lex(src),
            Arc::new(EnglishLexicon::default()),
            cfg,
        );
        focus(&mut e, 0);
        e
    }

    fn engine() -> Engine {
        engine_with(LEX, EngineConfig::default())
    }

    fn focus(e: &mut Engine, caps: u32) {
        e.handle(ShellMsg::FocusIn {
            ctx: CTX,
            program: "test".into(),
            caps,
        });
    }

    fn press(e: &mut Engine, key: KeyEvent) -> Response {
        e.handle(ShellMsg::Key { ctx: CTX, key })
    }

    fn named(e: &mut Engine, k: NamedKey) -> Response {
        press(e, KeyEvent::named(k))
    }

    fn type_str(e: &mut Engine, s: &str) {
        for c in s.chars() {
            press(e, KeyEvent::char(c));
        }
    }

    fn preedit_cursor(r: &Response) -> u32 {
        r.actions
            .iter()
            .find_map(|a| match a {
                Action::Preedit { cursor, .. } => Some(*cursor),
                _ => None,
            })
            .expect("沒有 Preedit")
    }

    fn last_job(e: &mut Engine) -> LlmJob {
        e.take_effects()
            .into_iter()
            .rev()
            .find_map(|f| match f {
                Effect::Llm(j) => Some(j),
                _ => None,
            })
            .expect("沒有 LLM 工作")
    }

    fn auto_correct_ni(e: &mut Engine) {
        type_str(e, "su3");
        let job = last_job(e);
        let best = job.candidates.iter().position(|c| c == "妳");
        assert!(best.is_some(), "候選應包含 妳：{:?}", job.candidates);
        let res = LlmResult {
            best,
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
        assert_eq!(e.composition(CTX), "妳");
    }

    #[test]
    fn tone_key_converts_syllable_and_pending_shows_raw_keys() {
        let mut e = engine();
        type_str(&mut e, "su3cl");
        assert_eq!(e.composition(CTX), "你cl");
        type_str(&mut e, "3");
        assert_eq!(e.composition(CTX), "你好");
    }

    #[test]
    fn enter_commits_and_records_effect() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        e.take_effects();
        let r = named(&mut e, NamedKey::Enter);
        assert!(r.handled);
        assert!(r.actions.contains(&Action::Commit("你好".into())));
        assert_eq!(e.composition(CTX), "");
        assert!(e.take_effects().iter().any(|f| matches!(
            f,
            Effect::Committed { text, record: true, .. } if text == "你好"
        )));
    }

    #[test]
    fn keys_pass_through_when_composition_is_empty() {
        let mut e = engine();
        assert!(!named(&mut e, NamedKey::Enter).handled);
        assert!(!press(&mut e, KeyEvent::char(' ')).handled);
        assert!(!named(&mut e, NamedKey::Left).handled);
    }

    #[test]
    fn password_field_disables_engine() {
        let mut e = engine();
        focus(&mut e, caps::PASSWORD);
        assert!(!press(&mut e, KeyEvent::char('s')).handled);
        assert_eq!(e.composition(CTX), "");
    }

    #[test]
    fn chosen_candidate_survives_resegmentation() {
        let mut e = engine();
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(e.composition(CTX), "妳");
        type_str(&mut e, "cl3");
        assert_eq!(e.composition(CTX), "妳好");
    }

    #[test]
    fn backspace_right_after_auto_correction_reverts_it() {
        let mut e = engine();
        auto_correct_ni(&mut e);
        e.take_effects();
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "你");
        assert!(e.take_effects().iter().any(|f| matches!(
            f,
            Effect::AutoCorrectionReverted { from, to, .. } if from == "妳" && to == "你"
        )));
    }

    #[test]
    fn backspace_after_more_typing_deletes_instead_of_reverting() {
        let mut e = engine();
        auto_correct_ni(&mut e);
        type_str(&mut e, "c");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "妳");
    }

    #[test]
    fn stale_llm_result_is_dropped() {
        let mut e = engine();
        type_str(&mut e, "su3");
        let old = last_job(&mut e);
        type_str(&mut e, "c");
        let res = LlmResult {
            best: Some(1),
            ghost: Some("！".into()),
            ..LlmResult::empty(&old)
        };
        assert!(e.apply_llm(res).is_none());
    }

    #[test]
    fn empty_ghost_is_ignored() {
        let mut e = engine();
        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        let res = LlmResult {
            ghost: Some(String::new()),
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_none());
    }

    #[test]
    fn surrounding_cursor_inside_a_char_does_not_panic() {
        let mut e = engine();
        for cursor in [1, 99] {
            e.handle(ShellMsg::Surrounding {
                ctx: CTX,
                text: "你".into(),
                cursor,
            });
        }
    }

    #[test]
    fn composition_length_is_bounded() {
        let mut e = engine_with(
            LEX,
            EngineConfig {
                max_raw_keys: 3,
                ..EngineConfig::default()
            },
        );
        for c in "ABCDEFGH".chars() {
            press(&mut e, KeyEvent::char(c));
            assert!(e.composition(CTX).chars().count() <= 3);
        }
    }

    #[test]
    fn set_lexicon_invalidates_decoder_cache() {
        let mut e = engine();
        type_str(&mut e, "su3");
        assert_eq!(e.composition(CTX), "你");
        e.set_lexicon(lex("妳\tㄋㄧˇ\t1\n好\tㄏㄠˇ\t1\n八八\tㄅㄚ ㄅㄚ\t1\n"));
        type_str(&mut e, "cl3");
        assert_eq!(e.composition(CTX), "妳好");
    }

    #[test]
    fn left_moves_by_syllable_and_preedit_cursor_follows() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        assert_eq!(
            preedit_cursor(&named(&mut e, NamedKey::Left)),
            "你".len() as u32
        );
        assert_eq!(preedit_cursor(&named(&mut e, NamedKey::Left)), 0);
        assert_eq!(preedit_cursor(&named(&mut e, NamedKey::Left)), 0);
        assert_eq!(
            preedit_cursor(&named(&mut e, NamedKey::End)),
            "你好".len() as u32
        );
    }

    #[test]
    fn typing_after_home_inserts_at_front() {
        let mut e = engine();
        type_str(&mut e, "cl3");
        named(&mut e, NamedKey::Home);
        type_str(&mut e, "su3");
        assert_eq!(e.composition(CTX), "你好");
    }

    #[test]
    fn preedit_cursor_counts_raw_keys_of_pending_syllable() {
        let mut e = engine();
        type_str(&mut e, "cl3");
        named(&mut e, NamedKey::Home);
        press(&mut e, KeyEvent::char('s'));
        let r = press(&mut e, KeyEvent::char('u'));
        assert_eq!(e.composition(CTX), "su好");
        assert_eq!(preedit_cursor(&r), 2);
    }

    #[test]
    fn delete_removes_key_after_cursor() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        named(&mut e, NamedKey::Home);
        for _ in 0..3 {
            named(&mut e, NamedKey::Delete);
        }
        assert_eq!(e.composition(CTX), "好");
        named(&mut e, NamedKey::End);
        assert!(named(&mut e, NamedKey::Delete).handled);
        assert_eq!(e.composition(CTX), "好");
    }

    #[test]
    fn backspace_at_start_does_nothing() {
        let mut e = engine();
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Home);
        assert!(named(&mut e, NamedKey::Backspace).handled);
        assert_eq!(e.composition(CTX), "你");
    }

    #[test]
    fn edit_before_chosen_word_keeps_it_locked() {
        let mut e = engine();
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        named(&mut e, NamedKey::Home);
        type_str(&mut e, "cl3");
        assert_eq!(e.composition(CTX), "好妳");
    }

    #[test]
    fn ghost_only_requested_and_shown_at_end() {
        let mut e = engine();
        type_str(&mut e, "cl3");
        named(&mut e, NamedKey::Home);
        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        assert!(!job.want_prediction);
        let res = LlmResult {
            ghost: Some("！".into()),
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_none());

        named(&mut e, NamedKey::End);
        named(&mut e, NamedKey::Backspace);
        type_str(&mut e, "3");
        assert!(last_job(&mut e).want_prediction);
    }

    #[test]
    fn llm_candidates_rank_single_word_edits_by_cost() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3cl3");
        assert_eq!(last_job(&mut e).candidates, ["你好", "妳好", "你郝"]);
    }

    #[test]
    fn llm_candidates_respect_limit() {
        let mut e = engine_with(
            LEX_SPLIT,
            EngineConfig {
                max_llm_candidates: 2,
                ..EngineConfig::default()
            },
        );
        type_str(&mut e, "su3cl3");
        assert_eq!(last_job(&mut e).candidates, ["你好", "妳好"]);
    }
}
