use ime_platform::{paths, transport};
use ime_protocol::{Action, CtxId, Frame, FrameBuf, KeyEvent, NamedKey, ShellMsg};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

const REQUEST_TIMEOUT: Duration = Duration::from_millis(100);
const RECONNECT_INTERVAL: Duration = Duration::from_millis(500);
const MAX_PENDING: usize = 64;

pub const IME_ACT_COMMIT: u32 = 1;
pub const IME_ACT_PREEDIT_BEGIN: u32 = 2;
pub const IME_ACT_PREEDIT_SEG: u32 = 3;
pub const IME_ACT_PREEDIT_END: u32 = 4;
pub const IME_ACT_CANDS_BEGIN: u32 = 5;
pub const IME_ACT_CAND: u32 = 6;
pub const IME_ACT_CANDS_END: u32 = 7;

#[repr(C)]
pub struct ImeAction {
    pub kind: u32,
    pub ctx: u64,
    pub text: *const c_char,
    pub value: u32,
}

pub type ImeActionFn = extern "C" fn(user: *mut c_void, action: *const ImeAction);

#[derive(Debug, Clone)]
struct Focus {
    program: String,
    caps: u32,
}

fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

pub struct ImeClient {
    endpoint: String,
    stream: Option<transport::Stream>,
    buf: FrameBuf,
    queue: VecDeque<(CtxId, Action)>,
    pending: HashMap<u32, CtxId>,
    contexts: HashMap<CtxId, Focus>,
    next_id: u32,
    last_attempt: Option<Instant>,
    reconnect_interval: Duration,
    timeout: Duration,
}

impl ImeClient {
    pub fn new(endpoint: impl Into<String>) -> Self {
        ImeClient {
            endpoint: endpoint.into(),
            stream: None,
            buf: FrameBuf::default(),
            queue: VecDeque::new(),
            pending: HashMap::new(),
            contexts: HashMap::new(),
            next_id: 1,
            last_attempt: None,
            reconnect_interval: RECONNECT_INTERVAL,
            timeout: REQUEST_TIMEOUT,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.stream.is_some()
    }

    fn disconnect(&mut self) {
        self.stream = None;
        self.pending.clear();
    }

    fn connect(&mut self, skip: Option<CtxId>) -> bool {
        if self.stream.is_some() {
            return true;
        }
        if self
            .last_attempt
            .is_some_and(|t| t.elapsed() < self.reconnect_interval)
        {
            return false;
        }
        self.last_attempt = Some(Instant::now());
        let Ok(stream) = transport::connect(&self.endpoint) else {
            return false;
        };
        if stream.set_write_timeout(Some(self.timeout)).is_err() {
            return false;
        }
        self.stream = Some(stream);
        self.buf = FrameBuf::default();
        self.pending.clear();

        let replay: Vec<(CtxId, Focus)> = self
            .contexts
            .iter()
            .filter(|(c, _)| Some(**c) != skip)
            .map(|(c, f)| (*c, f.clone()))
            .collect();
        for (ctx, f) in replay {
            self.exchange(
                ShellMsg::FocusIn {
                    ctx,
                    program: f.program,
                    caps: f.caps,
                },
                ctx,
            );
            if self.stream.is_none() {
                return false;
            }
        }
        true
    }

    fn pump(&mut self, want: Option<u32>) -> io::Result<Option<bool>> {
        let stream = self.stream.as_mut().ok_or(io::ErrorKind::NotConnected)?;
        let mut tmp = [0u8; 8192];
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.buf.push(&tmp[..n]).map_err(io::Error::from)?;
        let mut found = None;
        while let Some(frame) = self.buf.pop() {
            match frame.map_err(io::Error::from)? {
                Frame::Response { id, resp } => {
                    if let Some(ctx) = self.pending.remove(&id) {
                        self.queue
                            .extend(resp.actions.into_iter().map(|a| (ctx, a)));
                    }
                    if want == Some(id) {
                        found = Some(resp.handled);
                    }
                }
                Frame::Push { ctx, actions } => {
                    self.queue.extend(actions.into_iter().map(|a| (ctx, a)));
                }
                Frame::Request { .. } => {}
            }
        }
        Ok(found)
    }

    fn exchange(&mut self, msg: ShellMsg, ctx: CtxId) -> Option<bool> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let frame = Frame::Request { id, msg }.encode().ok()?;
        let written = self.stream.as_mut()?.write_all(&frame);
        if written.is_err() {
            self.disconnect();
            return None;
        }
        if self.pending.len() >= MAX_PENDING {
            self.pending.clear();
        }
        self.pending.insert(id, ctx);

        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let stream = self.stream.as_mut()?;
            if stream.set_read_timeout(Some(left)).is_err() {
                self.disconnect();
                return None;
            }
            match self.pump(Some(id)) {
                Ok(Some(handled)) => return Some(handled),
                Ok(None) => {}
                Err(e) if is_timeout(&e) => return None,
                Err(_) => {
                    self.disconnect();
                    return None;
                }
            }
        }
    }

    pub fn request(&mut self, msg: ShellMsg, ctx: CtxId) -> bool {
        let focusing = matches!(msg, ShellMsg::FocusIn { .. });
        match &msg {
            ShellMsg::FocusIn { program, caps, .. } => {
                self.contexts.insert(
                    ctx,
                    Focus {
                        program: program.clone(),
                        caps: *caps,
                    },
                );
            }
            ShellMsg::Destroy { .. } => {
                self.contexts.remove(&ctx);
            }
            _ => {}
        }
        if !self.connect(focusing.then_some(ctx)) {
            return false;
        }
        self.exchange(msg, ctx).unwrap_or(false)
    }

    pub fn read_ready(&mut self) {
        let Some(stream) = self.stream.as_mut() else {
            return;
        };
        if stream.set_nonblocking(true).is_err() {
            self.disconnect();
            return;
        }
        loop {
            match self.pump(None) {
                Ok(_) => {}
                Err(e) if is_timeout(&e) => break,
                Err(_) => {
                    self.disconnect();
                    return;
                }
            }
        }
        if let Some(stream) = self.stream.as_mut()
            && stream.set_nonblocking(false).is_err()
        {
            self.disconnect();
        }
    }

    pub fn take_actions(&mut self) -> Vec<(CtxId, Action)> {
        self.queue.drain(..).collect()
    }

    #[cfg(unix)]
    fn raw_fd(&self) -> c_int {
        use std::os::fd::AsRawFd;
        self.stream.as_ref().map_or(-1, AsRawFd::as_raw_fd)
    }

    #[cfg(not(unix))]
    fn raw_fd(&self) -> c_int {
        -1
    }
}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

unsafe fn client<'a>(c: *mut ImeClient) -> Option<&'a mut ImeClient> {
    unsafe { c.as_mut() }
}

/// # Safety
/// `endpoint` 必須是 NULL 或以 NUL 結尾的合法字串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_new(endpoint: *const c_char) -> *mut ImeClient {
    let endpoint = if endpoint.is_null() {
        paths::ipc_endpoint()
    } else {
        unsafe { text(endpoint) }
    };
    Box::into_raw(Box::new(ImeClient::new(endpoint)))
}

/// # Safety
/// `c` 必須是 NULL 或 `ime_client_new` 回傳、尚未釋放的指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_free(c: *mut ImeClient) {
    if !c.is_null() {
        drop(unsafe { Box::from_raw(c) });
    }
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_fd(c: *mut ImeClient) -> c_int {
    let Some(c) = (unsafe { client(c) }) else {
        return -1;
    };
    c.connect(None);
    c.raw_fd()
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_current_fd(c: *mut ImeClient) -> c_int {
    unsafe { client(c) }.map_or(-1, |c| c.raw_fd())
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_read_ready(c: *mut ImeClient) {
    if let Some(c) = unsafe { client(c) } {
        c.read_ready();
    }
}

fn send(c: *mut ImeClient, ctx: CtxId, msg: ShellMsg) -> c_int {
    match unsafe { client(c) } {
        Some(c) => c_int::from(c.request(msg, ctx)),
        None => 0,
    }
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標；`program` 必須是 NULL 或合法字串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_focus_in(
    c: *mut ImeClient,
    ctx: u64,
    program: *const c_char,
    caps: u32,
) -> c_int {
    let program = unsafe { text(program) };
    send(c, ctx, ShellMsg::FocusIn { ctx, program, caps })
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_focus_out(c: *mut ImeClient, ctx: u64) -> c_int {
    send(c, ctx, ShellMsg::FocusOut { ctx })
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_reset(c: *mut ImeClient, ctx: u64) -> c_int {
    send(c, ctx, ShellMsg::Reset { ctx })
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_destroy(c: *mut ImeClient, ctx: u64) -> c_int {
    send(c, ctx, ShellMsg::Destroy { ctx })
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標；`text` 必須是 NULL 或合法字串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_surrounding(
    c: *mut ImeClient,
    ctx: u64,
    text: *const c_char,
    cursor: u32,
) -> c_int {
    let text = unsafe { self::text(text) };
    send(c, ctx, ShellMsg::Surrounding { ctx, text, cursor })
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_key(
    c: *mut ImeClient,
    ctx: u64,
    unicode: u32,
    named: u32,
    mods: u32,
) -> c_int {
    let Ok(named) = NamedKey::try_from(named) else {
        return 0;
    };
    let key = KeyEvent {
        ch: char::from_u32(unicode).filter(|&ch| ch != '\0'),
        named,
        mods,
    };
    send(c, ctx, ShellMsg::Key { ctx, key })
}

/// # Safety
/// `c` 必須是 NULL 或有效的用戶端指標；`f` 在呼叫期間必須有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_drain(
    c: *mut ImeClient,
    f: ImeActionFn,
    user: *mut c_void,
) -> usize {
    let Some(c) = (unsafe { client(c) }) else {
        return 0;
    };
    let actions = c.take_actions();
    let emit = |kind: u32, ctx: u64, text: &str, value: u32| {
        let s = CString::new(text.replace('\0', "")).unwrap_or_default();
        let a = ImeAction {
            kind,
            ctx,
            text: s.as_ptr(),
            value,
        };
        f(user, &a);
    };
    let n = actions.len();
    for (ctx, a) in actions {
        match a {
            Action::Commit(t) => emit(IME_ACT_COMMIT, ctx, &t, 0),
            Action::Preedit { segments, cursor } => {
                emit(IME_ACT_PREEDIT_BEGIN, ctx, "", cursor);
                for s in segments {
                    emit(IME_ACT_PREEDIT_SEG, ctx, &s.text, s.style);
                }
                emit(IME_ACT_PREEDIT_END, ctx, "", 0);
            }
            Action::Candidates { items, selected } => {
                emit(IME_ACT_CANDS_BEGIN, ctx, "", selected);
                for item in items {
                    emit(IME_ACT_CAND, ctx, &item, 0);
                }
                emit(IME_ACT_CANDS_END, ctx, "", 0);
            }
        }
    }
    n
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ime_protocol::{PreeditSeg, Response, caps, read_frame, write_frame};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            Dir(std::env::temp_dir().join(format!(
                "ime-ffi-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            )))
        }

        fn endpoint(&self) -> String {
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

    type Handler = Box<dyn FnMut(&mut transport::Stream, u32, &ShellMsg) + Send>;

    fn server(
        endpoint: &str,
        connections: usize,
        mut handler: Handler,
    ) -> mpsc::Receiver<(usize, ShellMsg)> {
        let listener = transport::bind(endpoint).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for conn in 0..connections {
                let Ok((mut s, _)) = listener.accept() else {
                    return;
                };
                while let Ok(Frame::Request { id, msg }) = read_frame(&mut s) {
                    handler(&mut s, id, &msg);
                    if tx.send((conn, msg)).is_err() {
                        return;
                    }
                }
            }
        });
        rx
    }

    fn reply(s: &mut transport::Stream, id: u32, handled: bool, actions: Vec<Action>) {
        write_frame(
            s,
            &Frame::Response {
                id,
                resp: Response { handled, actions },
            },
        )
        .ok();
    }

    fn client_for(endpoint: &str) -> ImeClient {
        let mut c = ImeClient::new(endpoint);
        c.timeout = Duration::from_secs(2);
        c.reconnect_interval = Duration::ZERO;
        c
    }

    fn key(ctx: CtxId, ch: char) -> ShellMsg {
        ShellMsg::Key {
            ctx,
            key: KeyEvent::char(ch),
        }
    }

    #[test]
    fn response_actions_are_tagged_with_the_request_ctx() {
        let d = Dir::new();
        let ep = d.endpoint();
        let _rx = server(
            &ep,
            1,
            Box::new(|s, id, _| reply(s, id, true, vec![Action::Commit("你".into())])),
        );
        let mut c = client_for(&ep);
        assert!(c.request(key(7, 'a'), 7));
        assert_eq!(c.take_actions(), [(7, Action::Commit("你".into()))]);
    }

    #[test]
    fn pushes_arrive_through_read_ready() {
        let d = Dir::new();
        let ep = d.endpoint();
        let _rx = server(
            &ep,
            1,
            Box::new(|s, id, _| {
                reply(s, id, true, vec![]);
                write_frame(
                    s,
                    &Frame::Push {
                        ctx: 3,
                        actions: vec![Action::Commit("推".into())],
                    },
                )
                .ok();
            }),
        );
        let mut c = client_for(&ep);
        c.request(key(3, 'a'), 3);
        let deadline = Instant::now() + Duration::from_secs(2);
        while c.queue.is_empty() && Instant::now() < deadline {
            c.read_ready();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(c.take_actions(), [(3, Action::Commit("推".into()))]);
        assert!(c.is_connected());
    }

    #[test]
    fn slow_response_passes_the_key_but_keeps_its_actions() {
        let d = Dir::new();
        let ep = d.endpoint();
        let _rx = server(
            &ep,
            1,
            Box::new(|s, id, _| {
                thread::sleep(Duration::from_millis(150));
                reply(s, id, true, vec![Action::Commit("晚".into())]);
            }),
        );
        let mut c = client_for(&ep);
        c.timeout = Duration::from_millis(30);
        let start = Instant::now();
        assert!(!c.request(key(5, 'a'), 5));
        assert!(start.elapsed() < Duration::from_millis(140));
        assert!(c.is_connected());

        let deadline = Instant::now() + Duration::from_secs(2);
        while c.queue.is_empty() && Instant::now() < deadline {
            c.read_ready();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(c.take_actions(), [(5, Action::Commit("晚".into()))]);
    }

    #[test]
    fn missing_daemon_passes_keys_and_limits_reconnects() {
        let d = Dir::new();
        let mut c = ImeClient::new(d.endpoint());
        assert!(!c.request(key(1, 'a'), 1));
        let first = c.last_attempt;
        assert!(!c.request(key(1, 'b'), 1));
        assert_eq!(c.last_attempt, first);
        assert!(!c.is_connected());
    }

    #[test]
    fn reconnect_replays_focus_so_password_fields_stay_protected() {
        let d = Dir::new();
        let ep = d.endpoint();
        let rx = server(
            &ep,
            2,
            Box::new(|s, id, msg| {
                if matches!(msg, ShellMsg::Key { .. }) && id == 2 {
                    s.shutdown(std::net::Shutdown::Both).ok();
                    return;
                }
                reply(s, id, false, vec![]);
            }),
        );
        let mut c = client_for(&ep);
        c.request(
            ShellMsg::FocusIn {
                ctx: 9,
                program: "keepassxc".into(),
                caps: caps::PASSWORD,
            },
            9,
        );
        assert!(!c.request(key(9, 'a'), 9));
        assert!(!c.is_connected());
        c.request(key(9, 'b'), 9);

        let got: Vec<(usize, ShellMsg)> = rx.iter().take(4).collect();
        assert_eq!(got[2].0, 1);
        assert_eq!(
            got[2].1,
            ShellMsg::FocusIn {
                ctx: 9,
                program: "keepassxc".into(),
                caps: caps::PASSWORD,
            }
        );
        assert_eq!(got[3], (1, key(9, 'b')));
    }

    #[test]
    fn destroyed_contexts_are_not_replayed() {
        let mut c = ImeClient::new("/nonexistent/x.sock");
        c.request(
            ShellMsg::FocusIn {
                ctx: 1,
                program: "a".into(),
                caps: 0,
            },
            1,
        );
        c.request(ShellMsg::Destroy { ctx: 1 }, 1);
        assert!(c.contexts.is_empty());
    }

    extern "C" fn collect(user: *mut c_void, a: *const ImeAction) {
        let out = unsafe { &mut *(user as *mut Vec<(u32, u64, String, u32)>) };
        let a = unsafe { &*a };
        let text = unsafe { CStr::from_ptr(a.text) }
            .to_string_lossy()
            .into_owned();
        out.push((a.kind, a.ctx, text, a.value));
    }

    #[test]
    fn drain_emits_flat_action_sequences() {
        let mut c = ImeClient::new("/nonexistent/x.sock");
        c.queue.extend([
            (
                2,
                Action::Preedit {
                    segments: vec![PreeditSeg {
                        text: "你\0好".into(),
                        style: 1,
                    }],
                    cursor: 6,
                },
            ),
            (
                2,
                Action::Candidates {
                    items: vec!["你".into()],
                    selected: 0,
                },
            ),
        ]);
        let mut out: Vec<(u32, u64, String, u32)> = Vec::new();
        let n = unsafe { ime_client_drain(&mut c, collect, (&raw mut out).cast()) };
        assert_eq!(n, 2);
        let kinds: Vec<u32> = out.iter().map(|a| a.0).collect();
        assert_eq!(
            kinds,
            [
                IME_ACT_PREEDIT_BEGIN,
                IME_ACT_PREEDIT_SEG,
                IME_ACT_PREEDIT_END,
                IME_ACT_CANDS_BEGIN,
                IME_ACT_CAND,
                IME_ACT_CANDS_END
            ]
        );
        assert_eq!(out[0].3, 6);
        assert_eq!(out[1].2, "你好");
        assert!(c.queue.is_empty());
    }

    #[test]
    fn c_api_tolerates_null_and_invalid_input() {
        unsafe {
            ime_client_free(std::ptr::null_mut());
            assert_eq!(ime_client_fd(std::ptr::null_mut()), -1);
            assert_eq!(ime_client_current_fd(std::ptr::null_mut()), -1);
            ime_client_read_ready(std::ptr::null_mut());
            assert_eq!(ime_key(std::ptr::null_mut(), 1, 'a' as u32, 0, 0), 0);
            assert_eq!(
                ime_focus_in(std::ptr::null_mut(), 1, std::ptr::null(), 0),
                0
            );

            let c = ime_client_new(c"/nonexistent/x.sock".as_ptr());
            assert_eq!(ime_key(c, 1, 0, 9999, 0), 0);
            assert_eq!(ime_client_current_fd(c), -1);
            assert_eq!(ime_surrounding(c, 1, std::ptr::null(), 0), 0);
            ime_client_free(c);
        }
    }

    #[test]
    fn first_focus_is_sent_once() {
        let d = Dir::new();
        let ep = d.endpoint();
        let rx = server(&ep, 1, Box::new(|s, id, _| reply(s, id, false, vec![])));
        let mut c = client_for(&ep);
        c.request(
            ShellMsg::FocusIn {
                ctx: 4,
                program: "kate".into(),
                caps: 0,
            },
            4,
        );
        c.request(key(4, 'a'), 4);
        let got: Vec<ShellMsg> = rx.iter().take(2).map(|(_, m)| m).collect();
        assert!(matches!(got[0], ShellMsg::FocusIn { ctx: 4, .. }));
        assert_eq!(got[1], key(4, 'a'));
    }
}
