use std::collections::HashSet;
use std::sync::OnceLock;

use crate::lexicon::EnglishLexicon;

const RULES: &str = include_str!("../../../data/en/rules.txt");

#[derive(Default)]
struct Rules {
    groups: Vec<Vec<String>>,
    function: HashSet<String>,
    capitalized: HashSet<String>,
}

impl Rules {
    fn parse(src: &str) -> Self {
        let mut rules = Rules::default();
        let mut section = "";
        for line in src.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name;
                continue;
            }
            let words = line.split_whitespace().map(str::to_string);
            match section {
                "forms" | "confusable" => rules.groups.push(words.collect()),
                "function" => rules.function.extend(words),
                "capitalized" => rules.capitalized.extend(words),
                _ => {}
            }
        }
        rules
    }
}

fn rules() -> &'static Rules {
    static RULES_CELL: OnceLock<Rules> = OnceLock::new();
    RULES_CELL.get_or_init(|| Rules::parse(RULES))
}

const MIN_STEM: usize = 3;

const VOWELS: &str = "aeiou";

fn is_vowel(c: char) -> bool {
    VOWELS.contains(c)
}

fn doubles(stem: &str) -> bool {
    let c: Vec<char> = stem.chars().collect();
    matches!(c.as_slice(), [.., a, b, d] if !is_vowel(*a) && is_vowel(*b) && !is_vowel(*d) && !"wxy".contains(*d))
}

fn lemmas(w: &str) -> Vec<String> {
    let mut out = vec![w.to_string()];
    let strip = |suf: &str| w.strip_suffix(suf).filter(|s| s.len() >= MIN_STEM - 1);
    for suf in ["s", "es", "ed", "d", "ing", "er", "est", "ly"] {
        out.extend(strip(suf).map(str::to_string));
    }
    for suf in ["ies", "ied", "ier", "iest", "ily"] {
        out.extend(strip(suf).map(|s| format!("{s}y")));
    }
    for suf in ["ed", "ing", "er", "est"] {
        let Some(stem) = strip(suf) else { continue };
        out.push(format!("{stem}e"));
        let c: Vec<char> = stem.chars().collect();
        if let [.., a, b] = c.as_slice()
            && a == b
        {
            out.push(c[..c.len() - 1].iter().collect());
        }
    }
    out
}

fn inflect(lemma: &str) -> Vec<String> {
    let mut out = Vec::new();
    for suf in ["s", "es", "ed", "ing", "er", "est", "ly"] {
        out.push(format!("{lemma}{suf}"));
    }
    if let Some(stem) = lemma.strip_suffix('e') {
        for suf in ["d", "r", "st"] {
            out.push(format!("{lemma}{suf}"));
        }
        out.push(format!("{stem}ing"));
    }
    if let Some(stem) = lemma.strip_suffix('y')
        && stem.chars().last().is_some_and(|c| !is_vowel(c))
    {
        for suf in ["ies", "ied", "ier", "iest", "ily"] {
            out.push(format!("{stem}{suf}"));
        }
    }
    if doubles(lemma) {
        let last = lemma.chars().last().unwrap_or_default();
        for suf in ["ed", "ing", "er", "est"] {
            out.push(format!("{lemma}{last}{suf}"));
        }
    }
    out
}

fn groups(w: &str) -> impl Iterator<Item = &'static str> + '_ {
    rules()
        .groups
        .iter()
        .filter(move |g| g.iter().any(|x| x == w))
        .flat_map(|g| g.iter().map(String::as_str))
}

pub fn forms(word: &str, en: &EnglishLexicon) -> Vec<String> {
    let w = word.to_lowercase();
    let mut out: Vec<String> = groups(&w).map(str::to_string).collect();
    let function = &rules().function;
    let inflectable = !function.contains(&w);
    let candidates = if inflectable { lemmas(&w) } else { Vec::new() };
    for lemma in candidates
        .into_iter()
        .filter(|l| l.len() >= MIN_STEM && !function.contains(l) && en.contains(l))
    {
        out.extend(groups(&lemma).map(str::to_string));
        out.push(lemma.clone());
        out.extend(inflect(&lemma));
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| *c != w && en.contains(c) && seen.insert(c.clone()));
    out.sort_by(|a, b| {
        let fa = en.freq(a).unwrap_or(0.0);
        let fb = en.freq(b).unwrap_or(0.0);
        fb.total_cmp(&fa).then_with(|| a.cmp(b))
    });
    out
}

pub fn match_case(template: &str, word: &str) -> String {
    let mut t = template.chars();
    let first_upper = t.next().is_some_and(char::is_uppercase);
    let rest_upper = template.chars().count() > 1 && t.all(|c| !c.is_lowercase());
    if first_upper && rest_upper {
        word.to_uppercase()
    } else if first_upper {
        capitalize(word)
    } else {
        word.to_string()
    }
}

pub fn capitalize(word: &str) -> String {
    let mut c = word.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

const SENTENCE_END: &[char] = &['.', '!', '?', '。', '！', '？'];

pub fn auto_case(word: &str, before: &str) -> Option<String> {
    if !word.starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    let tail = before.trim_end();
    let sentence_start = tail.ends_with(SENTENCE_END) && tail.len() < before.len()
        || tail.ends_with(['。', '！', '？']);
    (rules().capitalized.contains(word) || sentence_start).then(|| capitalize(word))
}

pub fn contextual(word: &str, en: &EnglishLexicon, n: usize) -> Vec<String> {
    let w = word.to_lowercase();
    let mut out = Vec::new();
    let proper = word.starts_with(|c: char| c.is_uppercase());
    if !proper && w.len() >= MIN_STEM && !en.contains(&w) {
        out.extend(en.corrections(&w, n));
    }
    for f in forms(&w, en) {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out.truncate(n);
    out.into_iter().map(|c| match_case(word, &c)).collect()
}

pub fn alternatives(word: &str, en: &EnglishLexicon, n: usize) -> Vec<String> {
    let w = word.to_lowercase();
    let (first, second) = if en.contains(&w) {
        (forms(&w, en), en.corrections(&w, n))
    } else {
        (en.corrections(&w, n), forms(&w, en))
    };
    let mut out: Vec<String> = Vec::new();
    for c in first.into_iter().chain(second).chain(en.completions(&w, n)) {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out.retain(|c| *c != w);
    out.truncate(n);
    out.into_iter().map(|c| match_case(word, &c)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn en() -> EnglishLexicon {
        EnglishLexicon::from_list(
            "go\t90\ngoes\t30\nwent\t60\ngone\t20\ngoing\t70\nthe\t100\nthey\t50\n\
             their\t40\nthere\t45\nthey're\t10\nwalk\t30\nwalks\t10\nwalked\t20\n\
             walking\t15\nstop\t30\nstopped\t20\nstopping\t10\nstops\t5\nmake\t50\n\
             making\t30\nmade\t40\ntry\t40\ntried\t20\ntries\t10\nhello\t30\nhelp\t50\n\
             tea\t5\nhappy\t40\nhappier\t10\nhappily\t5\n",
        )
        .unwrap()
    }

    #[test]
    fn rules_file_has_every_section() {
        let r = Rules::parse(RULES);
        assert!(r.groups.len() > 100);
        assert!(r.function.contains("the") && r.function.contains("she"));
        assert!(r.capitalized.contains("i") && r.capitalized.contains("i'm"));
        let all = r
            .groups
            .iter()
            .flatten()
            .chain(&r.function)
            .chain(&r.capitalized);
        for w in all {
            assert_eq!(*w, w.to_lowercase(), "規則檔應全部小寫：{w}");
        }
        assert!(r.groups.iter().all(|g| g.len() >= 2));
    }

    #[test]
    fn parse_skips_comments_blank_lines_and_unknown_sections() {
        let r = Rules::parse("# c\n\n[forms]\ngo went\n[other]\nx y\n[function]\nthe a\n");
        assert_eq!(r.groups, [["go", "went"]]);
        assert_eq!(r.function.len(), 2);
        assert!(r.capitalized.is_empty());
    }

    #[test]
    fn irregular_forms_come_from_the_table() {
        assert_eq!(forms("went", &en()), ["go", "going", "goes", "gone"]);
    }

    #[test]
    fn regular_forms_are_generated_and_filtered_by_the_dictionary() {
        assert_eq!(forms("walked", &en()), ["walk", "walking", "walks"]);
        assert_eq!(forms("stopping", &en()), ["stop", "stopped", "stops"]);
        assert_eq!(forms("tried", &en()), ["try", "tries"]);
        assert_eq!(forms("happy", &en()), ["happier", "happily"]);
    }

    #[test]
    fn function_words_and_short_words_are_not_inflected() {
        let en = EnglishLexicon::from_list(
            "she\t50\nshed\t9\nshes\t3\ni\t90\nied\t2\nto\t80\ntoes\t2\ntoo\t20\n",
        )
        .unwrap();
        assert!(forms("she", &en).is_empty());
        assert!(forms("i", &en).is_empty());
        assert_eq!(forms("to", &en), ["too"]);
    }

    #[test]
    fn confusable_words_are_offered() {
        assert_eq!(forms("there", &en()), ["their", "they're"]);
    }

    #[test]
    fn alternatives_put_forms_before_corrections_and_completions() {
        let alts = alternatives("teh", &en(), 9);
        assert_eq!(alts, ["the", "tea"]);
        let alts = alternatives("hel", &en(), 9);
        assert_eq!(alts, ["help", "hello"]);
        assert_eq!(alternatives("go", &en(), 2), ["going", "went"]);
    }

    #[test]
    fn misspelled_words_put_corrections_first() {
        let en = EnglishLexicon::from_list("program\t50\nprograms\t20\nprogramming\t30\n").unwrap();
        assert_eq!(alternatives("programing", &en, 9)[0], "programming");
    }

    #[test]
    fn alternatives_follow_the_typed_case() {
        assert_eq!(alternatives("Teh", &en(), 1), ["The"]);
        assert_eq!(alternatives("TEH", &en(), 1), ["THE"]);
    }

    #[test]
    fn auto_case_capitalizes_the_pronoun_and_sentence_starts() {
        assert_eq!(auto_case("i", "").as_deref(), Some("I"));
        assert_eq!(auto_case("i'm", "so ").as_deref(), Some("I'm"));
        assert_eq!(auto_case("next", "Done. ").as_deref(), Some("Next"));
        assert_eq!(auto_case("next", "你好。").as_deref(), Some("Next"));
        assert_eq!(auto_case("next", "v1.2").as_deref(), None);
        assert_eq!(auto_case("next", "").as_deref(), None);
        assert_eq!(auto_case("next", "and ").as_deref(), None);
        assert_eq!(auto_case("HTTP", "Done. ").as_deref(), None);
    }

    #[test]
    fn contextual_variants_skip_corrections_for_known_and_proper_words() {
        let en = en();
        assert_eq!(contextual("teh", &en, 3), ["the", "tea"]);
        assert!(contextual("Teh", &en, 3).is_empty());
        assert_eq!(contextual("went", &en, 2), ["go", "going"]);
        assert_eq!(contextual("there", &en, 3), ["their", "they're"]);
    }

    #[test]
    fn capitalize_only_touches_the_first_letter() {
        assert_eq!(capitalize("hello"), "Hello");
        assert_eq!(capitalize("i"), "I");
        assert_eq!(capitalize(""), "");
    }
}
