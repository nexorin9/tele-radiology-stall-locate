//! 合成事件流生成器（任务 17）：断网可跑、固定种子可重跑、只落 tests/stress/。

use std::path::PathBuf;
use tsr_core::stress::{generate, manifest, write_csv, write_manifest};

fn main() {
    let mut rows = 1000usize;
    let mut seed = 20261122u64;
    let mut orgs = 8usize;
    let mut out = PathBuf::from("tests/stress/events_1000.csv");
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--rows" if i + 1 < args.len() => { rows = args[i + 1].parse().unwrap(); i += 2; }
            "--seed" if i + 1 < args.len() => { seed = args[i + 1].parse().unwrap(); i += 2; }
            "--orgs" if i + 1 < args.len() => { orgs = args[i + 1].parse().unwrap(); i += 2; }
            "--out" if i + 1 < args.len() => { out = PathBuf::from(&args[i + 1]); i += 2; }
            _ => i += 1,
        }
    }
    let (synth, counts) = generate(rows, seed, orgs);
    write_csv(&out, &synth).expect("写事件 CSV 失败");
    let manifest_path = out.with_file_name("manifest.json");
    let m = manifest(rows, orgs, seed, &counts);
    write_manifest(&manifest_path, &m).expect("写 manifest 失败");
    println!("生成 {} 行 / {} 家机构 / seed={}", synth.len(), orgs, seed);
    println!("六类计数：{:?}", m.counts);
    println!("产物：{} / {}", out.display(), manifest_path.display());
}
