use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SECS_PER_DAY: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryEvent {
    Committed {
        program: String,
        raw: String,
        text: String,
    },
    CandidateChosen {
        program: String,
        zhuyin: String,
        chosen: String,
    },
    LangToggled {
        program: String,
        raw: String,
        to_english: bool,
    },
    AutoCorrectionReverted {
        program: String,
        from: String,
        to: String,
    },
}

impl HistoryEvent {
    pub fn program(&self) -> &str {
        match self {
            HistoryEvent::Committed { program, .. }
            | HistoryEvent::CandidateChosen { program, .. }
            | HistoryEvent::LangToggled { program, .. }
            | HistoryEvent::AutoCorrectionReverted { program, .. } => program,
        }
    }

    fn encode(&self, ts: u64) -> String {
        let (kind, program, a, b) = match self {
            HistoryEvent::Committed { program, raw, text } => {
                ("commit", program, raw, text.as_str())
            }
            HistoryEvent::CandidateChosen {
                program,
                zhuyin,
                chosen,
            } => ("choose", program, zhuyin, chosen.as_str()),
            HistoryEvent::LangToggled {
                program,
                raw,
                to_english,
            } => ("toggle", program, raw, if *to_english { "1" } else { "0" }),
            HistoryEvent::AutoCorrectionReverted { program, from, to } => {
                ("revert", program, from, to.as_str())
            }
        };
        format!("{ts}\t{kind}\t{}\t{}\t{}", esc(program), esc(a), esc(b))
    }

    fn decode(line: &str) -> Option<(u64, HistoryEvent)> {
        let mut cols = line.split('\t');
        let ts = cols.next()?.parse().ok()?;
        let kind = cols.next()?;
        let program = unesc(cols.next()?)?;
        let a = unesc(cols.next()?)?;
        let b = unesc(cols.next()?)?;
        if cols.next().is_some() {
            return None;
        }
        let ev = match kind {
            "commit" => HistoryEvent::Committed {
                program,
                raw: a,
                text: b,
            },
            "choose" => HistoryEvent::CandidateChosen {
                program,
                zhuyin: a,
                chosen: b,
            },
            "toggle" => HistoryEvent::LangToggled {
                program,
                raw: a,
                to_english: match b.as_str() {
                    "1" | "true" => true,
                    "0" | "false" => false,
                    _ => return None,
                },
            },
            "revert" => HistoryEvent::AutoCorrectionReverted {
                program,
                from: a,
                to: b,
            },
            _ => return None,
        };
        Some((ts, ev))
    }
}

#[derive(Debug, Clone)]
pub struct PrivacyPolicy {
    pub enabled: bool,
    pub blocked_programs: Vec<String>,
    pub retention_days: u32,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        PrivacyPolicy {
            enabled: true,
            blocked_programs: [
                "keepassxc",
                "bitwarden",
                "1password",
                "gnome-keyring",
                "seahorse",
            ]
            .map(String::from)
            .to_vec(),
            retention_days: 180,
        }
    }
}

impl PrivacyPolicy {
    pub fn allows(&self, ev: &HistoryEvent) -> bool {
        let program = ev.program();
        self.enabled
            && !self
                .blocked_programs
                .iter()
                .any(|p| p.eq_ignore_ascii_case(program))
    }
}

pub trait HistoryStore: Send {
    fn append(&mut self, ev: &HistoryEvent) -> io::Result<()>;
    fn events(&self) -> io::Result<Vec<(u64, HistoryEvent)>>;
    fn wipe(&mut self) -> io::Result<()>;
    fn prune(&mut self, retention_days: u32) -> io::Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoostWeights {
    pub chosen: f32,
    pub committed: f32,
}

impl Default for BoostWeights {
    fn default() -> Self {
        BoostWeights {
            chosen: 1.0,
            committed: 0.2,
        }
    }
}

pub fn no_split(_raw: &str, _text: &str) -> Vec<String> {
    Vec::new()
}

pub struct Recorder {
    pub policy: PrivacyPolicy,
    pub paused: bool,
    pub weights: BoostWeights,
    store: Box<dyn HistoryStore>,
}

impl Recorder {
    pub fn new(policy: PrivacyPolicy, store: Box<dyn HistoryStore>) -> Self {
        Recorder {
            policy,
            paused: false,
            weights: BoostWeights::default(),
            store,
        }
    }

    pub fn record(&mut self, ev: &HistoryEvent, record: bool) -> io::Result<bool> {
        if !record || self.paused || !self.policy.allows(ev) {
            return Ok(false);
        }
        self.store.append(ev)?;
        Ok(true)
    }

    pub fn word_weights(
        &self,
        split: impl Fn(&str, &str) -> Vec<String>,
    ) -> io::Result<HashMap<String, f32>> {
        let mut weights: HashMap<String, f32> = HashMap::new();
        let mut add = |word: String, w: f32| {
            if !word.is_empty() && w > 0.0 {
                *weights.entry(word).or_insert(0.0) += w;
            }
        };
        for (_, ev) in self.store.events()? {
            match ev {
                HistoryEvent::CandidateChosen { chosen, .. } => add(chosen, self.weights.chosen),
                HistoryEvent::Committed { raw, text, .. } => {
                    for word in split(&raw, &text) {
                        add(word, self.weights.committed);
                    }
                }
                HistoryEvent::LangToggled { .. } | HistoryEvent::AutoCorrectionReverted { .. } => {}
            }
        }
        Ok(weights)
    }

    pub fn lexicon_boost(
        &self,
        scale: f32,
        split: impl Fn(&str, &str) -> Vec<String>,
    ) -> io::Result<HashMap<String, f32>> {
        Ok(self
            .word_weights(split)?
            .into_iter()
            .map(|(w, c)| (w, c.ln_1p() * scale))
            .collect())
    }

    pub fn wipe(&mut self) -> io::Result<()> {
        self.store.wipe()
    }

    pub fn prune(&mut self) -> io::Result<()> {
        self.store.prune(self.policy.retention_days)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn unesc(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match it.next()? {
            't' => '\t',
            'n' => '\n',
            'r' => '\r',
            '\\' => '\\',
            _ => return None,
        });
    }
    Some(out)
}

fn private_options() -> OpenOptions {
    #[allow(unused_mut)]
    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts
}

fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub struct FileStore {
    path: PathBuf,
}

impl FileStore {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        private_options().create(true).append(true).open(&path)?;
        make_private(&path)?;
        Ok(FileStore { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn rewrite(&self, lines: impl IntoIterator<Item = String>) -> io::Result<()> {
        let tmp = self.path.with_extension("tmp");
        {
            let file = private_options()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp)?;
            let mut w = BufWriter::new(file);
            for l in lines {
                writeln!(w, "{l}")?;
            }
            w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        }
        fs::rename(&tmp, &self.path)
    }
}

impl HistoryStore for FileStore {
    fn append(&mut self, ev: &HistoryEvent) -> io::Result<()> {
        let mut f = private_options()
            .create(true)
            .append(true)
            .open(&self.path)?;
        f.write_all(format!("{}\n", ev.encode(now())).as_bytes())
    }

    fn events(&self) -> io::Result<Vec<(u64, HistoryEvent)>> {
        let bytes = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(bytes
            .split(|&b| b == b'\n')
            .filter_map(|l| std::str::from_utf8(l).ok())
            .filter_map(HistoryEvent::decode)
            .collect())
    }

    fn wipe(&mut self) -> io::Result<()> {
        self.rewrite([])
    }

    fn prune(&mut self, retention_days: u32) -> io::Result<()> {
        let cutoff = now().saturating_sub(u64::from(retention_days) * SECS_PER_DAY);
        let keep: Vec<String> = self
            .events()?
            .into_iter()
            .filter(|(ts, _)| *ts >= cutoff)
            .map(|(ts, ev)| ev.encode(ts))
            .collect();
        self.rewrite(keep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ime-history-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("h.tsv")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn chosen(program: &str, word: &str) -> HistoryEvent {
        HistoryEvent::CandidateChosen {
            program: program.into(),
            zhuyin: "ㄍㄢˇ".into(),
            chosen: word.into(),
        }
    }

    fn recorder(dir: &TempDir) -> Recorder {
        Recorder::new(
            PrivacyPolicy::default(),
            Box::new(FileStore::open(dir.file()).unwrap()),
        )
    }

    #[test]
    fn records_only_when_allowed() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        assert!(r.record(&chosen("kate", "敢"), true).unwrap());
        assert!(!r.record(&chosen("keepassxc", "敢"), true).unwrap());
        assert!(!r.record(&chosen("KeePassXC", "敢"), true).unwrap());
        assert!(!r.record(&chosen("kate", "敢"), false).unwrap());
        r.paused = true;
        assert!(!r.record(&chosen("kate", "敢"), true).unwrap());
        r.paused = false;
        r.policy.enabled = false;
        assert!(!r.record(&chosen("kate", "敢"), true).unwrap());
    }

    #[test]
    fn boost_grows_with_choices_and_wipe_clears_it() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&chosen("kate", "敢"), true).unwrap();
        let once = r.lexicon_boost(1.0, no_split).unwrap()["敢"];
        r.record(&chosen("kate", "敢"), true).unwrap();
        let twice = r.lexicon_boost(1.0, no_split).unwrap()["敢"];
        assert!(once > 0.0 && twice > once);

        r.wipe().unwrap();
        assert!(r.lexicon_boost(1.0, no_split).unwrap().is_empty());
        assert!(r.record(&chosen("kate", "感"), true).unwrap());
        assert_eq!(r.lexicon_boost(1.0, no_split).unwrap().len(), 1);
    }

    #[test]
    fn every_event_kind_round_trips_with_special_characters() {
        let dir = TempDir::new();
        let mut store = FileStore::open(dir.file()).unwrap();
        let events = [
            HistoryEvent::Committed {
                program: "a\tb".into(),
                raw: "x\\y".into(),
                text: "line1\nline2\r".into(),
            },
            chosen("kate", "敢"),
            HistoryEvent::LangToggled {
                program: "kate".into(),
                raw: "e03".into(),
                to_english: true,
            },
            HistoryEvent::AutoCorrectionReverted {
                program: "kate".into(),
                from: "妳".into(),
                to: "你".into(),
            },
        ];
        for ev in &events {
            store.append(ev).unwrap();
        }
        let got: Vec<HistoryEvent> = store
            .events()
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        assert_eq!(got, events);
    }

    #[test]
    fn corrupted_lines_are_skipped() {
        let dir = TempDir::new();
        let mut store = FileStore::open(dir.file()).unwrap();
        store.append(&chosen("kate", "敢")).unwrap();
        let mut f = OpenOptions::new().append(true).open(dir.file()).unwrap();
        f.write_all(b"garbage\n1\tchoose\tkate\n1\tchoose\tk\t\\q\tx\n\xff\xfe\n")
            .unwrap();
        store.append(&chosen("kate", "感")).unwrap();
        let got: Vec<HistoryEvent> = store
            .events()
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        assert_eq!(got, [chosen("kate", "敢"), chosen("kate", "感")]);
    }

    #[test]
    fn prune_drops_only_expired_events() {
        let dir = TempDir::new();
        let mut store = FileStore::open(dir.file()).unwrap();
        let old = chosen("kate", "舊").encode(now() - 10 * SECS_PER_DAY);
        let fresh = chosen("kate", "新").encode(now());
        fs::write(dir.file(), format!("{old}\n{fresh}\nbroken\n")).unwrap();
        store.prune(5).unwrap();
        let left: Vec<HistoryEvent> = store
            .events()
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect();
        assert_eq!(left, [chosen("kate", "新")]);
        assert_eq!(fs::read_to_string(dir.file()).unwrap().lines().count(), 1);
    }

    #[test]
    fn missing_file_reads_as_empty() {
        let dir = TempDir::new();
        let store = FileStore::open(dir.file()).unwrap();
        fs::remove_file(dir.file()).unwrap();
        assert!(store.events().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn history_file_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        fs::write(dir.file(), "").unwrap();
        fs::set_permissions(dir.file(), fs::Permissions::from_mode(0o644)).unwrap();
        let mut store = FileStore::open(dir.file()).unwrap();
        let mode = || fs::metadata(dir.file()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o600);
        store.wipe().unwrap();
        assert_eq!(mode(), 0o600);
        fs::remove_file(dir.file()).unwrap();
        store.append(&chosen("kate", "敢")).unwrap();
        assert_eq!(mode(), 0o600);
    }

    fn committed(raw: &str, text: &str) -> HistoryEvent {
        HistoryEvent::Committed {
            program: "kate".into(),
            raw: raw.into(),
            text: text.into(),
        }
    }

    #[test]
    fn committed_text_counts_through_the_splitter_with_lower_weight() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&committed("wu0 fu4", "天氣"), true).unwrap();
        r.record(&committed("wu0 fu4", "天氣"), true).unwrap();
        r.record(&chosen("kate", "敢"), true).unwrap();

        let split = |raw: &str, text: &str| {
            assert_eq!(raw, "wu0 fu4");
            vec![text.to_string()]
        };
        let w = r.word_weights(split).unwrap();
        assert!((w["天氣"] - 2.0 * r.weights.committed).abs() < 1e-6);
        assert!((w["敢"] - r.weights.chosen).abs() < 1e-6);

        assert!(!r.word_weights(no_split).unwrap().contains_key("天氣"));

        r.weights.committed = 0.0;
        assert!(!r.word_weights(split).unwrap().contains_key("天氣"));
    }
}
