use ime_core::llm::LlmJob;
use ime_predictor::llama::{LlamaConfig, LlamaModel};
use ime_predictor::{LanguageModel, Predictor, PredictorConfig};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

struct Rerank {
    id: String,
    cat: String,
    ctx: String,
    cands: Vec<String>,
    gold: usize,
}

struct Ghost {
    id: String,
    cat: String,
    ctx: String,
    reference: String,
}

struct RerankRow {
    cat: String,
    gold: usize,
    raw: Option<usize>,
    prod: usize,
    ms: f64,
}

struct GhostRow {
    cat: String,
    reference: String,
    ghost: Option<String>,
    ms: f64,
}

fn data_lines(path: &Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("讀取 {} 失敗：{e}", path.display()));
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split(" ## ").map(|f| f.trim().to_string()).collect())
        .collect()
}

fn load_rerank(path: &Path) -> Vec<Rerank> {
    data_lines(path)
        .into_iter()
        .map(|f| {
            assert_eq!(f.len(), 5, "rerank 欄位數錯誤：{f:?}");
            let cands: Vec<String> = f[3].split('|').map(str::to_string).collect();
            let gold: usize = f[4].parse().expect("正解索引");
            assert!(gold < cands.len(), "正解索引超出範圍：{}", f[0]);
            Rerank {
                id: f[0].clone(),
                cat: f[1].clone(),
                ctx: f[2].clone(),
                cands,
                gold,
            }
        })
        .collect()
}

fn load_ghost(path: &Path) -> Vec<Ghost> {
    data_lines(path)
        .into_iter()
        .map(|f| {
            assert_eq!(f.len(), 4, "ghost 欄位數錯誤：{f:?}");
            Ghost {
                id: f[0].clone(),
                cat: f[1].clone(),
                ctx: f[2].clone(),
                reference: f[3].clone(),
            }
        })
        .collect()
}

fn argmax_finite(scores: &[f32]) -> Option<usize> {
    scores
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_finite())
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
}

fn common_prefix_chars(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

fn pct(num: usize, den: usize) -> f64 {
    if den == 0 {
        0.0
    } else {
        100.0 * num as f64 / den as f64
    }
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

fn load(model: &str) -> LlamaModel {
    LlamaModel::load(&LlamaConfig::new(model)).unwrap_or_else(|e| panic!("載入模型失敗：{e}"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(model) = args.first() else {
        eprintln!("用法：lm_bench <model.gguf> [資料夾=eval/lm] [輸出.json]");
        std::process::exit(2);
    };
    let dir = PathBuf::from(args.get(1).map_or("eval/lm", String::as_str));
    let out = args.get(2).map(PathBuf::from);

    let rerank = load_rerank(&dir.join("rerank.txt"));
    let ghosts = load_ghost(&dir.join("ghost.txt"));
    let cfg = PredictorConfig::default();

    let mut rerank_rows = Vec::with_capacity(rerank.len());
    let mut raw_model = load(model);
    {
        let mut predictor = Predictor::new(Box::new(load(model)), cfg.clone());
        for (i, r) in rerank.iter().enumerate() {
            let raw = raw_model
                .score(&r.ctx, &r.cands)
                .as_deref()
                .and_then(argmax_finite);
            let job = LlmJob {
                ctx: 1,
                generation: i as u64 + 1,
                context: r.ctx.clone(),
                candidates: r.cands.clone(),
                costs: vec![],
                want_prediction: false,
                completion: None,
            };
            let t = Instant::now();
            let prod = predictor.run(&job).best.unwrap_or(0);
            rerank_rows.push(RerankRow {
                cat: r.cat.clone(),
                gold: r.gold,
                raw,
                prod,
                ms: t.elapsed().as_secs_f64() * 1e3,
            });
        }
    }
    drop(raw_model);

    let mut ghost_rows = Vec::with_capacity(ghosts.len());
    {
        let mut predictor = Predictor::new(Box::new(load(model)), cfg.clone());
        for (i, g) in ghosts.iter().enumerate() {
            let job = LlmJob {
                ctx: 2,
                generation: i as u64 + 1,
                context: g.ctx.clone(),
                candidates: vec![String::new()],
                costs: vec![],
                want_prediction: true,
                completion: None,
            };
            let t = Instant::now();
            let ghost = predictor.run(&job).ghost;
            ghost_rows.push(GhostRow {
                cat: g.cat.clone(),
                reference: g.reference.clone(),
                ghost,
                ms: t.elapsed().as_secs_f64() * 1e3,
            });
        }
    }

    let n = rerank_rows.len();
    let raw_ok = rerank_rows.iter().filter(|r| r.raw == Some(r.gold)).count();
    let prod_ok = rerank_rows.iter().filter(|r| r.prod == r.gold).count();
    let keep: Vec<&RerankRow> = rerank_rows.iter().filter(|r| r.gold == 0).collect();
    let false_switch = keep.iter().filter(|r| r.prod != 0).count();
    let should: Vec<&RerankRow> = rerank_rows.iter().filter(|r| r.gold != 0).collect();
    let fixed = should.iter().filter(|r| r.prod == r.gold).count();

    let mut by_cat: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for r in &rerank_rows {
        let e = by_cat.entry(&r.cat).or_default();
        e.0 += 1;
        e.1 += (r.raw == Some(r.gold)) as usize;
        e.2 += (r.prod == r.gold) as usize;
    }
    let rerank_ms: Vec<f64> = rerank_rows.iter().map(|r| r.ms).collect();

    let gn = ghost_rows.len();
    let predicted: Vec<&GhostRow> = ghost_rows.iter().filter(|g| g.ghost.is_some()).collect();
    let np = predicted.len();
    let ghost_text = |g: &GhostRow| g.ghost.clone().unwrap_or_default();
    let first_hit = predicted
        .iter()
        .filter(|g| common_prefix_chars(&ghost_text(g), &g.reference) >= 1)
        .count();
    let cpl: Vec<f64> = predicted
        .iter()
        .map(|g| common_prefix_chars(&ghost_text(g), &g.reference) as f64)
        .collect();
    let hit2 = |g: &GhostRow| {
        let need = g.reference.chars().count().min(2);
        need > 0 && common_prefix_chars(&ghost_text(g), &g.reference) >= need
    };
    let total_hit2 = ghost_rows.iter().filter(|g| hit2(g)).count();
    let ghost_ms: Vec<f64> = ghost_rows.iter().map(|g| g.ms).collect();
    let mut ghost_by_cat: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for g in &ghost_rows {
        let e = ghost_by_cat.entry(&g.cat).or_default();
        e.0 += 1;
        e.1 += g.ghost.is_some() as usize;
        e.2 += hit2(g) as usize;
    }

    println!("模型：{model}");
    println!();
    println!(
        "== 候選重排（{n} 題，正式路徑含切換門檻 {:.1}）",
        cfg.switch_margin
    );
    println!(
        "  原始 argmax 準確率   {:5.1}%  ({raw_ok}/{n})",
        pct(raw_ok, n)
    );
    println!(
        "  正式路徑準確率       {:5.1}%  ({prod_ok}/{n})",
        pct(prod_ok, n)
    );
    println!(
        "  誤切換率（預設正確） {:5.1}%  ({false_switch}/{})",
        pct(false_switch, keep.len()),
        keep.len()
    );
    println!(
        "  正確修正率（預設錯） {:5.1}%  ({fixed}/{})",
        pct(fixed, should.len()),
        should.len()
    );
    println!("  平均延遲 {:.1} ms/題", mean(&rerank_ms));
    println!("  {:<12}{:>5}{:>10}{:>10}", "類別", "題數", "原始", "正式");
    for (cat, (t, raw, prod)) in &by_cat {
        println!(
            "  {cat:<12}{t:>5}{:>9.1}%{:>9.1}%",
            pct(*raw, *t),
            pct(*prod, *t)
        );
    }
    println!();
    println!(
        "== 幽靈文字（{gn} 題，門檻 min_prob {:.2}，最多 {} 字）",
        cfg.ghost_min_prob, cfg.ghost_max_chars
    );
    println!("  覆蓋率（有提示）     {:5.1}%  ({np}/{gn})", pct(np, gn));
    println!(
        "  首字吻合（有提示）   {:5.1}%  ({first_hit}/{np})",
        pct(first_hit, np)
    );
    println!(
        "  前 2 字吻合（全部）  {:5.1}%  ({total_hit2}/{gn})",
        pct(total_hit2, gn)
    );
    println!("  平均共同前綴字數（有提示） {:.2}", mean(&cpl));
    println!("  平均延遲 {:.1} ms/題", mean(&ghost_ms));
    println!(
        "  {:<12}{:>5}{:>10}{:>12}",
        "類別", "題數", "覆蓋", "前2字吻合"
    );
    for (cat, (t, cov, h2)) in &ghost_by_cat {
        println!(
            "  {cat:<12}{t:>5}{:>9.1}%{:>11.1}%",
            pct(*cov, *t),
            pct(*h2, *t)
        );
    }

    if let Some(path) = out {
        let mut json = String::new();
        let _ = writeln!(json, "{{");
        let _ = writeln!(json, "  \"model\": {:?},", model);
        let _ = writeln!(
            json,
            "  \"rerank\": {{\"n\": {n}, \"raw_acc\": {:.2}, \"prod_acc\": {:.2}, \"false_switch\": {:.2}, \"fix_rate\": {:.2}, \"ms\": {:.1}}},",
            pct(raw_ok, n),
            pct(prod_ok, n),
            pct(false_switch, keep.len()),
            pct(fixed, should.len()),
            mean(&rerank_ms)
        );
        let _ = writeln!(
            json,
            "  \"ghost\": {{\"n\": {gn}, \"coverage\": {:.2}, \"first_char\": {:.2}, \"prefix2\": {:.2}, \"mean_cpl\": {:.3}, \"ms\": {:.1}}}",
            pct(np, gn),
            pct(first_hit, np),
            pct(total_hit2, gn),
            mean(&cpl),
            mean(&ghost_ms)
        );
        let _ = writeln!(json, "}}");
        std::fs::write(&path, json).expect("寫入 JSON 失敗");

        let mut tsv = String::from("kind\tid\tcat\tgold_or_ref\traw\tprod_or_ghost\tms\n");
        for (r, row) in rerank.iter().zip(&rerank_rows) {
            let raw = row.raw.map_or("-".to_string(), |v| v.to_string());
            let _ = writeln!(
                tsv,
                "rerank\t{}\t{}\t{}\t{raw}\t{}\t{:.1}",
                r.id, r.cat, row.gold, row.prod, row.ms
            );
        }
        for (g, row) in ghosts.iter().zip(&ghost_rows) {
            let gh = row.ghost.clone().unwrap_or("-".into());
            let _ = writeln!(
                tsv,
                "ghost\t{}\t{}\t{}\t-\t{gh}\t{:.1}",
                g.id, g.cat, row.reference, row.ms
            );
        }
        std::fs::write(path.with_extension("details.tsv"), tsv).expect("寫入明細失敗");
    }
}
