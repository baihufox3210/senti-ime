use crate::lexicon::{Entry, Lexicon};
use crate::segment::{Span, SpanKind};
use crate::syllable::Syllable;

use std::ops::Range;

const EPS: f32 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegKind {
    Zh,
    En,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub raw: Range<usize>,
    pub kind: SegKind,
    pub syllables: Vec<Syllable>,
    pub alternatives: Vec<String>,
    pub pending: bool,
    pub locked: bool,
    pub auto_corrected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodeConfig {
    pub unknown_syllable_cost: f32,
    pub max_alternatives: usize,
    pub segment_penalty: f32,
}

impl Default for DecodeConfig {
    fn default() -> Self {
        DecodeConfig {
            unknown_syllable_cost: 30.0,
            max_alternatives: 9,
            segment_penalty: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    pub raw: Range<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub text: String,
    pub raw: Range<usize>,
    pub syllables: usize,
    pub cost: f32,
}

pub fn decode(spans: &[Span], lex: &dyn Lexicon) -> Vec<Segment> {
    Decoder::default().decode(spans, lex, &[])
}

pub fn decode_with(spans: &[Span], lex: &dyn Lexicon, cfg: &DecodeConfig) -> Vec<Segment> {
    Decoder::new(cfg.clone()).decode(spans, lex, &[])
}

#[derive(Debug, Default)]
pub struct Decoder {
    cfg: DecodeConfig,
    runs: Vec<RunCache>,
}

impl Decoder {
    pub fn new(cfg: DecodeConfig) -> Self {
        Decoder {
            cfg,
            runs: Vec::new(),
        }
    }

    pub fn config(&self) -> &DecodeConfig {
        &self.cfg
    }

    pub fn set_config(&mut self, cfg: DecodeConfig) {
        if cfg != self.cfg {
            self.cfg = cfg;
            self.invalidate();
        }
    }

    pub fn invalidate(&mut self) {
        self.runs.clear();
    }

    pub fn decode(&mut self, spans: &[Span], lex: &dyn Lexicon, locks: &[Lock]) -> Vec<Segment> {
        let mut out = Vec::new();
        let mut run_idx = 0;
        for group in spans.chunk_by(|a, b| is_zh(a) == is_zh(b)) {
            if !is_zh(&group[0]) {
                out.extend(group.iter().filter_map(english_segment));
                continue;
            }
            if self.runs.len() == run_idx {
                self.runs.push(RunCache::default());
            }
            out.extend(self.runs[run_idx].decode(group, lex, &self.cfg, locks));
            run_idx += 1;
        }
        self.runs.truncate(run_idx);
        out
    }

    pub fn candidates_at(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        raw_pos: usize,
    ) -> Vec<Candidate> {
        let Some(i) = spans.iter().position(|s| s.start == raw_pos && is_zh(s)) else {
            return Vec::new();
        };
        let syls: Vec<Syllable> = spans[i..].iter().map_while(zh_syllable).collect();
        let max_len = lex.max_word_len().min(syls.len());

        let mut out: Vec<Candidate> = Vec::new();
        for len in (1..=max_len).rev() {
            let seg = &syls[..len];
            if !lex.has_prefix(seg) {
                continue;
            }
            let raw = spans[i].start..spans[i + len - 1].end;
            for e in lex.lookup(seg).into_iter().take(self.cfg.max_alternatives) {
                if !out.iter().any(|c| c.text == e.text) {
                    out.push(Candidate {
                        text: e.text,
                        raw: raw.clone(),
                        syllables: len,
                        cost: e.cost,
                    });
                }
            }
        }

        if out.is_empty() && self.cfg.max_alternatives > 0 {
            out.push(Candidate {
                text: syls[0].to_string(),
                raw: spans[i].start..spans[i].end,
                syllables: 1,
                cost: self.cfg.unknown_syllable_cost,
            });
        }
        out
    }
}

#[derive(Debug, Clone, Copy)]
struct Step {
    cost: f32,
    count: usize,
    prev: usize,
}

#[derive(Debug, Clone)]
struct Pick {
    text: String,
    alts: Vec<String>,
    locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct RunLock {
    start: usize,
    end: usize,
    text: String,
}

#[derive(Debug, Default)]
struct RunCache {
    syls: Vec<Syllable>,
    locks: Vec<RunLock>,
    max_len: usize,
    steps: Vec<Option<Step>>,
    picks: Vec<Option<Pick>>,
}

impl RunCache {
    fn decode(
        &mut self,
        run: &[Span],
        lex: &dyn Lexicon,
        cfg: &DecodeConfig,
        locks: &[Lock],
    ) -> Vec<Segment> {
        let items: Vec<(Syllable, usize, usize)> = run
            .iter()
            .filter_map(|s| zh_syllable(s).map(|y| (y, s.start, s.end)))
            .collect();
        let syls: Vec<Syllable> = items.iter().map(|x| x.0).collect();
        let n = syls.len();
        let max_len = lex.max_word_len();
        let run_locks = map_locks(&items, locks);

        let p = if self.max_len == max_len && self.locks == run_locks {
            self.syls
                .iter()
                .zip(&syls)
                .take_while(|(a, b)| a == b)
                .count()
        } else {
            0
        };

        self.steps.truncate(p + 1);
        self.steps.resize(n + 1, None);
        self.picks.truncate(p + 1);
        self.picks.resize_with(n + 1, || None);
        self.steps[0] = Some(Step {
            cost: 0.0,
            count: 0,
            prev: 0,
        });

        let mut lock_at: Vec<Option<usize>> = vec![None; n];
        for (li, l) in run_locks.iter().enumerate() {
            lock_at[l.start] = Some(li);
        }
        let mut next_lock = vec![n; n + 1];
        for k in (0..n).rev() {
            next_lock[k] = if k + 1 < n && lock_at[k + 1].is_some() {
                k + 1
            } else {
                next_lock[k + 1]
            };
        }

        let lo = run_locks
            .iter()
            .filter(|l| l.end > p)
            .map(|l| l.start)
            .fold(p.saturating_sub(max_len.saturating_sub(1)), usize::min);

        for k in lo..n {
            let Some(base) = self.steps[k] else {
                continue;
            };

            if let Some(li) = lock_at[k] {
                let l = &run_locks[li];
                if l.end > p {
                    self.relax(base, k, l.end, cfg.segment_penalty, || Pick {
                        text: l.text.clone(),
                        alts: if cfg.max_alternatives > 0 {
                            vec![l.text.clone()]
                        } else {
                            Vec::new()
                        },
                        locked: true,
                    });
                }
                continue;
            }

            for end in (k + 1)..=(k + max_len).min(next_lock[k]) {
                if end <= p {
                    continue;
                }
                let seg = &syls[k..end];
                let prefix = lex.has_prefix(seg);
                let entries = if prefix { lex.lookup(seg) } else { Vec::new() };
                let cost = match entries.first() {
                    Some(e) => Some(e.cost),
                    None if seg.len() == 1 => Some(cfg.unknown_syllable_cost),
                    None => None,
                };
                if let Some(cost) = cost {
                    self.relax(base, k, end, cost + cfg.segment_penalty, || {
                        make_pick(entries, seg, cfg.max_alternatives)
                    });
                }
                if !prefix {
                    break;
                }
            }
        }

        let mut words = Vec::new();
        let mut pos = n;
        while pos > 0 {
            let (Some(step), Some(pick)) = (self.steps[pos], self.picks[pos].as_ref()) else {
                debug_assert!(false, "位置 {pos} 不可達");
                break;
            };
            let start = step.prev;
            words.push(Segment {
                text: pick.text.clone(),
                raw: items[start].1..items[pos - 1].2,
                kind: SegKind::Zh,
                syllables: syls[start..pos].to_vec(),
                alternatives: pick.alts.clone(),
                pending: syls[pos - 1].is_pending(),
                locked: pick.locked,
                auto_corrected: false,
            });
            pos = start;
        }
        words.reverse();

        self.syls = syls;
        self.locks = run_locks;
        self.max_len = max_len;
        words
    }

    fn relax(
        &mut self,
        base: Step,
        from: usize,
        end: usize,
        cost: f32,
        pick: impl FnOnce() -> Pick,
    ) {
        let cand = Step {
            cost: base.cost + cost,
            count: base.count + 1,
            prev: from,
        };
        if is_better(&cand, self.steps[end].as_ref()) {
            self.steps[end] = Some(cand);
            self.picks[end] = Some(pick());
        }
    }
}

fn is_better(cand: &Step, cur: Option<&Step>) -> bool {
    match cur {
        None => true,
        Some(b) => {
            cand.cost < b.cost - EPS || ((cand.cost - b.cost).abs() <= EPS && cand.count < b.count)
        }
    }
}

fn make_pick(entries: Vec<Entry>, seg: &[Syllable], max_alts: usize) -> Pick {
    let mut it = entries.into_iter();
    let Some(top) = it.next() else {
        let text: String = seg.iter().map(Syllable::to_string).collect();
        let alts = if max_alts > 0 {
            vec![text.clone()]
        } else {
            Vec::new()
        };
        return Pick {
            text,
            alts,
            locked: false,
        };
    };
    let mut alts = Vec::new();
    if max_alts > 0 {
        alts.push(top.text.clone());
        alts.extend(it.take(max_alts - 1).map(|e| e.text));
    }
    Pick {
        text: top.text,
        alts,
        locked: false,
    }
}

fn map_locks(items: &[(Syllable, usize, usize)], locks: &[Lock]) -> Vec<RunLock> {
    let mut mapped: Vec<RunLock> = locks
        .iter()
        .filter_map(|l| {
            let start = items.iter().position(|it| it.1 == l.raw.start)?;
            let last = items.iter().position(|it| it.2 == l.raw.end)?;
            (start <= last).then(|| RunLock {
                start,
                end: last + 1,
                text: l.text.clone(),
            })
        })
        .collect();
    mapped.sort_by_key(|l| l.start);

    let mut kept: Vec<RunLock> = Vec::with_capacity(mapped.len());
    for l in mapped {
        if kept.last().is_none_or(|prev| l.start >= prev.end) {
            kept.push(l);
        }
    }
    kept
}

fn is_zh(s: &Span) -> bool {
    matches!(s.kind, SpanKind::Zhuyin(_))
}

fn zh_syllable(s: &Span) -> Option<Syllable> {
    match s.kind {
        SpanKind::Zhuyin(y) => Some(y),
        SpanKind::English(_) => None,
    }
}

fn english_segment(s: &Span) -> Option<Segment> {
    match &s.kind {
        SpanKind::English(w) => Some(Segment {
            text: w.clone(),
            raw: s.start..s.end,
            kind: SegKind::En,
            syllables: Vec::new(),
            alternatives: Vec::new(),
            pending: false,
            locked: false,
            auto_corrected: false,
        }),
        SpanKind::Zhuyin(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexicon::MemLexicon;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn zh_run(syls: &[&str]) -> Vec<Span> {
        syls.iter()
            .enumerate()
            .map(|(i, s)| Span {
                start: i,
                end: i + 1,
                kind: SpanKind::Zhuyin(Syllable::parse(s).unwrap()),
            })
            .collect()
    }

    fn lex(src: &str) -> MemLexicon {
        MemLexicon::from_tsv(src).unwrap()
    }

    fn texts(segs: &[Segment]) -> Vec<&str> {
        segs.iter().map(|s| s.text.as_str()).collect()
    }

    fn assert_covers(segs: &[Segment], n: usize) {
        let mut pos = 0;
        for s in segs {
            assert_eq!(s.raw.start, pos, "gap or overlap at {pos}");
            assert!(s.raw.end > s.raw.start, "empty segment at {}", s.raw.start);
            pos = s.raw.end;
        }
        assert_eq!(pos, n, "segments do not cover the input");
    }

    struct Counting<'a> {
        inner: &'a MemLexicon,
        lookups: AtomicUsize,
        use_prefix: bool,
    }

    impl<'a> Counting<'a> {
        fn new(inner: &'a MemLexicon, use_prefix: bool) -> Self {
            Counting {
                inner,
                lookups: AtomicUsize::new(0),
                use_prefix,
            }
        }

        fn take(&self) -> usize {
            self.lookups.swap(0, Ordering::Relaxed)
        }
    }

    impl Lexicon for Counting<'_> {
        fn lookup(&self, syls: &[Syllable]) -> Vec<Entry> {
            self.lookups.fetch_add(1, Ordering::Relaxed);
            self.inner.lookup(syls)
        }

        fn max_word_len(&self) -> usize {
            self.inner.max_word_len()
        }

        fn has_prefix(&self, syls: &[Syllable]) -> bool {
            !self.use_prefix || self.inner.has_prefix(syls)
        }
    }

    #[test]
    fn empty_input() {
        assert!(decode(&[], &MemLexicon::default()).is_empty());
    }

    #[test]
    fn english_span_passes_through() {
        let spans = vec![Span {
            start: 0,
            end: 5,
            kind: SpanKind::English("hello".into()),
        }];
        let segs = decode(&spans, &MemLexicon::default());
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].text, "hello");
        assert_eq!(segs[0].kind, SegKind::En);
        assert_eq!(segs[0].raw, 0..5);
        assert!(segs[0].syllables.is_empty());
        assert!(!segs[0].pending);
    }

    #[test]
    fn longer_dictionary_word_beats_two_single_words() {
        let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t100\n甲\tㄐㄧㄚˇ\t1\n乙\tㄧˇ\t1\n");
        let segs = decode(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex);
        assert_eq!(texts(&segs), vec!["甲乙"]);
        assert_eq!(segs[0].syllables.len(), 2);
        assert_covers(&segs, 2);
    }

    #[test]
    fn unknown_syllables_fall_back_to_their_spelling() {
        let segs = decode(&zh_run(&["ㄍㄢˇ", "ㄐㄧㄚˇ"]), &MemLexicon::default());
        assert_eq!(texts(&segs), vec!["ㄍㄢˇ", "ㄐㄧㄚˇ"]);
        assert_eq!(segs[0].alternatives, vec!["ㄍㄢˇ"]);
        assert_covers(&segs, 2);
    }

    #[test]
    fn pending_flag_reflects_last_syllable() {
        let lex = lex("感\tㄍㄢˇ\t1\n");
        let segs = decode(&zh_run(&["ㄍㄢ"]), &lex);
        assert_eq!(texts(&segs), vec!["感"]);
        assert!(segs[0].pending);

        let segs = decode(&zh_run(&["ㄍㄢˇ"]), &lex);
        assert!(!segs[0].pending);
    }

    #[test]
    fn alternatives_are_ordered_by_cost() {
        let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
        let segs = decode(&zh_run(&["ㄍㄢˇ"]), &lex);
        assert_eq!(segs[0].text, "感");
        assert_eq!(segs[0].alternatives, vec!["感", "敢"]);
    }

    #[test]
    fn alternatives_are_capped_by_config() {
        let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
        let cfg = DecodeConfig {
            max_alternatives: 1,
            ..Default::default()
        };
        let segs = decode_with(&zh_run(&["ㄍㄢˇ"]), &lex, &cfg);
        assert_eq!(segs[0].text, "感");
        assert_eq!(segs[0].alternatives, vec!["感"]);

        let cfg = DecodeConfig {
            max_alternatives: 0,
            ..Default::default()
        };
        let segs = decode_with(&zh_run(&["ㄍㄢˇ"]), &lex, &cfg);
        assert_eq!(segs[0].text, "感");
        assert!(segs[0].alternatives.is_empty());
    }

    #[test]
    fn mixed_spans_form_separate_segments() {
        let spans = vec![
            Span {
                start: 0,
                end: 1,
                kind: SpanKind::Zhuyin(Syllable::parse("ㄍㄢˇ").unwrap()),
            },
            Span {
                start: 1,
                end: 6,
                kind: SpanKind::English("hello".into()),
            },
            Span {
                start: 6,
                end: 7,
                kind: SpanKind::Zhuyin(Syllable::parse("ㄐㄧㄚˇ").unwrap()),
            },
        ];
        let segs = decode(&spans, &MemLexicon::default());
        let kinds: Vec<SegKind> = segs.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, vec![SegKind::Zh, SegKind::En, SegKind::Zh]);
        assert_eq!(texts(&segs), vec!["ㄍㄢˇ", "hello", "ㄐㄧㄚˇ"]);
        assert_covers(&segs, 7);
    }

    #[test]
    fn unknown_syllable_cost_is_configurable() {
        let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n丙\tㄅㄧㄥˇ\t1\n");
        let cheap = DecodeConfig {
            unknown_syllable_cost: 0.0,
            ..Default::default()
        };
        let segs = decode_with(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex, &cheap);
        assert_eq!(texts(&segs), vec!["ㄐㄧㄚˇ", "ㄧˇ"]);

        let segs = decode(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex);
        assert_eq!(texts(&segs), vec!["甲乙"]);
    }

    #[test]
    fn segment_penalty_favors_longer_words() {
        let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n甲\tㄐㄧㄚˇ\t10\n乙\tㄧˇ\t10\n");
        let spans = zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]);
        assert_eq!(texts(&decode(&spans, &lex)), vec!["甲", "乙"]);

        let cfg = DecodeConfig {
            segment_penalty: 2.0,
            ..Default::default()
        };
        assert_eq!(texts(&decode_with(&spans, &lex, &cfg)), vec!["甲乙"]);
    }

    #[test]
    fn ties_prefer_fewer_segments() {
        let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t1\n");
        let cfg = DecodeConfig {
            unknown_syllable_cost: 0.0,
            ..Default::default()
        };
        let segs = decode_with(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex, &cfg);
        assert_eq!(texts(&segs), vec!["甲乙"]);
    }

    #[test]
    fn prefix_check_skips_lookups_without_changing_result() {
        let lex = lex("甲乙丙丁\tㄐㄧㄚˇ ㄧˇ ㄅㄧㄥˇ ㄉㄧㄥˉ\t1\n");
        let spans = zh_run(&["ㄍㄢˇ"; 6]);

        let without = Counting::new(&lex, false);
        let a = decode(&spans, &without);
        let with = Counting::new(&lex, true);
        let b = decode(&spans, &with);

        assert_eq!(a, b);
        let (n_without, n_with) = (without.take(), with.take());
        assert!(n_with < n_without, "{n_with} vs {n_without}");
    }

    fn counting_lex() -> MemLexicon {
        lex("一\tㄧˉ\t5\n二\tㄦˋ\t5\n三\tㄙㄢˉ\t5\n一二\tㄧˉ ㄦˋ\t3\n二三\tㄦˋ ㄙㄢˉ\t3\n")
    }

    #[test]
    fn incremental_decode_matches_fresh_and_reuses_prefix() {
        let lex = counting_lex();
        let counting = Counting::new(&lex, true);
        let a = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ", "ㄧˉ", "ㄦˋ"]);
        let b = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ", "ㄧˉ", "ㄦˋ", "ㄙㄢˉ"]);

        let mut dec = Decoder::default();
        dec.decode(&a, &counting, &[]);
        counting.take();

        let incremental = dec.decode(&b, &counting, &[]);
        let n_incremental = counting.take();
        let fresh = Decoder::default().decode(&b, &counting, &[]);
        let n_fresh = counting.take();

        assert_eq!(incremental, fresh);
        assert!(n_incremental < n_fresh, "{n_incremental} vs {n_fresh}");
    }

    #[test]
    fn identical_input_needs_no_lookups() {
        let lex = counting_lex();
        let counting = Counting::new(&lex, true);
        let spans = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ"]);

        let mut dec = Decoder::default();
        let first = dec.decode(&spans, &counting, &[]);
        counting.take();
        let again = dec.decode(&spans, &counting, &[]);

        assert_eq!(first, again);
        assert_eq!(counting.take(), 0);
    }

    #[test]
    fn edit_in_the_middle_matches_fresh() {
        let lex = counting_lex();
        let mut dec = Decoder::default();
        dec.decode(&zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ", "ㄧˉ"]), &lex, &[]);

        let changed = zh_run(&["ㄧˉ", "ㄙㄢˉ", "ㄙㄢˉ", "ㄧˉ"]);
        let incremental = dec.decode(&changed, &lex, &[]);
        assert_eq!(incremental, decode(&changed, &lex));
    }

    #[test]
    fn set_config_invalidates_cache() {
        let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
        let spans = zh_run(&["ㄍㄢˇ"]);
        let mut dec = Decoder::default();
        assert_eq!(dec.decode(&spans, &lex, &[])[0].alternatives.len(), 2);

        dec.set_config(DecodeConfig {
            max_alternatives: 1,
            ..Default::default()
        });
        assert_eq!(dec.decode(&spans, &lex, &[])[0].alternatives, vec!["感"]);
    }

    #[test]
    fn locked_segment_keeps_user_choice() {
        let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
        let spans = zh_run(&["ㄍㄢˇ", "ㄍㄢˇ"]);
        let locks = [Lock {
            raw: 1..2,
            text: "敢".into(),
        }];
        let segs = Decoder::default().decode(&spans, &lex, &locks);
        assert_eq!(texts(&segs), vec!["感", "敢"]);
        let locked: Vec<bool> = segs.iter().map(|s| s.locked).collect();
        assert_eq!(locked, vec![false, true]);
        assert_covers(&segs, 2);
    }

    #[test]
    fn lock_blocks_words_that_would_cross_it() {
        let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t100\n甲\tㄐㄧㄚˇ\t1\n乙\tㄧˇ\t1\n");
        let locks = [Lock {
            raw: 0..1,
            text: "丁".into(),
        }];
        let segs = Decoder::default().decode(&zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]), &lex, &locks);
        assert_eq!(texts(&segs), vec!["丁", "乙"]);
    }

    #[test]
    fn lock_can_span_more_than_max_word_len() {
        let locks = [Lock {
            raw: 0..3,
            text: "一二三".into(),
        }];
        let spans = zh_run(&["ㄧˉ", "ㄦˋ", "ㄙㄢˉ"]);
        let segs = Decoder::default().decode(&spans, &MemLexicon::default(), &locks);
        assert_eq!(texts(&segs), vec!["一二三"]);
        assert_eq!(segs[0].syllables.len(), 3);
        assert!(segs[0].locked);
    }

    #[test]
    fn misaligned_and_overlapping_locks_are_ignored() {
        let lex = lex("感\tㄍㄢˇ\t5\n");
        let spans = zh_run(&["ㄍㄢˇ", "ㄍㄢˇ"]);

        let misaligned = [Lock {
            raw: 0..5,
            text: "X".into(),
        }];
        let segs = Decoder::default().decode(&spans, &lex, &misaligned);
        assert_eq!(texts(&segs), vec!["感", "感"]);

        let overlapping = [
            Lock {
                raw: 0..2,
                text: "AB".into(),
            },
            Lock {
                raw: 1..2,
                text: "X".into(),
            },
        ];
        let segs = Decoder::default().decode(&spans, &lex, &overlapping);
        assert_eq!(texts(&segs), vec!["AB"]);
    }

    #[test]
    fn changing_locks_invalidates_cache() {
        let lex = lex("感\tㄍㄢˇ\t5\n敢\tㄍㄢˇ\t3\n");
        let spans = zh_run(&["ㄍㄢˇ", "ㄍㄢˇ"]);
        let mut dec = Decoder::default();
        assert_eq!(texts(&dec.decode(&spans, &lex, &[])), vec!["感", "感"]);

        let locks = [Lock {
            raw: 1..2,
            text: "敢".into(),
        }];
        assert_eq!(texts(&dec.decode(&spans, &lex, &locks)), vec!["感", "敢"]);
    }

    #[test]
    fn candidates_at_lists_longer_words_first() {
        let lex = lex("甲乙\tㄐㄧㄚˇ ㄧˇ\t3\n甲\tㄐㄧㄚˇ\t5\n假\tㄐㄧㄚˇ\t2\n");
        let spans = zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]);
        let cands = Decoder::default().candidates_at(&spans, &lex, 0);

        let got: Vec<(&str, usize, Range<usize>)> = cands
            .iter()
            .map(|c| (c.text.as_str(), c.syllables, c.raw.clone()))
            .collect();
        assert_eq!(
            got,
            vec![("甲乙", 2, 0..2), ("甲", 1, 0..1), ("假", 1, 0..1)]
        );
    }

    #[test]
    fn candidates_at_falls_back_and_rejects_non_zhuyin_positions() {
        let lex = lex("甲\tㄐㄧㄚˇ\t1\n");
        let mut spans = zh_run(&["ㄐㄧㄚˇ", "ㄧˇ"]);
        spans.push(Span {
            start: 2,
            end: 7,
            kind: SpanKind::English("hello".into()),
        });
        let dec = Decoder::default();

        let cands = dec.candidates_at(&spans, &lex, 1);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].text, "ㄧˇ");

        assert!(dec.candidates_at(&spans, &lex, 2).is_empty());
        assert!(dec.candidates_at(&spans, &lex, 99).is_empty());
    }
}
