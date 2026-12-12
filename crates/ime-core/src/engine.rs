use crate::context::ContextBuffer;
use crate::decoder::{Before, Candidate, DecodeConfig, Decoder, Lock, SegKind, Segment};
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
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

mod state;
mod window;

use state::*;
use window::*;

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
            max_llm_candidates: 32,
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

const EN_CANDIDATES: usize = 26;
const LEARN_MIN_CHARS: usize = 2;
const LEARN_MAX_CHARS: usize = 6;
const EN_LLM_VARIANTS: usize = 6;
const REFINE_ROUNDS: u8 = 3;
const LLM_TOKEN_BUDGET: usize = 20;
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

    pub fn set_llm(&mut self, on: bool) {
        self.cfg.enable_llm = on;
    }

    pub fn llm_enabled(&self) -> bool {
        self.cfg.enable_llm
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
        s.refined = 0;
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
    /// types more and the decoder (keeping the other edits, without this one) reads the range as part
    /// of a longer word, the edit is re-decided. The cheapest reading that keeps the edited characters
    /// (possibly inside a longer word) wins if it costs at most `ABSORB_MARGIN` more than the free
    /// reading; the edit then moves onto that longer word (加 → 加劇 rather than 加具 or 家具).
    /// Otherwise the edit is dropped: after ㄔㄨㄥˊ the model may turn 蟲 into 從, and when ㄒㄧㄣ
    /// follows, keeping 從 would force the much costlier 從新 over 重新. Edits the user made (locked)
    /// are always kept, and the other edits stay so that a joint edit (上千｜名 → 上｜簽名) is not
    /// undone piece by piece.
    fn drop_absorbed_auto(s: &mut CtxState, spans: &[Span], lex: &dyn Lexicon) {
        let autos: Vec<(usize, usize)> = s
            .overrides
            .iter()
            .filter(|(_, o)| o.auto && !o.locked)
            .map(|(&k, _)| k)
            .collect();
        if autos.is_empty() {
            return;
        }
        let syllables = |from: usize, to: usize| {
            spans
                .iter()
                .filter(|sp| {
                    matches!(sp.kind, SpanKind::Zhuyin(_)) && from <= sp.start && sp.end <= to
                })
                .count()
        };
        let mut moves = Vec::new();
        for &(b, e) in &autos {
            let o = &s.overrides[&(b, e)];
            let base: Vec<Lock> = s
                .overrides
                .iter()
                .filter(|&(&k, x)| x.locked || (x.auto && k != (b, e)))
                .map(|(&(lb, le), x)| Lock {
                    raw: lb..le,
                    text: x.text.clone(),
                })
                .collect();
            let nbest = s.decoder.nbest_scored(spans, lex, &base, ABSORB_NBEST);
            let Some((free_cost, free)) = nbest.first() else {
                continue;
            };
            let absorbed = free.iter().any(|g| {
                // Wait while the absorbing word is still being typed (pending syllable).
                !g.pending
                    && g.raw.start <= b
                    && e <= g.raw.end
                    && (g.raw.start, g.raw.end) != (b, e)
            });
            if !absorbed {
                continue;
            }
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
            let target = keep
                .filter(|(cost, _, _)| cost - free_cost <= ABSORB_MARGIN)
                .map(|(_, raw, text)| (raw, text));
            moves.push(((b, e), target));
        }
        for (key, target) in moves {
            s.overrides.remove(&key);
            if let Some((raw, text)) = target {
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
            let parts: Vec<String> = s.segments.iter().map(|g| s.seg_text(g)).collect();
            costs[0] = Some(0.0);
            let shown: Vec<char> = candidates[0].chars().collect();
            let mut spent = 0;
            for e in window_edits(s, lex, &parts) {
                if candidates.len() >= max {
                    break;
                }
                let chars: Vec<char> = e.text.chars().collect();
                let shared = chars.iter().zip(&shown).take_while(|(a, b)| a == b).count();
                let cost = chars.len() - shared;
                if spent + cost > LLM_TOKEN_BUDGET {
                    continue;
                }
                spent += cost;
                candidates.push(e.text);
                costs.push(Some(e.delta));
                job_alts.push(Some(e.alts));
            }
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
                    let mut variant = parts.clone();
                    variant[i] = alt.clone();
                    let text = variant.concat();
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
        let typing: String = s
            .segments
            .iter()
            .rev()
            .take_while(|g| g.pending)
            .map(|g| s.seg_text(g))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if !typing.is_empty() {
            for c in &mut candidates {
                if let Some(head) = c.strip_suffix(typing.as_str()) {
                    c.truncate(head.len());
                }
            }
        }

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
        let mut edited = false;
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
                let mut edit = AutoEdit {
                    added: diffs.into_iter().map(|(r, _)| r).collect(),
                    original,
                };
                if s.refined > 0
                    && let Some(prev) = s.last_auto.take()
                {
                    edit.original
                        .retain(|(r, _)| !prev.added.iter().any(|a| overlaps(a, r)));
                    edit.original.extend(prev.original);
                    edit.original.sort_by_key(|(r, _)| r.start);
                    edit.added.extend(prev.added);
                    edit.added.sort_by_key(|r| r.start);
                    edit.added.dedup();
                }
                s.last_auto = Some(edit);
                changed = true;
                edited = true;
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
        if edited && self.cfg.enable_llm && s.refined < REFINE_ROUNDS && s.record() {
            s.refined += 1;
            let job = Self::make_job(
                res.ctx,
                s,
                &*self.lex,
                &self.en,
                self.cfg.max_llm_candidates,
            );
            self.effects.push(Effect::Llm(job));
        }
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
mod tests;
