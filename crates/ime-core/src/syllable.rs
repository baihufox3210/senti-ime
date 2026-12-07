use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tone {
    T1,
    T2,
    T3,
    T4,
    T5,
}

impl Tone {
    pub const ALL: [Tone; 5] = [Tone::T1, Tone::T2, Tone::T3, Tone::T4, Tone::T5];

    pub fn mark(self) -> &'static str {
        match self {
            Tone::T1 => "",
            Tone::T2 => "ˊ",
            Tone::T3 => "ˇ",
            Tone::T4 => "ˋ",
            Tone::T5 => "˙",
        }
    }

    pub fn from_mark(c: char) -> Option<Tone> {
        Some(match c {
            'ˉ' => Tone::T1,
            'ˊ' => Tone::T2,
            'ˇ' => Tone::T3,
            'ˋ' => Tone::T4,
            '˙' => Tone::T5,
            _ => return None,
        })
    }
}

const INITIALS: &str = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙ";
const MEDIALS: &str = "ㄧㄨㄩ";
const RIMES: &str = "ㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ";

const APICAL: &str = "ㄓㄔㄕㄖㄗㄘㄙ";
const PALATAL: &str = "ㄐㄑㄒ";
const VELAR: &str = "ㄍㄎㄏ";
const LABIAL: &str = "ㄅㄆㄇㄈ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Syllable {
    pub initial: Option<char>,
    pub medial: Option<char>,
    pub rime: Option<char>,
    pub tone: Option<Tone>,
}

impl Syllable {
    pub fn is_empty(&self) -> bool {
        self.initial.is_none() && self.medial.is_none() && self.rime.is_none()
    }

    pub fn is_pending(&self) -> bool {
        self.tone.is_none()
    }

    pub fn with_tone(self, t: Tone) -> Self {
        Syllable {
            tone: Some(t),
            ..self
        }
    }

    pub fn base(&self) -> String {
        [self.initial, self.medial, self.rime]
            .into_iter()
            .flatten()
            .collect()
    }

    pub fn is_valid(&self) -> bool {
        let (i, m, r) = (self.initial, self.medial, self.rime);

        if self.is_empty()
            || i.is_some_and(|c| !INITIALS.contains(c))
            || m.is_some_and(|c| !MEDIALS.contains(c))
            || r.is_some_and(|c| !RIMES.contains(c))
        {
            return false;
        }

        if r == Some('ㄦ') {
            return i.is_none() && m.is_none();
        }

        medial_rime_ok(m, r) && i.is_none_or(|ini| initial_fits(ini, m, r))
    }

    pub fn parse(s: &str) -> Option<Syllable> {
        let mut syl = Syllable::default();

        for c in s.chars() {
            if let Some(t) = Tone::from_mark(c) {
                fill_once(&mut syl.tone, t)?;
            } else if INITIALS.contains(c) {
                fill_once(&mut syl.initial, c)?;
            } else if MEDIALS.contains(c) {
                fill_once(&mut syl.medial, c)?;
            } else if RIMES.contains(c) {
                fill_once(&mut syl.rime, c)?;
            } else {
                return None;
            }
        }

        (!syl.is_empty()).then_some(syl)
    }
}

fn fill_once<T>(slot: &mut Option<T>, v: T) -> Option<()> {
    if slot.is_some() {
        None
    } else {
        *slot = Some(v);
        Some(())
    }
}

fn medial_rime_ok(m: Option<char>, r: Option<char>) -> bool {
    let allowed = match m {
        None => return true,
        Some('ㄧ') => "ㄚㄛㄝㄞㄠㄡㄢㄣㄤㄥ",
        Some('ㄨ') => "ㄚㄛㄞㄟㄢㄣㄤㄥ",
        Some('ㄩ') => "ㄝㄢㄣㄥ",
        Some(_) => return false,
    };
    r.is_none_or(|f| allowed.contains(f))
}

fn initial_fits(ini: char, m: Option<char>, r: Option<char>) -> bool {
    match m {
        None if r.is_none() => APICAL.contains(ini),
        None => !PALATAL.contains(ini),
        Some('ㄧ') => !(APICAL.contains(ini) || VELAR.contains(ini) || ini == 'ㄈ'),
        Some('ㄩ') => PALATAL.contains(ini) || matches!(ini, 'ㄋ' | 'ㄌ'),
        Some('ㄨ') if PALATAL.contains(ini) => false,
        Some('ㄨ') if LABIAL.contains(ini) => r.is_none(),
        Some('ㄨ') => true,
        Some(_) => false,
    }
}

impl fmt::Display for Syllable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.base(), self.tone.map_or("", Tone::mark))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> bool {
        Syllable::parse(s).is_some_and(|s| s.is_valid())
    }

    #[test]
    fn validity() {
        for ok in [
            "ㄍㄢˇ",
            "ㄋㄧˇ",
            "ㄏㄠˇ",
            "ㄕˋ",
            "ㄐㄧㄣ",
            "ㄓㄨㄥ",
            "ㄨㄣˊ",
            "ㄦˊ",
            "ㄌㄩˋ",
            "ㄅㄨˋ",
        ] {
            assert!(v(ok), "{ok} should be valid");
        }
        for bad in ["ㄍ", "ㄐㄢ", "ㄍㄧ", "ㄅㄨㄢ", "ㄓㄧ", "ㄍㄦ", "ㄉㄩ"] {
            assert!(!v(bad), "{bad} should be invalid");
        }
    }

    #[test]
    fn validity_zero_initial() {
        for ok in ["ㄧ", "ㄨ", "ㄩ", "ㄚˋ", "ㄧㄚˊ", "ㄨㄥ", "ㄩㄝˋ"] {
            assert!(v(ok), "{ok} should be valid");
        }
    }

    #[test]
    fn validity_labial_and_f() {
        for ok in ["ㄈㄥ", "ㄈㄨˊ", "ㄅㄧㄥˇ", "ㄇㄨˋ"] {
            assert!(v(ok), "{ok} should be valid");
        }
        for bad in ["ㄈㄧ", "ㄅㄨㄥ", "ㄆㄨㄢ", "ㄈㄨㄥ"] {
            assert!(!v(bad), "{bad} should be invalid");
        }
    }

    #[test]
    fn validity_palatal_and_velar() {
        for ok in ["ㄐㄩㄥ", "ㄋㄩㄝˋ", "ㄌㄩㄢˇ", "ㄑㄧㄠˊ"] {
            assert!(v(ok), "{ok} should be valid");
        }
        for bad in ["ㄐㄨ", "ㄐㄚ", "ㄍㄩ", "ㄒㄨㄥ", "ㄍㄧㄠ"] {
            assert!(!v(bad), "{bad} should be invalid");
        }
    }

    #[test]
    fn validity_apical() {
        for ok in ["ㄗˋ", "ㄘ", "ㄙˇ", "ㄖˋ", "ㄓㄨㄛ"] {
            assert!(v(ok), "{ok} should be valid");
        }
        for bad in ["ㄖㄧ", "ㄓㄩ", "ㄘㄧㄢ", "ㄗㄦ"] {
            assert!(!v(bad), "{bad} should be invalid");
        }
    }

    #[test]
    fn validity_er_only_alone() {
        for bad in ["ㄧㄦ", "ㄨㄦ"] {
            assert!(!v(bad), "{bad} should be invalid");
        }
    }

    #[test]
    fn validity_impossible_medial_rime() {
        for bad in ["ㄧㄜ", "ㄨㄜ", "ㄩㄚ", "ㄩㄛ"] {
            assert!(!v(bad), "{bad} should be invalid");
        }
    }

    #[test]
    fn invalid_fields_rejected() {
        let bad_initial = Syllable {
            initial: Some('A'),
            ..Default::default()
        };
        let bad_medial = Syllable {
            medial: Some('ㄍ'),
            rime: Some('ㄚ'),
            ..Default::default()
        };
        let bad_rime = Syllable {
            initial: Some('ㄍ'),
            rime: Some('ㄍ'),
            ..Default::default()
        };
        for s in [bad_initial, bad_medial, bad_rime] {
            assert!(!s.is_valid(), "{s:?} should be invalid");
        }
    }

    #[test]
    fn parse_rejects_duplicates_and_unknown_chars() {
        for bad in ["ㄍㄐ", "ㄍㄧㄨ", "ㄍㄢˇˊ", "ㄍx", "", "ˇ", "ˉ"] {
            assert_eq!(Syllable::parse(bad), None, "{bad:?} should not parse");
        }
    }

    #[test]
    fn parse_fields_and_tone() {
        assert_eq!(
            Syllable::parse("ㄍㄢˇ"),
            Some(Syllable {
                initial: Some('ㄍ'),
                medial: None,
                rime: Some('ㄢ'),
                tone: Some(Tone::T3),
            })
        );
        assert_eq!(Syllable::parse("ㄍㄢ").unwrap().tone, None);
        assert_eq!(Syllable::parse("ㄍㄢˉ").unwrap().tone, Some(Tone::T1));
    }

    #[test]
    fn pending_and_with_tone() {
        let s = Syllable::parse("ㄍㄢ").unwrap();
        assert!(s.is_pending());
        let t = s.with_tone(Tone::T2);
        assert!(!t.is_pending());
        assert_eq!(t.tone, Some(Tone::T2));
    }

    #[test]
    fn display_roundtrip() {
        for s in ["ㄍㄢˇ", "ㄇㄚ˙", "ㄓㄨㄥˊ", "ㄦˋ", "ㄧ", "ㄍㄢ"] {
            assert_eq!(Syllable::parse(s).unwrap().to_string(), s);
        }
        assert_eq!(Syllable::parse("ㄍㄢˉ").unwrap().to_string(), "ㄍㄢ");
    }

    #[test]
    fn base_strips_tone() {
        assert_eq!(Syllable::parse("ㄧㄢˊ").unwrap().base(), "ㄧㄢ");
    }

    #[test]
    fn tone_marks() {
        assert_eq!(Tone::from_mark('ˉ'), Some(Tone::T1));
        for t in Tone::ALL.into_iter().skip(1) {
            let c = t.mark().chars().next().unwrap();
            assert_eq!(Tone::from_mark(c), Some(t));
        }
        assert_eq!(Tone::from_mark('a'), None);
    }

    #[test]
    fn all_valid_combinations_roundtrip_through_base() {
        fn with_none(s: &str) -> impl Iterator<Item = Option<char>> + '_ {
            std::iter::once(None).chain(s.chars().map(Some))
        }

        let mut count = 0;
        for i in with_none(INITIALS) {
            for m in with_none(MEDIALS) {
                for r in with_none(RIMES) {
                    let s = Syllable {
                        initial: i,
                        medial: m,
                        rime: r,
                        tone: None,
                    };
                    if s.is_valid() {
                        count += 1;
                        assert_eq!(Syllable::parse(&s.base()), Some(s), "{}", s.base());
                    }
                }
            }
        }
        assert!(count > 300, "only {count} valid syllables");
    }
}
