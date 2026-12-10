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

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(b)
}

fn pad(msg: &[u8]) -> Zeroizing<Vec<u8>> {
    let len = (msg.len() + 1).div_ceil(PAD_BLOCK) * PAD_BLOCK;
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    out.extend_from_slice(msg);
    out.push(0x80);
    out.resize(len, 0);
    out
}

fn unpad(buf: &[u8]) -> Option<&[u8]> {
    let end = buf.iter().rposition(|&b| b != 0)?;
    (buf[end] == 0x80).then(|| &buf[..end])
}

fn private_options() -> OpenOptions {
    #[allow(unused_mut)]
    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts
}

fn restrict(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    fs::create_dir_all(dir)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(|| "history".into(), |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}{suffix}"))
}

fn lock(path: &Path) -> io::Result<File> {
    let f = private_options()
        .create(true)
        .read(true)
        .write(true)
        .open(sibling(path, ".lock"))?;
    f.lock()?;
    Ok(f)
}

fn read_lines(path: &Path, limit: u64) -> io::Result<Vec<String>> {
    let mut f = match private_options().read(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    Read::take(&mut f, limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid(format!(
            "紀錄檔超過 {limit} bytes：{}",
            path.display()
        )));
    }
    Ok(bytes
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .collect())
}

fn write_atomic(path: &Path, lines: &[String]) -> io::Result<u64> {
    let tmp = sibling(
        path,
        &format!(".{:032x}.tmp", u128::from_le_bytes(random()?)),
    );
    let result = (|| {
        let mut f = private_options().write(true).create_new(true).open(&tmp)?;
        let mut buf = Zeroizing::new(Vec::new());
        for l in lines {
            buf.extend_from_slice(l.as_bytes());
            buf.push(b'\n');
        }
        f.write_all(&buf)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            File::open(dir)?.sync_all()?;
        }
        Ok(buf.len() as u64)
    })();
    if result.is_err() {
        fs::remove_file(&tmp).ok();
    }
    result
}

struct FileCipher {
    file_id: [u8; FILE_ID_LEN],
    aead: XChaCha20Poly1305,
}

impl FileCipher {
    fn derive(master: &Key, file_id: [u8; FILE_ID_LEN]) -> Self {
        let mut sub = Zeroizing::new([0u8; KEY_LEN]);
        Hkdf::<Sha256>::new(Some(&file_id), master)
            .expand(KDF_INFO, sub.as_mut())
            .expect("HKDF-SHA256 可輸出 32 bytes");
        FileCipher {
            file_id,
            aead: XChaCha20Poly1305::new((&*sub).into()),
        }
    }

    fn fresh(master: &Key) -> io::Result<Self> {
        Ok(Self::derive(master, random()?))
    }

    fn aad(&self, domain: &[u8], seq: Option<u64>) -> Vec<u8> {
        let mut aad = Vec::with_capacity(domain.len() + FILE_ID_LEN + 8);
        aad.extend_from_slice(domain);
        aad.extend_from_slice(&self.file_id);
        if let Some(seq) = seq {
            aad.extend_from_slice(&seq.to_be_bytes());
        }
        aad
    }

    fn seal(&self, aad: &[u8], msg: &[u8]) -> io::Result<String> {
        let nonce: [u8; NONCE_LEN] = random()?;
        let ct = self
            .aead
            .encrypt(XNonce::from_slice(&nonce), Payload { msg, aad })
            .map_err(|_| io::Error::other("加密失敗"))?;
        let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ct);
        Ok(B64.encode(out))
    }

    fn open(&self, aad: &[u8], text: &str) -> Option<Zeroizing<Vec<u8>>> {
        let bytes = B64.decode(text.trim_end_matches('\r')).ok()?;
        if bytes.len() < NONCE_LEN {
            return None;
        }
        let (nonce, ct) = bytes.split_at(NONCE_LEN);
        self.aead
            .decrypt(XNonce::from_slice(nonce), Payload { msg: ct, aad })
            .ok()
            .map(Zeroizing::new)
    }

    fn header_line(&self) -> io::Result<String> {
        let check = self.seal(&self.aad(AAD_HEADER, None), &pad(KEY_CHECK))?;
        Ok(format!(
            "{HEADER_TAG}\t{FORMAT_VERSION}\t{}\t{check}",
            B64.encode(self.file_id)
        ))
    }

    fn parse_header(master: &Key, line: &str, path: &Path) -> io::Result<Self> {
        let fail = |what: &str| invalid(format!("{what}：{}", path.display()));
        let mut cols = line.trim_end_matches('\r').split('\t');
        if cols.next() != Some(HEADER_TAG) {
            return Err(fail("無法辨識的紀錄檔格式"));
        }
        if cols.next() != Some(FORMAT_VERSION) {
            return Err(fail("不支援的紀錄檔版本"));
        }
        let file_id: [u8; FILE_ID_LEN] = cols
            .next()
            .and_then(|c| B64.decode(c).ok())
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| fail("紀錄檔檔頭損壞"))?;
        let check = cols.next().ok_or_else(|| fail("紀錄檔檔頭損壞"))?;
        if cols.next().is_some() {
            return Err(fail("紀錄檔檔頭損壞"));
        }
        let cipher = Self::derive(master, file_id);
        match cipher.open(&cipher.aad(AAD_HEADER, None), check) {
            Some(p) if unpad(&p) == Some(KEY_CHECK) => Ok(cipher),
            _ => Err(fail("紀錄檔金鑰不符")),
        }
    }

    fn seal_record(&self, seq: u64, ts: u64, ev: &HistoryEvent) -> io::Result<String> {
        let plain = Zeroizing::new(ev.encode(ts));
        let body = self.seal(&self.aad(AAD_RECORD, Some(seq)), &pad(plain.as_bytes()))?;
        Ok(format!("{seq}\t{body}"))
    }

    fn open_record(&self, line: &str) -> Option<(u64, u64, HistoryEvent)> {
        let (seq, body) = line.split_once('\t')?;
        if !seq.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let seq: u64 = seq.parse().ok()?;
        let plain = self.open(&self.aad(AAD_RECORD, Some(seq)), body)?;
        let text = std::str::from_utf8(unpad(&plain)?).ok()?;
        let (ts, ev) = HistoryEvent::decode(text)?;
        Some((seq, ts, ev))
    }
}

struct Scan {
    cipher: FileCipher,
    events: Vec<(u64, HistoryEvent)>,
    integrity: Integrity,
    next_seq: u64,
}

fn scan(master: &Key, path: &Path, lines: &[String]) -> io::Result<Option<Scan>> {
    let Some((first, records)) = lines.split_first() else {
        return Ok(None);
    };
    let cipher = FileCipher::parse_header(master, first, path)?;
    let mut integrity = Integrity::default();
    let mut seen = HashSet::new();
    let mut events = Vec::new();
    let mut expected = 0u64;
    for line in records {
        let Some((seq, ts, ev)) = cipher.open_record(line) else {
            integrity.corrupted += 1;
            continue;
        };
        if !seen.insert(seq) {
            integrity.out_of_order += 1;
            continue;
        }
        if seq < expected {
            integrity.out_of_order += 1;
        } else {
            integrity.missing = integrity.missing.saturating_add(seq - expected);
            expected = seq.saturating_add(1);
        }
        integrity.records += 1;
        events.push((ts, ev));
    }
    Ok(Some(Scan {
        cipher,
        events,
        integrity,
        next_seq: expected,
    }))
}

pub struct FileStore {
    path: PathBuf,
    master: Zeroizing<Key>,
    cipher: FileCipher,
    next_seq: u64,
    known_len: u64,
    limit: u64,
}

impl FileStore {
    pub fn open(path: PathBuf, key: &Key) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let master = Zeroizing::new(*key);
        let _lock = lock(&path)?;
        restrict(&private_options().create(true).append(true).open(&path)?)?;

        let lines = read_lines(&path, MAX_FILE_BYTES)?;
        if let Some(first) = lines.first()
            && !first.starts_with(HEADER_TAG)
        {
            return Err(invalid(format!(
                "無法辨識的紀錄檔格式，未做任何修改：{}",
                path.display()
            )));
        }
        if lines.is_empty() {
            let mut store = FileStore {
                cipher: FileCipher::fresh(&master)?,
                path,
                master,
                next_seq: 0,
                known_len: 0,
                limit: MAX_FILE_BYTES,
            };
            store.rewrite(Vec::new())?;
            return Ok(store);
        }

        let scan = scan(&master, &path, &lines)?.expect("檔頭已確認存在");
        let known_len = fs::metadata(&path)?.len();
        Ok(FileStore {
            path,
            master,
            cipher: scan.cipher,
            next_seq: scan.next_seq,
            known_len,
            limit: MAX_FILE_BYTES,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_size_limit(&mut self, bytes: u64) {
        self.limit = bytes.clamp(MIN_FILE_BYTES, MAX_FILE_BYTES);
    }

    fn compact(&mut self) -> io::Result<()> {
        let Some(scan) = self.scan()? else {
            return Ok(());
        };
        let records = scan.events.len().max(1) as u64;
        let per_record = (self.known_len / records).max(1);
        let keep = usize::try_from(self.limit / 2 / per_record).unwrap_or(usize::MAX);
        let skip = scan.events.len().saturating_sub(keep);
        self.rewrite(
            scan.events
                .into_iter()
                .enumerate()
                .filter(|(i, (_, ev))| *i >= skip || ev.is_manual())
                .map(|(_, e)| e)
                .collect(),
        )
    }

    fn rewrite(&mut self, events: Vec<(u64, HistoryEvent)>) -> io::Result<()> {
        let cipher = FileCipher::fresh(&self.master)?;
        let mut lines = Vec::with_capacity(events.len() + 1);
        lines.push(cipher.header_line()?);
        for (seq, (ts, ev)) in (0u64..).zip(&events) {
            lines.push(cipher.seal_record(seq, *ts, ev)?);
        }
        self.known_len = write_atomic(&self.path, &lines)?;
        self.next_seq = events.len() as u64;
        self.cipher = cipher;
        Ok(())
    }

    fn scan(&self) -> io::Result<Option<Scan>> {
        scan(
            &self.master,
            &self.path,
            &read_lines(&self.path, self.limit)?,
        )
    }
}

impl HistoryStore for FileStore {
    fn append(&mut self, ev: &HistoryEvent) -> io::Result<()> {
        let _lock = lock(&self.path)?;
        let mut f = private_options()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let len = f.metadata()?.len();
        let mut out = Zeroizing::new(String::new());
        if len != self.known_len {
            match self.scan()? {
                Some(scan) => {
                    self.cipher = scan.cipher;
                    self.next_seq = scan.next_seq;
                }
                None => {
                    self.cipher = FileCipher::fresh(&self.master)?;
                    self.next_seq = 0;
                    out.push_str(&self.cipher.header_line()?);
                    out.push('\n');
                }
            }
        }
        out.push_str(&self.cipher.seal_record(self.next_seq, now(), ev)?);
        out.push('\n');
        f.write_all(out.as_bytes())?;
        f.sync_data()?;
        self.next_seq += 1;
        self.known_len = f.metadata()?.len();
        if self.known_len > self.limit / 4 * 3 {
            self.compact()?;
        }
        Ok(())
    }

    fn events(&self) -> io::Result<Vec<(u64, HistoryEvent)>> {
        Ok(self.scan()?.map(|s| s.events).unwrap_or_default())
    }

    fn wipe(&mut self) -> io::Result<()> {
        let _lock = lock(&self.path)?;
        self.rewrite(Vec::new())
    }

    fn prune(&mut self, retention_days: u32) -> io::Result<()> {
        let _lock = lock(&self.path)?;
        let cutoff = now().saturating_sub(u64::from(retention_days) * SECS_PER_DAY);
        let keep = self
            .scan()?
            .map(|s| s.events)
            .unwrap_or_default()
            .into_iter()
            .filter(|(ts, ev)| *ts >= cutoff || ev.is_manual())
            .collect();
        self.rewrite(keep)
    }

    fn verify(&self) -> io::Result<Integrity> {
        Ok(self.scan()?.map(|s| s.integrity).unwrap_or_default())
    }

    fn transform(
        &mut self,
        f: &mut dyn FnMut(HistoryEvent) -> Vec<HistoryEvent>,
    ) -> io::Result<()> {
        let _lock = lock(&self.path)?;
        let kept = self
            .scan()?
            .map(|s| s.events)
            .unwrap_or_default()
            .into_iter()
            .flat_map(|(ts, ev)| f(ev).into_iter().map(move |e| (ts, e)))
            .collect();
        self.rewrite(kept)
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
            TempDir(std::env::temp_dir().join(format!(
                "ime-history-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            )))
        }

        fn file(&self) -> PathBuf {
            self.0.join("history").join("h.log")
        }

        fn lines(&self) -> Vec<String> {
            fs::read_to_string(self.file())
                .unwrap()
                .lines()
                .map(String::from)
                .collect()
        }

        fn write_lines(&self, lines: &[String]) {
            fs::write(self.file(), lines.join("\n") + "\n").unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    const KEY: Key = [7; KEY_LEN];

    fn chosen(program: &str, word: &str) -> HistoryEvent {
        HistoryEvent::CandidateChosen {
            program: program.into(),
            zhuyin: "ㄍㄢˇ".into(),
            chosen: word.into(),
        }
    }

    fn committed(words: &[&str]) -> HistoryEvent {
        HistoryEvent::Committed {
            program: "kate".into(),
            words: words.iter().map(|w| w.to_string()).collect(),
        }
    }

    fn open(dir: &TempDir) -> FileStore {
        FileStore::open(dir.file(), &KEY).unwrap()
    }

    fn recorder(dir: &TempDir) -> Recorder {
        Recorder::new(PrivacyPolicy::default(), Box::new(open(dir)))
    }

    fn kinds(store: &FileStore) -> Vec<HistoryEvent> {
        store
            .events()
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect()
    }

    fn filled(dir: &TempDir, words: &[&str]) -> FileStore {
        let mut store = open(dir);
        for w in words {
            store.append(&chosen("kate", w)).unwrap();
        }
        store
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
    fn blocklist_matches_app_ids_by_substring() {
        let p = PrivacyPolicy::default();
        for name in [
            "org.keepassxc.KeePassXC",
            "KeePassXC",
            "com.bitwarden.desktop",
            "org.gnome.seahorse.Application",
            "1Password",
        ] {
            assert!(!p.allows(&chosen(name, "敢")), "{name} 應被擋下");
        }
        assert!(p.allows(&chosen("kate", "敢")));
        assert!(p.allows(&chosen("", "敢")));
        let blank = PrivacyPolicy {
            blocked_programs: vec!["".into(), "  ".into()],
            ..PrivacyPolicy::default()
        };
        assert!(blank.allows(&chosen("kate", "敢")));
    }

    #[test]
    fn boost_grows_with_choices_and_wipe_clears_it() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&chosen("kate", "敢"), true).unwrap();
        let once = r.lexicon_boost(1.0).unwrap()["敢"];
        r.record(&chosen("kate", "敢"), true).unwrap();
        let twice = r.lexicon_boost(1.0).unwrap()["敢"];
        assert!(once > 0.0 && twice > once);

        r.wipe().unwrap();
        assert!(r.lexicon_boost(1.0).unwrap().is_empty());
        assert!(r.record(&chosen("kate", "感"), true).unwrap());
        assert_eq!(r.lexicon_boost(1.0).unwrap().len(), 1);
        assert!(r.verify().unwrap().is_intact());
    }

    #[test]
    fn committed_words_count_with_lower_weight() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&committed(&["天氣", "很好"]), true).unwrap();
        r.record(&committed(&["天氣"]), true).unwrap();
        r.record(&chosen("kate", "敢"), true).unwrap();

        let w = r.word_weights().unwrap();
        assert!((w["天氣"] - 2.0 * r.weights.committed).abs() < 1e-6);
        assert!((w["很好"] - r.weights.committed).abs() < 1e-6);
        assert!((w["敢"] - r.weights.chosen).abs() < 1e-6);

        r.weights.committed = 0.0;
        assert!(!r.word_weights().unwrap().contains_key("天氣"));
    }

    #[test]
    fn recent_choices_weigh_more_than_old_ones() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        store
            .rewrite(vec![
                (now() - 120 * SECS_PER_DAY, chosen("kate", "舊")),
                (now() - SECS_PER_DAY, chosen("kate", "新")),
            ])
            .unwrap();
        let mut r = Recorder::new(PrivacyPolicy::default(), Box::new(store));
        let w = r.word_weights().unwrap();
        assert!(w["新"] > 0.9 * r.weights.chosen);
        assert!((w["舊"] - 0.25 * r.weights.chosen).abs() < 0.01);
    }

    #[test]
    fn many_old_choices_can_still_outweigh_one_recent_choice() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        let old = now() - 60 * SECS_PER_DAY;
        let mut events = vec![(now(), chosen("kate", "新"))];
        events.extend((0..8).map(|_| (old, chosen("kate", "舊"))));
        store.rewrite(events).unwrap();
        let mut r = Recorder::new(PrivacyPolicy::default(), Box::new(store));
        let w = r.word_weights().unwrap();
        assert!(w["舊"] > w["新"]);
    }

    #[test]
    fn commits_without_words_are_not_recorded() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        assert!(!r.record(&committed(&[]), true).unwrap());
        assert!(r.verify().unwrap().records == 0);
    }

    #[test]
    fn cached_counts_match_a_fresh_reload() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&committed(&["天氣"]), true).unwrap();
        let before = r.word_weights().unwrap();
        r.record(&committed(&["天氣", "很好"]), true).unwrap();
        r.record(&chosen("kate", "敢"), true).unwrap();
        let cached = r.word_weights().unwrap();
        assert_ne!(before, cached);
        let fresh = recorder(&dir).word_weights().unwrap();
        assert_weights_close(&cached, &fresh);
        r.prune().unwrap();
        assert_weights_close(&r.word_weights().unwrap(), &fresh);
    }

    fn assert_weights_close(a: &HashMap<String, f32>, b: &HashMap<String, f32>) {
        let mut keys: Vec<_> = a.keys().collect();
        keys.sort();
        let mut other: Vec<_> = b.keys().collect();
        other.sort();
        assert_eq!(keys, other);
        for k in keys {
            assert!((a[k] - b[k]).abs() < 1e-4, "{k}: {} != {}", a[k], b[k]);
        }
    }

    #[test]
    fn every_event_kind_round_trips_with_special_characters() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        let events = [
            HistoryEvent::Committed {
                program: "a\tb".into(),
                words: vec!["x\\y".into(), "一\r".into(), "天\t氣".into()],
            },
            chosen("kate", "敢"),
            HistoryEvent::LangToggled {
                program: "kate".into(),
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
        assert_eq!(kinds(&store), events);
        assert_eq!(kinds(&open(&dir)), events);
    }

    #[test]
    fn file_contains_no_plaintext() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        store
            .append(&HistoryEvent::Committed {
                program: "secret-app".into(),
                words: vec!["你好".into()],
            })
            .unwrap();
        let raw = fs::read_to_string(dir.file()).unwrap();
        for needle in ["secret-app", "你好", "words"] {
            assert!(!raw.contains(needle), "{needle} 出現在紀錄檔中");
        }
    }

    #[test]
    fn record_length_does_not_reveal_text_length() {
        let dir = TempDir::new();
        filled(&dir, &["一", "一二三四五六七八九十"]);
        let lines = dir.lines();
        assert_eq!(lines[1].len(), lines[2].len());
    }

    #[test]
    fn same_event_encrypts_differently_each_time() {
        let dir = TempDir::new();
        filled(&dir, &["敢", "敢"]);
        let lines = dir.lines();
        assert_eq!(lines.len(), 3);
        let body = |l: &str| l.split_once('\t').unwrap().1.to_string();
        assert_ne!(body(&lines[1]), body(&lines[2]));
    }

    #[test]
    fn wrong_key_is_rejected_without_touching_the_file() {
        let dir = TempDir::new();
        filled(&dir, &["敢"]);
        let before = fs::read(dir.file()).unwrap();
        let err = FileStore::open(dir.file(), &[8; KEY_LEN]).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(dir.file()).unwrap(), before);
    }

    #[test]
    fn tampered_record_is_skipped_and_reported() {
        let dir = TempDir::new();
        let store = filled(&dir, &["敢", "感"]);
        let mut lines = dir.lines();
        let (seq, body) = lines[1].split_once('\t').unwrap();
        let mut bytes = B64.decode(body).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        lines[1] = format!("{seq}\t{}", B64.encode(bytes));
        dir.write_lines(&lines);
        assert_eq!(kinds(&store), [chosen("kate", "感")]);
        assert_eq!(store.verify().unwrap().corrupted, 1);
    }

    #[test]
    fn deleted_and_reordered_records_are_detected() {
        let dir = TempDir::new();
        let store = filled(&dir, &["一", "二", "三", "四"]);
        let lines = dir.lines();
        dir.write_lines(&[
            lines[0].clone(),
            lines[1].clone(),
            lines[3].clone(),
            lines[4].clone(),
        ]);
        let i = store.verify().unwrap();
        assert_eq!((i.records, i.missing, i.out_of_order), (3, 1, 0));

        dir.write_lines(&[lines[0].clone(), lines[2].clone(), lines[1].clone()]);
        let i = store.verify().unwrap();
        assert_eq!(i.out_of_order, 1);
        assert!(!i.is_intact());
    }

    #[test]
    fn replayed_record_counts_once() {
        let dir = TempDir::new();
        let store = filled(&dir, &["敢"]);
        let lines = dir.lines();
        dir.write_lines(&[lines[0].clone(), lines[1].clone(), lines[1].clone()]);
        assert_eq!(kinds(&store), [chosen("kate", "敢")]);
        assert_eq!(store.verify().unwrap().out_of_order, 1);
    }

    #[test]
    fn changed_sequence_number_fails_authentication() {
        let dir = TempDir::new();
        let store = filled(&dir, &["敢", "感"]);
        let mut lines = dir.lines();
        let body = lines[2].split_once('\t').unwrap().1.to_string();
        lines[2] = format!("0\t{body}");
        dir.write_lines(&lines);
        assert_eq!(store.verify().unwrap().corrupted, 1);
    }

    #[test]
    fn records_from_another_file_are_rejected() {
        let a = TempDir::new();
        let b = TempDir::new();
        filled(&a, &["甲"]);
        let store_b = filled(&b, &["乙"]);
        let mut lines = b.lines();
        lines.push(a.lines()[1].clone());
        b.write_lines(&lines);
        assert_eq!(kinds(&store_b), [chosen("kate", "乙")]);
    }

    #[test]
    fn prune_and_wipe_rotate_the_file_key() {
        let dir = TempDir::new();
        let mut store = filled(&dir, &["敢"]);
        let old = dir.lines();
        store.wipe().unwrap();
        let mut lines = dir.lines();
        assert_ne!(lines[0], old[0]);
        lines.push(old[1].clone());
        dir.write_lines(&lines);
        assert!(kinds(&store).is_empty());
    }

    #[test]
    fn prune_drops_only_expired_events() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        store
            .rewrite(vec![
                (now() - 10 * SECS_PER_DAY, chosen("kate", "舊")),
                (now(), chosen("kate", "新")),
            ])
            .unwrap();
        store.prune(5).unwrap();
        assert_eq!(kinds(&store), [chosen("kate", "新")]);
        assert_eq!(dir.lines().len(), 2);
        assert!(store.verify().unwrap().is_intact());
    }

    #[test]
    fn appends_continue_after_reopen() {
        let dir = TempDir::new();
        filled(&dir, &["一", "二"]);
        let mut store = open(&dir);
        store.append(&chosen("kate", "三")).unwrap();
        assert!(store.verify().unwrap().is_intact());
        assert_eq!(kinds(&store).len(), 3);
    }

    #[test]
    fn concurrent_writers_keep_the_sequence_intact() {
        let dir = TempDir::new();
        open(&dir);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    let mut store = open(&dir);
                    for _ in 0..10 {
                        store.append(&chosen("kate", "敢")).unwrap();
                    }
                });
            }
        });
        let store = open(&dir);
        let i = store.verify().unwrap();
        assert_eq!(i.records, 40);
        assert!(i.is_intact(), "{i:?}");
    }

    #[test]
    fn unrecognized_file_is_left_untouched() {
        let dir = TempDir::new();
        create_private_dir(dir.file().parent().unwrap()).unwrap();
        fs::write(dir.file(), "not a history file\n").unwrap();
        let err = FileStore::open(dir.file(), &KEY).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(dir.file()).unwrap(),
            "not a history file\n"
        );
    }

    #[test]
    fn append_after_external_truncation_starts_a_new_file() {
        let dir = TempDir::new();
        let mut store = filled(&dir, &["一"]);
        fs::write(dir.file(), "").unwrap();
        store.append(&chosen("kate", "敢")).unwrap();
        let reopened = open(&dir);
        assert_eq!(kinds(&reopened), [chosen("kate", "敢")]);
        assert!(reopened.verify().unwrap().is_intact());
    }

    #[test]
    fn missing_file_reads_as_empty() {
        let dir = TempDir::new();
        let store = open(&dir);
        fs::remove_file(dir.file()).unwrap();
        assert!(store.events().unwrap().is_empty());
    }

    #[test]
    fn oversized_file_is_refused() {
        let dir = TempDir::new();
        let store = open(&dir);
        let f = OpenOptions::new().append(true).open(dir.file()).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert_eq!(
            store.events().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn padding_round_trips_and_rejects_garbage() {
        for msg in [&b""[..], b"a", &[0x80; 63], &[0u8; 64], "一".as_bytes()] {
            let p = pad(msg);
            assert_eq!(p.len() % PAD_BLOCK, 0);
            assert_eq!(unpad(&p), Some(msg));
        }
        assert_eq!(unpad(&[0u8; 64]), None);
        assert_eq!(unpad(b"abc"), None);
    }

    #[cfg(unix)]
    #[test]
    fn history_file_and_directory_stay_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let mut store = open(&dir);
        assert_eq!(mode(dir.file().parent().unwrap()), 0o700);
        fs::set_permissions(dir.file(), fs::Permissions::from_mode(0o644)).unwrap();
        drop(store);
        store = open(&dir);
        assert_eq!(mode(&dir.file()), 0o600);
        store.wipe().unwrap();
        assert_eq!(mode(&dir.file()), 0o600);
        fs::remove_file(dir.file()).unwrap();
        store.append(&chosen("kate", "敢")).unwrap();
        assert_eq!(mode(&dir.file()), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_history_file_is_refused() {
        let dir = TempDir::new();
        create_private_dir(dir.file().parent().unwrap()).unwrap();
        let target = dir.0.join("target");
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.file()).unwrap();
        assert!(FileStore::open(dir.file(), &KEY).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn growing_history_is_compacted_and_keeps_the_newest_records() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        store.set_size_limit(MIN_FILE_BYTES);
        for i in 0..200 {
            store.append(&chosen("kate", &format!("詞{i}"))).unwrap();
            assert!(fs::metadata(dir.file()).unwrap().len() <= MIN_FILE_BYTES);
        }
        let words = kinds(&store);
        assert!(words.len() < 200);
        assert_eq!(words.last(), Some(&chosen("kate", "詞199")));
        assert!(!words.contains(&chosen("kate", "詞0")));
        assert!(store.verify().unwrap().is_intact());
        assert_eq!(kinds(&open(&dir)), words);
    }

    #[test]
    fn size_limit_is_clamped() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        store.set_size_limit(1);
        assert_eq!(store.limit, MIN_FILE_BYTES);
        store.set_size_limit(u64::MAX);
        assert_eq!(store.limit, MAX_FILE_BYTES);
    }

    #[test]
    fn bigram_boost_counts_adjacent_committed_words() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&committed(&["他", "在家"]), true).unwrap();
        r.record(&committed(&["他", "在家", "看書"]), true).unwrap();
        let b = r.bigram_boost(1.0).unwrap();
        assert!((b[&("他".into(), "在家".into())] - 2f32.ln_1p()).abs() < 1e-6);
        assert!((b[&("在家".into(), "看書".into())] - 1f32.ln_1p()).abs() < 1e-6);
        assert!(!b.contains_key(&("他".into(), "看書".into())));
        let mut reopened = recorder(&dir);
        assert_eq!(reopened.bigram_boost(1.0).unwrap(), b);
    }

    #[test]
    fn learned_words_round_trip_and_are_counted() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        let learn = |text: &str| HistoryEvent::WordLearned {
            program: "kate".into(),
            zhuyin: "ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ".into(),
            text: text.into(),
        };
        r.record(&learn("王小明"), true).unwrap();
        r.record(&learn("王小明"), true).unwrap();
        r.record(&learn("王曉明"), false).unwrap();
        let want = vec![("ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ".to_string(), "王小明".to_string(), 2)];
        assert_eq!(r.learned_words().unwrap(), want);
        assert_eq!(recorder(&dir).learned_words().unwrap(), want);
        assert_eq!(
            HistoryEvent::decode(&learn("王小明").encode(7)),
            Some((7, learn("王小明")))
        );
    }

    #[test]
    fn committed_sentences_are_listed_in_order() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        for words in [vec!["你好"], vec!["明天", "見"]] {
            let ev = HistoryEvent::Committed {
                program: "kate".into(),
                words: words.into_iter().map(String::from).collect(),
            };
            r.record(&ev, true).unwrap();
        }
        let want = vec!["你好".to_string(), "明天見".to_string()];
        assert_eq!(r.sentences().unwrap(), want);
        assert_eq!(recorder(&dir).sentences().unwrap(), want);
    }

    #[test]
    fn reverted_corrections_are_counted_by_original_and_correction() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        let revert = HistoryEvent::AutoCorrectionReverted {
            program: "kate".into(),
            from: "妳".into(),
            to: "你".into(),
        };
        r.record(&revert, true).unwrap();
        r.record(&revert, true).unwrap();
        let want = HashMap::from([(("你".to_string(), "妳".to_string()), 2)]);
        assert_eq!(r.reverted_corrections().unwrap(), want);
        assert_eq!(recorder(&dir).reverted_corrections().unwrap(), want);
    }

    const ZY: &str = "ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ";

    #[test]
    fn the_manager_test_box_is_never_recorded() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        assert!(!r.record(&chosen("senti-ime-manager", "敢"), true).unwrap());
        assert!(r.record(&chosen("kate", "敢"), true).unwrap());
    }

    fn learn(text: &str) -> HistoryEvent {
        HistoryEvent::WordLearned {
            program: "kate".into(),
            zhuyin: ZY.into(),
            text: text.into(),
        }
    }

    #[test]
    fn forgetting_a_word_removes_every_trace_of_it() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&learn("王小名"), true).unwrap();
        r.record(&learn("王小明"), true).unwrap();
        r.record(&chosen("kate", "王小名"), true).unwrap();
        r.forget_word("王小名").unwrap();
        let words = r.user_words().unwrap();
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "王小明");
        assert!(!r.word_weights().unwrap().contains_key("王小名"));
        let again = recorder(&dir).user_words().unwrap();
        assert_eq!(again, words);
    }

    #[test]
    fn forgetting_a_word_splits_commits_without_inventing_pairs() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&committed(&["甲", "壞", "乙", "丙"]), true)
            .unwrap();
        r.forget_word("壞").unwrap();
        let pairs = r.bigram_boost(1.0).unwrap();
        assert!(pairs.contains_key(&("乙".to_string(), "丙".to_string())));
        assert!(!pairs.contains_key(&("甲".to_string(), "乙".to_string())));
        assert!(!pairs.keys().any(|(a, b)| a == "壞" || b == "壞"));
        let weights = r.word_weights().unwrap();
        assert!(weights.contains_key("甲") && !weights.contains_key("壞"));
    }

    #[test]
    fn forgetting_unknown_text_changes_nothing() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&learn("王小明"), true).unwrap();
        r.record(&committed(&["甲", "乙"]), true).unwrap();
        let before = kinds(&open(&dir));
        r.forget_word("沒有").unwrap();
        assert_eq!(kinds(&open(&dir)), before);
    }

    #[test]
    fn added_words_are_listed_and_marked_manual() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.add_word(ZY, "王小明").unwrap();
        r.add_word("ㄌㄧˇ ㄏㄨㄚˋ", "李華").unwrap();
        let words = r.user_words().unwrap();
        assert!(words.iter().all(|w| w.manual && w.count >= MANUAL_WEIGHT));
        assert_eq!(words.len(), 2);
        assert!(r.learned_words().unwrap().iter().any(|w| w.1 == "李華"));
        assert_eq!(recorder(&dir).user_words().unwrap(), words);
    }

    #[test]
    fn added_words_survive_pruning_but_old_learned_words_do_not() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        let old = now() - 400 * SECS_PER_DAY;
        store
            .rewrite(vec![
                (old, learn("王小名")),
                (
                    old,
                    HistoryEvent::WordAdded {
                        zhuyin: ZY.into(),
                        text: "王小明".into(),
                    },
                ),
            ])
            .unwrap();
        store.prune(180).unwrap();
        let words = recorder(&dir).user_words().unwrap();
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "王小明");
    }

    #[test]
    fn adding_a_learned_word_marks_it_manual_and_keeps_the_count() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&learn("王小明"), true).unwrap();
        r.add_word(ZY, "王小明").unwrap();
        let words = r.user_words().unwrap();
        assert_eq!(words.len(), 1);
        assert!(words[0].manual);
        assert!(r.add_word("", "x").is_err());
        assert!(r.add_word(ZY, "").is_err());
    }

    #[test]
    fn forgetting_a_manual_word_removes_it_for_good() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.add_word(ZY, "王小明").unwrap();
        r.forget_word("王小明").unwrap();
        assert!(r.user_words().unwrap().is_empty());
        assert!(recorder(&dir).user_words().unwrap().is_empty());
    }

    #[test]
    fn forgetting_all_learned_words_keeps_the_rest_of_the_history() {
        let dir = TempDir::new();
        let mut r = recorder(&dir);
        r.record(&learn("王小明"), true).unwrap();
        r.add_word("ㄌㄧˇ ㄏㄨㄚˋ", "李華").unwrap();
        r.record(&chosen("kate", "甘"), true).unwrap();
        r.record(&committed(&["甲", "乙"]), true).unwrap();
        r.forget_learned().unwrap();
        assert!(r.user_words().unwrap().is_empty());
        assert!(r.word_weights().unwrap().contains_key("甘"));
        assert_eq!(r.bigram_boost(1.0).unwrap().len(), 1);
    }

    #[test]
    fn manual_words_are_kept_when_the_file_is_compacted() {
        let dir = TempDir::new();
        let mut store = open(&dir);
        store.set_size_limit(MIN_FILE_BYTES);
        store
            .append(&HistoryEvent::WordAdded {
                zhuyin: ZY.into(),
                text: "王小明".into(),
            })
            .unwrap();
        for i in 0..200 {
            store.append(&chosen("kate", &format!("字{i}"))).unwrap();
        }
        let manual = store
            .events()
            .unwrap()
            .into_iter()
            .filter(|(_, e)| e.is_manual())
            .count();
        assert_eq!(manual, 1);
        assert!(store.events().unwrap().len() < 200);
    }

    #[test]
    fn word_added_events_round_trip() {
        let ev = HistoryEvent::WordAdded {
            zhuyin: ZY.into(),
            text: "王小明".into(),
        };
        assert_eq!(HistoryEvent::decode(&ev.encode(9)), Some((9, ev)));
    }
}
