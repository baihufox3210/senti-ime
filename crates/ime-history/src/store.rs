use super::*;

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(b)
}

pub(crate) fn pad(msg: &[u8]) -> Zeroizing<Vec<u8>> {
    let len = (msg.len() + 1).div_ceil(PAD_BLOCK) * PAD_BLOCK;
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    out.extend_from_slice(msg);
    out.push(0x80);
    out.resize(len, 0);
    out
}

pub(crate) fn unpad(buf: &[u8]) -> Option<&[u8]> {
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

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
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
    pub(crate) limit: u64,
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

    pub(crate) fn rewrite(&mut self, events: Vec<(u64, HistoryEvent)>) -> io::Result<()> {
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
