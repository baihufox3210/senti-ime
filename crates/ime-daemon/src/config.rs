use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub similar_sounds: bool,
    pub wrong_tones: bool,
    pub typo_fixing: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            similar_sounds: true,
            wrong_tones: true,
            typo_fixing: false,
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}

pub fn parse(src: &str) -> (Settings, Vec<String>) {
    let mut settings = Settings::default();
    let mut problems = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let at = i + 1;
        let Some((key, value)) = line.split_once('=') else {
            problems.push(format!("第 {at} 行缺少 =：{line}"));
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let Some(flag) = parse_bool(value) else {
            problems.push(format!("第 {at} 行的值不是 on 或 off：{value}"));
            continue;
        };
        match key {
            "similar_sounds" => settings.similar_sounds = flag,
            "wrong_tones" => settings.wrong_tones = flag,
            "typo_fixing" => settings.typo_fixing = flag,
            _ => problems.push(format!("第 {at} 行有不認得的設定：{key}")),
        }
    }
    (settings, problems)
}

pub fn load(path: &Path) -> (Settings, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(src) => parse(&src),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), Vec::new()),
        Err(e) => (
            Settings::default(),
            vec![format!("讀取 {} 失敗：{e}", path.display())],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_fixes_are_on_and_typo_fixing_is_off_by_default() {
        let d = Settings::default();
        assert_eq!(parse("").0, d);
        assert!(d.similar_sounds && d.wrong_tones && !d.typo_fixing);
    }

    #[test]
    fn each_switch_can_be_flipped() {
        let (s, problems) =
            parse("similar_sounds = off\nwrong_tones=false\n# 註解\ntypo_fixing = 1 # 行尾註解\n");
        assert!(problems.is_empty());
        assert_eq!(
            s,
            Settings {
                similar_sounds: false,
                wrong_tones: false,
                typo_fixing: true,
            }
        );
    }

    #[test]
    fn bad_lines_are_reported_and_ignored() {
        let (s, problems) =
            parse("similar_sounds = maybe\nunknown = on\nno equals\nwrong_tones = off\n");
        assert_eq!(problems.len(), 3);
        assert!(s.similar_sounds && !s.wrong_tones);
        assert!(problems[0].contains("第 1 行"));
    }

    #[test]
    fn a_missing_file_means_defaults_without_complaint() {
        let (s, problems) = load(Path::new("/nonexistent/senti-ime/config"));
        assert_eq!(s, Settings::default());
        assert!(problems.is_empty());
    }
}
