use crate::syllable::Tone;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZhuyinKey {
    Initial(char),
    Medial(char),
    Rime(char),
    Tone(Tone),
}

pub trait Keymap: Send + Sync {
    fn map(&self, ch: char) -> Option<ZhuyinKey>;
    fn name(&self) -> &'static str;

    fn neighbours(&self, _ch: char) -> Vec<char> {
        Vec::new()
    }

    fn keys(&self) -> Vec<char> {
        Vec::new()
    }
}

const QWERTY: [&str; 4] = ["1234567890-", "qwertyuiop", "asdfghjkl;", "zxcvbnm,./"];

fn qwerty_neighbours(ch: char) -> Vec<char> {
    let rows: Vec<Vec<char>> = QWERTY.iter().map(|r| r.chars().collect()).collect();
    let Some((r, i)) = rows
        .iter()
        .enumerate()
        .find_map(|(r, row)| row.iter().position(|&c| c == ch).map(|i| (r, i)))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut take = |r: usize, i: Option<usize>| {
        if let Some(&c) = i.and_then(|i| rows.get(r)?.get(i)) {
            out.push(c);
        }
    };
    take(r, i.checked_sub(1));
    take(r, Some(i + 1));
    if r > 0 {
        take(r - 1, Some(i));
        take(r - 1, Some(i + 1));
    }
    take(r + 1, i.checked_sub(1));
    take(r + 1, Some(i));
    out
}

pub struct Dachen;

const DACHEN: &[(char, ZhuyinKey)] = &[
    ('1', ZhuyinKey::Initial('ㄅ')),
    ('q', ZhuyinKey::Initial('ㄆ')),
    ('a', ZhuyinKey::Initial('ㄇ')),
    ('z', ZhuyinKey::Initial('ㄈ')),
    ('2', ZhuyinKey::Initial('ㄉ')),
    ('w', ZhuyinKey::Initial('ㄊ')),
    ('s', ZhuyinKey::Initial('ㄋ')),
    ('x', ZhuyinKey::Initial('ㄌ')),
    ('e', ZhuyinKey::Initial('ㄍ')),
    ('d', ZhuyinKey::Initial('ㄎ')),
    ('c', ZhuyinKey::Initial('ㄏ')),
    ('r', ZhuyinKey::Initial('ㄐ')),
    ('f', ZhuyinKey::Initial('ㄑ')),
    ('v', ZhuyinKey::Initial('ㄒ')),
    ('5', ZhuyinKey::Initial('ㄓ')),
    ('t', ZhuyinKey::Initial('ㄔ')),
    ('g', ZhuyinKey::Initial('ㄕ')),
    ('b', ZhuyinKey::Initial('ㄖ')),
    ('y', ZhuyinKey::Initial('ㄗ')),
    ('h', ZhuyinKey::Initial('ㄘ')),
    ('n', ZhuyinKey::Initial('ㄙ')),
    ('u', ZhuyinKey::Medial('ㄧ')),
    ('j', ZhuyinKey::Medial('ㄨ')),
    ('m', ZhuyinKey::Medial('ㄩ')),
    ('8', ZhuyinKey::Rime('ㄚ')),
    ('i', ZhuyinKey::Rime('ㄛ')),
    ('k', ZhuyinKey::Rime('ㄜ')),
    (',', ZhuyinKey::Rime('ㄝ')),
    ('9', ZhuyinKey::Rime('ㄞ')),
    ('o', ZhuyinKey::Rime('ㄟ')),
    ('l', ZhuyinKey::Rime('ㄠ')),
    ('.', ZhuyinKey::Rime('ㄡ')),
    ('0', ZhuyinKey::Rime('ㄢ')),
    ('p', ZhuyinKey::Rime('ㄣ')),
    (';', ZhuyinKey::Rime('ㄤ')),
    ('/', ZhuyinKey::Rime('ㄥ')),
    ('-', ZhuyinKey::Rime('ㄦ')),
    (' ', ZhuyinKey::Tone(Tone::T1)),
    ('6', ZhuyinKey::Tone(Tone::T2)),
    ('3', ZhuyinKey::Tone(Tone::T3)),
    ('4', ZhuyinKey::Tone(Tone::T4)),
    ('7', ZhuyinKey::Tone(Tone::T5)),
];

impl Keymap for Dachen {
    fn name(&self) -> &'static str {
        "dachen"
    }

    fn map(&self, ch: char) -> Option<ZhuyinKey> {
        DACHEN.iter().find(|(k, _)| *k == ch).map(|&(_, key)| key)
    }

    fn neighbours(&self, ch: char) -> Vec<char> {
        qwerty_neighbours(ch)
    }

    fn keys(&self) -> Vec<char> {
        DACHEN.iter().map(|&(k, _)| k).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INITIALS: &str = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙ";
    const MEDIALS: &str = "ㄧㄨㄩ";
    const RIMES: &str = "ㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ";

    fn symbol_of(k: ZhuyinKey) -> Option<char> {
        match k {
            ZhuyinKey::Initial(c) | ZhuyinKey::Medial(c) | ZhuyinKey::Rime(c) => Some(c),
            ZhuyinKey::Tone(_) => None,
        }
    }

    #[test]
    fn name_is_dachen() {
        assert_eq!(Dachen.name(), "dachen");
    }

    #[test]
    fn spot_checks() {
        assert_eq!(Dachen.map('1'), Some(ZhuyinKey::Initial('ㄅ')));
        assert_eq!(Dachen.map('u'), Some(ZhuyinKey::Medial('ㄧ')));
        assert_eq!(Dachen.map('8'), Some(ZhuyinKey::Rime('ㄚ')));
        assert_eq!(Dachen.map(' '), Some(ZhuyinKey::Tone(Tone::T1)));
        assert_eq!(Dachen.map('6'), Some(ZhuyinKey::Tone(Tone::T2)));
    }

    #[test]
    fn every_zhuyin_symbol_is_reachable_exactly_once() {
        let mut got: Vec<char> = DACHEN.iter().filter_map(|&(_, k)| symbol_of(k)).collect();
        let mut want: Vec<char> = INITIALS
            .chars()
            .chain(MEDIALS.chars())
            .chain(RIMES.chars())
            .collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn each_symbol_has_the_right_kind() {
        for &(_, k) in DACHEN {
            match k {
                ZhuyinKey::Initial(c) => assert!(INITIALS.contains(c), "{c} is not an initial"),
                ZhuyinKey::Medial(c) => assert!(MEDIALS.contains(c), "{c} is not a medial"),
                ZhuyinKey::Rime(c) => assert!(RIMES.contains(c), "{c} is not a rime"),
                ZhuyinKey::Tone(_) => {}
            }
        }
    }

    #[test]
    fn keys_are_unique() {
        let mut keys: Vec<char> = DACHEN.iter().map(|&(k, _)| k).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }

    #[test]
    fn all_five_tones_have_a_key() {
        let mut tones: Vec<Tone> = DACHEN
            .iter()
            .filter_map(|&(_, k)| match k {
                ZhuyinKey::Tone(t) => Some(t),
                _ => None,
            })
            .collect();
        tones.sort_unstable();
        assert_eq!(tones, Tone::ALL.to_vec());
    }

    #[test]
    fn neighbours_follow_the_staggered_qwerty_layout() {
        let mut s = Dachen.neighbours('s');
        s.sort_unstable();
        assert_eq!(s, ['a', 'd', 'e', 'w', 'x', 'z']);
        let mut q = Dachen.neighbours('q');
        q.sort_unstable();
        assert_eq!(q, ['1', '2', 'a', 'w']);
        assert!(Dachen.neighbours('A').is_empty());
    }

    #[test]
    fn uppercase_and_unmapped_keys_return_none() {
        for ch in ['Q', 'A', 'Z', 'é', '!', '\n', '\t'] {
            assert_eq!(Dachen.map(ch), None, "{ch:?} should be unmapped");
        }
    }
}
