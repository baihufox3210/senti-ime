use std::collections::HashMap;
use std::sync::OnceLock;

const TABLE: &str = include_str!("../../../data/zh/punctuation.txt");

#[derive(Default)]
struct Table {
    full: HashMap<char, char>,
    half: HashMap<char, char>,
}

impl Table {
    fn parse(src: &str) -> Self {
        let mut t = Table::default();
        for line in src.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut cols = line.split('\t').map(|c| c.chars());
            if let (Some(mut k), Some(mut v)) = (cols.next(), cols.next())
                && let (Some(key), None, Some(out), None) = (k.next(), k.next(), v.next(), v.next())
            {
                t.full.insert(key, out);
                t.half.insert(out, key);
            }
        }
        t
    }
}

fn table() -> &'static Table {
    static CELL: OnceLock<Table> = OnceLock::new();
    CELL.get_or_init(|| Table::parse(TABLE))
}

pub fn fullwidth(key: char) -> Option<char> {
    table().full.get(&key).copied()
}

pub fn halfwidth(p: char) -> Option<char> {
    table().half.get(&p).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ctrl_keys_like_microsoft_bopomofo() {
        assert_eq!(fullwidth(','), Some('，'));
        assert_eq!(fullwidth('.'), Some('。'));
        assert_eq!(fullwidth('\''), Some('、'));
        assert_eq!(fullwidth('['), Some('「'));
        assert_eq!(fullwidth('?'), Some('？'));
        assert_eq!(fullwidth('!'), Some('！'));
    }

    #[test]
    fn halfwidth_reverses_fullwidth() {
        for (&k, &v) in &table().full {
            assert_eq!(halfwidth(v), Some(k));
        }
        assert_eq!(halfwidth('你'), None);
    }

    #[test]
    fn letters_digits_and_unlisted_symbols_are_unmapped() {
        for ch in ['a', 'Z', '1', '@', '#', '-', ' '] {
            assert_eq!(fullwidth(ch), None, "{ch:?} should be unmapped");
        }
    }

    #[test]
    fn table_maps_ascii_keys_to_distinct_non_ascii_symbols() {
        let t = Table::parse(TABLE);
        assert!(t.full.len() >= 15);
        assert_eq!(t.full.len(), t.half.len());
        assert!(t.full.iter().all(|(k, v)| k.is_ascii() && !v.is_ascii()));
    }

    #[test]
    fn parse_skips_comments_blank_and_malformed_lines() {
        let t = Table::parse("# c\n\n,\t，\nxy\tz\n.\n");
        assert_eq!(t.full, HashMap::from([(',', '，')]));
    }
}
