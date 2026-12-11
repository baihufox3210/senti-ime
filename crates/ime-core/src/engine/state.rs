use super::*;

#[derive(Debug, Clone)]
pub(super) struct Override {
    pub(super) text: String,
    pub(super) locked: bool,
    pub(super) auto: bool,
}

#[derive(Debug, Clone)]
pub(super) struct CandMode {
    pub(super) items: Vec<Candidate>,
    pub(super) selected: usize,
}

pub(super) type WordEdit = (Range<usize>, String);

#[derive(Debug, Clone)]
pub(super) struct AutoEdit {
    pub(super) added: Vec<Range<usize>>,
    pub(super) original: Vec<(Range<usize>, String)>,
}

pub(super) fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

#[derive(Default)]
pub(super) struct CtxState {
    pub(super) program: String,
    pub(super) caps: u32,
    pub(super) raw: Vec<RawKey>,
    pub(super) cursor: usize,
    pub(super) stops: Vec<usize>,
    pub(super) spans: Vec<Span>,
    pub(super) overrides: HashMap<(usize, usize), Override>,
    pub(super) segments: Vec<Segment>,
    pub(super) generation: u64,
    pub(super) ghost: Option<String>,
    pub(super) ghost_breaks: Vec<usize>,
    pub(super) cand: Option<CandMode>,
    pub(super) context: ContextBuffer,
    pub(super) last_auto: Option<AutoEdit>,
    pub(super) job_alts: Vec<Option<Vec<WordEdit>>>,
    pub(super) refined: u8,
    pub(super) decoder: Decoder,
    pub(super) last_used: u64,
}

impl CtxState {
    pub(super) fn disabled(&self) -> bool {
        self.caps & caps::PASSWORD != 0
    }

    pub(super) fn ctrl_punct(&self, key: &KeyEvent) -> Option<char> {
        let ch = key.ch?;
        if key.mods & mods::CTRL == 0 || key.mods & (mods::ALT | mods::SUPER) != 0 {
            return None;
        }
        if ch == '[' && self.caps & caps::TERMINAL != 0 {
            return None;
        }
        punct::fullwidth(ch)
    }

    pub(super) fn record(&self) -> bool {
        self.caps & (caps::PASSWORD | caps::SENSITIVE | caps::TERMINAL) == 0
    }

    pub(super) fn words(&self, segments: &[Segment]) -> Vec<String> {
        segments
            .iter()
            .filter(|g| g.kind == SegKind::Zh && !g.pending)
            .map(|g| self.seg_text(g))
            .filter(|t| !t.is_empty() && !t.chars().any(|c| c.is_ascii()) && !is_zhuyin_text(t))
            .collect()
    }

    pub(super) fn learned_words(&self, lex: &dyn Lexicon) -> Vec<(String, String)> {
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

    pub(super) fn meta(&self) -> (String, bool) {
        (self.program.clone(), self.record())
    }

    pub(super) fn at_end(&self) -> bool {
        self.cursor == self.raw.len()
    }

    pub(super) fn text(&self) -> String {
        self.segments.iter().map(|g| self.seg_text(g)).collect()
    }

    pub(super) fn seg_text(&self, g: &Segment) -> String {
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

    pub(super) fn insert_key(&mut self, key: RawKey) {
        let at = self.cursor;
        self.reshape_overrides(at, at, 1);
        self.raw.insert(at, key);
        self.cursor += 1;
    }

    pub(super) fn remove_keys(&mut self, r: Range<usize>) {
        let n = r.len();
        self.reshape_overrides(r.start, r.end, -(n as isize));
        self.raw.drain(r.clone());
        if self.cursor >= r.end {
            self.cursor -= n;
        } else if self.cursor > r.start {
            self.cursor = r.start;
        }
    }

    pub(super) fn shows_char(&self, sp: &Span) -> bool {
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

    pub(super) fn deletion(&self, at: usize, before: bool) -> Range<usize> {
        self.zh_spans()
            .find(|sp| if before { sp.end == at } else { sp.start == at })
            .filter(|sp| self.shows_char(sp))
            .map_or(if before { at - 1..at } else { at..at + 1 }, |sp| {
                sp.start..sp.end
            })
    }

    pub(super) fn reshape_overrides(&mut self, lo: usize, hi: usize, delta: isize) {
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

    pub(super) fn split_override(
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

    pub(super) fn prev_stop(&self) -> usize {
        self.stops
            .iter()
            .rev()
            .find(|&&p| p < self.cursor)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn next_stop(&self) -> usize {
        self.stops
            .iter()
            .find(|&&p| p > self.cursor)
            .copied()
            .unwrap_or(self.raw.len())
    }

    pub(super) fn locks(&self, include_auto: bool) -> Vec<Lock> {
        self.overrides
            .iter()
            .filter(|(_, o)| include_auto || o.locked)
            .map(|(&(b, e), o)| Lock {
                raw: b..e,
                text: o.text.clone(),
            })
            .collect()
    }

    pub(super) fn clear_overlapping(&mut self, r: &Range<usize>, keep_locked: bool) {
        self.overrides
            .retain(|&(b, e), o| !overlaps(&(b..e), r) || (keep_locked && o.locked));
    }

    pub(super) fn zh_spans(&self) -> impl Iterator<Item = &Span> {
        self.spans
            .iter()
            .filter(|sp| matches!(sp.kind, SpanKind::Zhuyin(_)))
    }

    pub(super) fn en_word(&self, at: impl Fn(&Segment) -> bool) -> Option<&Segment> {
        self.segments.iter().find(|g| {
            g.kind == SegKind::En && g.text.chars().any(|c| c.is_ascii_alphabetic()) && at(g)
        })
    }

    pub(super) fn pending_letter_run(&self) -> Option<Range<usize>> {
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

    pub(super) fn zhuyin_of(&self, r: &Range<usize>) -> String {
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

    pub(super) fn bind_into_word(&self, c: &Candidate) -> (Range<usize>, String) {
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

    pub(super) fn seg_before_cursor(&self, pred: impl Fn(&Segment) -> bool) -> Option<usize> {
        self.segments
            .iter()
            .rposition(|g| g.raw.start < self.cursor && pred(g))
    }

    pub(super) fn cursor_chars_in(&self, g: &Segment, text: &str) -> usize {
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
