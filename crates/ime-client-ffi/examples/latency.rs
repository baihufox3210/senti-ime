use ime_client_ffi::ImeClient;
use ime_protocol::{Action, KeyEvent, NamedKey, ShellMsg};
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(600);
const LIMIT: Duration = Duration::from_secs(4);

fn preedit(actions: &[(u64, Action)]) -> Option<String> {
    actions.iter().rev().find_map(|(_, a)| match a {
        Action::Preedit { segments, .. } => {
            Some(segments.iter().map(|s| s.text.as_str()).collect())
        }
        _ => None,
    })
}

fn main() {
    let mut args = std::env::args().skip(1);
    let endpoint = args
        .next()
        .unwrap_or_else(ime_platform::paths::ipc_endpoint);
    let rounds: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let sentences: Vec<String> = if args.len() == 0 {
        [
            "ji3 94 su3",
            "rup wu0 wu0 fu4 cp3 cl3",
            "ji3 rup wu0 wu0 fu4 cp3 cl3",
        ]
        .map(String::from)
        .to_vec()
    } else {
        args.collect()
    };
    let mut c = ImeClient::new(endpoint);
    let focus = ShellMsg::FocusIn {
        ctx: 1,
        program: "latency".into(),
        caps: 0,
    };
    c.request(focus, 1);
    if !c.is_connected() {
        eprintln!("無法連線到 daemon");
        std::process::exit(1);
    }
    for sentence in &sentences {
        let mut key_ms = Vec::new();
        let mut first_fix = Vec::new();
        let mut last_fix = Vec::new();
        let mut shown = String::new();
        let mut fixed = String::new();
        for _ in 0..rounds {
            let mut last = Instant::now();
            for ch in sentence.chars() {
                last = Instant::now();
                c.request(
                    ShellMsg::Key {
                        ctx: 1,
                        key: KeyEvent::char(ch),
                    },
                    1,
                );
                key_ms.push(last.elapsed().as_secs_f64() * 1e3);
            }
            let mut text = preedit(&c.take_actions()).unwrap_or_default();
            shown = text.clone();
            let mut changes = Vec::new();
            let mut quiet = Instant::now();
            while quiet.elapsed() < SETTLE && last.elapsed() < LIMIT {
                c.read_ready();
                if let Some(t) = preedit(&c.take_actions())
                    && t != text
                {
                    changes.push(last.elapsed().as_secs_f64() * 1e3);
                    text = t;
                    quiet = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            fixed = text;
            if let (Some(a), Some(b)) = (changes.first(), changes.last()) {
                first_fix.push(*a);
                last_fix.push(*b);
            }
            c.request(
                ShellMsg::Key {
                    ctx: 1,
                    key: KeyEvent::named(NamedKey::Escape),
                },
                1,
            );
            c.take_actions();
            std::thread::sleep(Duration::from_millis(1500));
        }
        key_ms.sort_by(f64::total_cmp);
        let med = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v.get(v.len() / 2).copied()
        };
        println!(
            "{sentence:?}: 按鍵往返 中位 {:.2} ms 最大 {:.2} ms；{shown} → {fixed}；模型修正 {}/{} 次，首次 {} ms，最後 {} ms",
            key_ms[key_ms.len() / 2],
            key_ms.last().unwrap(),
            first_fix.len(),
            rounds,
            med(&mut first_fix).map_or("-".into(), |v| format!("{v:.0}")),
            med(&mut last_fix).map_or("-".into(), |v| format!("{v:.0}")),
        );
    }
}
