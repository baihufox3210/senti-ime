use super::*;
use crate::lexicon::BOUNDARY;

const REPEAT_COST: f32 = 4.0;
const WINDOW_SEGMENTS: usize = 3;
const WINDOW_SYLLABLES: usize = 5;
const WINDOW_NBEST: usize = 32;
const NEAR_TIE: f32 = 0.5;
const WINDOW_PER_SHAPE: usize = 2;
const WINDOW_MAX_DELTA: f32 = 12.0;

pub(super) struct WindowEdit {
    pub(super) key: f32,
    pub(super) delta: f32,
    pub(super) text: String,
    pub(super) alts: Vec<WordEdit>,
}

fn before_window(s: &CtxState, i: usize) -> Before<'_> {
    match i.checked_sub(1).map(|h| &s.segments[h]) {
        None if s.decoder.lead().is_empty() => Before::Nothing,
        None => Before::Text(s.decoder.lead()),
        Some(g) if g.kind == SegKind::Zh => Before::Word(&g.text),
        Some(_) => Before::Nothing,
    }
}

fn after_window(s: &CtxState, j: usize) -> Option<&str> {
    match s.segments.get(j + 1) {
        None => Some(BOUNDARY),
        Some(g) if g.kind != SegKind::Zh => Some(BOUNDARY),
        Some(g) if g.locked || g.auto_corrected => None,
        Some(g) => Some(g.text.as_str()),
    }
}

pub(super) fn window_edits(s: &CtxState, lex: &dyn Lexicon, parts: &[String]) -> Vec<WindowEdit> {
    let segs = &s.segments;
    let editable = |g: &Segment| g.kind == SegKind::Zh && !g.pending && !g.locked;
    let mut out: Vec<WindowEdit> = Vec::new();
    for i in 0..segs.len() {
        let mut ends = Vec::new();
        let mut syllables = 0;
        for (j, g) in segs.iter().enumerate().take(i + WINDOW_SEGMENTS).skip(i) {
            if !editable(g) {
                break;
            }
            syllables += g.syllables.len();
            if syllables > WINDOW_SYLLABLES {
                break;
            }
            ends.push((j, syllables));
        }
        let Some(&(last, _)) = ends.last() else {
            continue;
        };
        let raw = segs[i].raw.start..segs[last].raw.end;
        let spans: Vec<Span> = s
            .spans
            .iter()
            .filter(|sp| sp.start >= raw.start && sp.end <= raw.end)
            .cloned()
            .collect();
        let before = before_window(s, i);
        let prefixes = s.decoder.prefixes(&spans, lex, before);
        for (j, syllables) in ends {
            let next = after_window(s, j);
            let paths = prefixes.nbest(syllables, WINDOW_NBEST, next);
            let shown: String = parts[i..=j].concat();
            let Some(base) = s
                .decoder
                .path_cost(&segs[i..=j], lex, before, next)
                .or_else(|| {
                    paths
                        .iter()
                        .find(|(_, p)| {
                            p.iter().map(|g| g.text.as_str()).collect::<String>() == shown
                        })
                        .map(|(c, _)| *c)
                })
                .or_else(|| paths.first().map(|(c, _)| *c))
            else {
                continue;
            };
            let faithful = |p: &[Segment]| {
                p.iter()
                    .all(|g| g.kind != SegKind::Zh || lex.reads_as_typed(&g.text, &g.syllables))
            };
            let floor = if faithful(&segs[i..=j]) {
                None
            } else {
                paths
                    .iter()
                    .filter(|(_, p)| faithful(p))
                    .map(|(c, _)| *c)
                    .reduce(f32::min)
            };
            let head: String = parts[..i].concat();
            let tail: String = parts[j + 1..].concat();
            let inner: Vec<usize> = segs[i..j].iter().map(|g| g.raw.end).collect();
            let mut shapes: Vec<(Vec<usize>, f32, usize)> = Vec::new();
            for (cost, path) in paths {
                let alt: String = path.iter().map(|g| g.text.as_str()).collect();
                let delta = match floor {
                    Some(f) if faithful(&path) => cost - f,
                    _ => cost - base,
                };
                if alt == shown || delta > WINDOW_MAX_DELTA {
                    continue;
                }
                let retoned = path.iter().any(|g| {
                    g.syllables.len() == 1
                        && !segs[i..=j]
                            .iter()
                            .any(|o| o.raw == g.raw && o.text == g.text)
                        && !lex.reads_as_typed(&g.text, &g.syllables)
                });
                if retoned {
                    continue;
                }
                if !inner.is_empty()
                    && inner
                        .iter()
                        .all(|&cut| path.iter().any(|g| g.raw.end == cut))
                {
                    continue;
                }
                let shape: Vec<usize> = path.iter().map(|g| g.syllables.len()).collect();
                let (lead, seen) = match shapes.iter_mut().find(|(sh, _, _)| *sh == shape) {
                    Some((_, lead, n)) => {
                        *n += 1;
                        (*lead, *n - 1)
                    }
                    None => {
                        shapes.push((shape, delta, 1));
                        (delta, 0)
                    }
                };
                let tied = delta - lead <= NEAR_TIE;
                if !tied && seen >= WINDOW_PER_SHAPE {
                    continue;
                }
                let repeat = if tied { 0 } else { seen };
                out.push(WindowEdit {
                    key: delta.max(0.0) + repeat as f32 * REPEAT_COST,
                    delta,
                    text: format!("{head}{alt}{tail}"),
                    alts: path.into_iter().map(|g| (g.raw, g.text)).collect(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.key.total_cmp(&b.key));
    let mut seen = HashSet::new();
    out.retain(|e| seen.insert(e.text.clone()));
    out
}
