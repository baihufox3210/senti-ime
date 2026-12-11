use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD as B64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const SECS_PER_DAY: u64 = 86_400;
const MANUAL_PROGRAM: &str = "manual";
const RECENCY_HALF_LIFE_DAYS: f32 = 60.0;
const MANUAL_WEIGHT: u32 = 5;

pub const FILE_NAME: &str = "history.log";
pub const KEY_NAME: &str = "history";
pub const KEY_LEN: usize = 32;
pub type Key = [u8; KEY_LEN];

const HEADER_TAG: &str = "senti-ime-history";
const FORMAT_VERSION: &str = "v1";
const KDF_INFO: &[u8] = b"senti-ime/history/v1/key";
const AAD_HEADER: &[u8] = b"senti-ime/history/v1/header";
const AAD_RECORD: &[u8] = b"senti-ime/history/v1/record";
const KEY_CHECK: &[u8] = b"senti-ime";
const FILE_ID_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const PAD_BLOCK: usize = 64;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MIN_FILE_BYTES: u64 = 4 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Integrity {
    pub records: usize,
    pub corrupted: usize,
    pub missing: u64,
    pub out_of_order: usize,
}

impl Integrity {
    pub fn is_intact(&self) -> bool {
        self.corrupted == 0 && self.missing == 0 && self.out_of_order == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryEvent {
    Committed {
        program: String,
        words: Vec<String>,
    },
    CandidateChosen {
        program: String,
        zhuyin: String,
        chosen: String,
    },
    LangToggled {
        program: String,
        to_english: bool,
    },
    AutoCorrectionReverted {
        program: String,
        from: String,
        to: String,
    },
    WordLearned {
        program: String,
        zhuyin: String,
        text: String,
    },
    WordAdded {
        zhuyin: String,
        text: String,
    },
}

impl HistoryEvent {
    pub fn program(&self) -> &str {
        match self {
            HistoryEvent::Committed { program, .. }
            | HistoryEvent::CandidateChosen { program, .. }
            | HistoryEvent::LangToggled { program, .. }
            | HistoryEvent::AutoCorrectionReverted { program, .. }
            | HistoryEvent::WordLearned { program, .. } => program,
            HistoryEvent::WordAdded { .. } => MANUAL_PROGRAM,
        }
    }

    fn is_manual(&self) -> bool {
        matches!(self, HistoryEvent::WordAdded { .. })
    }

    fn encode(&self, ts: u64) -> String {
        let joined;
        let empty = String::new();
        let manual = MANUAL_PROGRAM.to_string();
        let (kind, program, a, b) = match self {
            HistoryEvent::Committed { program, words } => {
                joined = words.join("\n");
                ("words", program, &joined, "")
            }
            HistoryEvent::CandidateChosen {
                program,
                zhuyin,
                chosen,
            } => ("choose", program, zhuyin, chosen.as_str()),
            HistoryEvent::LangToggled {
                program,
                to_english,
            } => (
                "toggle",
                program,
                &empty,
                if *to_english { "1" } else { "0" },
            ),
            HistoryEvent::AutoCorrectionReverted { program, from, to } => {
                ("revert", program, from, to.as_str())
            }
            HistoryEvent::WordLearned {
                program,
                zhuyin,
                text,
            } => ("learn", program, zhuyin, text.as_str()),
            HistoryEvent::WordAdded { zhuyin, text } => ("add", &manual, zhuyin, text.as_str()),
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
            "words" => HistoryEvent::Committed {
                program,
                words: a
                    .split('\n')
                    .filter(|w| !w.is_empty())
                    .map(String::from)
                    .collect(),
            },
            "choose" => HistoryEvent::CandidateChosen {
                program,
                zhuyin: a,
                chosen: b,
            },
            "toggle" => HistoryEvent::LangToggled {
                program,
                to_english: match b.as_str() {
                    "1" => true,
                    "0" => false,
                    _ => return None,
                },
            },
            "revert" => HistoryEvent::AutoCorrectionReverted {
                program,
                from: a,
                to: b,
            },
            "learn" => HistoryEvent::WordLearned {
                program,
                zhuyin: a,
                text: b,
            },
            "add" => HistoryEvent::WordAdded { zhuyin: a, text: b },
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
                "senti-ime-manager",
            ]
            .map(String::from)
            .to_vec(),
            retention_days: 180,
        }
    }
}

impl PrivacyPolicy {
    pub fn allows(&self, ev: &HistoryEvent) -> bool {
        let program = ev.program().to_lowercase();
        self.enabled
            && !self
                .blocked_programs
                .iter()
                .map(|p| p.trim().to_lowercase())
                .any(|p| !p.is_empty() && program.contains(&p))
    }
}

pub trait HistoryStore: Send {
    fn append(&mut self, ev: &HistoryEvent) -> io::Result<()>;
    fn events(&self) -> io::Result<Vec<(u64, HistoryEvent)>>;
    fn wipe(&mut self) -> io::Result<()>;
    fn prune(&mut self, retention_days: u32) -> io::Result<()>;
    fn verify(&self) -> io::Result<Integrity>;
    fn transform(&mut self, f: &mut dyn FnMut(HistoryEvent) -> Vec<HistoryEvent>)
    -> io::Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UserWord {
    pub zhuyin: String,
    pub text: String,
    pub count: u32,
    pub manual: bool,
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

#[derive(Debug, Default)]
struct Counts {
    chosen: HashMap<String, f32>,
    committed: HashMap<String, f32>,
    pairs: HashMap<(String, String), f32>,
    learned: HashMap<(String, String), u32>,
    manual: HashSet<(String, String)>,
    reverted: HashMap<(String, String), u32>,
    sentences: Vec<String>,
}

impl Counts {
    fn add(&mut self, ev: &HistoryEvent, weight: f32) {
        match ev {
            HistoryEvent::CandidateChosen { chosen, .. } if !chosen.is_empty() => {
                *self.chosen.entry(chosen.clone()).or_default() += weight;
            }
            HistoryEvent::WordLearned { zhuyin, text, .. }
                if !zhuyin.is_empty() && !text.is_empty() =>
            {
                *self
                    .learned
                    .entry((zhuyin.clone(), text.clone()))
                    .or_default() += 1;
            }
            HistoryEvent::WordAdded { zhuyin, text } if !zhuyin.is_empty() && !text.is_empty() => {
                self.manual.insert((zhuyin.clone(), text.clone()));
            }
            HistoryEvent::AutoCorrectionReverted { from, to, .. }
                if !from.is_empty() && !to.is_empty() =>
            {
                *self.reverted.entry((to.clone(), from.clone())).or_default() += 1;
            }
            HistoryEvent::Committed { words, .. } => {
                self.sentences.push(words.concat());
                for w in words.iter().filter(|w| !w.is_empty()) {
                    *self.committed.entry(w.clone()).or_default() += weight;
                }
                for pair in words
                    .windows(2)
                    .filter(|p| !p[0].is_empty() && !p[1].is_empty())
                {
                    *self
                        .pairs
                        .entry((pair[0].clone(), pair[1].clone()))
                        .or_default() += weight;
                }
            }
            _ => {}
        }
    }
}

pub struct Recorder {
    pub policy: PrivacyPolicy,
    pub paused: bool,
    pub weights: BoostWeights,
    store: Box<dyn HistoryStore>,
    counts: Option<Counts>,
}

impl Recorder {
    pub fn new(policy: PrivacyPolicy, store: Box<dyn HistoryStore>) -> Self {
        Recorder {
            policy,
            paused: false,
            weights: BoostWeights::default(),
            store,
            counts: None,
        }
    }

    pub fn record(&mut self, ev: &HistoryEvent, record: bool) -> io::Result<bool> {
        if !record || self.paused || !self.policy.allows(ev) {
            return Ok(false);
        }
        if let HistoryEvent::Committed { words, .. } = ev
            && words.is_empty()
        {
            return Ok(false);
        }
        self.store.append(ev)?;
        if let Some(c) = &mut self.counts {
            c.add(ev, 1.0);
        }
        Ok(true)
    }

    fn counts(&mut self) -> io::Result<&Counts> {
        if self.counts.is_none() {
            let mut c = Counts::default();
            let t = now();
            for (ts, ev) in self.store.events()? {
                c.add(&ev, recency(t, ts));
            }
            self.counts = Some(c);
        }
        Ok(self.counts.get_or_insert_with(Counts::default))
    }

    pub fn word_weights(&mut self) -> io::Result<HashMap<String, f32>> {
        let w = self.weights;
        let c = self.counts()?;
        let mut out: HashMap<String, f32> = HashMap::new();
        for (map, weight) in [(&c.chosen, w.chosen), (&c.committed, w.committed)] {
            if weight <= 0.0 {
                continue;
            }
            for (word, n) in map {
                *out.entry(word.clone()).or_insert(0.0) += weight * *n;
            }
        }
        Ok(out)
    }

    pub fn lexicon_boost(&mut self, scale: f32) -> io::Result<HashMap<String, f32>> {
        Ok(self
            .word_weights()?
            .into_iter()
            .map(|(w, c)| (w, c.ln_1p() * scale))
            .collect())
    }

    pub fn bigram_boost(&mut self, scale: f32) -> io::Result<HashMap<(String, String), f32>> {
        Ok(self
            .counts()?
            .pairs
            .iter()
            .map(|(pair, &n)| (pair.clone(), n.ln_1p() * scale))
            .collect())
    }

    pub fn sentences(&mut self) -> io::Result<Vec<String>> {
        Ok(self.counts()?.sentences.clone())
    }

    pub fn reverted_corrections(&mut self) -> io::Result<HashMap<(String, String), u32>> {
        Ok(self.counts()?.reverted.clone())
    }

    pub fn user_words(&mut self) -> io::Result<Vec<UserWord>> {
        let c = self.counts()?;
        let mut merged: HashMap<(String, String), (u32, bool)> = HashMap::new();
        for (key, &n) in &c.learned {
            merged.entry(key.clone()).or_default().0 += n;
        }
        for key in &c.manual {
            let e = merged.entry(key.clone()).or_default();
            e.0 = e.0.max(MANUAL_WEIGHT);
            e.1 = true;
        }
        let mut out: Vec<UserWord> = merged
            .into_iter()
            .map(|((zhuyin, text), (count, manual))| UserWord {
                zhuyin,
                text,
                count,
                manual,
            })
            .collect();
        out.sort();
        Ok(out)
    }

    pub fn learned_words(&mut self) -> io::Result<Vec<(String, String, u32)>> {
        Ok(self
            .user_words()?
            .into_iter()
            .map(|w| (w.zhuyin, w.text, w.count))
            .collect())
    }

    pub fn add_word(&mut self, zhuyin: &str, text: &str) -> io::Result<()> {
        if zhuyin.is_empty() || text.is_empty() {
            return Err(invalid("詞與注音都不可為空"));
        }
        let ev = HistoryEvent::WordAdded {
            zhuyin: zhuyin.to_string(),
            text: text.to_string(),
        };
        self.store.append(&ev)?;
        if let Some(c) = &mut self.counts {
            c.add(&ev, 1.0);
        }
        Ok(())
    }

    pub fn forget_word(&mut self, text: &str) -> io::Result<()> {
        self.counts = None;
        self.store.transform(&mut |ev| scrub(ev, |t| t == text))
    }

    pub fn forget_learned(&mut self) -> io::Result<()> {
        self.counts = None;
        self.store.transform(&mut |ev| match ev {
            HistoryEvent::WordLearned { .. } | HistoryEvent::WordAdded { .. } => Vec::new(),
            other => vec![other],
        })
    }

    pub fn wipe(&mut self) -> io::Result<()> {
        self.store.wipe()?;
        self.counts = Some(Counts::default());
        Ok(())
    }

    pub fn prune(&mut self) -> io::Result<()> {
        self.counts = None;
        self.store.prune(self.policy.retention_days)
    }

    pub fn verify(&self) -> io::Result<Integrity> {
        self.store.verify()
    }
}

fn scrub(ev: HistoryEvent, hit: impl Fn(&str) -> bool) -> Vec<HistoryEvent> {
    match ev {
        HistoryEvent::CandidateChosen { chosen, .. } if hit(&chosen) => Vec::new(),
        HistoryEvent::WordLearned { text, .. } | HistoryEvent::WordAdded { text, .. }
            if hit(&text) =>
        {
            Vec::new()
        }
        HistoryEvent::Committed { program, words } if words.iter().any(|w| hit(w)) => {
            let mut out = Vec::new();
            let mut run: Vec<String> = Vec::new();
            for w in words {
                if hit(&w) {
                    if !run.is_empty() {
                        out.push(HistoryEvent::Committed {
                            program: program.clone(),
                            words: std::mem::take(&mut run),
                        });
                    }
                } else {
                    run.push(w);
                }
            }
            if !run.is_empty() {
                out.push(HistoryEvent::Committed {
                    program,
                    words: run,
                });
            }
            out
        }
        other => vec![other],
    }
}

fn recency(now: u64, ts: u64) -> f32 {
    let days = now.saturating_sub(ts) as f32 / SECS_PER_DAY as f32;
    0.5f32.powf(days / RECENCY_HALF_LIFE_DAYS)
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

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

mod store;

pub use store::FileStore;

#[cfg(test)]
mod tests;
