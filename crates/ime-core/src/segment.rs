use crate::keymap::{Keymap, ZhuyinKey};
use crate::lexicon::{EnglishLexicon, Lexicon};
use crate::punct;
use crate::syllable::{Syllable, Tone};
use crate::{LangHint, RawKey};

const EPS: f32 = 1e-6;

#[derive(Debug, Clone, PartialEq)]
pub enum SpanKind {
    Zhuyin(Syllable),
    English(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: SpanKind,
}

#[derive(Debug, Clone)]
pub struct Costs {
    pub zh_syllable: f32,
    pub zh_common: f32,
    pub zh_typo: f32,
    pub typo_fix: bool,
    pub zh_pending: f32,
    pub zh_unmapped: f32,
    pub en_dict_word: f32,
    pub en_rare_word: f32,
    pub en_unknown_base: f32,
    pub en_unknown_per_char: f32,
    pub en_number_base: f32,
    pub en_number_per_char: f32,
    pub space: f32,
    pub punct: f32,
    pub en_glue: f32,
    pub zhuyin_number: f32,
    pub max_en_word: usize,
}

impl Default for Costs {
    fn default() -> Self {
        Costs {
            zh_syllable: 1.0,
            zh_common: 0.8,
            zh_typo: 2.5,
            typo_fix: false,
            zh_pending: 1.2,
            zh_unmapped: 50.0,
            en_dict_word: 0.9,
            en_rare_word: 1.5,
            en_unknown_base: 2.0,
            en_unknown_per_char: 0.9,
            en_number_base: 0.8,
            en_number_per_char: 0.1,
            space: 0.5,
            punct: 0.5,
            en_glue: 10.0,
            zhuyin_number: 3.0,
            max_en_word: 32,
        }
    }
}

impl Costs {
    fn english(&self, word: &str, chars: usize, all_digit: bool, en: &EnglishLexicon) -> f32 {
        let n = chars as f32;
        if all_digit {
            self.en_number_base + self.en_number_per_char * n
        } else if en.is_common(word) {
            self.en_dict_word
        } else if en.contains(word) {
            self.en_rare_word
        } else {
            self.en_unknown_base + self.en_unknown_per_char * n
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct State {
    cost: f32,
    count: usize,
    prev: usize,
}

struct Lattice {
    best: Vec<Option<State>>,
    back: Vec<Option<SpanKind>>,
}

impl Lattice {
    fn new(n: usize) -> Self {
        let mut best = vec![None; n + 1];
        best[0] = Some(State {
            cost: 0.0,
            count: 0,
            prev: 0,
        });
        Lattice {
            best,
            back: vec![None; n + 1],
        }
    }

    fn relax(
        &mut self,
        base: State,
        from: usize,
        end: usize,
        cost: f32,
        kind: impl FnOnce() -> SpanKind,
    ) {
        let cand = State {
            cost: base.cost + cost,
            count: base.count + 1,
            prev: from,
        };
        if is_better(&cand, self.best[end].as_ref()) {
            self.best[end] = Some(cand);
            self.back[end] = Some(kind());
        }
    }

    fn backtrack(mut self, n: usize) -> Vec<Span> {
        let mut out = Vec::new();
        let mut pos = n;
        while pos > 0 {
            let (Some(s), Some(kind)) = (self.best[pos], self.back[pos].take()) else {
                debug_assert!(false, "位置 {pos} 不可達");
                break;
            };
            match kind {
                SpanKind::English(mut word) if word.len() > 1 && word.ends_with(' ') => {
                    word.pop();
                    out.push(Span {
                        start: pos - 1,
                        end: pos,
                        kind: SpanKind::English(" ".into()),
                    });
                    out.push(Span {
                        start: s.prev,
                        end: pos - 1,
                        kind: SpanKind::English(word),
                    });
                }
                kind => out.push(Span {
                    start: s.prev,
                    end: pos,
                    kind,
                }),
            }
            pos = s.prev;
        }
        out.reverse();
        out
    }
}

fn english_neighbour(
    raw: &[RawKey],
    km: &dyn Keymap,
    zh: &dyn Lexicon,
    en: &EnglishLexicon,
    before: &Option<SpanKind>,
    end: usize,
) -> bool {
    if matches!(before, Some(SpanKind::English(w)) if w.chars().any(|c| c.is_ascii_alphabetic())) {
        return true;
    }
    let len = raw[end..]
        .iter()
        .take_while(|k| k.ch.is_ascii_alphabetic() || k.ch == '\'')
        .count();
    if len == 0 {
        return false;
    }
    let word: String = raw[end..end + len].iter().map(|k| k.ch).collect();
    let common = |syl: Syllable| {
        let tones: &[Tone] = if syl.is_pending() { &Tone::ALL } else { &[] };
        zh.is_common_syllable(&syl)
            || tones
                .iter()
                .any(|&t| zh.is_common_syllable(&syl.with_tone(t)))
    };
    let chinese =
        parse_syllable(raw, end, km).is_some_and(|(e, syl)| e >= end + len && common(syl));
    en.contains(&word) && !chinese
}

const MAX_TYPO_KEYS: usize = 4;

fn typo_fix(
    raw: &[RawKey],
    i: usize,
    km: &dyn Keymap,
    zh: &dyn Lexicon,
    en: &EnglishLexicon,
) -> Option<(usize, Syllable)> {
    if i > 0 && raw[i - 1].ch.is_ascii_alphabetic() && raw[i - 1].hint != LangHint::Zh {
        return None;
    }
    let sound = |c: char| matches!(km.map(c), Some(k) if !matches!(k, ZhuyinKey::Tone(_)));
    let len = raw[i..]
        .iter()
        .take(MAX_TYPO_KEYS)
        .take_while(|k| k.hint != LangHint::En && sound(k.ch))
        .count();
    let tone = raw.get(i + len)?;
    if len == 0
        || tone.ch == ' '
        || tone.hint == LangHint::En
        || !matches!(km.map(tone.ch), Some(ZhuyinKey::Tone(_)))
    {
        return None;
    }
    let end = i + len + 1;
    if parse_syllable(raw, i, km).is_some_and(|(e, _)| e == end) {
        return None;
    }
    let typed: Vec<char> = raw[i..i + len].iter().map(|k| k.ch).collect();
    if en.contains(&typed.iter().collect::<String>()) {
        return None;
    }
    let mut edits: Vec<(Vec<char>, f32)> = Vec::new();
    for p in 0..len {
        for c in km.neighbours(typed[p]).into_iter().filter(|&c| sound(c)) {
            let mut v = typed.clone();
            v[p] = c;
            edits.push((v, 1.0));
        }
        if len > 1 {
            let mut v = typed.clone();
            v.remove(p);
            edits.push((v, 1.0));
        }
        if p + 1 < len {
            let mut v = typed.clone();
            v.swap(p, p + 1);
            edits.push((v, 0.5));
        }
    }
    if len < MAX_TYPO_KEYS - 1 {
        for p in 0..=len {
            for c in km.keys().into_iter().filter(|&c| sound(c)) {
                let mut v = typed.clone();
                v.insert(p, c);
                edits.push((v, 1.0));
            }
        }
    }
    edits
        .into_iter()
        .filter_map(|(mut keys, edit)| {
            keys.push(tone.ch);
            let fixed: Vec<RawKey> = keys.iter().map(|&ch| RawKey::new(ch)).collect();
            let (e, syl) = parse_syllable(&fixed, 0, km)?;
            if e != fixed.len() || syl.is_pending() {
                return None;
            }
            let best = zh.lookup(&[syl]).first()?.cost;
            Some((edit + best, syl))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, syl)| (end, syl))
}

fn toned_reach(raw: &[RawKey], start: usize, km: &dyn Keymap) -> Vec<bool> {
    let mut reach = vec![false; raw.len() - start + 1];
    reach[0] = true;
    for p in start..raw.len() {
        if !reach[p - start] {
            continue;
        }
        if let Some((end, syl)) = parse_syllable(raw, p, km)
            && !syl.is_pending()
        {
            reach[end - start] = true;
        }
    }
    reach
}

fn is_better(cand: &State, cur: Option<&State>) -> bool {
    match cur {
        None => true,
        Some(b) => {
            cand.cost < b.cost - EPS || ((cand.cost - b.cost).abs() <= EPS && cand.count < b.count)
        }
    }
}

fn parse_syllable(raw: &[RawKey], start: usize, km: &dyn Keymap) -> Option<(usize, Syllable)> {
    let key_at = |j: usize| -> Option<ZhuyinKey> {
        let k = raw.get(j)?;
        if k.hint == LangHint::En {
            None
        } else {
            km.map(k.ch)
        }
    };

    let mut j = start;
    let mut syl = Syllable::default();
    if let Some(ZhuyinKey::Initial(c)) = key_at(j) {
        syl.initial = Some(c);
        j += 1;
    }
    if let Some(ZhuyinKey::Medial(c)) = key_at(j) {
        syl.medial = Some(c);
        j += 1;
    }
    if let Some(ZhuyinKey::Rime(c)) = key_at(j) {
        syl.rime = Some(c);
        j += 1;
    }
    if !syl.is_valid() {
        return None;
    }

    match key_at(j) {
        Some(ZhuyinKey::Tone(t)) => Some((j + 1, syl.with_tone(t))),
        _ if j < raw.len() => None,
        _ => Some((j, syl)),
    }
}

pub fn segment(
    raw: &[RawKey],
    km: &dyn Keymap,
    zh: &dyn Lexicon,
    en: &EnglishLexicon,
    costs: &Costs,
) -> Vec<Span> {
    let n = raw.len();
    let mut lat = Lattice::new(n);

    for i in 0..n {
        let Some(base) = lat.best[i] else {
            continue;
        };
        let k = raw[i];

        if k.hint != LangHint::En
            && let Some((end, syl)) = parse_syllable(raw, i, km)
        {
            let cost = if syl.is_pending() {
                costs.zh_pending
            } else if zh.is_common_syllable(&syl)
                && !english_neighbour(raw, km, zh, en, &lat.back[i], end)
            {
                costs.zh_common
            } else {
                costs.zh_syllable
            };
            lat.relax(base, i, end, cost, || SpanKind::Zhuyin(syl));
        }

        if costs.typo_fix
            && let Some((end, syl)) = typo_fix(raw, i, km, zh, en)
        {
            lat.relax(base, i, end, costs.zh_typo, || SpanKind::Zhuyin(syl));
        }

        if k.ch == ' ' {
            lat.relax(base, i, i + 1, costs.space, || {
                SpanKind::English(" ".into())
            });
            continue;
        }

        if !k.ch.is_ascii() {
            let shown = match k.hint {
                LangHint::En => punct::halfwidth(k.ch).unwrap_or(k.ch),
                _ => k.ch,
            };
            lat.relax(base, i, i + 1, costs.punct, || {
                SpanKind::English(shown.to_string())
            });
            continue;
        }

        if k.hint == LangHint::Zh {
            lat.relax(base, i, i + 1, costs.zh_unmapped, || {
                SpanKind::English(k.ch.to_string())
            });
        }

        let glue = match &lat.back[i] {
            Some(SpanKind::English(w)) if w.ends_with(|c: char| c.is_ascii_alphanumeric()) => {
                costs.en_glue
            }
            _ => 0.0,
        };
        let toned = toned_reach(raw, i, km);
        let mut word = String::new();
        let mut chars = 0usize;
        let mut all_digit = true;
        for j in i..n {
            let kj = raw[j];
            if kj.ch == ' '
                || !kj.ch.is_ascii()
                || kj.hint == LangHint::Zh
                || chars == costs.max_en_word
            {
                break;
            }
            word.push(kj.ch);
            chars += 1;
            all_digit &= kj.ch.is_ascii_digit();
            let space_next = raw
                .get(j + 1)
                .is_some_and(|nx| nx.ch == ' ' && nx.hint != LangHint::Zh);
            let tone_one = space_next && toned[j + 2 - i] && !toned[j + 1 - i];
            let zhuyin = if all_digit && (toned[j + 1 - i] || tone_one) {
                costs.zhuyin_number
            } else {
                0.0
            };
            let cost = costs.english(&word, chars, all_digit, en) + glue + zhuyin;

            lat.relax(base, i, j + 1, cost, || SpanKind::English(word.clone()));

            if space_next {
                let spaced = if all_digit { cost + costs.space } else { cost };
                lat.relax(base, i, j + 2, spaced, || {
                    SpanKind::English(format!("{word} "))
                });
            }
        }
    }

    lat.backtrack(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Dachen;
    use crate::lexicon::MemLexicon;

    fn keys(s: &str, hint: LangHint) -> Vec<RawKey> {
        s.chars().map(|ch| RawKey { ch, hint }).collect()
    }

    fn seg(raw: &[RawKey], en: &EnglishLexicon) -> Vec<Span> {
        segment(raw, &Dachen, &MemLexicon::default(), en, &Costs::default())
    }

    fn texts(spans: &[Span]) -> Vec<String> {
        spans
            .iter()
            .map(|s| match &s.kind {
                SpanKind::Zhuyin(y) => y.to_string(),
                SpanKind::English(t) => t.clone(),
            })
            .collect()
    }

    fn assert_covers(spans: &[Span], n: usize) {
        let mut pos = 0;
        for s in spans {
            assert_eq!(s.start, pos, "gap or overlap at {pos}");
            assert!(s.end > s.start, "empty span at {}", s.start);
            pos = s.end;
        }
        assert_eq!(pos, n, "spans do not cover the input");
    }

    fn none() -> EnglishLexicon {
        EnglishLexicon::default()
    }

    #[test]
    fn empty_input() {
        assert!(seg(&[], &none()).is_empty());
    }

    #[test]
    fn punctuation_becomes_its_own_fullwidth_span() {
        let raw = keys("su3，cl3。", LangHint::Auto);
        let spans = seg(&raw, &none());
        assert_eq!(texts(&spans), vec!["ㄋㄧˇ", "，", "ㄏㄠˇ", "。"]);
        assert_covers(&spans, raw.len());
    }

    #[test]
    fn punctuation_splits_english_words() {
        let raw = keys("hello！", LangHint::Auto);
        let spans = seg(&raw, &none());
        assert_eq!(texts(&spans), vec!["hello", "！"]);
    }

    #[test]
    fn apostrophe_inside_a_known_word_stays_english() {
        let en = EnglishLexicon::from_list("don't\nknow\n").unwrap();
        let raw = keys("don't know", LangHint::Auto);
        assert_eq!(texts(&seg(&raw, &en)), vec!["don't", " ", "know"]);
    }

    #[test]
    fn plain_symbol_keys_stay_halfwidth() {
        let raw = keys("hello? it's [x]", LangHint::Auto);
        assert_eq!(texts(&seg(&raw, &none())).concat(), "hello? it's [x]");
    }

    #[test]
    fn forced_english_turns_fullwidth_punctuation_back_to_halfwidth() {
        let raw = keys("，？", LangHint::En);
        assert_eq!(texts(&seg(&raw, &none())), vec![",", "?"]);
    }

    #[test]
    fn unknown_words_are_not_split_into_dictionary_pieces() {
        let en = EnglishLexicon::from_list("rec\ni\neve\nprogram\ning\n").unwrap();
        assert_eq!(
            texts(&seg(&keys("recieve", LangHint::Auto), &en)),
            vec!["recieve"]
        );
        assert_eq!(
            texts(&seg(&keys("programing", LangHint::Auto), &en)),
            vec!["programing"]
        );
    }

    #[test]
    fn digit_rime_with_tone_one_is_a_syllable() {
        for (input, want) in [("0 ", "ㄢ"), ("8 ", "ㄚ"), ("9 ", "ㄞ"), ("5 ", "ㄓ")] {
            let spans = seg(&keys(input, LangHint::Auto), &none());
            assert_eq!(texts(&spans), vec![want], "{input:?}");
        }
    }

    #[test]
    fn common_chinese_syllables_beat_common_english_words() {
        let zh = MemLexicon::from_tsv("音\tㄧㄣ\t300\n").unwrap();
        let en = EnglishLexicon::from_list("up\ngo\n").unwrap();
        let run = |keys_: &str| {
            texts(&segment(
                &keys(keys_, LangHint::Auto),
                &Dachen,
                &zh,
                &en,
                &Costs::default(),
            ))
        };
        assert_eq!(run("up "), vec!["ㄧㄣ"]);
        assert_eq!(run("go "), vec!["go", " "]);
    }

    #[test]
    fn english_neighbours_keep_ambiguous_words_english() {
        let zh = MemLexicon::from_tsv("音\tㄧㄣ\t300\n喔\tㄛ\t300\n").unwrap();
        let en = EnglishLexicon::from_list("up\ni\nlove\nyou\ngive\nto\ndate\n").unwrap();
        let run = |keys_: &str| {
            texts(&segment(
                &keys(keys_, LangHint::Auto),
                &Dachen,
                &zh,
                &en,
                &Costs::default(),
            ))
            .concat()
        };
        assert_eq!(run("give up"), "give up");
        assert_eq!(run("i love you"), "i love you");
        assert_eq!(run("up to date"), "up to date");
        let rare = EnglishLexicon::from_list(&format!(
            "{}i\t9999\nclock\t1\n",
            (0..2100)
                .map(|n| format!("w{n}\t100\n"))
                .collect::<String>()
        ))
        .unwrap();
        let out = segment(
            &keys("i clock", LangHint::Auto),
            &Dachen,
            &zh,
            &rare,
            &Costs::default(),
        );
        assert_eq!(texts(&out).concat(), "i clock");
        assert_eq!(run("up "), "ㄧㄣ");
    }

    #[test]
    fn digit_runs_made_of_toned_syllables_are_zhuyin() {
        let run = |k: &str| texts(&seg(&keys(k, LangHint::Auto), &none()));
        assert_eq!(run("184184"), vec!["ㄅㄚˋ", "ㄅㄚˋ"]);
        assert_eq!(run("28604"), vec!["ㄉㄚˊ", "ㄢˋ"]);
        for number in ["2024", "1984", "100", "3"] {
            assert_eq!(run(number), vec![number], "{number}");
        }
    }

    #[test]
    fn digits_followed_by_a_space_that_completes_a_syllable_are_zhuyin() {
        let run = |k: &str| texts(&seg(&keys(k, LangHint::Auto), &none())).concat();
        assert_eq!(run("535 2l4"), "ㄓˇㄓㄉㄠˋ");
        for number in ["2024 ", "2020 ", "555 ", "100 ", "1818 ", "535"] {
            assert_eq!(run(number), number, "{number}");
        }
    }

    #[test]
    fn invalid_syllables_before_a_tone_key_are_fixed_when_typo_fixing_is_on() {
        let zh = MemLexicon::from_tsv("你\tㄋㄧˇ\t900\n好\tㄏㄠˇ\t800\n").unwrap();
        let en = EnglishLexicon::from_list("ps\n").unwrap();
        let costs = Costs {
            typo_fix: true,
            ..Costs::default()
        };
        let run = |k: &str| {
            texts(&segment(
                &keys(k, LangHint::Auto),
                &Dachen,
                &zh,
                &en,
                &costs,
            ))
        };
        assert_eq!(run("s3"), vec!["ㄋㄧˇ"]);
        assert_eq!(run("us3"), vec!["ㄋㄧˇ"]);
        assert_eq!(run("cl3"), vec!["ㄏㄠˇ"]);
        assert_eq!(run("ps4").concat(), "ps4");
        assert_eq!(run("s ").concat(), "s ");
    }

    #[test]
    fn typo_fixing_is_off_by_default() {
        let zh = MemLexicon::from_tsv("你\tㄋㄧˇ\t900\n好\tㄏㄠˇ\t800\n").unwrap();
        let en = EnglishLexicon::from_list("ps\n").unwrap();
        let costs = Costs::default();
        let run = |k: &str| {
            texts(&segment(
                &keys(k, LangHint::Auto),
                &Dachen,
                &zh,
                &en,
                &costs,
            ))
        };
        assert_eq!(run("s3").concat(), "s3");
        assert_eq!(run("us3").concat(), "us3");
        assert_eq!(run("su3"), vec!["ㄋㄧˇ"]);
    }

    #[test]
    fn numbers_followed_by_a_space_stay_numbers() {
        let spans = seg(&keys("2024 ", LangHint::Auto), &none());
        assert_eq!(texts(&spans), vec!["2024", " "]);
    }

    #[test]
    fn forced_english_punctuation_stays_halfwidth() {
        let raw = keys("hi!", LangHint::En);
        let spans = seg(&raw, &none());
        assert_eq!(texts(&spans), vec!["hi!"]);
    }

    #[test]
    fn full_zhuyin_syllable() {
        let raw = keys("e03", LangHint::Auto);
        let spans = seg(&raw, &none());
        assert_eq!(texts(&spans), vec!["ㄍㄢˇ"]);
        assert_covers(&spans, 3);
    }

    #[test]
    fn pending_zhuyin_syllable_without_tone() {
        let raw = keys("e0", LangHint::Auto);
        let spans = seg(&raw, &none());
        assert_eq!(texts(&spans), vec!["ㄍㄢ"]);
        match &spans[0].kind {
            SpanKind::Zhuyin(y) => assert!(y.is_pending()),
            other => panic!("expected zhuyin span, got {other:?}"),
        }
        assert_covers(&spans, 2);
    }

    #[test]
    fn english_dictionary_word_is_one_span() {
        let lex = EnglishLexicon::from_list("hello\t5\n").unwrap();
        let spans = seg(&keys("hello", LangHint::En), &lex);
        assert_eq!(texts(&spans), vec!["hello"]);
        assert_covers(&spans, 5);
    }

    #[test]
    fn space_after_word_is_its_own_span() {
        let lex = EnglishLexicon::from_list("hello\t5\nworld\t5\n").unwrap();
        let spans = seg(&keys("hello world", LangHint::En), &lex);
        assert_eq!(texts(&spans), vec!["hello", " ", "world"]);
        assert_covers(&spans, 11);
    }

    #[test]
    fn space_after_word_is_not_read_as_first_tone() {
        let lex = EnglishLexicon::from_list("go\t5\n").unwrap();
        let spans = seg(&keys("go home", LangHint::Auto), &lex);
        assert_eq!(texts(&spans)[..2], ["go", " "]);
        assert_covers(&spans, 7);
    }

    #[test]
    fn digits_form_one_number_span() {
        let spans = seg(&keys("123", LangHint::En), &none());
        assert_eq!(texts(&spans), vec!["123"]);
        assert_covers(&spans, 3);
    }

    #[test]
    fn unmapped_zh_key_falls_back_to_single_char() {
        let raw = vec![RawKey {
            ch: '@',
            hint: LangHint::Zh,
        }];
        let spans = seg(&raw, &none());
        assert_eq!(texts(&spans), vec!["@"]);
        assert_covers(&spans, 1);
    }

    #[test]
    fn long_english_run_is_split_within_limit() {
        let raw = keys(&"a".repeat(40), LangHint::En);
        let spans = seg(&raw, &none());
        assert_covers(&spans, 40);
        for s in &spans {
            assert!(s.end - s.start <= Costs::default().max_en_word);
        }
    }

    #[test]
    fn mixed_input_covers_every_position() {
        let lex = EnglishLexicon::from_list("hello\t5\n").unwrap();
        let mut raw = keys("e03", LangHint::Auto);
        raw.push(RawKey {
            ch: ' ',
            hint: LangHint::En,
        });
        raw.extend(keys("hello", LangHint::En));

        let spans = seg(&raw, &lex);
        assert_eq!(texts(&spans), vec!["ㄍㄢˇ", " ", "hello"]);
        assert_covers(&spans, raw.len());
    }
}
