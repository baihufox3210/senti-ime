use super::*;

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

pub(super) fn known_cost(segs: &[Segment], lex: &dyn Lexicon, cfg: &DecodeConfig) -> Option<f32> {
    segs.iter()
        .map(|g| {
            lex.lookup(&g.syllables)
                .into_iter()
                .find(|e| e.text == g.text)
                .map(|e| e.cost + cfg.segment_penalty)
        })
        .sum()
}

pub(super) fn window_edits(s: &CtxState, lex: &dyn Lexicon, parts: &[String]) -> Vec<WindowEdit> {
    let segs = &s.segments;
    let cfg = s.decoder.config();
    let editable = |g: &Segment| g.kind == SegKind::Zh && !g.pending && !g.locked;
    let mut out: Vec<WindowEdit> = Vec::new();
    for i in 0..segs.len() {
        let mut syllables = 0;
        for j in i..segs.len().min(i + WINDOW_SEGMENTS) {
            if !editable(&segs[j]) {
                break;
            }
            syllables += segs[j].syllables.len();
            if syllables > WINDOW_SYLLABLES {
                break;
            }
            let raw = segs[i].raw.start..segs[j].raw.end;
            let spans: Vec<Span> = s
                .spans
                .iter()
                .filter(|sp| sp.start >= raw.start && sp.end <= raw.end)
                .cloned()
                .collect();
            let paths = s.decoder.nbest_scored(&spans, lex, &[], WINDOW_NBEST);
            let shown: String = parts[i..=j].concat();
            let Some(base) = known_cost(&segs[i..=j], lex, cfg)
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
            let head: String = parts[..i].concat();
            let tail: String = parts[j + 1..].concat();
            let inner: Vec<usize> = segs[i..j].iter().map(|g| g.raw.end).collect();
            let mut shapes: Vec<(Vec<usize>, f32, usize)> = Vec::new();
            for (cost, path) in paths {
                let alt: String = path.iter().map(|g| g.text.as_str()).collect();
                let delta = cost - base;
                if alt == shown || delta > WINDOW_MAX_DELTA {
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
