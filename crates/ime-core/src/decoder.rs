use crate::lexicon::{BOUNDARY, Entry, Lexicon, bigram_after};
use crate::segment::{Span, SpanKind};
use crate::syllable::Syllable;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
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
    lead: String,
}

impl Decoder {
    pub fn new(cfg: DecodeConfig) -> Self {
        Decoder {
            cfg,
            runs: Vec::new(),
            lead: String::new(),
        }
    }

    pub fn set_lead(&mut self, lead: &str) {
        self.lead = lead.to_owned();
    }

    pub fn lead(&self) -> &str {
        &self.lead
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
        for (gi, group) in spans.chunk_by(|a, b| is_zh(a) == is_zh(b)).enumerate() {
            if !is_zh(&group[0]) {
                out.extend(group.iter().filter_map(english_segment));
                continue;
            }
            if self.runs.len() == run_idx {
                self.runs.push(RunCache::default());
            }
            let lead = if gi == 0 { self.lead.as_str() } else { "" };
            out.extend(self.runs[run_idx].decode(group, lex, &self.cfg, locks, lead));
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
        let mut seen: HashSet<String> = HashSet::new();
        for len in (1..=max_len).rev() {
            let seg = &syls[..len];
            if !lex.has_prefix(seg) {
                continue;
            }
            let raw = spans[i].start..spans[i + len - 1].end;
            for e in lex.lookup(seg) {
                if seen.insert(e.text.clone()) {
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

    pub fn candidates_ending_at(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        raw_end: usize,
    ) -> Vec<Candidate> {
        let Some(j) = spans.iter().position(|s| s.end == raw_end && is_zh(s)) else {
            return Vec::new();
        };
        let first = spans[..j]
            .iter()
            .rposition(|s| !is_zh(s))
            .map_or(0, |p| p + 1);
        let syls: Vec<Syllable> = spans[first..=j].iter().filter_map(zh_syllable).collect();
        let m = syls.len();
        let max_len = lex.max_word_len().min(m);

        let mut out: Vec<Candidate> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for len in (1..=max_len).rev() {
            let raw = spans[j + 1 - len].start..spans[j].end;
            for e in lex.lookup(&syls[m - len..]) {
                if seen.insert(e.text.clone()) {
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
                text: syls[m - 1].to_string(),
                raw: spans[j].start..spans[j].end,
                syllables: 1,
                cost: self.cfg.unknown_syllable_cost,
            });
        }
        out
    }

    pub fn nbest(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        locks: &[Lock],
        k: usize,
    ) -> Vec<Vec<Segment>> {
        self.nbest_scored(spans, lex, locks, k)
            .into_iter()
            .map(|(_, sent)| sent)
            .collect()
    }

    pub fn nbest_scored(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        locks: &[Lock],
        k: usize,
    ) -> Vec<(f32, Vec<Segment>)> {
        self.nbest_between(
            spans,
            lex,
            locks,
            k,
            Before::lead(&self.lead),
            Some(BOUNDARY),
        )
    }

    pub fn nbest_between(
        &self,
        spans: &[Span],
        lex: &dyn Lexicon,
        locks: &[Lock],
        k: usize,
        before: Before,
        next: Option<&str>,
    ) -> Vec<(f32, Vec<Segment>)> {
        if k == 0 {
            return Vec::new();
        }
        let groups: Vec<&[Span]> = spans.chunk_by(|a, b| is_zh(a) == is_zh(b)).collect();
        let last = groups.len().saturating_sub(1);
        let mut parts: Vec<Vec<Path>> = Vec::new();
        for (gi, group) in groups.into_iter().enumerate() {
            if is_zh(&group[0]) {
                let before = if gi == 0 { before } else { Before::Nothing };
                let next = if gi == last { next } else { Some(BOUNDARY) };
                parts.push(run_nbest(group, lex, &self.cfg, locks, k, before, next));
            } else {
                parts.push(vec![Path {
                    cost: 0.0,
                    segments: group.iter().filter_map(english_segment).collect(),
                }]);
            }
        }
        combine(&parts, k)
    }

    pub fn prefixes<'a>(
        &self,
        spans: &[Span],
        lex: &'a dyn Lexicon,
        before: Before<'a>,
    ) -> Prefixes<'a> {
        let items = run_items(spans);
        let syls: Vec<Syllable> = items.iter().map(|x| x.0).collect();
        let mut lattice = Lattice::default();
        lattice.extend(&syls, &[], 0, lex, &self.cfg, before);
        Prefixes {
            lattice,
            items,
            syls,
            lex,
            before,
        }
    }

    pub fn path_cost(
        &self,
        segs: &[Segment],
        lex: &dyn Lexicon,
        before: Before,
        next: Option<&str>,
    ) -> Option<f32> {
        let mut total = 0.0;
        let mut prev: Option<&str> = None;
        for g in segs {
            let cost = lex
                .lookup(&g.syllables)
                .into_iter()
                .find(|e| e.text == g.text)?
                .cost;
            let bonus = match prev {
                Some(p) => lex.bigram(p, &g.text),
                None => before.bonus(lex, &g.text),
            };
            total += cost + self.cfg.segment_penalty - bonus;
            prev = Some(&g.text);
        }
        if let (Some(p), Some(w)) = (prev, next) {
            total -= lex.bigram(p, w);
        }
        Some(total)
    }
}

const SPAN_ENTRIES: usize = 16;
const BEAM: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Before<'a> {
    Nothing,
    Word(&'a str),
    Text(&'a str),
}

impl<'a> Before<'a> {
    fn lead(text: &'a str) -> Self {
        if text.is_empty() {
            Before::Nothing
        } else {
            Before::Text(text)
        }
    }

    fn bonus(self, lex: &dyn Lexicon, next: &str) -> f32 {
        match self {
            Before::Nothing => lex.bigram(BOUNDARY, next),
            Before::Word(w) => lex.bigram(w, next),
            Before::Text(t) => bigram_after(lex, t, next),
        }
    }

    fn cap(self) -> Option<f32> {
        Some(f32::INFINITY)
    }
}

pub struct Prefixes<'a> {
    lattice: Lattice,
    items: Vec<(Syllable, usize, usize)>,
    syls: Vec<Syllable>,
    lex: &'a dyn Lexicon,
    before: Before<'a>,
}

impl Prefixes<'_> {
    pub fn nbest(
        &self,
        syllables: usize,
        k: usize,
        next: Option<&str>,
    ) -> Vec<(f32, Vec<Segment>)> {
        let n = syllables.min(self.syls.len());
        self.lattice
            .kbest(&self.items, &self.syls[..n], self.lex, self.before, next, k)
            .into_iter()
            .map(|p| (p.cost, p.segments))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct RunLock {
    start: usize,
    end: usize,
    text: String,
}

#[derive(Debug, Clone)]
struct Node {
    from: usize,
    entry: usize,
    cost: f32,
    locked: bool,
    span: usize,
    best: f32,
    count: usize,
    back: usize,
    cap: Option<f32>,
}

impl Node {
    fn beats(&self, best: f32, count: usize) -> bool {
        better(self.best, self.count, best, count)
    }
}

fn better(cost: f32, count: usize, best: f32, best_count: usize) -> bool {
    cost < best - EPS || ((cost - best).abs() <= EPS && count < best_count)
}

struct Order {
    any: usize,
    plain: Option<usize>,
    capped: Vec<usize>,
}

impl Order {
    fn new(nodes: &[Node]) -> Order {
        let pick = |it: &mut dyn Iterator<Item = usize>| {
            it.fold(None, |acc: Option<usize>, i| match acc {
                Some(b) if !nodes[i].beats(nodes[b].best, nodes[b].count) => Some(b),
                _ => Some(i),
            })
        };
        let any = pick(&mut (0..nodes.len())).unwrap_or(0);
        let plain = pick(&mut (0..nodes.len()).filter(|&i| nodes[i].cap.is_none()));
        let mut capped: Vec<usize> = (0..nodes.len())
            .filter(|&i| nodes[i].cap.is_some())
            .collect();
        let bound = |i: usize| nodes[i].best - nodes[i].cap.unwrap_or(0.0);
        capped.sort_by(|&a, &b| bound(a).total_cmp(&bound(b)));
        Order { any, plain, capped }
    }
}

#[derive(Debug, Default)]
struct Lattice {
    nodes: Vec<Vec<Node>>,
    spans: Vec<Vec<Vec<Entry>>>,
}

impl Lattice {
    fn text(&self, pos: usize, node: &Node) -> &str {
        if pos == 0 {
            ""
        } else {
            &self.spans[pos][node.span][node.entry].text
        }
    }

    fn link(&self, lex: &dyn Lexicon, before: Before, k: usize, prev: &Node, next: &str) -> f32 {
        if k == 0 {
            before.bonus(lex, next)
        } else if prev.cap.is_none() {
            0.0
        } else {
            lex.bigram(self.text(k, prev), next)
        }
    }

    fn tail(&self, lex: &dyn Lexicon, n: usize, node: &Node, next: Option<&str>) -> f32 {
        match next {
            Some(w) if n > 0 && node.cap.is_some() => lex.bigram(self.text(n, node), w),
            _ => 0.0,
        }
    }

    fn prune(&mut self, k: usize) {
        let v = &mut self.nodes[k];
        let Some(min) = v.iter().map(|x| x.best).min_by(f32::total_cmp) else {
            return;
        };
        v.retain(|x| x.best <= min + BEAM);
    }

    fn best_pred(
        &self,
        order: &Order,
        k: usize,
        lex: &dyn Lexicon,
        before: Before,
        next: &str,
    ) -> (usize, f32, usize) {
        let nodes = &self.nodes[k];
        let mut best = order.plain.map(|i| (i, nodes[i].best, nodes[i].count));
        for &i in &order.capped {
            let p = &nodes[i];
            let bound = p.best - p.cap.unwrap_or(0.0);
            if let Some((_, v, _)) = best
                && bound > v + EPS
            {
                break;
            }
            let v = p.best - self.link(lex, before, k, p, next);
            if best.is_none_or(|(_, bv, bc)| better(v, p.count, bv, bc)) {
                best = Some((i, v, p.count));
            }
        }
        best.unwrap_or((order.any, nodes[order.any].best, nodes[order.any].count))
    }

    #[allow(clippy::too_many_arguments)]
    fn extend(
        &mut self,
        syls: &[Syllable],
        locks: &[RunLock],
        p: usize,
        lex: &dyn Lexicon,
        cfg: &DecodeConfig,
        before: Before,
    ) {
        let n = syls.len();
        let max_len = lex.max_word_len();
        self.nodes.truncate(p + 1);
        self.spans.truncate(p + 1);
        self.nodes.resize_with(n + 1, Vec::new);
        self.spans.resize_with(n + 1, Vec::new);
        if p == 0 {
            self.nodes[0] = vec![Node {
                from: 0,
                entry: 0,
                cost: 0.0,
                locked: false,
                span: 0,
                best: 0.0,
                count: 0,
                back: usize::MAX,
                cap: before.cap(),
            }];
            self.spans[0].clear();
        }

        let mut lock_at: Vec<Option<usize>> = vec![None; n];
        for (li, l) in locks.iter().enumerate() {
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
        let lo = locks
            .iter()
            .filter(|l| l.end > p)
            .map(|l| l.start)
            .fold(p.saturating_sub(max_len.saturating_sub(1)), usize::min);

        for k in lo..n {
            self.prune(k);
            if self.nodes[k].is_empty() {
                continue;
            }
            let order = Order::new(&self.nodes[k]);

            if let Some(li) = lock_at[k] {
                let l = &locks[li];
                if l.end > p {
                    let pred = &self.nodes[k][order.any];
                    let node = Node {
                        from: k,
                        entry: 0,
                        cost: cfg.segment_penalty,
                        locked: true,
                        span: self.spans[l.end].len(),
                        best: pred.best + cfg.segment_penalty,
                        count: pred.count + 1,
                        back: order.any,
                        cap: lex.bigram_cap(&l.text),
                    };
                    self.spans[l.end].push(vec![Entry {
                        text: l.text.clone(),
                        cost: cfg.segment_penalty,
                    }]);
                    self.nodes[l.end].push(node);
                }
                continue;
            }

            for end in (k + 1)..=(k + max_len).min(next_lock[k]) {
                if end <= p {
                    continue;
                }
                if joins_pending(syls, k, end) {
                    break;
                }
                let seg = &syls[k..end];
                let prefix = lex.has_prefix(seg);
                let mut entries = if prefix { lex.lookup(seg) } else { Vec::new() };
                entries.truncate(SPAN_ENTRIES.max(cfg.max_alternatives));
                if entries.is_empty() && seg.len() == 1 {
                    entries.push(Entry {
                        text: seg[0].to_string(),
                        cost: cfg.unknown_syllable_cost,
                    });
                }
                if !entries.is_empty() {
                    let span = self.spans[end].len();
                    let made: Vec<Node> = entries
                        .iter()
                        .enumerate()
                        .map(|(entry, e)| {
                            let (back, val, count) =
                                self.best_pred(&order, k, lex, before, &e.text);
                            let cost = e.cost + cfg.segment_penalty;
                            Node {
                                from: k,
                                entry,
                                cost,
                                locked: false,
                                span,
                                best: val + cost,
                                count: count + 1,
                                back,
                                cap: lex.bigram_cap(&e.text),
                            }
                        })
                        .collect();
                    self.nodes[end].extend(made);
                    self.spans[end].push(entries);
                }
                if !prefix {
                    break;
                }
            }
        }
        self.prune(n);
    }

    fn alternatives(
        &self,
        pos: usize,
        node: &Node,
        lex: &dyn Lexicon,
        before: Before,
        max_alts: usize,
    ) -> Vec<String> {
        if max_alts == 0 {
            return Vec::new();
        }
        let prev = &self.nodes[node.from][node.back];
        let text = self.text(pos, node);
        let mut ranked: Vec<(f32, &str)> = self.spans[pos][node.span]
            .iter()
            .filter(|e| e.text != text)
            .map(|e| {
                let bonus = if node.locked {
                    0.0
                } else {
                    self.link(lex, before, node.from, prev, &e.text)
                };
                (e.cost - bonus, e.text.as_str())
            })
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        std::iter::once(text.to_string())
            .chain(ranked.into_iter().map(|(_, t)| t.to_string()))
            .take(max_alts)
            .collect()
    }

    fn segment(
        &self,
        items: &[(Syllable, usize, usize)],
        syls: &[Syllable],
        end: usize,
        node: &Node,
    ) -> Segment {
        Segment {
            text: self.text(end, node).to_string(),
            raw: items[node.from].1..items[end - 1].2,
            kind: SegKind::Zh,
            syllables: syls[node.from..end].to_vec(),
            alternatives: Vec::new(),
            pending: syls[end - 1].is_pending(),
            locked: node.locked,
            auto_corrected: false,
        }
    }

    fn best_path(
        &self,
        items: &[(Syllable, usize, usize)],
        syls: &[Syllable],
        lex: &dyn Lexicon,
        before: Before,
        max_alts: usize,
    ) -> Vec<Segment> {
        let n = syls.len();
        let last = &self.nodes[n];
        let total = |i: usize| last[i].best - self.tail(lex, n, &last[i], Some(BOUNDARY));
        let Some(mut i) = (0..last.len()).reduce(|b, i| {
            if better(total(i), last[i].count, total(b), last[b].count) {
                i
            } else {
                b
            }
        }) else {
            return Vec::new();
        };
        let mut words = Vec::new();
        let mut pos = n;
        while pos > 0 {
            let node = &self.nodes[pos][i];
            let mut seg = self.segment(items, syls, pos, node);
            seg.alternatives = self.alternatives(pos, node, lex, before, max_alts);
            words.push(seg);
            i = node.back;
            pos = node.from;
        }
        words.reverse();
        words
    }

    #[allow(clippy::too_many_arguments)]
    fn kbest(
        &self,
        items: &[(Syllable, usize, usize)],
        syls: &[Syllable],
        lex: &dyn Lexicon,
        before: Before,
        next: Option<&str>,
        k: usize,
    ) -> Vec<Path> {
        let n = syls.len();
        let mut arena: Vec<(usize, usize, usize)> = Vec::new();
        let mut heap = BinaryHeap::new();
        for (i, node) in self.nodes[n].iter().enumerate() {
            let tail = self.tail(lex, n, node, next);
            arena.push((usize::MAX, n, i));
            heap.push(Ranked {
                cost: node.best - tail,
                count: node.count,
                item: (n, i, -tail, 0usize, arena.len() - 1, true),
            });
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        let mut pops = 0;

        while let Some(Ranked { item, .. }) = heap.pop() {
            let (pos, i, g, depth, ptr, exact) = item;
            if !exact {
                let p = &self.nodes[pos][i];
                let (_, end, idx) = arena[arena[ptr].0];
                let next = self.text(end, &self.nodes[end][idx]);
                let g = g + p.cap.unwrap_or(0.0) - self.link(lex, before, pos, p, next);
                heap.push(Ranked {
                    cost: p.best + g,
                    count: p.count + depth,
                    item: (pos, i, g, depth, ptr, true),
                });
                continue;
            }
            pops += 1;
            if pops > k * NBEST_POP_FACTOR {
                break;
            }
            if pos == 0 {
                let mut segments = Vec::new();
                let mut cur = arena[ptr].0;
                while cur != usize::MAX {
                    let (parent, end, idx) = arena[cur];
                    segments.push(self.segment(items, syls, end, &self.nodes[end][idx]));
                    cur = parent;
                }
                let text: String = segments.iter().map(|g| g.text.as_str()).collect();
                if seen.insert(text) {
                    out.push(Path { cost: g, segments });
                    if out.len() == k {
                        break;
                    }
                }
                continue;
            }
            let node = &self.nodes[pos][i];
            let text = self.text(pos, node);
            for (j, p) in self.nodes[node.from].iter().enumerate() {
                let lazy = !node.locked && node.from > 0 && p.cap.is_some();
                let bonus = match () {
                    _ if node.locked => 0.0,
                    _ if lazy => p.cap.unwrap_or(0.0),
                    _ => self.link(lex, before, node.from, p, text),
                };
                let g2 = g + node.cost - bonus;
                arena.push((ptr, node.from, j));
                heap.push(Ranked {
                    cost: p.best + g2,
                    count: p.count + depth + 1,
                    item: (node.from, j, g2, depth + 1, arena.len() - 1, !lazy),
                });
            }
        }
        out
    }
}

#[derive(Debug, Default)]
struct RunCache {
    syls: Vec<Syllable>,
    lead: String,
    locks: Vec<RunLock>,
    max_len: usize,
    lattice: Lattice,
}

impl RunCache {
    fn decode(
        &mut self,
        run: &[Span],
        lex: &dyn Lexicon,
        cfg: &DecodeConfig,
        locks: &[Lock],
        lead: &str,
    ) -> Vec<Segment> {
        let items = run_items(run);
        let syls: Vec<Syllable> = items.iter().map(|x| x.0).collect();
        let max_len = lex.max_word_len();
        let run_locks = map_locks(&items, locks);

        let p = if self.max_len == max_len
            && self.locks == run_locks
            && self.lead == lead
            && !self.lattice.nodes.is_empty()
        {
            self.syls
                .iter()
                .zip(&syls)
                .take_while(|(a, b)| a == b)
                .count()
        } else {
            0
        };

        let before = Before::lead(lead);
        self.lattice.extend(&syls, &run_locks, p, lex, cfg, before);
        let words = self
            .lattice
            .best_path(&items, &syls, lex, before, cfg.max_alternatives);

        self.syls = syls;
        self.lead = lead.to_owned();
        self.locks = run_locks;
        self.max_len = max_len;
        words
    }
}

fn run_items(run: &[Span]) -> Vec<(Syllable, usize, usize)> {
    run.iter()
        .filter_map(|s| zh_syllable(s).map(|y| (y, s.start, s.end)))
        .collect()
}

/// A syllable still being typed must not form a word with the finished syllables before it.
/// Otherwise words that merely start with the right sounds take over the finished text while the
/// user types: after 並 the half-typed ㄏ matches 病號, so 並 flickers to 病 (and 試試 + ㄐㄧ to
/// 是世紀). The finished text stays as decoded until the syllable is complete.
fn joins_pending(syls: &[Syllable], from: usize, end: usize) -> bool {
    end - from > 1 && syls[end - 1].is_pending()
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

struct Path {
    cost: f32,
    segments: Vec<Segment>,
}

struct Ranked<T> {
    cost: f32,
    count: usize,
    item: T,
}

impl<T> PartialEq for Ranked<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl<T> Eq for Ranked<T> {}

impl<T> PartialOrd for Ranked<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Ranked<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.count.cmp(&self.count))
    }
}

const NBEST_POP_FACTOR: usize = 64;

#[allow(clippy::too_many_arguments)]
fn run_nbest(
    run: &[Span],
    lex: &dyn Lexicon,
    cfg: &DecodeConfig,
    locks: &[Lock],
    k: usize,
    before: Before,
    next: Option<&str>,
) -> Vec<Path> {
    let items = run_items(run);
    let syls: Vec<Syllable> = items.iter().map(|x| x.0).collect();
    let run_locks = map_locks(&items, locks);
    let mut lattice = Lattice::default();
    lattice.extend(&syls, &run_locks, 0, lex, cfg, before);
    lattice.kbest(&items, &syls, lex, before, next, k)
}

fn combine(parts: &[Vec<Path>], k: usize) -> Vec<(f32, Vec<Segment>)> {
    if parts.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    let total = |idx: &[usize]| -> (f32, usize) {
        parts.iter().zip(idx).fold((0.0, 0), |(c, n), (p, &i)| {
            (c + p[i].cost, n + p[i].segments.len())
        })
    };
    let start = vec![0; parts.len()];
    let (cost, count) = total(&start);
    let mut heap = BinaryHeap::from([Ranked {
        cost,
        count,
        item: start.clone(),
    }]);
    let mut seen: HashSet<Vec<usize>> = HashSet::from([start]);
    let mut out = Vec::new();

    while let Some(Ranked {
        item: idx, cost, ..
    }) = heap.pop()
    {
        out.push((
            cost,
            parts
                .iter()
                .zip(&idx)
                .flat_map(|(p, &i)| p[i].segments.iter().cloned())
                .collect(),
        ));
        if out.len() == k {
            break;
        }
        for r in 0..parts.len() {
            if idx[r] + 1 < parts[r].len() {
                let mut next = idx.clone();
                next[r] += 1;
                if seen.insert(next.clone()) {
                    let (cost, count) = total(&next);
                    heap.push(Ranked {
                        cost,
                        count,
                        item: next,
                    });
                }
            }
        }
    }
    out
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
mod tests;
