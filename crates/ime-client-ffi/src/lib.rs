#![allow(clippy::missing_safety_doc)]

use ime_platform::{paths, transport};
use ime_protocol::{
    Action, AdminReply, AdminReq, CtxId, Frame, FrameBuf, KeyEvent, NamedKey, ShellMsg, WordInfo,
};
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{self, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

const REQUEST_TIMEOUT: Duration = Duration::from_millis(100);
const RECONNECT_INTERVAL: Duration = Duration::from_millis(500);
const MAX_PENDING: usize = 64;
const ADMIN_TIMEOUT: Duration = Duration::from_secs(15);

pub const IME_ACT_COMMIT: u32 = 1;
pub const IME_ACT_PREEDIT_BEGIN: u32 = 2;
pub const IME_ACT_PREEDIT_SEG: u32 = 3;
pub const IME_ACT_PREEDIT_END: u32 = 4;
pub const IME_ACT_CANDS_BEGIN: u32 = 5;
pub const IME_ACT_CAND: u32 = 6;
pub const IME_ACT_CANDS_END: u32 = 7;
pub const IME_ACT_NOTICE: u32 = 8;

#[repr(C)]
pub struct ImeAction {
    pub kind: u32,
    pub ctx: u64,
    pub text: *const c_char,
    pub value: u32,
}

pub type ImeActionFn = extern "C" fn(user: *mut c_void, action: *const ImeAction);

pub type ImeWordFn = extern "C" fn(
    user: *mut c_void,
    zhuyin: *const c_char,
    text: *const c_char,
    count: u32,
    manual: c_int,
);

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
    admin_timeout: Duration,
    admin_reply: Option<(u32, AdminReply)>,
    last_error: CString,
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
            admin_timeout: ADMIN_TIMEOUT,
            admin_reply: None,
            last_error: CString::default(),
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
                Frame::AdminReply { id, reply } => self.admin_reply = Some((id, reply)),
                Frame::Request { .. } | Frame::Admin { .. } => {}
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

    pub fn admin(&mut self, req: AdminReq) -> Result<AdminReply, String> {
        self.last_attempt = None;
        if !self.connect(None) {
            return Err("無法連線到輸入法服務，請確認 senti-ime-daemon 已啟動".to_string());
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.admin_reply = None;
        let frame = Frame::Admin { id, req }
            .encode()
            .map_err(|e| e.to_string())?;
        let write = self.stream.as_mut().map(|s| s.write_all(&frame));
        if !matches!(write, Some(Ok(()))) {
            self.disconnect();
            return Err("寫入輸入法服務失敗".to_string());
        }
        let deadline = Instant::now() + self.admin_timeout;
        loop {
            if let Some((got, reply)) = self.admin_reply.take()
                && got == id
            {
                return Ok(reply);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("輸入法服務沒有回應".to_string());
            }
            let Some(stream) = self.stream.as_mut() else {
                return Err("與輸入法服務的連線中斷".to_string());
            };
            if stream.set_read_timeout(Some(left)).is_err() {
                self.disconnect();
                return Err("與輸入法服務的連線中斷".to_string());
            }
            match self.pump(None) {
                Ok(_) => {}
                Err(e) if is_timeout(&e) => return Err("輸入法服務沒有回應".to_string()),
                Err(_) => {
                    self.disconnect();
                    return Err("與輸入法服務的連線中斷".to_string());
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

fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

unsafe fn client<'a>(c: *mut ImeClient) -> Option<&'a mut ImeClient> {
    unsafe { c.as_mut() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_new(endpoint: *const c_char) -> *mut ImeClient {
    guard(std::ptr::null_mut(), || {
        let endpoint = if endpoint.is_null() {
            paths::ipc_endpoint()
        } else {
            unsafe { text(endpoint) }
        };
        Box::into_raw(Box::new(ImeClient::new(endpoint)))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_free(c: *mut ImeClient) {
    guard((), || {
        if !c.is_null() {
            drop(unsafe { Box::from_raw(c) });
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_fd(c: *mut ImeClient) -> c_int {
    guard(-1, || {
        let Some(c) = (unsafe { client(c) }) else {
            return -1;
        };
        c.connect(None);
        c.raw_fd()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_current_fd(c: *mut ImeClient) -> c_int {
    guard(-1, || unsafe { client(c) }.map_or(-1, |c| c.raw_fd()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_read_ready(c: *mut ImeClient) {
    guard((), || {
        if let Some(c) = unsafe { client(c) } {
            c.read_ready();
        }
    })
}

fn send(c: *mut ImeClient, ctx: CtxId, msg: ShellMsg) -> c_int {
    match unsafe { client(c) } {
        Some(c) => c_int::from(c.request(msg, ctx)),
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_focus_in(
    c: *mut ImeClient,
    ctx: u64,
    program: *const c_char,
    caps: u32,
) -> c_int {
    guard(0, || {
        let program = unsafe { text(program) };
        send(c, ctx, ShellMsg::FocusIn { ctx, program, caps })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_focus_out(c: *mut ImeClient, ctx: u64) -> c_int {
    guard(0, || send(c, ctx, ShellMsg::FocusOut { ctx }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_reset(c: *mut ImeClient, ctx: u64) -> c_int {
    guard(0, || send(c, ctx, ShellMsg::Reset { ctx }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_destroy(c: *mut ImeClient, ctx: u64) -> c_int {
    guard(0, || send(c, ctx, ShellMsg::Destroy { ctx }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_surrounding(
    c: *mut ImeClient,
    ctx: u64,
    text: *const c_char,
    cursor: u32,
) -> c_int {
    guard(0, || {
        let text = unsafe { self::text(text) };
        send(c, ctx, ShellMsg::Surrounding { ctx, text, cursor })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_key(
    c: *mut ImeClient,
    ctx: u64,
    unicode: u32,
    named: u32,
    mods: u32,
) -> c_int {
    guard(0, || {
        let Ok(named) = NamedKey::try_from(named) else {
            return 0;
        };
        let key = KeyEvent {
            ch: char::from_u32(unicode).filter(|&ch| ch != '\0'),
            named,
            mods,
        };
        send(c, ctx, ShellMsg::Key { ctx, key })
    })
}

fn admin_done(c: *mut ImeClient, req: AdminReq) -> c_int {
    let Some(c) = (unsafe { client(c) }) else {
        return 0;
    };
    let result = match c.admin(req) {
        Ok(AdminReply::Done) => return 1,
        Ok(AdminReply::Error(msg)) | Err(msg) => msg,
        Ok(AdminReply::Words { .. }) => "輸入法服務回應了非預期的內容".to_string(),
    };
    c.last_error = CString::new(result.replace('\0', "")).unwrap_or_default();
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_admin_error(c: *mut ImeClient) -> *const c_char {
    guard(c"".as_ptr(), || match unsafe { client(c) } {
        Some(c) => c.last_error.as_ptr(),
        None => c"".as_ptr(),
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_admin_list(
    c: *mut ImeClient,
    f: ImeWordFn,
    user: *mut c_void,
    total: *mut u32,
) -> c_int {
    guard(0, || {
        let Some(c) = (unsafe { client(c) }) else {
            return 0;
        };
        let msg = match c.admin(AdminReq::ListWords) {
            Ok(AdminReply::Words { total: n, words }) => {
                if let Some(t) = unsafe { total.as_mut() } {
                    *t = n;
                }
                for WordInfo {
                    zhuyin,
                    text,
                    count,
                    manual,
                } in words
                {
                    let z = CString::new(zhuyin.replace('\0', "")).unwrap_or_default();
                    let t = CString::new(text.replace('\0', "")).unwrap_or_default();
                    f(user, z.as_ptr(), t.as_ptr(), count, c_int::from(manual));
                }
                return 1;
            }
            Ok(AdminReply::Error(msg)) | Err(msg) => msg,
            Ok(AdminReply::Done) => "輸入法服務回應了非預期的內容".to_string(),
        };
        c.last_error = CString::new(msg.replace('\0', "")).unwrap_or_default();
        0
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_admin_forget(c: *mut ImeClient, text: *const c_char) -> c_int {
    guard(0, || {
        let text = unsafe { self::text(text) };
        admin_done(c, AdminReq::ForgetWord { text })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_admin_add(
    c: *mut ImeClient,
    zhuyin: *const c_char,
    text: *const c_char,
) -> c_int {
    guard(0, || {
        let zhuyin = unsafe { self::text(zhuyin) };
        let text = unsafe { self::text(text) };
        admin_done(c, AdminReq::AddWord { zhuyin, text })
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_admin_forget_learned(c: *mut ImeClient) -> c_int {
    guard(0, || admin_done(c, AdminReq::ForgetLearned))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_admin_clear_history(c: *mut ImeClient) -> c_int {
    guard(0, || admin_done(c, AdminReq::ClearHistory))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ime_client_drain(
    c: *mut ImeClient,
    f: ImeActionFn,
    user: *mut c_void,
) -> usize {
    guard(0, || {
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
                Action::Notice(t) => emit(IME_ACT_NOTICE, ctx, &t, 0),
            }
        }
        n
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ime_protocol::{PreeditSeg, Response, caps, read_frame, write_frame};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn guard_turns_panic_into_default() {
        assert_eq!(guard(7, || -> i32 { panic!("boom") }), 7);
        assert_eq!(guard(7, || 3), 3);
    }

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
            (2, Action::Notice("提示".into())),
        ]);
        let mut out: Vec<(u32, u64, String, u32)> = Vec::new();
        let n = unsafe { ime_client_drain(&mut c, collect, (&raw mut out).cast()) };
        assert_eq!(n, 3);
        let kinds: Vec<u32> = out.iter().map(|a| a.0).collect();
        assert_eq!(
            kinds,
            [
                IME_ACT_PREEDIT_BEGIN,
                IME_ACT_PREEDIT_SEG,
                IME_ACT_PREEDIT_END,
                IME_ACT_CANDS_BEGIN,
                IME_ACT_CAND,
                IME_ACT_CANDS_END,
                IME_ACT_NOTICE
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

    fn admin_server(
        endpoint: &str,
        mut answer: impl FnMut(AdminReq) -> Vec<Frame> + Send + 'static,
    ) -> mpsc::Receiver<AdminReq> {
        let listener = transport::bind(endpoint).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            while let Ok(Frame::Admin { id, req }) = read_frame(&mut s) {
                tx.send(req.clone()).ok();
                for f in answer(req) {
                    let f = match f {
                        Frame::AdminReply { reply, .. } => Frame::AdminReply { id, reply },
                        other => other,
                    };
                    write_frame(&mut s, &f).ok();
                }
            }
        });
        rx
    }

    fn done() -> Frame {
        Frame::AdminReply {
            id: 0,
            reply: AdminReply::Done,
        }
    }

    #[test]
    fn admin_requests_round_trip_and_report_errors() {
        let d = Dir::new();
        let ep = d.endpoint();
        let seen = admin_server(&ep, |req| match req {
            AdminReq::AddWord { .. } => vec![Frame::AdminReply {
                id: 0,
                reply: AdminReply::Error("注音無效".into()),
            }],
            AdminReq::ListWords => vec![Frame::AdminReply {
                id: 0,
                reply: AdminReply::Words {
                    total: 1,
                    words: vec![WordInfo {
                        zhuyin: "ㄋㄧˇ ㄏㄠˇ".into(),
                        text: "妳好".into(),
                        count: 5,
                        manual: true,
                    }],
                },
            }],
            _ => vec![done()],
        });
        let mut c = client_for(&ep);
        assert_eq!(
            c.admin(AdminReq::ForgetWord { text: "甲".into() }),
            Ok(AdminReply::Done)
        );
        assert_eq!(
            seen.recv().unwrap(),
            AdminReq::ForgetWord { text: "甲".into() }
        );
        assert_eq!(
            c.admin(AdminReq::AddWord {
                zhuyin: "x".into(),
                text: "y".into()
            }),
            Ok(AdminReply::Error("注音無效".into()))
        );
        let Ok(AdminReply::Words { total, words }) = c.admin(AdminReq::ListWords) else {
            panic!("預期詞表");
        };
        assert_eq!((total, words.len()), (1, 1));
    }

    #[test]
    fn admin_ignores_pushes_that_arrive_before_the_reply() {
        let d = Dir::new();
        let ep = d.endpoint();
        admin_server(&ep, |_| {
            vec![
                Frame::Push {
                    ctx: 3,
                    actions: vec![Action::Commit("x".into())],
                },
                done(),
            ]
        });
        let mut c = client_for(&ep);
        assert_eq!(c.admin(AdminReq::ClearHistory), Ok(AdminReply::Done));
        assert_eq!(c.take_actions(), vec![(3, Action::Commit("x".into()))]);
    }

    #[test]
    fn admin_reports_a_missing_daemon() {
        let d = Dir::new();
        let mut c = client_for(&d.endpoint());
        assert!(c.admin(AdminReq::ListWords).is_err());
    }

    #[test]
    fn admin_times_out_when_the_daemon_stays_silent() {
        let d = Dir::new();
        let ep = d.endpoint();
        admin_server(&ep, |_| Vec::new());
        let mut c = client_for(&ep);
        c.admin_timeout = Duration::from_millis(100);
        let started = Instant::now();
        assert!(c.admin(AdminReq::ListWords).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    extern "C" fn collect_word(
        user: *mut c_void,
        zhuyin: *const c_char,
        text: *const c_char,
        count: u32,
        manual: c_int,
    ) {
        let out = unsafe { &mut *(user as *mut Vec<(String, String, u32, bool)>) };
        out.push((
            unsafe { self::text(zhuyin) },
            unsafe { self::text(text) },
            count,
            manual != 0,
        ));
    }

    #[test]
    fn c_api_lists_words_and_exposes_the_last_error() {
        let d = Dir::new();
        let ep = d.endpoint();
        admin_server(&ep, |req| match req {
            AdminReq::ListWords => vec![Frame::AdminReply {
                id: 0,
                reply: AdminReply::Words {
                    total: 7,
                    words: vec![WordInfo {
                        zhuyin: "ㄌㄧˇ".into(),
                        text: "李".into(),
                        count: 2,
                        manual: false,
                    }],
                },
            }],
            AdminReq::ClearHistory => vec![Frame::AdminReply {
                id: 0,
                reply: AdminReply::Error("輸入紀錄已停用".into()),
            }],
            _ => vec![done()],
        });
        let ep_c = CString::new(ep).unwrap();
        unsafe {
            let c = ime_client_new(ep_c.as_ptr());
            let mut got: Vec<(String, String, u32, bool)> = Vec::new();
            let mut total = 0u32;
            assert_eq!(
                ime_admin_list(
                    c,
                    collect_word,
                    (&mut got as *mut Vec<_>).cast(),
                    &mut total
                ),
                1
            );
            assert_eq!(total, 7);
            assert_eq!(got, vec![("ㄌㄧˇ".to_string(), "李".to_string(), 2, false)]);
            assert_eq!(ime_admin_clear_history(c), 0);
            assert_eq!(
                CStr::from_ptr(ime_admin_error(c)).to_str().unwrap(),
                "輸入紀錄已停用"
            );
            let text = CString::new("李").unwrap();
            assert_eq!(ime_admin_forget(c, text.as_ptr()), 1);
            assert_eq!(ime_admin_forget_learned(c), 1);
            ime_client_free(c);
        }
        assert_eq!(unsafe { ime_admin_forget_learned(std::ptr::null_mut()) }, 0);
    }
}
