const FULLWIDTH: &[(char, &str)] = &[
    ('<', "，"),
    ('>', "。"),
    ('?', "？"),
    ('!', "！"),
    (':', "："),
    ('"', "；"),
    ('\'', "、"),
    ('[', "「"),
    (']', "」"),
    ('{', "『"),
    ('}', "』"),
    ('(', "（"),
    (')', "）"),
    ('~', "～"),
];

pub fn fullwidth(ch: char) -> Option<&'static str> {
    FULLWIDTH.iter().find(|(k, _)| *k == ch).map(|&(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{Dachen, Keymap};

    #[test]
    fn maps_common_punctuation() {
        assert_eq!(fullwidth('<'), Some("，"));
        assert_eq!(fullwidth('>'), Some("。"));
        assert_eq!(fullwidth('?'), Some("？"));
        assert_eq!(fullwidth('\''), Some("、"));
        assert_eq!(fullwidth('['), Some("「"));
    }

    #[test]
    fn letters_digits_and_unlisted_symbols_are_unmapped() {
        for ch in ['a', 'Z', '1', '@', '#', '-', ' '] {
            assert_eq!(fullwidth(ch), None, "{ch:?} should be unmapped");
        }
    }

    #[test]
    fn no_punctuation_key_is_a_zhuyin_key() {
        for &(k, _) in FULLWIDTH {
            assert_eq!(Dachen.map(k), None, "{k:?} collides with dachen");
        }
    }

    #[test]
    fn keys_are_unique() {
        let mut keys: Vec<char> = FULLWIDTH.iter().map(|&(k, _)| k).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }
}
