use ime_client_ffi::ImeClient;
use ime_protocol::{KeyEvent, NamedKey, ShellMsg};

fn main() {
    let endpoint = std::env::args()
        .nth(1)
        .unwrap_or_else(ime_platform::paths::ipc_endpoint);
    let mut c = ImeClient::new(endpoint);
    let focus = ShellMsg::FocusIn {
        ctx: 1,
        program: "smoke".into(),
        caps: 0,
    };
    c.request(focus, 1);
    if !c.is_connected() {
        eprintln!("無法連線到 daemon");
        std::process::exit(1);
    }
    for ch in "su3cl3".chars() {
        c.request(
            ShellMsg::Key {
                ctx: 1,
                key: KeyEvent::char(ch),
            },
            1,
        );
    }
    let enter = ShellMsg::Key {
        ctx: 1,
        key: KeyEvent::named(NamedKey::Enter),
    };
    println!("enter handled = {}", c.request(enter, 1));
    for (ctx, action) in c.take_actions().into_iter().rev().take(3) {
        println!("ctx {ctx}: {action:?}");
    }
}
