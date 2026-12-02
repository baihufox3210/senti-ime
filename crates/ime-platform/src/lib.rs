use std::io;
use std::path::PathBuf;

pub const APP: &str = "senti-ime";

pub mod paths {
    use super::*;

    fn env_dir(var: &str) -> Option<PathBuf> {
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    fn home() -> PathBuf {
        env_dir("HOME").unwrap_or_else(|| PathBuf::from("."))
    }

    /// 使用者資料（輸入紀錄、個人詞庫）。
    pub fn data_dir() -> PathBuf {
        #[cfg(target_os = "linux")]
        return env_dir("XDG_DATA_HOME")
            .unwrap_or_else(|| home().join(".local/share"))
            .join(APP);
        #[cfg(target_os = "macos")]
        return home().join("Library/Application Support").join(APP);
        #[cfg(windows)]
        return env_dir("LOCALAPPDATA").unwrap_or_else(home).join(APP);
        #[allow(unreachable_code)]
        home().join(format!(".{APP}"))
    }

    pub fn config_dir() -> PathBuf {
        #[cfg(target_os = "linux")]
        return env_dir("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home().join(".config"))
            .join(APP);
        #[allow(unreachable_code)]
        data_dir()
    }

    /// 系統安裝的詞庫、模型（唯讀）。
    pub fn system_data_dirs() -> Vec<PathBuf> {
        let mut v = vec![data_dir()];
        #[cfg(target_os = "linux")]
        {
            let dirs = std::env::var("XDG_DATA_DIRS")
                .unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
            v.extend(
                dirs.split(':')
                    .filter(|d| !d.is_empty())
                    .map(|d| PathBuf::from(d).join(APP)),
            );
        }
        v
    }

    /// 找第一個存在的資料檔。
    pub fn find_data(name: &str) -> Option<PathBuf> {
        system_data_dirs()
            .into_iter()
            .map(|d| d.join(name))
            .find(|p| p.exists())
    }

    /// daemon 監聽的位址。
    pub fn ipc_endpoint() -> String {
        #[cfg(unix)]
        {
            let dir = env_dir("XDG_RUNTIME_DIR").unwrap_or_else(std::env::temp_dir);
            dir.join(format!("{APP}.sock"))
                .to_string_lossy()
                .into_owned()
        }
        #[cfg(windows)]
        {
            format!(r"\\.\pipe\{APP}")
        }
    }
}

pub mod transport {
    //! 目前只實作 Unix；Windows 的 named pipe 實作同樣的介面即可。
    #[cfg(unix)]
    pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

    #[cfg(unix)]
    pub fn bind(endpoint: &str) -> std::io::Result<Listener> {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_file(endpoint); // 清掉上次殘留
        let l = Listener::bind(endpoint)?;
        std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
        Ok(l)
    }

    #[cfg(unix)]
    pub fn connect(endpoint: &str) -> std::io::Result<Stream> {
        Stream::connect(endpoint)
    }
}

pub const KEY_LEN: usize = 32;

pub type Key = [u8; KEY_LEN];

pub trait KeyStore: Send + Sync {
    fn get_or_create(&self, name: &str) -> io::Result<Key>;
}

fn check_name(name: &str) -> io::Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("金鑰名稱只能使用英數字、- 與 _：{name:?}"),
        ))
    }
}

fn new_key() -> io::Result<Key> {
    let mut k = [0u8; KEY_LEN];
    getrandom::fill(&mut k).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(k)
}

fn to_key(bytes: Vec<u8>, origin: &str) -> io::Result<Key> {
    bytes.try_into().map_err(|b: Vec<u8>| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{origin} 的金鑰長度為 {} bytes，應為 {KEY_LEN}", b.len()),
        )
    })
}

pub struct SystemKeyStore {
    service: String,
}

impl SystemKeyStore {
    pub fn new() -> Self {
        Self::with_service(APP)
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        SystemKeyStore {
            service: service.into(),
        }
    }
}

impl Default for SystemKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyStore for SystemKeyStore {
    fn get_or_create(&self, name: &str) -> io::Result<Key> {
        check_name(name)?;
        let origin = format!("系統金鑰庫 {}/{name}", self.service);
        let entry = keyring::Entry::new(&self.service, name).map_err(io::Error::other)?;
        match entry.get_secret() {
            Ok(bytes) => return to_key(bytes, &origin),
            Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(io::Error::other(e)),
        }
        entry.set_secret(&new_key()?).map_err(io::Error::other)?;
        to_key(entry.get_secret().map_err(io::Error::other)?, &origin)
    }
}

pub struct FileKeyStore {
    pub dir: PathBuf,
}

impl FileKeyStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        FileKeyStore { dir: dir.into() }
    }

    fn create_dir(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&self.dir)
    }

    fn read(&self, path: &std::path::Path) -> io::Result<Option<Key>> {
        match std::fs::read(path) {
            Ok(bytes) => to_key(bytes, &path.display().to_string()).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl KeyStore for FileKeyStore {
    fn get_or_create(&self, name: &str) -> io::Result<Key> {
        use std::io::Write;

        check_name(name)?;
        let path = self.dir.join(format!("{name}.key"));
        if let Some(k) = self.read(&path)? {
            return Ok(k);
        }

        self.create_dir()?;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .dir
            .join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let key = new_key()?;
        {
            let mut f = opts.open(&tmp)?;
            f.write_all(&key)?;
            f.sync_all()?;
        }
        let linked = std::fs::hard_link(&tmp, &path);
        std::fs::remove_file(&tmp)?;
        match linked {
            Ok(()) => Ok(key),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self
                .read(&path)?
                .ok_or_else(|| io::Error::other("金鑰檔建立後消失")),
            Err(e) => Err(e),
        }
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
                "ime-platform-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn file_key_is_created_once_and_reused() {
        let dir = TempDir::new();
        let store = FileKeyStore::new(dir.0.join("keys"));
        let a = store.get_or_create("history").unwrap();
        let b = store.get_or_create("history").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, [0u8; KEY_LEN]);
        assert_ne!(a, store.get_or_create("other").unwrap());
    }

    #[test]
    fn concurrent_creation_agrees_on_one_key() {
        let dir = TempDir::new();
        let path = dir.0.join("keys");
        let keys: Vec<Key> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| s.spawn(|| FileKeyStore::new(&path).get_or_create("history")))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap().unwrap())
                .collect()
        });
        assert!(keys.windows(2).all(|w| w[0] == w[1]));
    }

    #[test]
    fn corrupted_key_file_is_an_error_not_overwritten() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("history.key");
        std::fs::write(&path, b"short").unwrap();
        let err = FileKeyStore::new(&dir.0)
            .get_or_create("history")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
    }

    #[test]
    fn key_names_cannot_escape_the_directory() {
        let dir = TempDir::new();
        let store = FileKeyStore::new(&dir.0);
        for bad in ["", "../x", "a/b", "a.key", "鍵"] {
            let err = store.get_or_create(bad).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert!(!dir.0.exists());
    }

    #[cfg(unix)]
    #[test]
    fn key_file_and_directory_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let keys = dir.0.join("keys");
        FileKeyStore::new(&keys).get_or_create("history").unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&keys), 0o700);
        assert_eq!(mode(&keys.join("history.key")), 0o600);
        assert_eq!(std::fs::read_dir(&keys).unwrap().count(), 1);
    }

    #[test]
    #[ignore = "需要可用的系統金鑰庫（Secret Service / Keychain / Credential Manager）"]
    fn system_key_store_round_trip() {
        let store = SystemKeyStore::with_service(format!("{APP}-test-{}", std::process::id()));
        let a = store.get_or_create("history").unwrap();
        assert_eq!(a, store.get_or_create("history").unwrap());
        keyring::Entry::new(&store.service, "history")
            .unwrap()
            .delete_credential()
            .unwrap();
    }
}
