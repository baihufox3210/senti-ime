use ime_protocol::caps;
use std::sync::OnceLock;

const PROGRAMS: &str = include_str!("../../../data/privacy.txt");

struct Rule {
    flag: u32,
    name: String,
}

fn rules() -> &'static [Rule] {
    static CELL: OnceLock<Vec<Rule>> = OnceLock::new();
    CELL.get_or_init(|| {
        PROGRAMS
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .filter_map(|l| {
                let (kind, name) = l.split_once('\t')?;
                let flag = match kind.trim() {
                    "sensitive" => caps::SENSITIVE,
                    "terminal" => caps::TERMINAL,
                    _ => return None,
                };
                let name = name.trim().to_lowercase();
                (!name.is_empty()).then_some(Rule { flag, name })
            })
            .collect()
    })
}

pub fn caps_for(program: &str) -> u32 {
    let program = program.to_lowercase();
    rules()
        .iter()
        .filter(|r| program.contains(&r.name))
        .fold(0, |acc, r| acc | r.flag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_managers_are_sensitive() {
        for p in [
            "org.keepassxc.KeePassXC",
            "com.bitwarden.desktop",
            "pinentry-qt",
        ] {
            assert_eq!(caps_for(p), caps::SENSITIVE, "{p}");
        }
    }

    #[test]
    fn terminals_are_recognised_by_name() {
        for p in [
            "org.kde.konsole",
            "kitty",
            "Alacritty",
            "gnome-terminal-server",
            "foot",
        ] {
            assert_eq!(caps_for(p), caps::TERMINAL, "{p}");
        }
    }

    #[test]
    fn ordinary_programs_are_not_flagged() {
        for p in ["kate", "firefox", "org.kde.dolphin", "code", ""] {
            assert_eq!(caps_for(p), 0, "{p:?}");
        }
    }

    #[test]
    fn every_data_row_has_a_known_type() {
        let rows = PROGRAMS
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .count();
        assert_eq!(rows, rules().len());
    }
}
