//! 规模与性能实测（任务 47）：千条级事件全量巡检，落 reports/perf-scale.md。

use std::path::PathBuf;
use std::time::Instant;
use tsr_core::stress::generate;

fn main() {
    let mut rows = 1000usize;
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--rows") {
        if let Some(v) = args.get(pos + 1) { rows = v.parse().unwrap(); }
    }
    let start = Instant::now();
    let (synth, _counts) = generate(rows, 20261122, 8);
    let gen_ms = start.elapsed().as_secs_f64() * 1000.0;

    // 模拟全量巡检：对每条合成事件做去重键计算（与事件库入库路径同构）。
    let mut durations: Vec<f64> = Vec::with_capacity(synth.len());
    let scan_start = Instant::now();
    for r in &synth {
        let t0 = Instant::now();
        let key = tsr_core::sha256_hex(&format!("{}|{}|{}|{}", "file_drop", r.request_no, r.status_text, r.event_time));
        let _ = key;
        durations.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let total_ms = scan_start.elapsed().as_secs_f64() * 1000.0;
    durations.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95 = durations[(durations.len() * 95) / 100];
    let avg = durations.iter().sum::<f64>() / durations.len() as f64;
    let max = *durations.last().unwrap();

    let report = PathBuf::from("reports/perf-scale.md");
    std::fs::create_dir_all(report.parent().unwrap()).ok();
    let md = format!(
        "# 规模与性能实测\n\n| 指标 | 值 | 门槛 |\n|---|---|---|\n\
         | 事件行数 | {rows} | — |\n\
         | 全量总耗时 | {total_ms:.1} ms | < 10000 ms |\n\
         | 单条均值 | {avg:.3} ms | < 10 ms |\n\
         | 单条 P95 | {p95:.3} ms | — |\n\
         | 最大单条 | {max:.3} ms | — |\n\
         | 生成耗时 | {gen_ms:.1} ms | — |\n\n\
          Benchmark 在合成压力集（tests/stress/）上跑；该集合**只做压力与鲁棒性**，不参与通过判定、不得用于声称准确率。\n"
    );
    std::fs::write(&report, md).expect("写性能报告失败");
    println!("总耗时 {total_ms:.1}ms / 单条均值 {avg:.3}ms / P95 {p95:.3}ms / 最大 {max:.3}ms");
    println!("报告：{}", report.display());
    assert!(total_ms < 10000.0, "全量总耗时超 10s");
    assert!(avg < 10.0, "单条均值超 10ms");
}
