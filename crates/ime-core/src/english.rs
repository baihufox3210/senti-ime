use crate::lexicon::EnglishLexicon;

const IRREGULAR: &[&[&str]] = &[
    &["be", "am", "is", "are", "was", "were", "been", "being"],
    &["have", "has", "had", "having"],
    &["do", "does", "did", "done", "doing"],
    &["go", "goes", "went", "gone", "going"],
    &["say", "says", "said", "saying"],
    &["make", "makes", "made", "making"],
    &["get", "gets", "got", "gotten", "getting"],
    &["know", "knows", "knew", "known", "knowing"],
    &["think", "thinks", "thought", "thinking"],
    &["take", "takes", "took", "taken", "taking"],
    &["see", "sees", "saw", "seen", "seeing"],
    &["come", "comes", "came", "coming"],
    &["give", "gives", "gave", "given", "giving"],
    &["find", "finds", "found", "finding"],
    &["tell", "tells", "told", "telling"],
    &["become", "becomes", "became", "becoming"],
    &["leave", "leaves", "left", "leaving"],
    &["feel", "feels", "felt", "feeling"],
    &["bring", "brings", "brought", "bringing"],
    &["begin", "begins", "began", "begun", "beginning"],
    &["keep", "keeps", "kept", "keeping"],
    &["hold", "holds", "held", "holding"],
    &["write", "writes", "wrote", "written", "writing"],
    &["stand", "stands", "stood", "standing"],
    &["hear", "hears", "heard", "hearing"],
    &["mean", "means", "meant", "meaning"],
    &["meet", "meets", "met", "meeting"],
    &["run", "runs", "ran", "running"],
    &["pay", "pays", "paid", "paying"],
    &["sit", "sits", "sat", "sitting"],
    &["speak", "speaks", "spoke", "spoken", "speaking"],
    &["lead", "leads", "led", "leading"],
    &["grow", "grows", "grew", "grown", "growing"],
    &["lose", "loses", "lost", "losing"],
    &["fall", "falls", "fell", "fallen", "falling"],
    &["send", "sends", "sent", "sending"],
    &["build", "builds", "built", "building"],
    &["understand", "understands", "understood", "understanding"],
    &["draw", "draws", "drew", "drawn", "drawing"],
    &["break", "breaks", "broke", "broken", "breaking"],
    &["spend", "spends", "spent", "spending"],
    &["rise", "rises", "rose", "risen", "rising"],
    &["drive", "drives", "drove", "driven", "driving"],
    &["buy", "buys", "bought", "buying"],
    &["wear", "wears", "wore", "worn", "wearing"],
    &["choose", "chooses", "chose", "chosen", "choosing"],
    &["eat", "eats", "ate", "eaten", "eating"],
    &["drink", "drinks", "drank", "drunk", "drinking"],
    &["sleep", "sleeps", "slept", "sleeping"],
    &["teach", "teaches", "taught", "teaching"],
    &["catch", "catches", "caught", "catching"],
    &["fight", "fights", "fought", "fighting"],
    &["forget", "forgets", "forgot", "forgotten", "forgetting"],
    &["sell", "sells", "sold", "selling"],
    &["fly", "flies", "flew", "flown", "flying"],
    &["swim", "swims", "swam", "swum", "swimming"],
    &["sing", "sings", "sang", "sung", "singing"],
    &["win", "wins", "won", "winning"],
    &["throw", "throws", "threw", "thrown", "throwing"],
    &["wake", "wakes", "woke", "woken", "waking"],
    &["hide", "hides", "hid", "hidden", "hiding"],
    &["ride", "rides", "rode", "ridden", "riding"],
    &["steal", "steals", "stole", "stolen", "stealing"],
    &["shake", "shakes", "shook", "shaken", "shaking"],
    &["feed", "feeds", "fed", "feeding"],
    &["hang", "hangs", "hung", "hanging"],
    &["shoot", "shoots", "shot", "shooting"],
    &["show", "shows", "showed", "shown", "showing"],
    &["bite", "bites", "bit", "bitten", "biting"],
    &["blow", "blows", "blew", "blown", "blowing"],
    &["dig", "digs", "dug", "digging"],
    &["freeze", "freezes", "froze", "frozen", "freezing"],
    &["forgive", "forgives", "forgave", "forgiven", "forgiving"],
    &["lend", "lends", "lent", "lending"],
    &["seek", "seeks", "sought", "seeking"],
    &["sink", "sinks", "sank", "sunk", "sinking"],
    &["stick", "sticks", "stuck", "sticking"],
    &["strike", "strikes", "struck", "striking"],
    &["swear", "swears", "swore", "sworn", "swearing"],
    &["tear", "tears", "tore", "torn", "tearing"],
    &["bend", "bends", "bent", "bending"],
    &["deal", "deals", "dealt", "dealing"],
    &["lay", "lays", "laid", "laying"],
    &["lie", "lies", "lay", "lain", "lying"],
    &["light", "lights", "lit", "lighting"],
    &["read", "reads", "reading"],
    &["put", "puts", "putting"],
    &["set", "sets", "setting"],
    &["let", "lets", "letting"],
    &["cut", "cuts", "cutting"],
    &["hit", "hits", "hitting"],
    &["shut", "shuts", "shutting"],
    &["hurt", "hurts", "hurting"],
    &["cost", "costs", "costing"],
    &["quit", "quits", "quitting"],
    &["can", "could"],
    &["will", "would"],
    &["shall", "should"],
    &["may", "might"],
    &["good", "better", "best"],
    &["bad", "worse", "worst"],
    &["far", "farther", "further", "farthest", "furthest"],
    &["man", "men"],
    &["woman", "women"],
    &["child", "children"],
    &["person", "people"],
    &["foot", "feet"],
    &["tooth", "teeth"],
    &["mouse", "mice"],
];

const CONFUSABLE: &[&[&str]] = &[
    &["their", "there", "they're"],
    &["your", "you're"],
    &["its", "it's"],
    &["whose", "who's"],
    &["to", "too", "two"],
    &["then", "than"],
    &["affect", "effect"],
    &["accept", "except"],
    &["lose", "loose"],
    &["weather", "whether"],
    &["where", "were", "we're"],
    &["quite", "quiet"],
    &["advice", "advise"],
    &["hear", "here"],
    &["write", "right"],
    &["buy", "by", "bye"],
    &["piece", "peace"],
    &["brake", "break"],
    &["passed", "past"],
    &["principal", "principle"],
    &["desert", "dessert"],
    &["breath", "breathe"],
    &["know", "no"],
    &["new", "knew"],
    &["one", "won"],
    &["week", "weak"],
    &["wait", "weight"],
    &["through", "threw"],
];

const FUNCTION_WORDS: &[&str] = &[
    "a", "about", "after", "all", "an", "and", "any", "as", "at", "before", "both", "but", "by",
    "each", "either", "every", "for", "from", "he", "her", "here", "hers", "him", "his", "how",
    "i", "if", "in", "into", "it", "its", "me", "mine", "my", "neither", "no", "nor", "not", "of",
    "off", "on", "or", "our", "ours", "out", "over", "she", "so", "some", "than", "that", "the",
    "their", "theirs", "them", "then", "there", "these", "they", "this", "those", "to", "under",
    "until", "up", "us", "very", "we", "what", "when", "where", "which", "while", "who", "whom",
    "whose", "why", "with", "yet", "you", "your", "yours",
];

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
    IRREGULAR
        .iter()
        .chain(CONFUSABLE)
        .filter(move |g| g.contains(&w))
        .flat_map(|g| g.iter().copied())
}

pub fn forms(word: &str, en: &EnglishLexicon) -> Vec<String> {
    let w = word.to_lowercase();
    let mut out: Vec<String> = groups(&w).map(str::to_string).collect();
    let inflectable = !FUNCTION_WORDS.contains(&w.as_str());
    let candidates = if inflectable { lemmas(&w) } else { Vec::new() };
    for lemma in candidates
        .into_iter()
        .filter(|l| l.len() >= MIN_STEM && !FUNCTION_WORDS.contains(&l.as_str()) && en.contains(l))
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

const PRONOUN_I: &[&str] = &["i", "i'm", "i'll", "i've", "i'd"];
const SENTENCE_END: &[char] = &['.', '!', '?', '。', '！', '？'];

pub fn auto_case(word: &str, before: &str) -> Option<String> {
    if !word.starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    let tail = before.trim_end();
    let sentence_start = tail.ends_with(SENTENCE_END) && tail.len() < before.len()
        || tail.ends_with(['。', '！', '？']);
    (PRONOUN_I.contains(&word) || sentence_start).then(|| capitalize(word))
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
