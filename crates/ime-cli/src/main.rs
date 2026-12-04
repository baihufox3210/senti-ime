use std::borrow::Cow;
use std::error::Error;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

use ime_core::decoder::{Decoder, SegKind, Segment};
use ime_core::segment::{Span, segment};
use ime_core::{Dachen, EngineConfig, EnglishLexicon, MemLexicon, english, raw_from_str};

const SAMPLE_LEX: &str = include_str!("../../../data/zh/lexicon.sample.tsv");
const SAMPLE_EN: &str = include_str!("../../../data/en/words.sample.txt");

const USAGE: &str = "\
用法：
  ime-cli decode [按鍵...]       顯示分段與轉換結果；沒有按鍵參數時從 stdin 逐行讀取
  ime-cli nbest <k> [按鍵...]    列出前 k 名整句候選；沒有按鍵參數時從 stdin 逐行讀取
  ime-cli eval <cases.tsv>       跑評估集（按鍵<TAB>期望文字），有失敗案例時結束碼為 1

環境變數：
  IME_LEXICON   中文詞庫路徑，未設定時使用內建範例
  IME_ENGLISH   英文字表路徑，未設定時使用內建範例";

type CliResult<T> = Result<T, Box<dyn Error>>;

fn load(var: &str, fallback: &'static str) -> CliResult<Cow<'static, str>> {
    let Some(path) = std::env::var_os(var) else {
        return Ok(Cow::Borrowed(fallback));
    };
    let path = Path::new(&path);
    std::fs::read_to_string(path)
        .map(Cow::Owned)
        .map_err(|e| format!("讀取 {var}={} 失敗：{e}", path.display()).into())
}

struct Ime {
    lex: MemLexicon,
    en: EnglishLexicon,
    cfg: EngineConfig,
}

impl Ime {
    fn load() -> CliResult<Self> {
        let lex = MemLexicon::from_tsv(&load("IME_LEXICON", SAMPLE_LEX)?)
            .map_err(|e| format!("中文詞庫格式錯誤：{e}"))?;
        let en = EnglishLexicon::from_list(&load("IME_ENGLISH", SAMPLE_EN)?)
            .map_err(|e| format!("英文字表格式錯誤：{e}"))?;
        Ok(Ime {
            lex,
            en,
            cfg: EngineConfig::default(),
        })
    }

    fn spans(&self, keys: &str) -> Vec<Span> {
        segment(
            &raw_from_str(keys),
            &Dachen,
            &self.lex,
            &self.en,
            &self.cfg.costs,
        )
    }

    fn decoder(&self) -> Decoder {
        Decoder::new(self.cfg.decode.clone())
    }

    fn convert(&self, keys: &str) -> Vec<Segment> {
        self.decoder().decode(&self.spans(keys), &self.lex, &[])
    }

    fn nbest(&self, keys: &str, k: usize) -> Vec<Vec<Segment>> {
        self.decoder().nbest(&self.spans(keys), &self.lex, &[], k)
    }
}

fn text(segs: &[Segment]) -> String {
    segs.iter().map(|s| s.text.as_str()).collect()
}

fn inputs(args: &[String]) -> Box<dyn Iterator<Item = io::Result<String>> + '_> {
    if args.is_empty() {
        Box::new(io::stdin().lock().lines())
    } else {
        Box::new(args.iter().cloned().map(Ok))
    }
}

fn decode(ime: &Ime, args: &[String]) -> CliResult<ExitCode> {
    let mut out = BufWriter::new(io::stdout().lock());
    for keys in inputs(args) {
        let keys = keys?;
        let segs = ime.convert(&keys);
        writeln!(out, "{keys:?} → {}", text(&segs))?;
        for s in &segs {
            let kind = match s.kind {
                SegKind::Zh => "中",
                SegKind::En => "英",
            };
            let zhuyin: Vec<String> = s.syllables.iter().map(ToString::to_string).collect();
            let pending = if s.pending { " 未完成" } else { "" };
            let alts = match s.kind {
                SegKind::Zh => s.alternatives.clone(),
                SegKind::En if s.text.trim().is_empty() => Vec::new(),
                SegKind::En => english::alternatives(&s.text, &ime.en, 5),
            };
            writeln!(
                out,
                "  [{kind}{pending}] {:?} raw={:?} {} 候選={:?}",
                s.text,
                s.raw,
                zhuyin.join(" "),
                &alts[..alts.len().min(5)],
            )?;
        }
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn nbest(ime: &Ime, k: usize, args: &[String]) -> CliResult<ExitCode> {
    let mut out = BufWriter::new(io::stdout().lock());
    for keys in inputs(args) {
        let keys = keys?;
        writeln!(out, "{keys:?}")?;
        for (i, sent) in ime.nbest(&keys, k).iter().enumerate() {
            let words: Vec<&str> = sent.iter().map(|s| s.text.as_str()).collect();
            writeln!(out, "  {}. {}  [{}]", i + 1, text(sent), words.join(" | "))?;
        }
    }
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn eval(ime: &Ime, path: &str) -> CliResult<ExitCode> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("讀取評估集 {path} 失敗：{e}"))?;
    let mut out = BufWriter::new(io::stdout().lock());
    let (mut total, mut ok) = (0usize, 0usize);

    for (i, line) in src.lines().enumerate() {
        let line_no = i + 1;
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let Some((keys, want)) = line.split_once('\t') else {
            return Err(format!("{path}:{line_no}：缺少 <TAB> 分隔的期望文字").into());
        };
        total += 1;
        let got = text(&ime.convert(keys));
        if got == want {
            ok += 1;
        } else {
            writeln!(
                out,
                "✗ {path}:{line_no} {keys:?}\n    期望 {want}\n    得到 {got}"
            )?;
        }
    }

    if total == 0 {
        return Err(format!("{path} 沒有任何評估案例").into());
    }
    let rate = ok as f64 * 100.0 / total as f64;
    writeln!(out, "整句正確 {ok}/{total}（{rate:.1}%）")?;
    out.flush()?;
    Ok(if ok == total {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn run() -> CliResult<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    match cmd.as_str() {
        "decode" => decode(&Ime::load()?, rest),
        "nbest" => {
            let k = rest
                .first()
                .and_then(|k| k.parse::<usize>().ok())
                .filter(|&k| k > 0)
                .ok_or("nbest 需要正整數 k，例如：ime-cli nbest 5 su3cl3")?;
            nbest(&Ime::load()?, k, &rest[1..])
        }
        "eval" => {
            let [path] = rest else {
                return Err("用法：ime-cli eval <cases.tsv>".into());
            };
            eval(&Ime::load()?, path)
        }
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        other => {
            eprintln!("未知的指令：{other}\n\n{USAGE}");
            Ok(ExitCode::from(2))
        }
    }
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        if e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
        {
            return ExitCode::SUCCESS;
        }
        eprintln!("錯誤：{e}");
        ExitCode::from(2)
    })
}
