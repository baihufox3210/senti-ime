use super::*;

pub(super) struct Ghost {
    pub(super) text: String,
    pub(super) breaks: Vec<usize>,
    pub(super) kind: GhostKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum GhostKind {
    Phrase,
    Word,
    #[cfg_attr(not(feature = "llama"), allow(dead_code))]
    Model,
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct GhostSource {
    pub(super) shown: usize,
    pub(super) exact: usize,
    pub(super) partial: usize,
    pub(super) first: usize,
    pub(super) saved_chars: usize,
    pub(super) saved_keys: usize,
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct GhostTally {
    pub(super) sentences: usize,
    pub(super) chars: usize,
    pub(super) keys: usize,
    pub(super) asked: usize,
    pub(super) presses: usize,
    pub(super) phrase: GhostSource,
    pub(super) word: GhostSource,
    pub(super) model: GhostSource,
}

impl GhostTally {
    pub(super) fn sentence(
        &mut self,
        want: &[(char, usize)],
        mut ghost_at: impl FnMut(&str) -> Option<Ghost>,
    ) -> usize {
        let mut saved = 0;
        self.sentences += 1;
        self.chars += want.len();
        self.keys += want.iter().map(|&(_, k)| k).sum::<usize>();
        let mut i = 1;
        while i < want.len() {
            self.asked += 1;
            let typed: String = want[..i].iter().map(|&(c, _)| c).collect();
            let Some(ghost) = ghost_at(&typed) else {
                i += 1;
                continue;
            };
            let text: Vec<char> = ghost.text.chars().collect();
            let m = text
                .iter()
                .zip(&want[i..])
                .take_while(|(a, (b, _))| *a == b)
                .count();
            let src = match ghost.kind {
                GhostKind::Phrase => &mut self.phrase,
                GhostKind::Word => &mut self.word,
                GhostKind::Model => &mut self.model,
            };
            src.shown += 1;
            src.first += usize::from(m > 0);
            let (take, presses) = if m == text.len() {
                src.exact += 1;
                (m, 1)
            } else {
                let words = ghost.breaks.iter().take_while(|&&b| b <= m).count();
                let take = ghost.breaks[..words].last().copied().unwrap_or(0);
                src.partial += usize::from(take > 0);
                (take, words)
            };
            if take == 0 {
                i += 1;
                continue;
            }
            let keys: usize = want[i..i + take].iter().map(|&(_, k)| k).sum();
            let net = keys.saturating_sub(presses);
            src.saved_chars += take;
            src.saved_keys += net;
            self.presses += presses;
            saved += net;
            i += take;
        }
        saved
    }
}

pub(super) struct GhostOpts {
    pub(super) phrases: bool,
    pub(super) model: bool,
    pub(super) complete: Option<f32>,
    pub(super) complete_first: bool,
    pub(super) first: Option<usize>,
    pub(super) out: Option<String>,
}

#[cfg(feature = "llama")]
pub(super) type ModelGhost = ime_predictor::Predictor;
#[cfg(not(feature = "llama"))]
pub(super) type ModelGhost = std::convert::Infallible;

#[cfg(feature = "llama")]
pub(super) fn model_ghost(predictor: &mut ModelGhost, context: &str, typed: &str) -> Option<Ghost> {
    let res = predictor.run(&ime_core::llm::LlmJob {
        ctx: 0,
        generation: 0,
        context: context.to_string(),
        candidates: vec![typed.to_string()],
        costs: vec![None],
        want_prediction: true,
        completion: None,
    });
    res.ghost.map(|text| Ghost {
        text,
        breaks: res.ghost_breaks,
        kind: GhostKind::Model,
    })
}

#[cfg(feature = "llama")]
pub(super) fn confirm_completion(
    predictor: &mut ModelGhost,
    context: &str,
    shown: &str,
    hint: &CompletionHint,
) -> bool {
    predictor.confirms_completion(context, shown, hint)
}

#[cfg(not(feature = "llama"))]
pub(super) fn confirm_completion(
    never: &mut ModelGhost,
    _: &str,
    _: &str,
    _: &CompletionHint,
) -> bool {
    match *never {}
}

#[cfg(not(feature = "llama"))]
pub(super) fn model_ghost(never: &mut ModelGhost, _: &str, _: &str) -> Option<Ghost> {
    match *never {}
}

pub(super) const PERSONAL_BOOST: f32 = 0.5;
pub(super) const WORD_KEYS_PER_SYLLABLE: f32 = 3.0;
pub(super) const WORD_ATTENTION: f32 = 0.5;
pub(super) const WORD_TAIL_CHARS: usize = 3;

pub(super) fn word_ghost(
    lex: &MemLexicon,
    context: &str,
    readings: &HashMap<String, Vec<Syllable>>,
    typed: &str,
    min_conf: f32,
    confirm: &mut dyn FnMut(&str, &str, &CompletionHint) -> Option<bool>,
) -> Option<Ghost> {
    use ime_core::Lexicon as _;
    let chars: Vec<char> = typed.chars().collect();
    let hint = (1..=WORD_TAIL_CHARS.min(chars.len()))
        .filter_map(|k| {
            let tail: String = chars[chars.len() - k..].iter().collect();
            let syls: Option<Vec<Syllable>> = tail
                .chars()
                .map(|c| {
                    readings
                        .get(&c.to_string())
                        .and_then(|r| r.first().copied())
                })
                .collect();
            let best = lex
                .completions(
                    &syls?,
                    &format!(
                        "{context}{}",
                        chars[..chars.len() - k].iter().collect::<String>()
                    ),
                    8,
                )
                .into_iter()
                .find(|c| c.text.starts_with(&tail))?;
            let saved = best.extra as f32 * WORD_KEYS_PER_SYLLABLE - 1.0;
            (best.conf >= min_conf && best.conf * saved > WORD_ATTENTION).then(|| CompletionHint {
                rest: best.text.chars().skip(k).collect(),
                conf: best.conf,
            })
        })
        .max_by(|a, b| a.conf.total_cmp(&b.conf))?;
    confirm(context, typed, &hint)
        .unwrap_or(true)
        .then(|| Ghost {
            text: hint.rest,
            breaks: Vec::new(),
            kind: GhostKind::Word,
        })
}

pub(super) fn ghost_replay(ime: &Ime, opts: GhostOpts) -> CliResult<ExitCode> {
    use ime_core::phrases::PhraseBook;
    if opts.model && !cfg!(feature = "llama") {
        return Err(
            "評估模型的幽靈文字需要以 llama 功能編譯：cargo run -p ime-cli --features llama（或加 --no-model 只評估常用片語）"
                .into(),
        );
    }
    if !opts.phrases && !opts.model && opts.complete.is_none() {
        return Err("--no-phrases 和 --no-model 不能同時使用（除非加 --complete）".into());
    }
    let events = open_history()?.events()?;
    let readings = ime.lex.word_readings();
    #[cfg(feature = "llama")]
    let mut predictor = if opts.model {
        Some(load_predictor()?)
    } else {
        None
    };
    #[cfg(not(feature = "llama"))]
    let mut predictor: Option<ModelGhost> = None;
    let mut tally = GhostTally::default();
    let mut skipped = 0usize;
    let mut rows = String::new();
    let mut seen: Vec<String> = Vec::new();
    let mut counts: HashMap<String, f32> = HashMap::new();
    let mut last: HashMap<String, (u64, String)> = HashMap::new();
    let started = std::time::Instant::now();

    for (ts, ev) in events {
        let HistoryEvent::Committed { program, words } = ev else {
            continue;
        };
        let want = words.concat();
        let personal = {
            (!counts.is_empty()).then(|| {
                ime.lex.with_boost(
                    counts
                        .iter()
                        .map(|(w, &n): (&String, &f32)| (w.clone(), n.ln_1p() * PERSONAL_BOOST))
                        .collect(),
                )
            })
        };
        let lex_now: &MemLexicon = personal.as_ref().unwrap_or(&ime.lex);
        for w in &words {
            *counts.entry(w.clone()).or_default() += 1.0;
        }
        let book = if opts.phrases {
            PhraseBook::new(&seen)
        } else {
            PhraseBook::default()
        };
        seen.push(want.clone());
        if want.chars().count() < 2 {
            continue;
        }
        let Some(keys) = char_keys(&words, &readings) else {
            skipped += 1;
            continue;
        };
        let context = last
            .get(&program)
            .filter(|(at, _)| ts.saturating_sub(*at) <= REPLAY_CONTEXT_SECS)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let chars: Vec<(char, usize)> = want.chars().zip(keys).collect();
        let saved = tally.sentence(&chars, |typed| {
            if let Some(text) = book.predict(&format!("{context}{typed}")) {
                return Some(Ghost {
                    text,
                    breaks: Vec::new(),
                    kind: GhostKind::Phrase,
                });
            }
            let word = |pred: &mut Option<ModelGhost>| {
                let min = opts.complete?;
                word_ghost(lex_now, &context, &readings, typed, min, &mut |c, t, h| {
                    Some(confirm_completion(pred.as_mut()?, c, t, h))
                })
            };
            if opts.complete_first
                && let Some(g) = word(&mut predictor)
            {
                return Some(g);
            }
            let from_model = predictor
                .as_mut()
                .and_then(|p| model_ghost(p, &context, typed));
            from_model.or_else(|| word(&mut predictor))
        });
        let total: usize = chars.iter().map(|&(_, k)| k).sum();
        rows.push_str(&format!("{saved}\t{total}\n"));
        last.insert(program, (ts, want));
        if opts.first.is_some_and(|n| tally.sentences >= n) {
            break;
        }
    }

    let t = &tally;
    if t.asked == 0 {
        return Err("輸入紀錄裡沒有可評估的句子".into());
    }
    let pct = |a: usize, b: usize| a as f64 * 100.0 / b.max(1) as f64;
    let mut out = BufWriter::new(io::stdout().lock());
    let threshold = {
        #[cfg(feature = "llama")]
        {
            predictor.as_ref().map(|p| {
                let c = p.config();
                format!(
                    "，模型門檻 {}、最多 {} 字",
                    c.ghost_min_prob, c.ghost_max_chars
                )
            })
        }
        #[cfg(not(feature = "llama"))]
        {
            None::<String>
        }
    };
    writeln!(
        out,
        "幽靈文字{}：{} 句、{} 字、{} 鍵，詢問 {} 次，平均每次 {:.1} ms，找不到讀音而略過 {skipped} 句",
        threshold.unwrap_or_default(),
        t.sentences,
        t.chars,
        t.keys,
        t.asked,
        started.elapsed().as_secs_f64() * 1000.0 / t.asked as f64
    )?;
    for (label, src, on) in [
        ("常用片語", &t.phrase, opts.phrases),
        ("語言模型", &t.model, opts.model),
        ("詞中補全", &t.word, opts.complete.is_some()),
    ] {
        if !on {
            continue;
        }
        let useless = src.shown - src.exact - src.partial;
        let (lo, hi) = bench::wilson(src.exact, src.shown);
        writeln!(
            out,
            "  {label}：顯示 {}/{}（{:.1}%）；整段正確 {:.1}%（95% 信賴區間 {lo:.1}–{hi:.1}），只有前幾個詞正確 {:.1}%，首字正確 {:.1}%；省 {} 字、{} 鍵；無用提示 {useless} 次（每百字 {:.1} 次）",
            src.shown,
            t.asked,
            pct(src.shown, t.asked),
            pct(src.exact, src.shown),
            pct(src.partial, src.shown),
            pct(src.first, src.shown),
            src.saved_chars,
            src.saved_keys,
            pct(useless, t.chars)
        )?;
    }
    let saved_chars = t.phrase.saved_chars + t.word.saved_chars + t.model.saved_chars;
    let saved_keys = t.phrase.saved_keys + t.word.saved_keys + t.model.saved_keys;
    let useless: usize = [&t.phrase, &t.word, &t.model]
        .iter()
        .map(|s| s.shown - s.exact - s.partial)
        .sum();
    writeln!(
        out,
        "合計：省下 {saved_chars}/{} 字（{:.1}%）、淨省 {saved_keys}/{} 鍵（{:.1}%，已扣掉接受用的 {} 次右鍵）；無用提示每百字 {:.1} 次",
        t.chars,
        pct(saved_chars, t.chars),
        t.keys,
        pct(saved_keys, t.keys),
        t.presses,
        pct(useless, t.chars)
    )?;
    out.flush()?;
    if let Some(path) = opts.out {
        std::fs::write(path, rows)?;
    }
    Ok(ExitCode::SUCCESS)
}
