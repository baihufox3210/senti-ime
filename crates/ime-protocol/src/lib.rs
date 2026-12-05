use std::fmt;
use std::io::{self, Read, Write};

pub type CtxId = u64;

/// 單一 frame payload 的上限（不含 4 位元組長度前綴）。
pub const MAX_FRAME_LEN: usize = 1 << 20; // 1 MiB
/// 單一字串的上限（位元組）。
pub const MAX_STR_LEN: usize = 256 << 10; // 256 KiB
/// 單一陣列（動作列表、預編輯片段、候選清單）的元素數上限。
pub const MAX_ITEMS: usize = 1024;
pub const MAX_WORDS: usize = 8192;
/// FrameBuf 最多暫存的位元組數，防止對端只送資料、不讓 pop 消化。
pub const MAX_BUFFERED: usize = 4 * (MAX_FRAME_LEN + 4);

pub mod caps {
    pub const PASSWORD: u32 = 1 << 0;
    pub const SENSITIVE: u32 = 1 << 1;
    pub const PREEDIT: u32 = 1 << 2;
    pub const SURROUNDING_TEXT: u32 = 1 << 3;
    pub const TERMINAL: u32 = 1 << 4;
}

pub mod mods {
    pub const SHIFT: u32 = 1 << 0;
    pub const CTRL: u32 = 1 << 1;
    pub const ALT: u32 = 1 << 2;
    pub const SUPER: u32 = 1 << 3;
}

pub mod style {
    pub const UNDERLINE: u32 = 1 << 0;
    pub const HIGHLIGHT: u32 = 1 << 1;
    pub const AUTO_CORRECTED: u32 = 1 << 2;
    pub const GHOST: u32 = 1 << 3;
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    None = 0,
    Backspace = 1,
    Enter = 2,
    Escape = 3,
    Tab = 4,
    Left = 5,
    Right = 6,
    Up = 7,
    Down = 8,
    Delete = 9,
    Home = 10,
    End = 11,
    PageUp = 12,
    PageDown = 13,
}

impl TryFrom<u32> for NamedKey {
    type Error = ProtoError;

    /// 未知代碼回傳錯誤，不再靜默當成 `NamedKey::None`。
    fn try_from(v: u32) -> Result<Self, ProtoError> {
        Ok(match v {
            0 => NamedKey::None,
            1 => NamedKey::Backspace,
            2 => NamedKey::Enter,
            3 => NamedKey::Escape,
            4 => NamedKey::Tab,
            5 => NamedKey::Left,
            6 => NamedKey::Right,
            7 => NamedKey::Up,
            8 => NamedKey::Down,
            9 => NamedKey::Delete,
            10 => NamedKey::Home,
            11 => NamedKey::End,
            12 => NamedKey::PageUp,
            13 => NamedKey::PageDown,
            _ => return Err(ProtoError::UnknownNamedKey(v)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    pub ch: Option<char>,
    pub named: NamedKey,
    pub mods: u32,
}

impl KeyEvent {
    pub fn char(c: char) -> Self {
        KeyEvent {
            ch: Some(c),
            named: NamedKey::None,
            mods: 0,
        }
    }

    pub fn named(k: NamedKey) -> Self {
        KeyEvent {
            ch: None,
            named: k,
            mods: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellMsg {
    FocusIn {
        ctx: CtxId,
        program: String,
        caps: u32,
    },
    FocusOut {
        ctx: CtxId,
    },
    Key {
        ctx: CtxId,
        key: KeyEvent,
    },
    Surrounding {
        ctx: CtxId,
        text: String,
        cursor: u32,
    },
    Reset {
        ctx: CtxId,
    },
    Destroy {
        ctx: CtxId,
    },
}

impl ShellMsg {
    pub fn ctx(&self) -> CtxId {
        match self {
            ShellMsg::FocusIn { ctx, .. }
            | ShellMsg::FocusOut { ctx }
            | ShellMsg::Key { ctx, .. }
            | ShellMsg::Surrounding { ctx, .. }
            | ShellMsg::Reset { ctx }
            | ShellMsg::Destroy { ctx } => *ctx,
        }
    }

    pub fn ctx_mut(&mut self) -> &mut CtxId {
        match self {
            ShellMsg::FocusIn { ctx, .. }
            | ShellMsg::FocusOut { ctx }
            | ShellMsg::Key { ctx, .. }
            | ShellMsg::Surrounding { ctx, .. }
            | ShellMsg::Reset { ctx }
            | ShellMsg::Destroy { ctx } => ctx,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreeditSeg {
    pub text: String,
    pub style: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Commit(String),
    Preedit {
        segments: Vec<PreeditSeg>,
        cursor: u32,
    },
    Candidates {
        items: Vec<String>,
        selected: u32,
    },
    Notice(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub handled: bool,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminReq {
    ListWords,
    ForgetWord { text: String },
    AddWord { zhuyin: String, text: String },
    ForgetLearned,
    ClearHistory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordInfo {
    pub zhuyin: String,
    pub text: String,
    pub count: u32,
    pub manual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminReply {
    Words { total: u32, words: Vec<WordInfo> },
    Done,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Request { id: u32, msg: ShellMsg },
    Response { id: u32, resp: Response },
    Push { ctx: CtxId, actions: Vec<Action> },
    Admin { id: u32, req: AdminReq },
    AdminReply { id: u32, reply: AdminReply },
}

/// 編碼、解碼與串流處理共用的錯誤型別。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtoError {
    /// 欄位讀完前資料就結束了。
    Truncated {
        need: usize,
        have: usize,
    },
    /// payload 解析完後還有多餘位元組。
    TrailingBytes(usize),
    /// 無法辨識的類型標籤。
    UnknownTag {
        field: &'static str,
        tag: u8,
    },
    UnknownNamedKey(u32),
    BadUtf8,
    /// 非法的字元碼點（包含 `\0`，因為它與「無字元」的編碼衝突）。
    BadChar(u32),
    /// 位元組長度超過上限。
    TooLarge {
        field: &'static str,
        size: usize,
        max: usize,
    },
    /// 陣列元素數超過上限。
    TooManyItems {
        field: &'static str,
        count: usize,
        max: usize,
    },
    /// FrameBuf 暫存超過上限。
    BufferOverflow {
        size: usize,
        max: usize,
    },
    /// 長度前綴無效，無法再找到下一個 frame 的邊界。
    Poisoned,
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtoError::Truncated { need, have } => {
                write!(f, "資料不完整：需要 {need} 位元組，剩餘 {have}")
            }
            ProtoError::TrailingBytes(n) => write!(f, "frame 尾端有 {n} 個多餘位元組"),
            ProtoError::UnknownTag { field, tag } => {
                write!(f, "未知的{field}類型標籤：{tag}")
            }
            ProtoError::UnknownNamedKey(v) => write!(f, "未知的功能鍵代碼：{v}"),
            ProtoError::BadUtf8 => write!(f, "字串不是合法的 UTF-8"),
            ProtoError::BadChar(c) => write!(f, "非法的字元碼點：U+{c:04X}"),
            ProtoError::TooLarge { field, size, max } => {
                write!(f, "{field}過大：{size} 位元組，上限 {max}")
            }
            ProtoError::TooManyItems { field, count, max } => {
                write!(f, "{field}數量過多：{count}，上限 {max}")
            }
            ProtoError::BufferOverflow { size, max } => {
                write!(f, "接收緩衝區超過上限：{size} 位元組，上限 {max}")
            }
            ProtoError::Poisoned => write!(f, "串流已損毀（長度前綴無效），需要重新連線"),
        }
    }
}

impl std::error::Error for ProtoError {}

impl From<ProtoError> for io::Error {
    fn from(e: ProtoError) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, e)
    }
}

fn check_size(field: &'static str, size: usize, max: usize) -> Result<(), ProtoError> {
    if size > max {
        Err(ProtoError::TooLarge { field, size, max })
    } else {
        Ok(())
    }
}

fn check_count(field: &'static str, count: usize) -> Result<(), ProtoError> {
    if count > MAX_ITEMS {
        Err(ProtoError::TooManyItems {
            field,
            count,
            max: MAX_ITEMS,
        })
    } else {
        Ok(())
    }
}

struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v)
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn bool(&mut self, v: bool) {
        self.u8(v as u8)
    }
    fn str(&mut self, s: &str) -> Result<(), ProtoError> {
        check_size("字串", s.len(), MAX_STR_LEN)?;
        self.u32(s.len() as u32);
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
    fn count(&mut self, field: &'static str, n: usize) -> Result<(), ProtoError> {
        check_count(field, n)?;
        self.u32(n as u32);
        Ok(())
    }
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    fn new(b: &'a [u8]) -> Self {
        R { b, p: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        // 不用 `self.p + n`，避免 n 極大時溢位。
        let have = self.b.len() - self.p;
        if n > have {
            return Err(ProtoError::Truncated { need: n, have });
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }

    fn arr<const N: usize>(&mut self) -> Result<[u8; N], ProtoError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, ProtoError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, ProtoError> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    fn u64(&mut self) -> Result<u64, ProtoError> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    fn bool(&mut self) -> Result<bool, ProtoError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            t => Err(ProtoError::UnknownTag {
                field: "布林值",
                tag: t,
            }),
        }
    }
    fn str(&mut self) -> Result<String, ProtoError> {
        let n = self.u32()? as usize;
        check_size("字串", n, MAX_STR_LEN)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| ProtoError::BadUtf8)
    }
    /// 讀取元素數。每個元素至少佔 1 位元組，所以數量不可能超過剩餘長度；
    /// 這讓後續 `Vec::with_capacity` 的配置量受到 payload 大小約束。
    fn count(&mut self, field: &'static str) -> Result<usize, ProtoError> {
        let n = self.u32()? as usize;
        check_count(field, n)?;
        let have = self.b.len() - self.p;
        if n > have {
            return Err(ProtoError::Truncated { need: n, have });
        }
        Ok(n)
    }
    fn finish(&self) -> Result<(), ProtoError> {
        match self.b.len() - self.p {
            0 => Ok(()),
            extra => Err(ProtoError::TrailingBytes(extra)),
        }
    }
}

fn enc_actions(w: &mut W, actions: &[Action]) -> Result<(), ProtoError> {
    w.count("動作列表", actions.len())?;
    for a in actions {
        match a {
            Action::Commit(s) => {
                w.u8(1);
                w.str(s)?;
            }
            Action::Preedit { segments, cursor } => {
                w.u8(2);
                w.count("預編輯片段", segments.len())?;
                for s in segments {
                    w.str(&s.text)?;
                    w.u32(s.style);
                }
                w.u32(*cursor);
            }
            Action::Candidates { items, selected } => {
                w.u8(3);
                w.count("候選清單", items.len())?;
                for i in items {
                    w.str(i)?;
                }
                w.u32(*selected);
            }
            Action::Notice(s) => {
                w.u8(4);
                w.str(s)?;
            }
        }
    }
    Ok(())
}

fn dec_actions(r: &mut R) -> Result<Vec<Action>, ProtoError> {
    let n = r.count("動作列表")?;
    let mut out = Vec::with_capacity(n);

    for _ in 0..n {
        let action = match r.u8()? {
            1 => Action::Commit(r.str()?),
            2 => {
                let m = r.count("預編輯片段")?;
                let mut segments = Vec::with_capacity(m);
                for _ in 0..m {
                    segments.push(PreeditSeg {
                        text: r.str()?,
                        style: r.u32()?,
                    });
                }
                Action::Preedit {
                    segments,
                    cursor: r.u32()?,
                }
            }
            3 => {
                let m = r.count("候選清單")?;
                let mut items = Vec::with_capacity(m);
                for _ in 0..m {
                    items.push(r.str()?);
                }
                Action::Candidates {
                    items,
                    selected: r.u32()?,
                }
            }
            4 => Action::Notice(r.str()?),
            t => {
                return Err(ProtoError::UnknownTag {
                    field: "動作",
                    tag: t,
                });
            }
        };
        out.push(action);
    }
    Ok(out)
}

impl Frame {
    /// 編碼為含長度前綴的完整 frame。超過限制或含有 `\0` 字元時回傳錯誤。
    pub fn encode(&self) -> Result<Vec<u8>, ProtoError> {
        let mut w = W(Vec::with_capacity(64));
        w.u32(0); // 長度前綴，最後回填

        match self {
            Frame::Request { id, msg } => {
                w.u8(1);
                w.u32(*id);

                match msg {
                    ShellMsg::FocusIn { ctx, program, caps } => {
                        w.u8(1);
                        w.u64(*ctx);
                        w.str(program)?;
                        w.u32(*caps);
                    }
                    ShellMsg::FocusOut { ctx } => {
                        w.u8(2);
                        w.u64(*ctx);
                    }
                    ShellMsg::Key { ctx, key } => {
                        w.u8(3);
                        w.u64(*ctx);
                        // 0 代表「無字元」，所以 '\0' 無法表示，直接拒絕。
                        let ch = match key.ch {
                            None => 0,
                            Some('\0') => return Err(ProtoError::BadChar(0)),
                            Some(c) => c as u32,
                        };
                        w.u32(ch);
                        w.u32(key.named as u32);
                        w.u32(key.mods);
                    }
                    ShellMsg::Surrounding { ctx, text, cursor } => {
                        w.u8(4);
                        w.u64(*ctx);
                        w.str(text)?;
                        w.u32(*cursor);
                    }
                    ShellMsg::Reset { ctx } => {
                        w.u8(5);
                        w.u64(*ctx);
                    }
                    ShellMsg::Destroy { ctx } => {
                        w.u8(6);
                        w.u64(*ctx);
                    }
                }
            }
            Frame::Response { id, resp } => {
                w.u8(2);
                w.u32(*id);
                w.bool(resp.handled);
                enc_actions(&mut w, &resp.actions)?;
            }
            Frame::Push { ctx, actions } => {
                w.u8(3);
                w.u64(*ctx);
                enc_actions(&mut w, actions)?;
            }
            Frame::Admin { id, req } => {
                w.u8(4);
                w.u32(*id);
                match req {
                    AdminReq::ListWords => w.u8(1),
                    AdminReq::ForgetWord { text } => {
                        w.u8(2);
                        w.str(text)?;
                    }
                    AdminReq::AddWord { zhuyin, text } => {
                        w.u8(3);
                        w.str(zhuyin)?;
                        w.str(text)?;
                    }
                    AdminReq::ForgetLearned => w.u8(4),
                    AdminReq::ClearHistory => w.u8(5),
                }
            }
            Frame::AdminReply { id, reply } => {
                w.u8(5);
                w.u32(*id);
                match reply {
                    AdminReply::Words { total, words } => {
                        w.u8(1);
                        w.u32(*total);
                        check_size("詞表", words.len(), MAX_WORDS)?;
                        w.u32(words.len() as u32);
                        for i in words {
                            w.str(&i.zhuyin)?;
                            w.str(&i.text)?;
                            w.u32(i.count);
                            w.bool(i.manual);
                        }
                    }
                    AdminReply::Done => w.u8(2),
                    AdminReply::Error(msg) => {
                        w.u8(3);
                        w.str(msg)?;
                    }
                }
            }
        }

        let payload_len = w.0.len() - 4;
        check_size("frame", payload_len, MAX_FRAME_LEN)?;
        w.0[..4].copy_from_slice(&(payload_len as u32).to_le_bytes());
        Ok(w.0)
    }

    /// 解碼不含長度前綴的 payload。整個 payload 必須恰好被消耗。
    pub fn decode(payload: &[u8]) -> Result<Frame, ProtoError> {
        check_size("frame", payload.len(), MAX_FRAME_LEN)?;
        let mut r = R::new(payload);

        let frame = match r.u8()? {
            1 => {
                let id = r.u32()?;
                let msg = match r.u8()? {
                    1 => ShellMsg::FocusIn {
                        ctx: r.u64()?,
                        program: r.str()?,
                        caps: r.u32()?,
                    },
                    2 => ShellMsg::FocusOut { ctx: r.u64()? },
                    3 => {
                        let ctx = r.u64()?;
                        let c = r.u32()?;
                        let ch = if c == 0 {
                            None
                        } else {
                            Some(char::from_u32(c).ok_or(ProtoError::BadChar(c))?)
                        };
                        let named = NamedKey::try_from(r.u32()?)?;
                        let mods = r.u32()?;
                        ShellMsg::Key {
                            ctx,
                            key: KeyEvent { ch, named, mods },
                        }
                    }
                    4 => ShellMsg::Surrounding {
                        ctx: r.u64()?,
                        text: r.str()?,
                        cursor: r.u32()?,
                    },
                    5 => ShellMsg::Reset { ctx: r.u64()? },
                    6 => ShellMsg::Destroy { ctx: r.u64()? },
                    t => {
                        return Err(ProtoError::UnknownTag {
                            field: "訊息",
                            tag: t,
                        });
                    }
                };
                Frame::Request { id, msg }
            }
            2 => {
                let id = r.u32()?;
                let handled = r.bool()?;
                let actions = dec_actions(&mut r)?;
                Frame::Response {
                    id,
                    resp: Response { handled, actions },
                }
            }
            3 => {
                let ctx = r.u64()?;
                let actions = dec_actions(&mut r)?;
                Frame::Push { ctx, actions }
            }
            4 => {
                let id = r.u32()?;
                let req = match r.u8()? {
                    1 => AdminReq::ListWords,
                    2 => AdminReq::ForgetWord { text: r.str()? },
                    3 => AdminReq::AddWord {
                        zhuyin: r.str()?,
                        text: r.str()?,
                    },
                    4 => AdminReq::ForgetLearned,
                    5 => AdminReq::ClearHistory,
                    t => {
                        return Err(ProtoError::UnknownTag {
                            field: "管理指令",
                            tag: t,
                        });
                    }
                };
                Frame::Admin { id, req }
            }
            5 => {
                let id = r.u32()?;
                let reply = match r.u8()? {
                    1 => {
                        let total = r.u32()?;
                        let n = r.u32()? as usize;
                        check_size("詞表", n, MAX_WORDS)?;
                        let have = payload.len() - r.p;
                        if n > have {
                            return Err(ProtoError::Truncated { need: n, have });
                        }
                        let mut words = Vec::with_capacity(n);
                        for _ in 0..n {
                            words.push(WordInfo {
                                zhuyin: r.str()?,
                                text: r.str()?,
                                count: r.u32()?,
                                manual: r.bool()?,
                            });
                        }
                        AdminReply::Words { total, words }
                    }
                    2 => AdminReply::Done,
                    3 => AdminReply::Error(r.str()?),
                    t => {
                        return Err(ProtoError::UnknownTag {
                            field: "管理回應",
                            tag: t,
                        });
                    }
                };
                Frame::AdminReply { id, reply }
            }
            t => {
                return Err(ProtoError::UnknownTag {
                    field: "frame",
                    tag: t,
                });
            }
        };

        r.finish()?;
        Ok(frame)
    }
}

fn to_io(e: ProtoError) -> io::Error {
    e.into()
}

pub fn write_frame<Wr: Write>(w: &mut Wr, f: &Frame) -> io::Result<()> {
    let bytes = f.encode().map_err(to_io)?;
    w.write_all(&bytes)?;
    w.flush()
}

/// 從串流讀一個 frame。長度前綴超過上限時，在配置記憶體之前就拒絕。
pub fn read_frame<Rd: Read>(r: &mut Rd) -> io::Result<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;

    let n = u32::from_le_bytes(len) as usize;
    check_size("frame", n, MAX_FRAME_LEN).map_err(to_io)?;

    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;

    Frame::decode(&buf).map_err(to_io)
}

/// 非阻塞的位元組緩衝，用來把切碎的輸入重組成完整 frame。
#[derive(Default)]
pub struct FrameBuf {
    buf: Vec<u8>,
    /// 長度前綴曾經無效，之後無法再對齊 frame 邊界。
    poisoned: bool,
}

impl FrameBuf {
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), ProtoError> {
        if self.poisoned {
            return Err(ProtoError::Poisoned);
        }
        let total = self.buf.len() + bytes.len();
        if total > MAX_BUFFERED {
            return Err(ProtoError::BufferOverflow {
                size: total,
                max: MAX_BUFFERED,
            });
        }
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    /// 取出下一個 frame。
    /// - `None`：資料還不夠。
    /// - `Some(Err(TooLarge))`：長度前綴無效，串流被標記為損毀，之後都回傳 `Poisoned`。
    /// - `Some(Err(其他))`：該 frame 的內容有誤，但邊界正確，可以繼續 pop 下一個。
    pub fn pop(&mut self) -> Option<Result<Frame, ProtoError>> {
        if self.poisoned {
            return Some(Err(ProtoError::Poisoned));
        }
        if self.buf.len() < 4 {
            return None;
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > MAX_FRAME_LEN {
            self.poisoned = true;
            self.buf.clear();
            return Some(Err(ProtoError::TooLarge {
                field: "frame",
                size: len,
                max: MAX_FRAME_LEN,
            }));
        }
        if self.buf.len() < 4 + len {
            return None;
        }
        let f = Frame::decode(&self.buf[4..4 + len]);
        self.buf.drain(..4 + len);
        Some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_payload(body: &[u8]) -> Vec<u8> {
        let mut v = vec![3u8];
        v.extend_from_slice(&0u64.to_le_bytes()); // ctx
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn roundtrip() {
        let frames = vec![
            Frame::Request {
                id: 7,
                msg: ShellMsg::Key {
                    ctx: 42,
                    key: KeyEvent::char('感'),
                },
            },
            Frame::Request {
                id: 8,
                msg: ShellMsg::FocusIn {
                    ctx: 1,
                    program: "firefox".into(),
                    caps: caps::PREEDIT,
                },
            },
            Frame::Response {
                id: 7,
                resp: Response {
                    handled: true,
                    actions: vec![
                        Action::Preedit {
                            segments: vec![PreeditSeg {
                                text: "你好".into(),
                                style: style::UNDERLINE,
                            }],
                            cursor: 6,
                        },
                        Action::Candidates {
                            items: vec!["感".into(), "敢".into()],
                            selected: 0,
                        },
                        Action::Commit("x".into()),
                        Action::Notice("詞庫".into()),
                    ],
                },
            },
            Frame::Push {
                ctx: 3,
                actions: vec![],
            },
        ];
        let mut fb = FrameBuf::default();
        for f in &frames {
            let bytes = f.encode().unwrap();
            let (a, b) = bytes.split_at(bytes.len() / 2);
            fb.push(a).unwrap();
            fb.push(b).unwrap();
        }
        for f in &frames {
            assert_eq!(&fb.pop().unwrap().unwrap(), f);
        }
        assert!(fb.pop().is_none());
    }

    #[test]
    fn huge_count_rejected() {
        // 動作數量 u32::MAX：超過 MAX_ITEMS，不應配置記憶體
        let p = push_payload(&u32::MAX.to_le_bytes());
        assert!(matches!(
            Frame::decode(&p),
            Err(ProtoError::TooManyItems { .. })
        ));
    }

    #[test]
    fn count_larger_than_payload_is_truncated() {
        // 數量在上限內，但剩餘位元組不夠放這麼多元素
        let p = push_payload(&500u32.to_le_bytes());
        assert!(matches!(
            Frame::decode(&p),
            Err(ProtoError::Truncated { .. })
        ));
    }

    #[test]
    fn huge_string_len_rejected() {
        let mut body = 1u32.to_le_bytes().to_vec(); // 1 個動作
        body.push(1); // Commit
        body.extend_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        assert!(matches!(
            Frame::decode(&push_payload(&body)),
            Err(ProtoError::TooLarge { .. })
        ));
    }

    #[test]
    fn trailing_bytes_rejected() {
        let mut bytes = Frame::Push {
            ctx: 1,
            actions: vec![],
        }
        .encode()
        .unwrap();
        bytes.push(0);
        assert_eq!(
            Frame::decode(&bytes[4..]),
            Err(ProtoError::TrailingBytes(1))
        );
    }

    #[test]
    fn bad_utf8_rejected() {
        let mut body = 1u32.to_le_bytes().to_vec();
        body.push(1);
        body.extend_from_slice(&1u32.to_le_bytes());
        body.push(0xFF);
        assert_eq!(
            Frame::decode(&push_payload(&body)),
            Err(ProtoError::BadUtf8)
        );
    }

    #[test]
    fn surrogate_char_rejected() {
        let mut p = vec![1u8];
        p.extend_from_slice(&0u32.to_le_bytes()); // id
        p.push(3); // Key
        p.extend_from_slice(&0u64.to_le_bytes()); // ctx
        p.extend_from_slice(&0xD800u32.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes()); // named
        p.extend_from_slice(&0u32.to_le_bytes()); // mods
        assert_eq!(Frame::decode(&p), Err(ProtoError::BadChar(0xD800)));
    }

    #[test]
    fn admin_frames_roundtrip() {
        let frames = vec![
            Frame::Admin {
                id: 1,
                req: AdminReq::ListWords,
            },
            Frame::Admin {
                id: 2,
                req: AdminReq::ForgetWord {
                    text: "王小名".into(),
                },
            },
            Frame::Admin {
                id: 3,
                req: AdminReq::AddWord {
                    zhuyin: "ㄨㄤˊ ㄒㄧㄠˇ ㄇㄧㄥˊ".into(),
                    text: "王小明".into(),
                },
            },
            Frame::Admin {
                id: 4,
                req: AdminReq::ForgetLearned,
            },
            Frame::Admin {
                id: 5,
                req: AdminReq::ClearHistory,
            },
            Frame::AdminReply {
                id: 1,
                reply: AdminReply::Words {
                    total: 9,
                    words: vec![WordInfo {
                        zhuyin: "ㄌㄧˇ ㄏㄨㄚˋ".into(),
                        text: "李華".into(),
                        count: 3,
                        manual: true,
                    }],
                },
            },
            Frame::AdminReply {
                id: 2,
                reply: AdminReply::Done,
            },
            Frame::AdminReply {
                id: 3,
                reply: AdminReply::Error("注音無效".into()),
            },
        ];
        for f in frames {
            let bytes = f.encode().unwrap();
            assert_eq!(Frame::decode(&bytes[4..]).unwrap(), f);
        }
    }

    #[test]
    fn admin_frames_reject_bad_input() {
        assert!(matches!(
            Frame::decode(&[4, 0, 0, 0, 0, 9]),
            Err(ProtoError::UnknownTag { .. })
        ));
        assert!(matches!(
            Frame::decode(&[5, 0, 0, 0, 0, 9]),
            Err(ProtoError::UnknownTag { .. })
        ));
        let mut huge = vec![5, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(Frame::decode(&huge).is_err());
        let mut lying = vec![5, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        lying.extend_from_slice(&5000u32.to_le_bytes());
        assert!(matches!(
            Frame::decode(&lying),
            Err(ProtoError::Truncated { .. })
        ));
        let mut trailing = Frame::Admin {
            id: 1,
            req: AdminReq::ListWords,
        }
        .encode()
        .unwrap();
        trailing.push(0);
        assert!(matches!(
            Frame::decode(&trailing[4..]),
            Err(ProtoError::TrailingBytes(1))
        ));
    }

    #[test]
    fn oversized_word_list_is_refused_when_encoding() {
        let words = vec![
            WordInfo {
                zhuyin: String::new(),
                text: String::new(),
                count: 0,
                manual: false,
            };
            MAX_WORDS + 1
        ];
        let f = Frame::AdminReply {
            id: 1,
            reply: AdminReply::Words { total: 0, words },
        };
        assert!(f.encode().is_err());
    }

    #[test]
    fn unknown_named_key_rejected() {
        let mut p = vec![1u8];
        p.extend_from_slice(&0u32.to_le_bytes());
        p.push(3);
        p.extend_from_slice(&0u64.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes()); // ch = none
        p.extend_from_slice(&99u32.to_le_bytes()); // named
        p.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(Frame::decode(&p), Err(ProtoError::UnknownNamedKey(99)));
    }

    #[test]
    fn encode_rejects_nul_char() {
        let f = Frame::Request {
            id: 1,
            msg: ShellMsg::Key {
                ctx: 1,
                key: KeyEvent::char('\0'),
            },
        };
        assert_eq!(f.encode(), Err(ProtoError::BadChar(0)));
    }

    #[test]
    fn encode_rejects_oversize_string() {
        let f = Frame::Push {
            ctx: 1,
            actions: vec![Action::Commit("a".repeat(MAX_STR_LEN + 1))],
        };
        assert!(matches!(f.encode(), Err(ProtoError::TooLarge { .. })));
    }

    #[test]
    fn read_frame_rejects_oversize_before_alloc() {
        // 只給長度前綴，沒有任何內容；應在配置前就拒絕，而不是等待 EOF
        let prefix = ((MAX_FRAME_LEN + 1) as u32).to_le_bytes();
        let mut src: &[u8] = &prefix;
        let err = read_frame(&mut src).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn framebuf_poisons_on_oversize_prefix() {
        let mut fb = FrameBuf::default();
        fb.push(&((MAX_FRAME_LEN + 1) as u32).to_le_bytes())
            .unwrap();
        assert!(matches!(fb.pop(), Some(Err(ProtoError::TooLarge { .. }))));
        assert!(matches!(fb.pop(), Some(Err(ProtoError::Poisoned))));
        assert_eq!(fb.push(&[0]), Err(ProtoError::Poisoned));
    }

    #[test]
    fn framebuf_recovers_after_bad_content() {
        // 邊界正確、內容錯誤的 frame 不應讓後續 frame 失效
        let mut fb = FrameBuf::default();
        fb.push(&[1, 0, 0, 0, 9]).unwrap(); // 長度 1，未知標籤 9
        let good = Frame::Push {
            ctx: 5,
            actions: vec![],
        }
        .encode()
        .unwrap();
        fb.push(&good).unwrap();
        assert!(matches!(fb.pop(), Some(Err(ProtoError::UnknownTag { .. }))));
        assert_eq!(
            fb.pop().unwrap().unwrap(),
            Frame::Push {
                ctx: 5,
                actions: vec![]
            }
        );
    }

    #[test]
    fn framebuf_rejects_unbounded_input() {
        let mut fb = FrameBuf::default();
        let chunk = vec![0u8; MAX_BUFFERED + 1];
        assert!(matches!(
            fb.push(&chunk),
            Err(ProtoError::BufferOverflow { .. })
        ));
    }

    #[test]
    fn shell_msg_ctx_can_be_read_and_rewritten() {
        let mut m = ShellMsg::Key {
            ctx: 3,
            key: KeyEvent::char('a'),
        };
        assert_eq!(m.ctx(), 3);
        *m.ctx_mut() = 9;
        assert_eq!(m.ctx(), 9);
    }
}
