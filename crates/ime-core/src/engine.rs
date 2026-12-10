use crate::context::ContextBuffer;
use crate::decoder::{Candidate, DecodeConfig, Decoder, Lock, SegKind, Segment};
use crate::english;
use crate::keymap::Keymap;
use crate::lexicon::{EnglishLexicon, Lexicon, bigram_after, bigram_before, context_tail};
use crate::llm::{CompletionHint, LlmJob, LlmResult};
use crate::phrases::PhraseBook;
use crate::privacy;
use crate::punct;
use crate::segment::{Costs, Span, SpanKind, segment};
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
    pub max_contexts: usize,
    pub decode: DecodeConfig,
    pub word_completion: Option<f32>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            max_raw_keys: 80,
            context_chars: 400,
            costs: Costs::default(),
            enable_llm: true,
            max_llm_candidates: 7,
            page_size: 9,
            max_contexts: 256,
            word_completion: Some(WORD_COMPLETION_CONF),
            decode: DecodeConfig {
                segment_penalty: 1.0,
                ..DecodeConfig::default()
            },
        }
    }
}

#[derive(Debug, Clone)]
pub enum Effect {
    Committed {
        ctx: CtxId,
        program: String,
        text: String,
        words: Vec<String>,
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
    WordLearned {
        ctx: CtxId,
        program: String,
        zhuyin: String,
        text: String,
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
    items: Vec<Candidate>,
    selected: usize,
}

type WordEdit = (Range<usize>, String);

const EN_CANDIDATES: usize = 26;
const LEARN_MIN_CHARS: usize = 2;
const LEARN_MAX_CHARS: usize = 6;
const EN_LLM_VARIANTS: usize = 6;
const NBEST_PER_CANDIDATE: usize = 8;
const REPEAT_COST: f32 = 4.0;
const TIE_COST: f32 = 0.5;
/// How much costlier keeping an absorbed model edit may be than the free reading before it is
/// dropped, and how many decoder paths are searched for a reading that keeps it.
const ABSORB_MARGIN: f32 = 4.0;
const ABSORB_NBEST: usize = 16;
const EN_VARIANTS_PER_WORD: usize = 3;
const REVERTS_TO_BLOCK: u32 = 2;
const WORD_COMPLETION_CONF: f32 = 0.15;
const WORD_KEYS_PER_SYLLABLE: f32 = 3.0;
const WORD_ATTENTION: f32 = 0.5;
const WORD_TAIL_SEGMENTS: usize = 3;

fn rejected(reverted: &HashMap<(String, String), u32>, original: &str, corrected: &str) -> bool {
    reverted
        .get(&(original.to_string(), corrected.to_string()))
        .is_some_and(|&n| n >= REVERTS_TO_BLOCK)
}

#[derive(Debug, Clone)]
struct AutoEdit {
    added: Vec<Range<usize>>,
    original: Vec<(Range<usize>, String)>,
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

#[derive(Default)]
struct CtxState {
    program: String,
    caps: u32,
    raw: Vec<RawKey>,
    cursor: usize,
    stops: Vec<usize>,
    spans: Vec<Span>,
    overrides: HashMap<(usize, usize), Override>,
    segments: Vec<Segment>,
    generation: u64,
    ghost: Option<String>,
    ghost_breaks: Vec<usize>,
    cand: Option<CandMode>,
    context: ContextBuffer,
    last_auto: Option<AutoEdit>,
    job_alts: Vec<Option<Vec<WordEdit>>>,
    decoder: Decoder,
    last_used: u64,
}

impl CtxState {
    fn disabled(&self) -> bool {
        self.caps & caps::PASSWORD != 0
    }

    fn ctrl_punct(&self, key: &KeyEvent) -> Option<char> {
        let ch = key.ch?;
        if key.mods & mods::CTRL == 0 || key.mods & (mods::ALT | mods::SUPER) != 0 {
            return None;
        }
        if ch == '[' && self.caps & caps::TERMINAL != 0 {
            return None;
        }
        punct::fullwidth(ch)
    }

    fn record(&self) -> bool {
        self.caps & (caps::PASSWORD | caps::SENSITIVE | caps::TERMINAL) == 0
    }

    fn words(&self, segments: &[Segment]) -> Vec<String> {
        segments
            .iter()
            .filter(|g| g.kind == SegKind::Zh && !g.pending)
            .map(|g| self.seg_text(g))
            .filter(|t| !t.is_empty() && !t.chars().any(|c| c.is_ascii()) && !is_zhuyin_text(t))
            .collect()
    }

    fn learned_words(&self, lex: &dyn Lexicon) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut flush = |run: &mut Vec<&Segment>| {
            let text: String = run.iter().map(|g| g.text.as_str()).collect();
            let syls: Vec<_> = run
                .iter()
                .flat_map(|g| g.syllables.iter().copied())
                .collect();
            let n = text.chars().count();
            run.clear();
            if !(LEARN_MIN_CHARS..=LEARN_MAX_CHARS).contains(&n)
                || n != syls.len()
                || lex.lookup(&syls).iter().any(|e| e.text == text)
            {
                return;
            }
            let zhuyin: Vec<String> = syls.iter().map(ToString::to_string).collect();
            out.push((zhuyin.join(" "), text));
        };
        let mut run = Vec::new();
        for g in &self.segments {
            if g.kind == SegKind::Zh && !g.pending && g.locked && !is_zhuyin_text(&g.text) {
                run.push(g);
            } else {
                flush(&mut run);
            }
        }
        flush(&mut run);
        out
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

    fn insert_key(&mut self, key: RawKey) {
        let at = self.cursor;
        self.reshape_overrides(at, at, 1);
        self.raw.insert(at, key);
        self.cursor += 1;
    }

    fn remove_keys(&mut self, r: Range<usize>) {
        let n = r.len();
        self.reshape_overrides(r.start, r.end, -(n as isize));
        self.raw.drain(r.clone());
        if self.cursor >= r.end {
            self.cursor -= n;
        } else if self.cursor > r.start {
            self.cursor = r.start;
        }
    }

    fn shows_char(&self, sp: &Span) -> bool {
        let SpanKind::Zhuyin(y) = &sp.kind else {
            return false;
        };
        let Some(g) = self
            .segments
            .iter()
            .find(|g| g.raw.start <= sp.start && sp.end <= g.raw.end)
        else {
            return false;
        };
        if g.locked {
            return true;
        }
        if g.kind != SegKind::Zh || (g.syllables.len() == 1 && g.text == y.to_string()) {
            return false;
        }
        !(g.pending && sp.end == g.raw.end)
    }

    fn deletion(&self, at: usize, before: bool) -> Range<usize> {
        self.zh_spans()
            .find(|sp| if before { sp.end == at } else { sp.start == at })
            .filter(|sp| self.shows_char(sp))
            .map_or(if before { at - 1..at } else { at..at + 1 }, |sp| {
                sp.start..sp.end
            })
    }

    fn reshape_overrides(&mut self, lo: usize, hi: usize, delta: isize) {
        let shift = |(b, e): (usize, usize)| {
            (
                b.checked_add_signed(delta).unwrap(),
                e.checked_add_signed(delta).unwrap(),
            )
        };
        for ((b, e), o) in std::mem::take(&mut self.overrides) {
            if e <= lo {
                self.overrides.insert((b, e), o);
            } else if b >= hi {
                self.overrides.insert(shift((b, e)), o);
            } else {
                for (r, part) in self.split_override(b, e, &o, lo, hi) {
                    let r = if r.0 >= hi { shift(r) } else { r };
                    self.overrides.insert(r, part);
                }
            }
        }
    }

    fn split_override(
        &self,
        b: usize,
        e: usize,
        o: &Override,
        lo: usize,
        hi: usize,
    ) -> Vec<((usize, usize), Override)> {
        let parts: Vec<&Span> = self
            .spans
            .iter()
            .filter(|sp| sp.start >= b && sp.end <= e)
            .collect();
        let chars: Vec<char> = o.text.chars().collect();
        let tiles = parts.first().is_some_and(|p| p.start == b)
            && parts.last().is_some_and(|p| p.end == e)
            && parts
                .iter()
                .all(|sp| matches!(sp.kind, SpanKind::Zhuyin(_)));
        if !tiles || chars.len() != parts.len() {
            return Vec::new();
        }
        let left = parts.iter().take_while(|sp| sp.end <= lo).count();
        let right = parts
            .iter()
            .position(|sp| sp.start >= hi)
            .unwrap_or(parts.len());
        let piece = |text: &[char]| Override {
            text: text.iter().collect(),
            ..o.clone()
        };
        let mut out = Vec::new();
        if left > 0 {
            out.push(((b, parts[left - 1].end), piece(&chars[..left])));
        }
        if right < parts.len() {
            out.push(((parts[right].start, e), piece(&chars[right..])));
        }
        out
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

    fn locks(&self, include_auto: bool) -> Vec<Lock> {
        self.overrides
            .iter()
            .filter(|(_, o)| include_auto || o.locked)
            .map(|(&(b, e), o)| Lock {
                raw: b..e,
                text: o.text.clone(),
            })
            .collect()
    }

    fn clear_overlapping(&mut self, r: &Range<usize>, keep_locked: bool) {
        self.overrides
            .retain(|&(b, e), o| !overlaps(&(b..e), r) || (keep_locked && o.locked));
    }

    fn zh_spans(&self) -> impl Iterator<Item = &Span> {
        self.spans
            .iter()
            .filter(|sp| matches!(sp.kind, SpanKind::Zhuyin(_)))
    }

    fn en_word(&self, at: impl Fn(&Segment) -> bool) -> Option<&Segment> {
        self.segments.iter().find(|g| {
            g.kind == SegKind::En && g.text.chars().any(|c| c.is_ascii_alphabetic()) && at(g)
        })
    }

    fn pending_letter_run(&self) -> Option<Range<usize>> {
        let g = self.segments.iter().find(|g| g.raw.end == self.cursor)?;
        if g.kind != SegKind::Zh || !g.pending || g.locked {
            return None;
        }
        let letter = |k: &RawKey| k.ch.is_ascii_alphabetic() && k.hint != LangHint::Zh;
        let start = self.raw[..self.cursor]
            .iter()
            .rposition(|k| !letter(k))
            .map_or(0, |p| p + 1);
        (start < self.cursor).then_some(start..self.cursor)
    }

    fn zhuyin_of(&self, r: &Range<usize>) -> String {
        self.spans
            .iter()
            .filter(|sp| sp.start >= r.start && sp.end <= r.end)
            .filter_map(|sp| match &sp.kind {
                SpanKind::Zhuyin(y) => Some(y.to_string()),
                SpanKind::English(_) => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn bind_into_word(&self, c: &Candidate) -> (Range<usize>, String) {
        let fallback = (c.raw.clone(), c.text.clone());
        let Some(g) = self.segments.iter().find(|g| {
            g.kind == SegKind::Zh
                && !g.pending
                && g.raw.start <= c.raw.start
                && c.raw.end <= g.raw.end
                && g.raw != c.raw
        }) else {
            return fallback;
        };
        let chars: Vec<char> = g.text.chars().collect();
        if chars.len() != g.syllables.len() || c.text.chars().count() != c.syllables {
            return fallback;
        }
        let off = self
            .zh_spans()
            .filter(|sp| sp.start >= g.raw.start && sp.end <= c.raw.start)
            .count();
        let mut text: String = chars[..off].iter().collect();
        text.push_str(&c.text);
        text.extend(&chars[off + c.syllables..]);
        (g.raw.clone(), text)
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
    tick: u64,
    reverted: HashMap<(String, String), u32>,
    phrases: Arc<PhraseBook>,
}

struct Variant {
    text: String,
    cost: f32,
    alts: Vec<(Range<usize>, String)>,
    bounds: Vec<usize>,
}

struct Sentence<'a> {
    text: &'a str,
    bounds: &'a [usize],
    cost: f32,
}

fn edit_span(base: &[char], base_bounds: &[usize], cand: &Sentence) -> Option<Range<usize>> {
    let chars: Vec<char> = cand.text.chars().collect();
    if chars.len() != base.len() {
        return None;
    }
    let mut diff = (0..chars.len()).filter(|&i| chars[i] != base[i]);
    let first = diff.next()?;
    let last = diff.next_back().unwrap_or(first);
    let cuts = || base_bounds.iter().chain(cand.bounds).copied();
    if cuts().any(|b| first < b && b <= last) {
        return None;
    }
    let start = cuts().filter(|&b| b <= first).max().unwrap_or(0);
    let end = cuts().filter(|&b| b > first).min().unwrap_or(chars.len());
    Some(start..end)
}

fn diverse(base: &Sentence, pool: &[Sentence], slots: usize) -> Vec<usize> {
    let chars: Vec<char> = base.text.chars().collect();
    let mut seen: Vec<(Range<usize>, usize)> = Vec::new();
    let mut ranked: Vec<(f32, usize)> = Vec::new();
    let mut rest = Vec::new();
    for (i, cand) in pool.iter().enumerate() {
        match edit_span(&chars, base.bounds, cand) {
            Some(span) => {
                let rank = match seen.iter_mut().find(|(r, _)| *r == span) {
                    Some((_, n)) => {
                        *n += 1;
                        *n
                    }
                    None => {
                        seen.push((span, 0));
                        0
                    }
                };
                let rank = if cand.cost - base.cost <= TIE_COST {
                    0
                } else {
                    rank
                };
                ranked.push((cand.cost + rank as f32 * REPEAT_COST, i));
            }
            None => rest.push(i),
        }
    }
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let singles: Vec<usize> = ranked.into_iter().map(|(_, i)| i).collect();
    let lead = if slots > 2 { slots - 1 } else { slots }.min(singles.len());
    let mut order = singles[..lead].to_vec();
    order.extend(rest.first());
    order.extend(&singles[lead..]);
    order.extend(rest.iter().skip(1));
    order.truncate(slots);
    order
}

fn char_bounds<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<usize> {
    parts
        .scan(0, |end, p| {
            *end += p.chars().count();
            Some(*end)
        })
        .collect()
}

fn is_zhuyin_text(text: &str) -> bool {
    text.chars()
        .any(|c| ('\u{3105}'..='\u{312F}').contains(&c) || "ˊˇˋ˙".contains(c))
}

fn with_zhuyin(mut cands: Vec<Candidate>, sp: Option<&Span>) -> Vec<Candidate> {
    if let Some(Span {
        start,
        end,
        kind: SpanKind::Zhuyin(y),
    }) = sp
    {
        let text = y.to_string();
        if !cands.iter().any(|c| c.text == text) {
            cands.push(Candidate {
                text,
                raw: *start..*end,
                syllables: 1,
                cost: f32::INFINITY,
            });
        }
    }
    cands
}

fn single_chars(cands: Vec<Candidate>) -> Vec<Candidate> {
    cands.into_iter().filter(|c| c.syllables == 1).collect()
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
            tick: 0,
            reverted: HashMap::new(),
            phrases: Arc::default(),
        }
    }

    pub fn set_phrases(&mut self, phrases: PhraseBook) {
        self.phrases = Arc::new(phrases);
    }

    pub fn set_reverted_corrections(&mut self, reverted: HashMap<(String, String), u32>) {
        self.reverted = reverted;
    }

    pub fn set_lexicon(&mut self, lex: Arc<dyn Lexicon>) {
        self.lex = lex;
        for s in self.ctxs.values_mut() {
            s.decoder.invalidate();
        }
    }

    pub fn set_typo_fix(&mut self, on: bool) {
        self.cfg.costs.typo_fix = on;
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    pub fn composition(&self, ctx: CtxId) -> String {
        self.ctxs.get(&ctx).map(|s| s.text()).unwrap_or_default()
    }

    pub fn ghost(&self, ctx: CtxId) -> Option<String> {
        self.ctxs.get(&ctx).and_then(|s| s.ghost.clone())
    }

    fn state_mut(&mut self, ctx: CtxId) -> &mut CtxState {
        if !self.ctxs.contains_key(&ctx) && self.ctxs.len() >= self.cfg.max_contexts.max(1) {
            let oldest = self
                .ctxs
                .iter()
                .min_by_key(|(_, s)| s.last_used)
                .map(|(&c, _)| c);
            if let Some(c) = oldest {
                self.ctxs.remove(&c);
            }
        }
        let cc = self.cfg.context_chars;
        let dc = &self.cfg.decode;
        let tick = self.tick;
        self.ctxs.entry(ctx).or_insert_with(|| CtxState {
            context: ContextBuffer::new(cc),
            decoder: Decoder::new(dc.clone()),
            last_used: tick,
            ..Default::default()
        })
    }

    pub fn handle(&mut self, msg: ShellMsg) -> Response {
        self.tick += 1;
        if let Some(s) = self.ctxs.get_mut(&msg.ctx()) {
            s.last_used = self.tick;
        }
        match msg {
            ShellMsg::FocusIn { ctx, program, caps } => {
                let s = self.state_mut(ctx);
                s.caps = caps | privacy::caps_for(&program);
                s.program = program;
                self.prime(ctx);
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
                self.prime(ctx);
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

    fn prime(&mut self, ctx: CtxId) {
        if !self.cfg.enable_llm {
            return;
        }
        if let Some(s) = self.ctxs.get(&ctx)
            && s.record()
            && s.raw.is_empty()
            && !s.context.text().is_empty()
        {
            self.effects.push(Effect::Llm(LlmJob::priming(
                ctx,
                s.generation,
                s.context.text().to_string(),
            )));
        }
    }

    fn key(&mut self, ctx: CtxId, key: KeyEvent) -> Response {
        let s = self.state_mut(ctx);
        if s.disabled() {
            return pass();
        }
        let empty = s.raw.is_empty();

        if empty && s.ghost.is_some() {
            if key.named == NamedKey::Right {
                return eat(self.accept_ghost(ctx, key.mods & mods::SHIFT != 0));
            }
            s.ghost = None;
            let mut actions = self.render(ctx);
            let r = self.key(ctx, key);
            actions.extend(r.actions);
            return Response { actions, ..r };
        }

        if let Some(p) = s.ctrl_punct(&key) {
            s.cand = None;
            if empty {
                return eat(self.commit(ctx, Some(p.to_string())));
            }
            s.insert_key(RawKey {
                ch: p,
                hint: LangHint::Auto,
            });
            s.last_auto = None;
            return eat(self.changed(ctx));
        }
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
                if let Some(edit) = s.last_auto.take() {
                    let from: String = edit
                        .added
                        .iter()
                        .filter_map(|r| s.overrides.remove(&(r.start, r.end)))
                        .map(|o| o.text)
                        .collect();
                    let to: String = edit.original.iter().map(|(_, t)| t.as_str()).collect();
                    for (r, text) in edit.original {
                        s.overrides.insert(
                            (r.start, r.end),
                            Override {
                                text,
                                locked: true,
                                auto: false,
                            },
                        );
                    }
                    let (program, record) = s.meta();
                    *self.reverted.entry((to.clone(), from.clone())).or_default() += 1;
                    self.effects.push(Effect::AutoCorrectionReverted {
                        ctx,
                        program,
                        from,
                        to,
                        record,
                    });
                } else if s.cursor > 0 {
                    let r = s.deletion(s.cursor, true);
                    s.remove_keys(r);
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
                let r = s.deletion(s.cursor, false);
                s.remove_keys(r);
                return eat(self.changed(ctx));
            }
            NamedKey::Tab => return eat(self.toggle_lang(ctx)),
            NamedKey::Down => return eat(self.open_cands(ctx)),
            NamedKey::Right if s.at_end() && s.ghost.is_some() => {
                return eat(self.accept_ghost(ctx, key.mods & mods::SHIFT != 0));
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

    fn english_cands(raw: Range<usize>, items: Vec<String>) -> impl Iterator<Item = Candidate> {
        items.into_iter().map(move |text| Candidate {
            text,
            raw: raw.clone(),
            syllables: 0,
            cost: 0.0,
        })
    }

    fn english_word_cands(g: &Segment, en: &EnglishLexicon) -> Vec<Candidate> {
        let items = std::iter::once(g.text.clone())
            .chain(english::alternatives(&g.text, en, EN_CANDIDATES))
            .collect();
        Self::english_cands(g.raw.clone(), items).collect()
    }

    fn rank_by_context(
        s: &CtxState,
        lex: &dyn Lexicon,
        mut cands: Vec<Candidate>,
    ) -> Vec<Candidate> {
        let texts: Vec<(&Segment, String)> =
            s.segments.iter().map(|g| (g, s.seg_text(g))).collect();
        let mut start = 0;
        while start < cands.len() {
            let n = cands[start..]
                .iter()
                .take_while(|c| c.syllables == cands[start].syllables)
                .count();
            if cands[start].syllables > 0 && n > 1 {
                let mut keyed: Vec<(f32, Candidate)> = cands[start..start + n]
                    .iter()
                    .map(|c| {
                        let mut before = s.context.text().to_string();
                        before.extend(
                            texts
                                .iter()
                                .filter(|(g, _)| g.raw.end <= c.raw.start)
                                .map(|(_, t)| t.as_str()),
                        );
                        let after: String = texts
                            .iter()
                            .filter(|(g, _)| g.raw.start >= c.raw.end)
                            .map(|(_, t)| t.as_str())
                            .collect();
                        let bonus = bigram_after(lex, &before, &c.text)
                            + bigram_before(lex, &c.text, &after);
                        (c.cost - bonus, c.clone())
                    })
                    .collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (slot, (_, c)) in cands[start..start + n].iter_mut().zip(keyed) {
                    *slot = c;
                }
            }
            start += n;
        }
        cands
    }

    fn cands_after_cursor(s: &CtxState, lex: &dyn Lexicon, en: &EnglishLexicon) -> Vec<Candidate> {
        if let Some(sp) = s.zh_spans().find(|sp| sp.start == s.cursor) {
            let zh = Self::rank_by_context(
                s,
                lex,
                single_chars(s.decoder.candidates_at(&s.spans, lex, s.cursor)),
            );
            return with_zhuyin(zh, Some(sp));
        }
        s.en_word(|g| g.raw.start == s.cursor)
            .map(|g| Self::english_word_cands(g, en))
            .unwrap_or_default()
    }

    fn cands_before_cursor(s: &CtxState, lex: &dyn Lexicon, en: &EnglishLexicon) -> Vec<Candidate> {
        if let Some(g) = s.en_word(|g| g.raw.end == s.cursor) {
            return Self::english_word_cands(g, en);
        }
        let Some(sp) = s.zh_spans().find(|sp| sp.end == s.cursor) else {
            return Vec::new();
        };
        let zh = Self::rank_by_context(
            s,
            lex,
            single_chars(s.decoder.candidates_ending_at(&s.spans, lex, s.cursor)),
        );
        let zh = with_zhuyin(zh, Some(sp));
        let Some(run) = s.pending_letter_run() else {
            return zh;
        };
        let word: String = s.raw[run.clone()].iter().map(|k| k.ch).collect();
        Self::english_cands(run, english::alternatives(&word, en, EN_CANDIDATES))
            .chain(zh)
            .collect()
    }

    fn cands_at_cursor(s: &CtxState, lex: &dyn Lexicon, en: &EnglishLexicon) -> Vec<Candidate> {
        if !s.at_end() {
            let after = Self::cands_after_cursor(s, lex, en);
            if !after.is_empty() {
                return after;
            }
        }
        Self::cands_before_cursor(s, lex, en)
    }

    fn open_cands(&mut self, ctx: CtxId) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let items = Self::cands_at_cursor(s, &*self.lex, &self.en);
        if !items.is_empty() {
            s.cand = Some(CandMode { items, selected: 0 });
        }
        self.render(ctx)
    }

    fn cand_key(&mut self, ctx: CtxId, key: KeyEvent) -> Response {
        let page = self.cfg.page_size.max(1);
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let Some(cm) = s.cand.as_mut() else {
            return eat(vec![]);
        };
        let last = cm.items.len().saturating_sub(1);

        let pick = match (key.named, key.ch) {
            (NamedKey::Escape, _) => {
                s.cand = None;
                return eat(self.render(ctx));
            }
            (NamedKey::Down, _) => {
                cm.selected = (cm.selected + 1).min(last);
                return eat(self.render(ctx));
            }
            (NamedKey::Up, _) => {
                cm.selected = cm.selected.saturating_sub(1);
                return eat(self.render(ctx));
            }
            (NamedKey::PageDown, _) => {
                cm.selected = ((cm.selected / page + 1) * page).min(last);
                return eat(self.render(ctx));
            }
            (NamedKey::PageUp, _) => {
                cm.selected = (cm.selected / page).saturating_sub(1) * page;
                return eat(self.render(ctx));
            }
            (NamedKey::Left, _) => {
                cm.selected = (cm.selected / page).saturating_sub(1) * page;
                return eat(self.render(ctx));
            }
            (NamedKey::Right, _) => {
                let next = (cm.selected / page + 1) * page;
                if next <= last {
                    cm.selected = next;
                }
                return eat(self.render(ctx));
            }
            (NamedKey::Enter, _) | (NamedKey::None, Some(' ')) => {
                cm.items.get(cm.selected).cloned()
            }
            (NamedKey::None, Some(c @ '1'..='9')) => {
                let base = cm.selected / page * page;
                cm.items.get(base + (c as usize - '1' as usize)).cloned()
            }
            _ => None,
        };

        let Some(c) = pick else {
            return eat(vec![]);
        };
        let (range, text) = s.bind_into_word(&c);
        if c.syllables == 0 && !s.segments.iter().any(|g| g.raw == range) {
            for k in &mut s.raw[range.clone()] {
                k.hint = LangHint::En;
            }
        }
        s.clear_overlapping(&range, false);
        s.overrides.insert(
            (range.start, range.end),
            Override {
                text,
                locked: true,
                auto: false,
            },
        );
        s.cursor = c.raw.end;
        s.cand = None;
        s.last_auto = None;
        let zhuyin = s.zhuyin_of(&c.raw);
        if !zhuyin.is_empty() && !is_zhuyin_text(&c.text) {
            let (program, record) = s.meta();
            self.effects.push(Effect::CandidateChosen {
                ctx,
                program,
                zhuyin,
                chosen: c.text,
                record,
            });
        }
        eat(self.changed(ctx))
    }

    fn toggle_lang(&mut self, ctx: CtxId) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let Some(i) = s.seg_before_cursor(|g| !g.text.trim().is_empty()) else {
            return vec![];
        };
        let target = s.segments[i].clone();
        let is_punct = s.raw[target.raw.clone()]
            .iter()
            .all(|k| k.hint != LangHint::En && !k.ch.is_ascii());
        let to_english = target.kind == SegKind::Zh || is_punct;
        let mut range = target.raw.clone();
        let forced_en = |k: &RawKey| k.hint == LangHint::En;
        if !to_english && s.raw[range.clone()].iter().all(forced_en) {
            while range.start > 0 && forced_en(&s.raw[range.start - 1]) {
                range.start -= 1;
            }
            while range.end < s.raw.len() && forced_en(&s.raw[range.end]) {
                range.end += 1;
            }
        }
        let hint = if to_english {
            LangHint::En
        } else {
            LangHint::Zh
        };
        for k in &mut s.raw[range.clone()] {
            k.hint = hint;
        }
        s.clear_overlapping(&range, false);
        s.last_auto = None;
        let (program, record) = s.meta();
        self.effects.push(Effect::LangToggled {
            ctx,
            program,
            to_english,
            record,
        });
        self.changed(ctx)
    }

    fn word_completion(s: &CtxState, lex: &dyn Lexicon, min_conf: f32) -> Option<CompletionHint> {
        if !s.at_end() {
            return None;
        }
        (1..=WORD_TAIL_SEGMENTS.min(s.segments.len()))
            .filter_map(|k| {
                let tail = &s.segments[s.segments.len() - k..];
                if tail.iter().any(|g| g.kind != SegKind::Zh) {
                    return None;
                }
                let syls: Vec<_> = tail
                    .iter()
                    .flat_map(|g| g.syllables.iter().copied())
                    .collect();
                let shown: String = tail.iter().map(|g| s.seg_text(g)).collect();
                if syls.is_empty() || shown.chars().count() != syls.len() {
                    return None;
                }
                let before: String = s.context.text().to_string()
                    + &s.segments[..s.segments.len() - k]
                        .iter()
                        .map(|g| s.seg_text(g))
                        .collect::<String>();
                let best = lex
                    .completions(&syls, &before, 8)
                    .into_iter()
                    .find(|c| c.text.starts_with(&shown))?;
                let saved = best.extra as f32 * WORD_KEYS_PER_SYLLABLE - 1.0;
                (best.conf >= min_conf && best.conf * saved > WORD_ATTENTION).then(|| {
                    (
                        best.conf,
                        best.text.chars().skip(syls.len()).collect::<String>(),
                    )
                })
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(conf, rest)| CompletionHint { rest, conf })
    }

    fn changed(&mut self, ctx: CtxId) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        s.generation += 1;
        s.ghost = None;
        Self::recompute(s, &*self.keymap, &*self.lex, &self.en, &self.cfg.costs);
        if self.cfg.enable_llm && s.record() && !s.raw.is_empty() {
            let mut job = Self::make_job(ctx, s, &*self.lex, &self.en, self.cfg.max_llm_candidates);
            if job.want_prediction
                && let Some(ghost) = self
                    .phrases
                    .predict(&format!("{}{}", job.context, job.candidates[0]))
            {
                s.ghost = Some(ghost);
                s.ghost_breaks.clear();
                job.want_prediction = false;
            }
            if job.want_prediction
                && let Some(min) = self.cfg.word_completion
            {
                job.completion = Self::word_completion(s, &*self.lex, min);
            }
            self.effects.push(Effect::Llm(job));
        }
        self.render(ctx)
    }

    /// A language-model edit made while a word was still being typed must not pin it: once the user
    /// types more and the decoder (without those edits) reads the range as part of a longer word,
    /// the edit is re-decided. The cheapest reading that keeps the edited characters (possibly inside
    /// a longer word) wins if it costs at most `ABSORB_MARGIN` more than the free reading; the edit
    /// then moves onto that longer word (加 → 加劇 rather than 加具 or 家具). Otherwise the edit is
    /// dropped: after ㄔㄨㄥˊ the model may turn 蟲 into 從, and when ㄒㄧㄣ follows, keeping 從 would
    /// force the much costlier 從新 over 重新. Edits the user made (locked) are always kept.
    fn drop_absorbed_auto(s: &mut CtxState, spans: &[Span], lex: &dyn Lexicon) {
        if !s.overrides.values().any(|o| o.auto && !o.locked) {
            return;
        }
        let base = s.locks(false);
        let nbest = s.decoder.nbest_scored(spans, lex, &base, ABSORB_NBEST);
        let Some((free_cost, free)) = nbest.first() else {
            return;
        };
        let absorbed: Vec<(usize, usize)> = s
            .overrides
            .iter()
            .filter(|&(&(b, e), o)| {
                o.auto
                    && !o.locked
                    && free.iter().any(|g| {
                        // Wait while the absorbing word is still being typed (pending syllable).
                        !g.pending
                            && g.raw.start <= b
                            && e <= g.raw.end
                            && (g.raw.start, g.raw.end) != (b, e)
                    })
            })
            .map(|(&k, _)| k)
            .collect();
        let syllables = |from: usize, to: usize| {
            spans
                .iter()
                .filter(|sp| {
                    matches!(sp.kind, SpanKind::Zhuyin(_)) && from <= sp.start && sp.end <= to
                })
                .count()
        };
        for (b, e) in absorbed {
            let Some(o) = s.overrides.remove(&(b, e)) else {
                continue;
            };
            // Cheapest path whose word covering [b, e) shows the edited characters there.
            let keep = nbest.iter().find_map(|(cost, sent)| {
                let g = sent.iter().find(|g| g.raw.start <= b && e <= g.raw.end)?;
                let skip = syllables(g.raw.start, b);
                let take = syllables(b, e);
                let shown: String = g.text.chars().skip(skip).take(take).collect();
                (shown == o.text).then(|| (*cost, g.raw.clone(), g.text.clone()))
            });
            let keep = keep.or_else(|| {
                let mut locks = base.clone();
                locks.push(Lock {
                    raw: b..e,
                    text: o.text.clone(),
                });
                let (cost, _) = s
                    .decoder
                    .nbest_scored(spans, lex, &locks, 1)
                    .into_iter()
                    .next()?;
                Some((cost, b..e, o.text.clone()))
            });
            if let Some((cost, raw, text)) = keep
                && cost - free_cost <= ABSORB_MARGIN
            {
                s.overrides.insert(
                    (raw.start, raw.end),
                    Override {
                        text,
                        locked: false,
                        auto: true,
                    },
                );
            }
        }
    }

    fn recompute(
        s: &mut CtxState,
        km: &dyn Keymap,
        lex: &dyn Lexicon,
        en: &EnglishLexicon,
        costs: &Costs,
    ) {
        let spans = segment(&s.raw, km, lex, en, costs);
        s.decoder.set_lead(context_tail(s.context.text()));
        Self::drop_absorbed_auto(s, &spans, lex);
        let locks = s.locks(true);
        let mut segs = s.decoder.decode(&spans, lex, &locks);
        let mut before = s.context.text().to_string();
        for g in &mut segs {
            if let Some(o) = s.overrides.get(&(g.raw.start, g.raw.end)) {
                g.text = o.text.clone();
                g.locked = o.locked;
                g.auto_corrected = o.auto;
            } else if g.kind == SegKind::En
                && let Some(t) = english::auto_case(&g.text, &before)
            {
                g.text = t;
            }
            before.push_str(&s.seg_text(g));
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
        s.spans = spans;

        if s.cand.is_some() {
            let items = Self::cands_at_cursor(s, lex, en);
            match &mut s.cand {
                Some(c) if !items.is_empty() => {
                    c.selected = c.selected.min(items.len() - 1);
                    c.items = items;
                }
                _ => s.cand = None,
            }
        }
    }

    // A ghost is a Chinese continuation; after a stray Latin letter the model only
    // completes the letter, so it is not requested.
    fn is_han(c: char) -> bool {
        matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
    }

    fn make_job(
        ctx: CtxId,
        s: &mut CtxState,
        lex: &dyn Lexicon,
        en: &EnglishLexicon,
        max: usize,
    ) -> LlmJob {
        let mut candidates = vec![s.text()];
        let mut costs = vec![None];
        let mut job_alts = vec![None];
        if max > 1 {
            let pending: Vec<(&Range<usize>, &str)> = s
                .segments
                .iter()
                .filter(|g| g.pending)
                .map(|g| (&g.raw, g.text.as_str()))
                .collect();
            let mut pool: Vec<Variant> = Vec::new();
            for (cost, sent) in
                s.decoder
                    .nbest_scored(&s.spans, lex, &s.locks(false), max * NBEST_PER_CANDIDATE)
            {
                let keeps_pending = sent
                    .iter()
                    .filter(|g| g.pending)
                    .all(|g| pending.contains(&(&g.raw, g.text.as_str())));
                if !keeps_pending {
                    continue;
                }
                let parts: Vec<String> = sent.iter().map(|g| s.seg_text(g)).collect();
                let text = parts.concat();
                if text == candidates[0] {
                    costs[0] = costs[0].or(Some(cost));
                    continue;
                }
                if pool.iter().any(|v| v.text == text) {
                    continue;
                }
                let alts = sent
                    .iter()
                    .filter(|g| g.kind == SegKind::Zh && !g.pending && !g.locked)
                    .map(|g| (g.raw.clone(), g.text.clone()))
                    .collect();
                let bounds = char_bounds(parts.iter().map(String::as_str));
                pool.push(Variant {
                    text,
                    cost,
                    alts,
                    bounds,
                });
            }
            let parts: Vec<String> = s.segments.iter().map(|g| s.seg_text(g)).collect();
            let bounds = char_bounds(parts.iter().map(String::as_str));
            let base = Sentence {
                text: &candidates[0],
                bounds: &bounds,
                cost: costs[0].unwrap_or(0.0),
            };
            let sentences: Vec<Sentence> = pool
                .iter()
                .map(|v| Sentence {
                    text: &v.text,
                    bounds: &v.bounds,
                    cost: v.cost,
                })
                .collect();
            let order = diverse(&base, &sentences, max - 1);
            let mut pool: Vec<Option<_>> = pool.into_iter().map(Some).collect();
            for i in order {
                if let Some(v) = pool[i].take() {
                    candidates.push(v.text);
                    costs.push(Some(v.cost));
                    job_alts.push(Some(v.alts));
                }
            }
            let base: Vec<String> = s.segments.iter().map(|g| s.seg_text(g)).collect();
            let mut added = 0;
            for (i, g) in s.segments.iter().enumerate().rev() {
                let word = !g.text.is_empty()
                    && g.text.chars().all(|c| c.is_ascii_alphabetic() || c == '\'');
                if g.kind != SegKind::En
                    || !word
                    || g.locked
                    || g.auto_corrected
                    || g.raw.end >= s.raw.len()
                {
                    continue;
                }
                for alt in english::contextual(&g.text, en, EN_VARIANTS_PER_WORD) {
                    let mut parts = base.clone();
                    parts[i] = alt.clone();
                    let text = parts.concat();
                    if added >= EN_LLM_VARIANTS || candidates.contains(&text) {
                        continue;
                    }
                    candidates.push(text);
                    costs.push(None);
                    job_alts.push(Some(vec![(g.raw.clone(), alt)]));
                    added += 1;
                }
            }
        }
        s.job_alts = job_alts;

        LlmJob {
            ctx,
            generation: s.generation,
            context: s.context.text().to_string(),
            candidates,
            costs,
            want_prediction: s.at_end()
                && s.text().chars().last().is_some_and(Self::is_han)
                && !s.segments.last().is_some_and(|g| g.pending),
            completion: None,
        }
    }

    pub fn apply_llm(&mut self, res: LlmResult) -> Option<Vec<Action>> {
        let s = self.ctxs.get_mut(&res.ctx)?;
        if res.generation != s.generation || s.raw.is_empty() {
            return None;
        }
        let mut changed = false;
        if let Some(Some(chosen)) = res
            .best
            .filter(|&b| b > 0)
            .and_then(|b| s.job_alts.get(b).cloned())
        {
            let diffs: Vec<(Range<usize>, String)> = chosen
                .into_iter()
                .filter(|(r, t)| !s.segments.iter().any(|g| g.raw == *r && g.text == *t))
                .filter(|(r, _)| {
                    !s.overrides
                        .iter()
                        .any(|(&(b, e), o)| o.locked && overlaps(&(b..e), r))
                })
                .collect();
            let original: Vec<(Range<usize>, String)> = s
                .segments
                .iter()
                .filter(|g| diffs.iter().any(|(r, _)| overlaps(&g.raw, r)))
                .map(|g| (g.raw.clone(), g.text.clone()))
                .collect();
            let before: String = original.iter().map(|(_, t)| t.as_str()).collect();
            let after: String = diffs.iter().map(|(_, t)| t.as_str()).collect();
            if !diffs.is_empty() && !rejected(&self.reverted, &before, &after) {
                for (r, text) in &diffs {
                    s.clear_overlapping(r, true);
                    s.overrides.insert(
                        (r.start, r.end),
                        Override {
                            text: text.clone(),
                            locked: false,
                            auto: true,
                        },
                    );
                }
                s.last_auto = Some(AutoEdit {
                    added: diffs.into_iter().map(|(r, _)| r).collect(),
                    original,
                });
                changed = true;
            }
        }
        if s.at_end()
            && let Some(raw) = res.ghost
            && let ghost = raw.chars().filter(|c| !c.is_control()).collect::<String>()
            && !ghost.is_empty()
        {
            s.ghost_breaks = if ghost == raw {
                res.ghost_breaks
            } else {
                Vec::new()
            };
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
        let selected = s.cand.as_ref().and_then(|c| c.items.get(c.selected));
        let mut segments = Vec::new();
        let mut cursor = 0usize;
        for g in &s.segments {
            let mut st = style::UNDERLINE;
            if g.auto_corrected {
                st |= style::AUTO_CORRECTED;
            }
            if selected.is_some_and(|c| overlaps(&g.raw, &c.raw)) {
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
        let cands = match &s.cand {
            Some(c) => Action::Candidates {
                items: c.items.iter().map(|x| x.text.clone()).collect(),
                selected: c.selected as u32,
            },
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
        let words = s.words(&s.segments);
        let learned = s.learned_words(&*self.lex);
        s.context.push_committed(&text);
        let (program, record) = s.meta();
        Self::clear(s);
        let mut acts = vec![];
        for (zhuyin, word) in learned {
            self.effects.push(Effect::WordLearned {
                ctx,
                program: program.clone(),
                zhuyin,
                text: word,
                record,
            });
        }
        if !text.is_empty() {
            self.effects.push(Effect::Committed {
                ctx,
                program,
                text: text.clone(),
                words,
                record,
            });
            acts.push(Action::Commit(text));
        }
        acts.extend(self.render(ctx));
        acts
    }

    fn accept_ghost(&mut self, ctx: CtxId, one_word: bool) -> Vec<Action> {
        let s = self.ctxs.get_mut(&ctx).unwrap();
        let Some(ghost) = s.ghost.take() else {
            return vec![];
        };
        let cut = if one_word {
            s.ghost_breaks.first().copied()
        } else {
            None
        };
        let Some(cut) = cut.filter(|&c| c > 0 && c < ghost.chars().count()) else {
            return self.commit(ctx, Some(ghost));
        };
        let at = ghost
            .char_indices()
            .nth(cut)
            .map_or(ghost.len(), |(i, _)| i);
        let rest = ghost[at..].to_string();
        let breaks: Vec<usize> = s
            .ghost_breaks
            .iter()
            .filter(|&&b| b > cut)
            .map(|b| b - cut)
            .collect();
        let mut actions = self.commit(ctx, Some(ghost[..at].to_string()));
        actions.retain(|a| matches!(a, Action::Commit(_)));
        let s = self.ctxs.get_mut(&ctx).unwrap();
        s.ghost = Some(rest);
        s.ghost_breaks = breaks;
        actions.extend(self.render(ctx));
        actions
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
        let words = s.words(prefix);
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
            text: text.clone(),
            words,
            record,
        });
        vec![Action::Commit(text)]
    }

    fn clear(s: &mut CtxState) {
        s.raw.clear();
        s.cursor = 0;
        s.stops.clear();
        s.spans.clear();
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
        engine_with(
            LEX,
            EngineConfig {
                word_completion: None,
                ..EngineConfig::default()
            },
        )
    }

    const LEX_COMPLETE: &str =
        "謝\tㄒㄧㄝˋ\t100\n謝謝\tㄒㄧㄝˋ ㄒㄧㄝˋ\t300\n謝意\tㄒㄧㄝˋ ㄧˋ\t10\n";

    #[test]
    fn half_typed_word_is_offered_to_the_model_to_confirm_as_a_ghost() {
        let mut e = engine_with(LEX_COMPLETE, EngineConfig::default());
        type_str(&mut e, "vu,4");
        assert_eq!(e.ghost(CTX), None);
        let job = last_job(&mut e);
        assert!(job.want_prediction);
        let hint = job.completion.clone().expect("補全提示");
        assert_eq!(hint.rest, "謝");
        assert!(hint.conf > 0.5);

        let res = LlmResult {
            ghost: Some(hint.rest),
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
        let r = named(&mut e, NamedKey::Right);
        assert!(r.actions.contains(&Action::Commit("謝謝".into())));
    }

    #[test]
    fn unlikely_completions_and_a_disabled_setting_leave_no_hint() {
        let mut e = engine_with(LEX_COMPLETE, EngineConfig::default());
        type_str(&mut e, "vu,4vu,4");
        assert_eq!(e.ghost(CTX), None);
        let job = last_job(&mut e);
        assert!(job.want_prediction);
        assert_eq!(job.completion, None);

        let off = EngineConfig {
            word_completion: None,
            ..EngineConfig::default()
        };
        let mut e = engine_with(LEX_COMPLETE, off);
        type_str(&mut e, "vu,4");
        let job = last_job(&mut e);
        assert!(job.want_prediction);
        assert_eq!(job.completion, None);
    }

    #[test]
    fn completion_follows_a_correction_by_the_model() {
        let lex = "謝\tㄒㄧㄝˋ\t100\n瀉\tㄒㄧㄝˋ\t60\n謝謝\tㄒㄧㄝˋ ㄒㄧㄝˋ\t300\n瀉瀉\tㄒㄧㄝˋ ㄒㄧㄝˋ\t1\n";
        let mut e = engine_with(lex, EngineConfig::default());
        type_str(&mut e, "vu,4");
        let job = last_job(&mut e);
        let alt = job
            .candidates
            .iter()
            .position(|c| c == "瀉")
            .expect("瀉 在候選裡");
        let res = LlmResult {
            best: Some(alt),
            ..LlmResult::empty(&job)
        };
        e.apply_llm(res);
        assert_eq!(e.ghost(CTX), None);
    }

    const EN: &str =
        "the\t100\ntea\t5\nhelp\t50\nhello\t30\ngo\t90\nwent\t60\ni\t200\nlove\t40\nyou\t150\n";

    fn engine_en() -> Engine {
        let mut e = Engine::new(
            Box::new(Dachen),
            lex(LEX),
            Arc::new(EnglishLexicon::from_list(EN).unwrap()),
            EngineConfig::default(),
        );
        focus(&mut e, 0);
        e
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
    fn a_correction_reverted_twice_is_no_longer_applied() {
        let mut e = engine();
        for _ in 0..2 {
            auto_correct_ni(&mut e);
            named(&mut e, NamedKey::Backspace);
            named(&mut e, NamedKey::Escape);
        }
        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        let best = job.candidates.iter().position(|c| c == "妳");
        assert!(
            e.apply_llm(LlmResult {
                best,
                ..LlmResult::empty(&job)
            })
            .is_none()
        );
        assert_eq!(e.composition(CTX), "你");
    }

    #[test]
    fn reverted_corrections_from_history_block_the_same_correction() {
        let mut e = engine();
        e.set_reverted_corrections(HashMap::from([(("你".into(), "妳".into()), 1)]));
        auto_correct_ni(&mut e);
        named(&mut e, NamedKey::Backspace);
        named(&mut e, NamedKey::Escape);
        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        let best = job.candidates.iter().position(|c| c == "妳");
        assert!(
            e.apply_llm(LlmResult {
                best,
                ..LlmResult::empty(&job)
            })
            .is_none()
        );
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
    fn delete_removes_char_after_cursor() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        named(&mut e, NamedKey::Home);
        named(&mut e, NamedKey::Delete);
        assert_eq!(e.composition(CTX), "好");
        named(&mut e, NamedKey::End);
        assert!(named(&mut e, NamedKey::Delete).handled);
        assert_eq!(e.composition(CTX), "好");
    }

    #[test]
    fn backspace_removes_whole_converted_char() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "你");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "");
    }

    #[test]
    fn backspace_removes_single_key_of_pending_syllable() {
        let mut e = engine();
        type_str(&mut e, "su3cl");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "你c");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "你");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "");
    }

    #[test]
    fn backspace_removes_single_char_of_english_word() {
        let mut e = engine();
        type_str(&mut e, "Hello");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "Hell");
    }

    #[test]
    fn backspace_in_middle_removes_char_before_cursor() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        named(&mut e, NamedKey::Left);
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "好");
        assert_eq!(e.ctxs[&CTX].cursor, 0);
    }

    #[test]
    fn backspace_after_chosen_candidate_removes_it() {
        let mut e = engine();
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        type_str(&mut e, "cl3");
        assert_eq!(e.composition(CTX), "妳好");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "妳");
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "");
    }

    fn ctrl(e: &mut Engine, c: char) -> Response {
        let shift = if c.is_ascii_punctuation() && !",.;'[]/".contains(c) {
            mods::SHIFT
        } else {
            0
        };
        press(
            e,
            KeyEvent {
                ch: Some(c),
                named: NamedKey::None,
                mods: mods::CTRL | shift,
            },
        )
    }

    #[test]
    fn ctrl_punctuation_on_empty_composition_commits_fullwidth() {
        let mut e = engine();
        let r = ctrl(&mut e, ',');
        assert!(r.handled);
        assert!(r.actions.contains(&Action::Commit("，".into())));
        assert_eq!(e.composition(CTX), "");
        let r = ctrl(&mut e, '?');
        assert!(r.actions.contains(&Action::Commit("？".into())));
    }

    #[test]
    fn ctrl_punctuation_joins_composition_and_commits_with_it() {
        let mut e = engine();
        type_str(&mut e, "su3");
        ctrl(&mut e, '!');
        type_str(&mut e, "cl3");
        ctrl(&mut e, '.');
        assert_eq!(e.composition(CTX), "你！好。");
        let r = named(&mut e, NamedKey::Enter);
        assert!(r.actions.contains(&Action::Commit("你！好。".into())));
    }

    #[test]
    fn plain_symbol_keys_stay_halfwidth() {
        let mut e = engine();
        assert!(!press(&mut e, KeyEvent::char('?')).handled);
        type_str(&mut e, "su3cl3?");
        assert_eq!(e.composition(CTX), "你好?");
    }

    #[test]
    fn comma_and_period_keys_stay_zhuyin() {
        let mut e = engine();
        type_str(&mut e, "su3,.");
        assert_eq!(e.composition(CTX), "你,.");
    }

    #[test]
    fn other_ctrl_shortcuts_commit_and_pass_through() {
        let mut e = engine();
        type_str(&mut e, "su3");
        let r = ctrl(&mut e, 'c');
        assert!(!r.handled);
        assert!(r.actions.contains(&Action::Commit("你".into())));
    }

    #[test]
    fn ctrl_bracket_is_left_to_terminals() {
        let mut e = engine();
        focus(&mut e, caps::TERMINAL);
        assert!(!ctrl(&mut e, '[').handled);
        let r = ctrl(&mut e, ',');
        assert!(r.actions.contains(&Action::Commit("，".into())));
        focus(&mut e, 0);
        let r = ctrl(&mut e, '[');
        assert!(r.actions.contains(&Action::Commit("「".into())));
    }

    #[test]
    fn ctrl_punctuation_closes_the_candidate_window() {
        let mut e = engine();
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Down);
        ctrl(&mut e, ',');
        assert!(e.ctxs[&CTX].cand.is_none());
        assert_eq!(e.composition(CTX), "你，");
    }

    #[test]
    fn backspace_removes_punctuation() {
        let mut e = engine();
        type_str(&mut e, "su3");
        ctrl(&mut e, '.');
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "你");
    }

    #[test]
    fn tab_toggles_punctuation_width() {
        let mut e = engine();
        type_str(&mut e, "su3");
        ctrl(&mut e, '?');
        named(&mut e, NamedKey::Tab);
        assert_eq!(e.composition(CTX), "你?");
        named(&mut e, NamedKey::Tab);
        assert_eq!(e.composition(CTX), "你？");
    }

    #[test]
    fn punctuation_is_not_recorded_as_a_word() {
        let mut e = engine();
        type_str(&mut e, "su3cl3");
        ctrl(&mut e, '.');
        e.take_effects();
        named(&mut e, NamedKey::Enter);
        assert!(e.take_effects().iter().any(|f| matches!(
            f,
            Effect::Committed { words, .. } if words == &["你好".to_string()]
        )));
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
        type_str(&mut e, "cl3");
        assert!(last_job(&mut e).want_prediction);
    }

    #[test]
    fn correction_and_ghost_can_arrive_separately() {
        let mut e = engine();
        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        assert!(job.want_prediction);
        let best = job.candidates.iter().position(|c| c == "妳");
        let fix = LlmResult {
            best,
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(fix).is_some());
        let ghost = LlmResult {
            ghost: Some("好".into()),
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(ghost).is_some());
        assert_eq!(e.composition(CTX), "妳");
        assert_eq!(e.ctxs[&CTX].ghost.as_deref(), Some("好"));
    }

    fn with_ghost(e: &mut Engine, ghost: &str, breaks: Vec<usize>) {
        type_str(e, "su3");
        let job = last_job(e);
        let res = LlmResult {
            ghost: Some(ghost.into()),
            ghost_breaks: breaks,
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
    }

    fn shift_right(e: &mut Engine) -> Response {
        press(
            e,
            KeyEvent {
                mods: mods::SHIFT,
                ..KeyEvent::named(NamedKey::Right)
            },
        )
    }

    fn commits(r: &Response) -> Vec<&str> {
        r.actions
            .iter()
            .filter_map(|a| match a {
                Action::Commit(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn shift_right_accepts_the_ghost_one_word_at_a_time() {
        let mut e = engine();
        with_ghost(&mut e, "明天去吃飯", vec![2, 3]);
        assert_eq!(commits(&shift_right(&mut e)), ["你明天"]);
        assert_eq!(e.ghost(CTX).as_deref(), Some("去吃飯"));
        assert_eq!(commits(&shift_right(&mut e)), ["去"]);
        assert_eq!(e.ghost(CTX).as_deref(), Some("吃飯"));
        assert_eq!(commits(&named(&mut e, NamedKey::Right)), ["吃飯"]);
        assert_eq!(e.ghost(CTX), None);
    }

    #[test]
    fn shift_right_without_breaks_accepts_the_whole_ghost() {
        let mut e = engine();
        with_ghost(&mut e, "明天", vec![]);
        assert_eq!(commits(&shift_right(&mut e)), ["你明天"]);
        assert_eq!(e.ghost(CTX), None);
    }

    #[test]
    fn typing_after_a_partial_accept_drops_the_rest_of_the_ghost() {
        let mut e = engine();
        with_ghost(&mut e, "明天去", vec![2]);
        shift_right(&mut e);
        let r = press(&mut e, KeyEvent::char('s'));
        assert!(r.handled);
        assert_eq!(e.ghost(CTX), None);
        assert!(
            r.actions
                .iter()
                .any(|a| matches!(a, Action::Preedit { .. }))
        );
        assert_eq!(e.composition(CTX), "s");
    }

    #[test]
    fn other_keys_after_a_partial_accept_still_reach_the_app() {
        let mut e = engine();
        with_ghost(&mut e, "明天去", vec![2]);
        shift_right(&mut e);
        assert!(!named(&mut e, NamedKey::Enter).handled);
        assert_eq!(e.ghost(CTX), None);
    }

    #[test]
    fn a_phrase_the_user_types_often_is_shown_without_asking_the_model() {
        let mut e = engine();
        e.set_phrases(PhraseBook::new(&["你好嗎朋友"; 3]));
        type_str(&mut e, "su3cl3");
        assert_eq!(e.ghost(CTX).as_deref(), Some("嗎朋友"));
        assert!(!last_job(&mut e).want_prediction);
        assert_eq!(commits(&named(&mut e, NamedKey::Right)), ["你好嗎朋友"]);
    }

    #[test]
    fn ghost_not_requested_after_latin_text() {
        let mut e = engine();
        type_str(&mut e, "su3");
        type_str(&mut e, "Ab");
        assert!(!last_job(&mut e).want_prediction);
    }

    #[test]
    fn ghost_not_requested_while_last_syllable_is_pending() {
        let mut e = engine();
        type_str(&mut e, "su3cl");
        assert!(!last_job(&mut e).want_prediction);
        type_str(&mut e, "3");
        assert!(last_job(&mut e).want_prediction);
    }

    #[test]
    fn llm_candidates_are_whole_sentence_nbest() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3cl3");
        assert_eq!(
            last_job(&mut e).candidates,
            ["你好", "妳好", "你郝", "妳郝"]
        );
    }

    #[test]
    fn llm_jobs_carry_rising_decoder_costs() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3cl3");
        let job = last_job(&mut e);
        let costs: Vec<f32> = job.costs.iter().map(|c| c.unwrap()).collect();
        assert_eq!(costs.len(), job.candidates.len());
        assert!(costs.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn llm_candidates_spread_over_edit_positions() {
        let words = |w: &[&str]| char_bounds(w.iter().copied());
        let pool = [
            (
                "你吃過犯了嘛",
                words(&["你", "吃", "過", "犯了", "嘛"]),
                49.2,
            ),
            (
                "你吃過犯了蟆",
                words(&["你", "吃", "過", "犯了", "蟆"]),
                50.5,
            ),
            (
                "妳吃過犯了嗎",
                words(&["妳", "吃", "過", "犯了", "嗎"]),
                50.9,
            ),
            (
                "妳吃過犯了嘛",
                words(&["妳", "吃", "過", "犯了", "嘛"]),
                51.0,
            ),
            (
                "你痴過犯了嗎",
                words(&["你", "痴", "過", "犯了", "嗎"]),
                52.0,
            ),
            (
                "擬吃過犯了嗎",
                words(&["擬", "吃", "過", "犯了", "嗎"]),
                52.2,
            ),
            (
                "你癡過犯了嗎",
                words(&["你", "癡", "過", "犯了", "嗎"]),
                52.3,
            ),
            (
                "你吃過放了嗎",
                words(&["你", "吃", "過", "放了", "嗎"]),
                53.7,
            ),
            (
                "你吃過飯了嗎",
                words(&["你", "吃", "過", "飯", "了", "嗎"]),
                53.9,
            ),
            ("你吃過", words(&["你", "吃", "過"]), 60.0),
        ];
        let sentences: Vec<Sentence> = pool
            .iter()
            .map(|(text, bounds, cost)| Sentence {
                text,
                bounds,
                cost: *cost,
            })
            .collect();
        let bounds = words(&["你", "吃", "過", "犯了", "嗎"]);
        let base = Sentence {
            text: "你吃過犯了嗎",
            bounds: &bounds,
            cost: 49.1,
        };
        let picked: Vec<&str> = diverse(&base, &sentences, 6)
            .into_iter()
            .map(|i| pool[i].0)
            .collect();
        assert_eq!(
            picked,
            [
                "你吃過犯了嘛",
                "妳吃過犯了嗎",
                "你痴過犯了嗎",
                "你吃過放了嗎",
                "你吃過飯了嗎",
                "妳吃過犯了嘛",
            ]
        );
        assert!(diverse(&base, &sentences, 0).is_empty());
    }

    #[test]
    fn tied_readings_at_one_spot_all_reach_the_model() {
        let words = |w: &[&str]| -> Vec<usize> { char_bounds(w.iter().copied()) };
        let pool = [
            ("一共是250原", words(&["一共是", "250", "原"]), 24.68),
            ("一共是250園", words(&["一共是", "250", "園"]), 24.69),
            ("一共是250元", words(&["一共是", "250", "元"]), 24.69),
            ("一共是250源", words(&["一共是", "250", "源"]), 26.54),
            ("一共識250員", words(&["一", "共識", "250", "員"]), 27.90),
            ("一共事250員", words(&["一", "共事", "250", "員"]), 27.90),
            ("一共識250原", words(&["一", "共識", "250", "原"]), 27.95),
        ];
        let sentences: Vec<Sentence> = pool
            .iter()
            .map(|(text, bounds, cost)| Sentence {
                text,
                bounds,
                cost: *cost,
            })
            .collect();
        let bounds = words(&["一共是", "250", "員"]);
        let base = Sentence {
            text: "一共是250員",
            bounds: &bounds,
            cost: 24.63,
        };
        let picked: Vec<&str> = diverse(&base, &sentences, 4)
            .into_iter()
            .map(|i| pool[i].0)
            .collect();
        assert_eq!(
            picked,
            ["一共是250原", "一共是250園", "一共是250元", "一共識250原"]
        );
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
    const LEX_WORD: &str =
        "天氣\tㄊㄧㄢ ㄑㄧˋ\t50\n天\tㄊㄧㄢ\t10\n添\tㄊㄧㄢ\t5\n氣\tㄑㄧˋ\t10\n器\tㄑㄧˋ\t5\n";

    fn segment_texts(e: &Engine) -> Vec<String> {
        e.ctxs[&CTX]
            .segments
            .iter()
            .map(|g| g.text.clone())
            .collect()
    }

    fn candidate_items(r: &Response) -> Vec<String> {
        r.actions
            .iter()
            .find_map(|a| match a {
                Action::Candidates { items, .. } => Some(items.clone()),
                _ => None,
            })
            .expect("沒有 Candidates")
    }

    #[test]
    fn down_on_an_english_word_lists_corrections_and_completions() {
        let mut e = engine_en();
        type_str(&mut e, "teh");
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["teh", "the", "tea"]);
    }

    #[test]
    fn down_on_a_pending_syllable_also_offers_english_completions() {
        let mut e = engine_en();
        type_str(&mut e, "hel");
        let r = named(&mut e, NamedKey::Down);
        let items = candidate_items(&r);
        assert_eq!(items[..2], ["help", "hello"]);
        assert!(items.len() > 2, "中文候選應排在英文後面：{items:?}");
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(e.composition(CTX), "hello");
        assert_eq!(segment_texts(&e), ["hello"]);
    }

    #[test]
    fn choosing_an_english_candidate_replaces_the_word_without_recording_it() {
        let mut e = engine_en();
        type_str(&mut e, "teh");
        named(&mut e, NamedKey::Down);
        e.take_effects();
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(e.composition(CTX), "the");
        assert!(
            !e.take_effects()
                .iter()
                .any(|f| matches!(f, Effect::CandidateChosen { .. }))
        );
        type_str(&mut e, " go");
        assert_eq!(e.composition(CTX), "the go");
    }

    #[test]
    fn english_candidates_include_completions_forms_and_keep_case() {
        let mut e = engine_en();
        type_str(&mut e, "Teh");
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["Teh", "The", "Tea"]);
        named(&mut e, NamedKey::Escape);
        named(&mut e, NamedKey::Escape);
        type_str(&mut e, "went");
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["went", "go"]);
    }

    #[test]
    fn pronoun_i_and_sentence_starts_are_capitalized() {
        let mut e = engine_en();
        type_str(&mut e, "i love you");
        assert_eq!(e.composition(CTX), "I love you");
        named(&mut e, NamedKey::Escape);
        type_str(&mut e, "su3cl3");
        ctrl(&mut e, '.');
        type_str(&mut e, "the");
        assert_eq!(e.composition(CTX), "你好。The");
        named(&mut e, NamedKey::Escape);
        type_str(&mut e, "su3cl3the");
        assert_eq!(e.composition(CTX), "你好the");
    }

    fn surrounding(e: &mut Engine, text: &str) {
        e.handle(ShellMsg::Surrounding {
            ctx: CTX,
            text: text.into(),
            cursor: text.len() as u32,
        });
    }

    #[test]
    fn known_context_primes_the_model_when_nothing_is_being_typed() {
        let mut e = engine();
        e.take_effects();
        surrounding(&mut e, "你好");
        let job = last_job(&mut e);
        assert!(job.is_priming());
        assert_eq!(job.context, "你好");

        type_str(&mut e, "su3");
        e.take_effects();
        surrounding(&mut e, "你好嗎");
        assert!(e.take_effects().is_empty());
    }

    #[test]
    fn priming_is_skipped_without_context_a_model_or_for_private_fields() {
        let mut e = engine();
        e.take_effects();
        focus(&mut e, 0);
        assert!(e.take_effects().is_empty());

        let off = EngineConfig {
            enable_llm: false,
            ..EngineConfig::default()
        };
        let mut e = engine_with(LEX, off);
        e.take_effects();
        surrounding(&mut e, "你好");
        assert!(e.take_effects().is_empty());

        let mut e = engine();
        focus(&mut e, caps::PASSWORD);
        e.take_effects();
        surrounding(&mut e, "你好");
        assert!(e.take_effects().is_empty());
    }

    #[test]
    fn committed_context_starts_a_sentence() {
        let mut e = engine_en();
        e.handle(ShellMsg::Surrounding {
            ctx: CTX,
            text: "Done. ".into(),
            cursor: 6,
        });
        type_str(&mut e, "the");
        assert_eq!(e.composition(CTX), "The");
    }

    #[test]
    fn llm_can_switch_a_finished_english_word_and_backspace_reverts_it() {
        let mut e = engine_en();
        type_str(&mut e, "went the");
        let job = last_job(&mut e);
        let best = job.candidates.iter().position(|c| c == "go the");
        assert!(best.is_some(), "應有 go 的候選：{:?}", job.candidates);
        let res = LlmResult {
            best,
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
        assert_eq!(e.composition(CTX), "go the");
        assert!(e.ctxs[&CTX].segments[0].auto_corrected);
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "went the");
    }

    #[test]
    fn the_word_being_typed_is_not_sent_for_english_variants() {
        let mut e = engine_en();
        type_str(&mut e, "the went");
        let job = last_job(&mut e);
        assert!(
            !job.candidates.iter().any(|c| c.ends_with("go")),
            "{:?}",
            job.candidates
        );
    }

    #[test]
    fn down_in_the_middle_picks_the_english_word_after_the_cursor() {
        let mut e = engine_en();
        type_str(&mut e, "teh su3");
        named(&mut e, NamedKey::Home);
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["teh", "the", "tea"]);
    }

    #[test]
    fn down_before_a_space_falls_back_to_the_word_before_the_cursor() {
        let mut e = engine_en();
        type_str(&mut e, "teh su3");
        named(&mut e, NamedKey::Home);
        for _ in 0..3 {
            named(&mut e, NamedKey::Right);
        }
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["teh", "the", "tea"]);
    }

    #[test]
    fn down_in_the_middle_picks_the_chinese_after_the_cursor() {
        let mut e = engine_en();
        type_str(&mut e, "teh su3");
        named(&mut e, NamedKey::Home);
        for _ in 0..4 {
            named(&mut e, NamedKey::Right);
        }
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r)[0], "你");
    }

    #[test]
    fn chinese_candidates_win_when_the_cursor_ends_a_syllable() {
        let mut e = engine_en();
        type_str(&mut e, "su3");
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r)[0], "你");
    }

    #[test]
    fn segment_penalty_groups_characters_into_words() {
        let src = format!("{LEX_SPLIT}你好\tㄋㄧˇ ㄏㄠˇ\t3\n");
        let mut e = engine_with(&src, EngineConfig::default());
        type_str(&mut e, "su3cl3");
        assert_eq!(segment_texts(&e), ["你好"]);

        let mut flat = engine_with(
            &src,
            EngineConfig {
                decode: DecodeConfig::default(),
                ..EngineConfig::default()
            },
        );
        type_str(&mut flat, "su3cl3");
        assert_eq!(segment_texts(&flat), ["你", "好"]);
    }

    #[test]
    fn candidate_window_lists_single_chars_before_the_end_and_after_the_cursor_elsewhere() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        assert_eq!(segment_texts(&e), ["天氣"]);
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["氣", "器", "ㄑㄧˋ"]);
        named(&mut e, NamedKey::Escape);
        named(&mut e, NamedKey::Left);
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["氣", "器", "ㄑㄧˋ"]);
        named(&mut e, NamedKey::Escape);
        named(&mut e, NamedKey::Home);
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r), ["天", "添", "ㄊㄧㄢ"]);
    }

    #[test]
    fn the_zhuyin_itself_can_be_picked_and_is_kept_out_of_history() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Down);
        type_str(&mut e, "3");
        assert_eq!(e.composition(CTX), "天ㄑㄧˋ");
        let r = named(&mut e, NamedKey::Enter);
        assert_eq!(commits(&r), ["天ㄑㄧˋ"]);
        let effects = e.take_effects();
        assert!(
            !effects
                .iter()
                .any(|f| matches!(f, Effect::CandidateChosen { .. }))
        );
        let words = effects.iter().find_map(|f| match f {
            Effect::Committed { words, .. } => Some(words.clone()),
            _ => None,
        });
        assert_eq!(words, Some(vec!["天".to_string()]));
        assert!(e.ctxs[&CTX].learned_words(&*lex(LEX_WORD)).is_empty());
    }

    const LEX_HOMOPHONES: &str =
        "再\tㄗㄞˋ\t100\n在\tㄗㄞˋ\t90\n他\tㄊㄚ\t100\n見\tㄐㄧㄢˋ\t100\n建\tㄐㄧㄢˋ\t90\n";

    fn bigram_engine(pairs: &[(&str, &str)]) -> Engine {
        let base = MemLexicon::from_tsv(LEX_HOMOPHONES).unwrap();
        let lex = base.with_bigrams(
            pairs
                .iter()
                .map(|&(a, b)| ((a.to_string(), b.to_string()), 3.0))
                .collect(),
        );
        let mut e = Engine::new(
            Box::new(Dachen),
            Arc::new(lex),
            Arc::new(EnglishLexicon::default()),
            EngineConfig::default(),
        );
        focus(&mut e, 0);
        e
    }

    #[test]
    fn candidates_follow_the_word_before_them() {
        let mut e = bigram_engine(&[("他", "在")]);
        type_str(&mut e, "w8 y94");
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r)[..2], ["在", "再"]);

        let mut plain = bigram_engine(&[]);
        type_str(&mut plain, "w8 y94");
        let r = named(&mut plain, NamedKey::Down);
        assert_eq!(candidate_items(&r)[..2], ["再", "在"]);
    }

    #[test]
    fn candidates_follow_the_word_after_them() {
        let mut e = bigram_engine(&[("建", "他")]);
        type_str(&mut e, "ru04w8 ");
        named(&mut e, NamedKey::Home);
        let r = named(&mut e, NamedKey::Down);
        assert_eq!(candidate_items(&r)[..2], ["建", "見"]);
    }

    #[test]
    fn text_before_the_composition_steers_the_first_word() {
        let mut e = bigram_engine(&[("他", "在")]);
        e.handle(ShellMsg::Surrounding {
            ctx: CTX,
            text: "他".into(),
            cursor: 3,
        });
        type_str(&mut e, "y94");
        assert_eq!(segment_texts(&e), ["在"]);

        let mut other = bigram_engine(&[("他", "在")]);
        type_str(&mut other, "y94");
        assert_eq!(segment_texts(&other), ["再"]);
    }

    #[test]
    fn editing_one_char_keeps_word_bound() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Home);
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(segment_texts(&e), ["添氣"]);
        assert!(e.ctxs[&CTX].segments[0].locked);
        assert_eq!(e.ctxs[&CTX].cursor, e.ctxs[&CTX].stops[1]);

        named(&mut e, NamedKey::End);
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(segment_texts(&e), ["添器"]);
        assert!(e.take_effects().iter().any(|f| matches!(
            f,
            Effect::CandidateChosen { zhuyin, chosen, .. } if zhuyin == "ㄑㄧˋ" && chosen == "器"
        )));
    }

    fn learned(e: &mut Engine) -> Vec<(String, String)> {
        e.take_effects()
            .into_iter()
            .filter_map(|f| match f {
                Effect::WordLearned { zhuyin, text, .. } => Some((zhuyin, text)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn choosing_characters_that_form_a_new_word_learns_it() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Home);
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        e.take_effects();
        named(&mut e, NamedKey::Enter);
        assert_eq!(
            learned(&mut e),
            [("ㄊㄧㄢ ㄑㄧˋ".to_string(), "添氣".to_string())]
        );
    }

    #[test]
    fn known_words_and_untouched_text_are_not_learned() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Enter);
        assert!(learned(&mut e).is_empty());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('1'));
        named(&mut e, NamedKey::Enter);
        assert!(learned(&mut e).is_empty());
    }

    #[test]
    fn choosing_a_candidate_moves_cursor_past_the_word() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3cl3");
        named(&mut e, NamedKey::Left);
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(e.composition(CTX), "你郝");
        assert_eq!(e.ctxs[&CTX].cursor, e.ctxs[&CTX].raw.len());
    }

    fn candidate_selected(r: &Response) -> u32 {
        r.actions
            .iter()
            .find_map(|a| match a {
                Action::Candidates { selected, .. } => Some(*selected),
                _ => None,
            })
            .expect("沒有 Candidates")
    }

    #[test]
    fn left_and_right_switch_candidate_pages() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Down);
        let items: Vec<Candidate> = (0..20)
            .map(|i| Candidate {
                text: format!("字{i}"),
                raw: 0..2,
                syllables: 1,
                cost: 0.0,
            })
            .collect();
        e.ctxs.get_mut(&CTX).unwrap().cand = Some(CandMode { items, selected: 4 });
        let r = named(&mut e, NamedKey::Right);
        assert_eq!(candidate_selected(&r), 9);
        let r = named(&mut e, NamedKey::Right);
        assert_eq!(candidate_selected(&r), 18);
        let r = named(&mut e, NamedKey::Right);
        assert_eq!(candidate_selected(&r), 18);
        let r = named(&mut e, NamedKey::Left);
        assert_eq!(candidate_selected(&r), 9);
        let r = named(&mut e, NamedKey::Left);
        assert_eq!(candidate_selected(&r), 0);
        let r = named(&mut e, NamedKey::Left);
        assert_eq!(candidate_selected(&r), 0);
        assert_eq!(e.ctxs[&CTX].cursor, e.ctxs[&CTX].raw.len());
    }

    #[test]
    fn llm_can_change_several_words_and_backspace_reverts_all() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3cl3");
        let job = last_job(&mut e);
        let best = job.candidates.iter().position(|c| c == "妳郝");
        let res = LlmResult {
            best,
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
        assert_eq!(e.composition(CTX), "妳郝");

        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "你好");
        assert!(e.take_effects().iter().any(|f| matches!(
            f,
            Effect::AutoCorrectionReverted { from, to, .. } if from == "妳郝" && to == "你好"
        )));
    }

    const LEX_CHONG: &str = "蟲\tㄔㄨㄥˊ\t20\n崇\tㄔㄨㄥˊ\t10\n重\tㄔㄨㄥˊ\t5\n\
                             新\tㄒㄧㄣ\t30\n心\tㄒㄧㄣ\t30\n重新\tㄔㄨㄥˊ ㄒㄧㄣ\t3000\n";

    fn pick_auto(e: &mut Engine, want: &str) {
        let job = last_job(e);
        let best = job.candidates.iter().position(|c| c == want);
        assert!(best.is_some(), "候選應包含 {want}：{:?}", job.candidates);
        let res = LlmResult {
            best,
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
        assert_eq!(e.composition(CTX), want);
    }

    #[test]
    fn llm_edit_on_a_lone_syllable_does_not_pin_a_longer_word() {
        let mut e = engine_with(LEX_CHONG, EngineConfig::default());
        type_str(&mut e, "tj/6");
        pick_auto(&mut e, "崇");
        type_str(&mut e, "vup ");
        assert_eq!(e.composition(CTX), "重新");
    }

    #[test]
    fn llm_edit_survives_when_the_word_is_not_absorbed() {
        let lex = LEX_CHONG.replace("重新\tㄔㄨㄥˊ ㄒㄧㄣ\t3000\n", "");
        let mut e = engine_with(&lex, EngineConfig::default());
        type_str(&mut e, "tj/6");
        pick_auto(&mut e, "崇");
        type_str(&mut e, "vup ");
        assert!(
            e.composition(CTX).starts_with('崇'),
            "{}",
            e.composition(CTX)
        );
    }

    const LEX_JIA: &str = "家\tㄐㄧㄚ\t20\n加\tㄐㄧㄚ\t10\n劇\tㄐㄩˋ\t10\n具\tㄐㄩˋ\t10\n\
                           家具\tㄐㄧㄚ ㄐㄩˋ\t50\n加劇\tㄐㄧㄚ ㄐㄩˋ\t40\n";

    #[test]
    fn llm_edit_survives_when_the_longer_word_is_about_as_likely() {
        let mut e = engine_with(LEX_JIA, EngineConfig::default());
        type_str(&mut e, "ru8 ");
        pick_auto(&mut e, "加");
        type_str(&mut e, "rm4");
        assert_eq!(e.composition(CTX), "加劇");
    }

    #[test]
    fn llm_edit_survives_when_many_homophones_crowd_the_alternatives() {
        let ji: String = "計技際記紀季繼寄祭濟劑既忌覬冀驥績跡寂薊"
            .chars()
            .map(|c| format!("{c}\tㄐㄧˋ\t50\n"))
            .collect();
        let lex = format!(
            "都\tㄉㄡ\t200\n兜\tㄉㄡ\t10\n懶\tㄌㄢˇ\t100\n攬\tㄌㄢˇ\t120\n兜攬\tㄉㄡ ㄌㄢˇ\t150\n{ji}"
        );
        let mut e = engine_with(&lex, EngineConfig::default());
        type_str(&mut e, "2. x03ru");
        pick_auto(&mut e, "都懶ru");
        type_str(&mut e, "4");
        assert!(
            e.composition(CTX).starts_with("都懶"),
            "{}",
            e.composition(CTX)
        );
    }

    #[test]
    fn half_typed_syllable_does_not_flip_the_finished_word() {
        let lex = "並\tㄅㄧㄥˋ\t20\n病\tㄅㄧㄥˋ\t10\n病號\tㄅㄧㄥˋ ㄏㄠˋ\t50\n好\tㄏㄠˇ\t30\n";
        let mut e = engine_with(lex, EngineConfig::default());
        type_str(&mut e, "1u/4");
        assert_eq!(e.composition(CTX), "並");
        type_str(&mut e, "cl");
        assert!(
            e.composition(CTX).starts_with('並'),
            "{}",
            e.composition(CTX)
        );
        type_str(&mut e, "4");
        assert_eq!(e.composition(CTX), "病號");
    }

    #[test]
    fn llm_candidates_keep_locked_words() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        type_str(&mut e, "cl3");
        assert_eq!(last_job(&mut e).candidates, ["妳好", "妳郝"]);
    }

    #[test]
    fn inserting_inside_a_bound_word_keeps_both_halves() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Home);
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        assert_eq!(segment_texts(&e), ["添氣"]);
        named(&mut e, NamedKey::Home);
        named(&mut e, NamedKey::Right);
        type_str(&mut e, "wu0 ");
        assert_eq!(e.composition(CTX), "添天氣");
        assert!(e.ctxs[&CTX].segments[0].locked);
    }

    #[test]
    fn deleting_inside_a_bound_word_keeps_the_rest() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        named(&mut e, NamedKey::Home);
        named(&mut e, NamedKey::Down);
        press(&mut e, KeyEvent::char('2'));
        named(&mut e, NamedKey::End);
        named(&mut e, NamedKey::Backspace);
        assert_eq!(e.composition(CTX), "添");
        assert!(e.ctxs[&CTX].segments[0].locked);
    }

    #[test]
    fn toggling_back_to_chinese_covers_the_whole_toggled_run() {
        let mut e = engine();
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Tab);
        assert_eq!(e.composition(CTX), "su3");
        named(&mut e, NamedKey::Tab);
        assert_eq!(e.composition(CTX), "你");
    }

    #[test]
    fn tab_skips_trailing_space_and_toggles_the_word() {
        let mut e = engine_with(LEX, EngineConfig::default());
        type_str(&mut e, "su3 ");
        let before = e.composition(CTX);
        named(&mut e, NamedKey::Tab);
        assert_ne!(e.composition(CTX), before);
        assert!(e.composition(CTX).starts_with("su3"));
    }

    #[test]
    fn least_recently_used_context_is_evicted_at_the_limit() {
        let mut e = engine_with(
            LEX,
            EngineConfig {
                max_contexts: 2,
                ..EngineConfig::default()
            },
        );
        let key = |e: &mut Engine, ctx, c| {
            e.handle(ShellMsg::Key {
                ctx,
                key: KeyEvent::char(c),
            })
        };
        key(&mut e, 2, 's');
        key(&mut e, CTX, 's');
        key(&mut e, 3, 's');
        assert_eq!(e.ctxs.len(), 2);
        assert_eq!(e.composition(CTX), "s");
        assert_eq!(e.composition(3), "s");
        assert_eq!(e.composition(2), "");
    }

    fn committed(e: &mut Engine) -> Vec<(Vec<String>, bool)> {
        e.take_effects()
            .into_iter()
            .filter_map(|f| match f {
                Effect::Committed { words, record, .. } => Some((words, record)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn commit_reports_chinese_words_without_raw_keys() {
        let mut e = engine_with(LEX_WORD, EngineConfig::default());
        type_str(&mut e, "wu0 fu4");
        press(&mut e, KeyEvent::char('A'));
        e.take_effects();
        named(&mut e, NamedKey::Enter);
        assert_eq!(committed(&mut e), [(vec!["天氣".to_string()], true)]);
    }

    #[test]
    fn pending_and_ascii_segments_are_not_words() {
        let mut e = engine_with(LEX_SPLIT, EngineConfig::default());
        type_str(&mut e, "su3cl");
        e.take_effects();
        named(&mut e, NamedKey::Enter);
        assert_eq!(committed(&mut e), [(vec!["你".to_string()], true)]);
    }

    #[test]
    fn terminals_are_not_recorded_or_sent_to_the_llm() {
        let mut e = engine();
        focus(&mut e, caps::TERMINAL);
        type_str(&mut e, "su3");
        assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
        named(&mut e, NamedKey::Enter);
        assert_eq!(committed(&mut e), [(vec!["你".to_string()], false)]);
    }

    fn focus_program(e: &mut Engine, program: &str) {
        e.handle(ShellMsg::FocusIn {
            ctx: CTX,
            program: program.into(),
            caps: 0,
        });
    }

    #[test]
    fn terminals_are_recognised_by_program_name_even_without_the_flag() {
        let mut e = engine();
        focus_program(&mut e, "org.kde.konsole");
        type_str(&mut e, "su3");
        assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
        named(&mut e, NamedKey::Enter);
        assert_eq!(committed(&mut e), [(vec!["你".to_string()], false)]);
        let r = ctrl(&mut e, '[');
        assert!(!r.handled);
    }

    #[test]
    fn password_managers_are_recognised_by_program_name() {
        let mut e = engine();
        focus_program(&mut e, "org.keepassxc.KeePassXC");
        type_str(&mut e, "su3");
        assert!(!e.take_effects().iter().any(|f| matches!(f, Effect::Llm(_))));
        named(&mut e, NamedKey::Enter);
        assert_eq!(committed(&mut e), [(vec!["你".to_string()], false)]);
    }

    #[test]
    fn ordinary_programs_are_still_recorded() {
        let mut e = engine();
        focus_program(&mut e, "kate");
        type_str(&mut e, "su3");
        named(&mut e, NamedKey::Enter);
        assert_eq!(committed(&mut e), [(vec!["你".to_string()], true)]);
    }

    #[test]
    fn ghost_text_is_stripped_of_control_characters() {
        let mut e = engine();
        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        let res = LlmResult {
            ghost: Some("天\0氣\n\t".into()),
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_some());
        let r = named(&mut e, NamedKey::Right);
        assert!(r.actions.contains(&Action::Commit("你天氣".into())));

        type_str(&mut e, "su3");
        let job = last_job(&mut e);
        let res = LlmResult {
            ghost: Some("\0\n".into()),
            ..LlmResult::empty(&job)
        };
        assert!(e.apply_llm(res).is_none());
    }
}
