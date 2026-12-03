use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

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
            let dir = env_dir("XDG_RUNTIME_DIR").unwrap_or_else(|| {
                let uid = unsafe { libc::geteuid() };
                std::env::temp_dir().join(format!("{APP}-{uid}"))
            });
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
    #[cfg(unix)]
    pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};

    #[cfg(unix)]
    use std::io;
    #[cfg(unix)]
    use std::path::Path;

    #[cfg(unix)]
    fn refuse(msg: String) -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, msg)
    }

    #[cfg(unix)]
    fn check_private_dir(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(dir)?;
        if !meta.is_dir() {
            return Err(refuse(format!("{} 不是目錄", dir.display())));
        }
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(refuse(format!("{} 不屬於目前使用者", dir.display())));
        }
        if meta.mode() & 0o077 != 0 {
            return Err(refuse(format!(
                "{} 的權限允許其他使用者存取（{:o}）",
                dir.display(),
                meta.mode() & 0o777
            )));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn parent(endpoint: &Path) -> &Path {
        endpoint
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }

    #[cfg(unix)]
    pub fn bind(endpoint: &str) -> io::Result<Listener> {
        use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
        let path = Path::new(endpoint);
        let dir = parent(path);
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        check_private_dir(dir)?;
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_socket() => std::fs::remove_file(path)?,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{endpoint} 已存在且不是 socket，拒絕覆蓋"),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let listener = Listener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    #[cfg(unix)]
    pub fn connect(endpoint: &str) -> io::Result<Stream> {
        check_private_dir(parent(Path::new(endpoint)))?;
        Stream::connect(endpoint)
    }

    #[cfg(all(test, unix))]
    mod tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Dir(PathBuf);

        impl Dir {
            fn new() -> Self {
                static N: AtomicUsize = AtomicUsize::new(0);
                Dir(std::env::temp_dir().join(format!(
                    "ime-transport-test-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::Relaxed)
                )))
            }

            fn sock(&self) -> String {
                self.0
                    .join("run")
                    .join("d.sock")
                    .to_string_lossy()
                    .into_owned()
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).ok();
            }
        }

        fn mode(p: &Path) -> u32 {
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn bind_creates_a_private_directory_and_socket() {
            let d = Dir::new();
            let ep = d.sock();
            let _l = bind(&ep).unwrap();
            assert_eq!(mode(Path::new(&ep).parent().unwrap()), 0o700);
            assert_eq!(mode(Path::new(&ep)), 0o600);
            connect(&ep).unwrap();
        }

        #[test]
        fn stale_socket_is_replaced() {
            let d = Dir::new();
            let ep = d.sock();
            drop(bind(&ep).unwrap());
            bind(&ep).unwrap();
        }

        #[test]
        fn regular_file_at_endpoint_is_not_deleted() {
            let d = Dir::new();
            let ep = d.sock();
            std::fs::DirBuilder::new()
                .recursive(true)
                .create(Path::new(&ep).parent().unwrap())
                .unwrap();
            std::fs::set_permissions(
                Path::new(&ep).parent().unwrap(),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            std::fs::write(&ep, "important").unwrap();
            assert_eq!(bind(&ep).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read_to_string(&ep).unwrap(), "important");
        }

        #[test]
        fn shared_directory_is_refused_for_bind_and_connect() {
            let d = Dir::new();
            let ep = d.sock();
            let dir = PathBuf::from(&ep).parent().unwrap().to_path_buf();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
            assert_eq!(
                bind(&ep).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            assert_eq!(
                connect(&ep).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }

        #[test]
        fn symlinked_directory_is_refused() {
            let d = Dir::new();
            let real = d.0.join("real");
            std::fs::DirBuilder::new()
                .recursive(true)
                .create(&real)
                .unwrap();
            std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::os::unix::fs::symlink(&real, d.0.join("run")).unwrap();
            assert_eq!(
                bind(&d.sock()).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}

pub const KEY_LEN: usize = 32;

pub type Key = Zeroizing<[u8; KEY_LEN]>;

pub fn harden_process() -> io::Result<()> {
    #[cfg(unix)]
    {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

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
    let mut k = Zeroizing::new([0u8; KEY_LEN]);
    getrandom::fill(k.as_mut()).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(k)
}

fn to_key(bytes: Zeroizing<Vec<u8>>, origin: &str) -> io::Result<Key> {
    if bytes.len() != KEY_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{origin} 的金鑰長度為 {} bytes，應為 {KEY_LEN}",
                bytes.len()
            ),
        ));
    }
    let mut k = Zeroizing::new([0u8; KEY_LEN]);
    k.copy_from_slice(&bytes);
    Ok(k)
}

fn secret_options() -> std::fs::OpenOptions {
    #[allow(unused_mut)]
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts
}

#[cfg(feature = "keyring")]
pub struct SystemKeyStore {
    service: String,
}

#[cfg(feature = "keyring")]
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

#[cfg(feature = "keyring")]
impl Default for SystemKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "keyring")]
impl KeyStore for SystemKeyStore {
    fn get_or_create(&self, name: &str) -> io::Result<Key> {
        check_name(name)?;
        let origin = format!("系統金鑰庫 {}/{name}", self.service);
        let entry = keyring::Entry::new(&self.service, name).map_err(io::Error::other)?;
        match entry.get_secret() {
            Ok(bytes) => return to_key(Zeroizing::new(bytes), &origin),
            Err(keyring::Error::NoEntry) => {}
            Err(e) => return Err(io::Error::other(e)),
        }
        entry.set_secret(&*new_key()?).map_err(io::Error::other)?;
        to_key(
            Zeroizing::new(entry.get_secret().map_err(io::Error::other)?),
            &origin,
        )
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

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.key"))
    }

    pub fn has(&self, name: &str) -> bool {
        check_name(name).is_ok() && self.path(name).exists()
    }

    fn read(&self, path: &Path) -> io::Result<Option<Key>> {
        let mut f = match secret_options().read(true).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(KEY_LEN + 1));
        Read::take(&mut f, KEY_LEN as u64 + 1).read_to_end(&mut bytes)?;
        to_key(bytes, &path.display().to_string()).map(Some)
    }
}

impl KeyStore for FileKeyStore {
    fn get_or_create(&self, name: &str) -> io::Result<Key> {
        check_name(name)?;
        let path = self.path(name);
        if let Some(k) = self.read(&path)? {
            return Ok(k);
        }

        self.create_dir()?;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .dir
            .join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
        let key = new_key()?;
        {
            let mut f = secret_options().write(true).create_new(true).open(&tmp)?;
            f.write_all(&*key)?;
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
        assert_ne!(*a, [0u8; KEY_LEN]);
        assert_ne!(a, store.get_or_create("other").unwrap());
    }

    #[test]
    fn has_reports_existing_keys_only() {
        let dir = TempDir::new();
        let store = FileKeyStore::new(dir.0.join("keys"));
        assert!(!store.has("history"));
        store.get_or_create("history").unwrap();
        assert!(store.has("history"));
        assert!(!store.has("other"));
        assert!(!store.has("../history"));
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

    #[cfg(feature = "keyring")]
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

    #[cfg(unix)]
    #[test]
    fn loose_key_file_permissions_are_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let store = FileKeyStore::new(&dir.0);
        let key = store.get_or_create("history").unwrap();
        let path = dir.0.join("history.key");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(store.get_or_create("history").unwrap(), key);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_key_file_is_refused() {
        let dir = TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        let target = dir.0.join("elsewhere");
        std::fs::write(&target, [1u8; KEY_LEN]).unwrap();
        std::os::unix::fs::symlink(&target, dir.0.join("history.key")).unwrap();
        assert!(FileKeyStore::new(&dir.0).get_or_create("history").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn harden_process_disables_core_dumps() {
        harden_process().unwrap();
        let mut lim = libc::rlimit {
            rlim_cur: 1,
            rlim_max: 1,
        };
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut lim) }, 0);
        assert_eq!(lim.rlim_cur, 0);
        assert_eq!(unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) }, 0);
    }
}
