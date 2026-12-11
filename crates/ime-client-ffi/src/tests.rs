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

type ModelSeen = Vec<(String, u32, String, String, bool)>;

extern "C" fn collect_model(
    user: *mut c_void,
    path: *const c_char,
    state: u32,
    device: *const c_char,
    error: *const c_char,
    locked: c_int,
) {
    let out = unsafe { &mut *(user as *mut ModelSeen) };
    out.push((
        unsafe { text(path) },
        state,
        unsafe { text(device) },
        unsafe { text(error) },
        locked != 0,
    ));
}

#[test]
fn c_api_reports_and_switches_the_model() {
    let d = Dir::new();
    let ep = d.endpoint();
    let seen = admin_server(&ep, |req| match req {
        AdminReq::ModelStatus => vec![Frame::AdminReply {
            id: 0,
            reply: AdminReply::Model(ModelInfo {
                path: "/m/模型.gguf".into(),
                state: ModelState::Idle,
                device: "CPU".into(),
                error: String::new(),
                locked: false,
            }),
        }],
        AdminReq::SetModel { path } if path.is_empty() => vec![Frame::AdminReply {
            id: 0,
            reply: AdminReply::Error("已用 --no-llm 停用語言模型".into()),
        }],
        _ => vec![done()],
    });
    let ep_c = CString::new(ep).unwrap();
    unsafe {
        let c = ime_client_new(ep_c.as_ptr());
        let mut got = ModelSeen::new();
        assert_eq!(
            ime_admin_model_status(c, collect_model, (&mut got as *mut ModelSeen).cast()),
            1
        );
        assert_eq!(
            got,
            vec![(
                "/m/模型.gguf".to_string(),
                IME_MODEL_IDLE,
                "CPU".to_string(),
                String::new(),
                false
            )]
        );
        let path = CString::new("/m/other.gguf").unwrap();
        assert_eq!(ime_admin_set_model(c, path.as_ptr()), 1);
        assert_eq!(ime_admin_set_model(c, c"".as_ptr()), 0);
        assert_eq!(
            CStr::from_ptr(ime_admin_error(c)).to_str().unwrap(),
            "已用 --no-llm 停用語言模型"
        );
        ime_client_free(c);
    }
    assert_eq!(seen.recv().unwrap(), AdminReq::ModelStatus);
    assert_eq!(
        seen.recv().unwrap(),
        AdminReq::SetModel {
            path: "/m/other.gguf".into()
        }
    );
}
