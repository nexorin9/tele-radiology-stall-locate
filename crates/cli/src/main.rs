//! 远程影像报告卡点定位 · 巡检通道。
//!
//! 这是桌面壳之外的运维与排障通道：一条命令跑一次全量巡检，把「哪张单卡在哪一环、
//! 证据是哪两条事件」落成可核对的结论文件。
//!
//! ```text
//! cargo run -p tsr-cli -- --headless-once --drop tests/samples/drop_2026-11-21.csv
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, FixedOffset, TimeZone};
use clap::Parser;
use tsr_core::chain::write_stalls_csv;
use tsr_core::{cst_offset, drop, Event, MappingRegistry, StallDetector};


/// 远程影像报告卡点定位 · 巡检通道。
#[derive(Parser, Debug)]
#[command(
    name = "tsr-cli",
    version,
    about = "远程影像报告卡点定位 · 巡检通道（跑一次全量巡检并落盘卡点结论）"
)]
struct Cli {
    /// 巡检一次后退出。常驻巡检由桌面壳承担，本通道只提供一次性巡检。
    #[arg(long)]
    headless_once: bool,

    /// 投递目录或单个投递文件（CSV）。
    #[arg(long)]
    drop: Option<PathBuf>,

    /// 机构状态词映射表目录（每家机构一份 `<org_code>.json`）。
    #[arg(long, default_value = "mapping")]
    mapping_dir: PathBuf,

    /// 卡点结论落盘路径。
    #[arg(long, default_value = "out/stalls.csv")]
    out: PathBuf,

    /// 停留超时阈值（小时）。
    #[arg(long, default_value_t = 24)]
    stall_threshold_hours: i64,

    /// 上级院机构码（责任方在上级院一侧时写这个）。
    #[arg(long, default_value = "UPSTREAM")]
    upstream_org: String,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("巡检失败：{err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli) -> Result<()> {
    if !cli.headless_once {
        bail!(
            "本通道当前只提供一次性巡检：加上 --headless-once；\
             常驻巡检与托盘由桌面壳承担（见 crates/app）"
        );
    }
    let drop_path = cli
        .drop
        .clone()
        .context("未指定投递路径：请用 --drop <目录或文件>")?;

    let mut registry = MappingRegistry::load_dir(&cli.mapping_dir).with_context(|| {
        format!(
            "载入机构映射表目录 {} 失败",
            cli.mapping_dir.display()
        )
    })?;

    let files = collect_drop_files(&drop_path)?;
    if files.is_empty() {
        bail!("{} 下没有找到任何投递文件（*.csv）", drop_path.display());
    }

    let batch = if drop_path.is_dir() {
        drop::read_drop_dir(&drop_path, &mut registry)
    } else {
        drop::read_drop(&drop_path, &mut registry)
    }
    .with_context(|| format!("读入投递文件 {} 失败", drop_path.display()))?;

    let events: Vec<Event> = batch.events;
    let unmapped_rows: Vec<drop::UnmappedRow> = batch.unmapped_rows;
    let rejected: Vec<drop::RejectedRow> = batch.rejected_rows;
    let unidentified: Vec<drop::UnidentifiedRow> = batch.unidentified_orgs;
    let utf8_lines = batch.encoding.utf8_lines;
    let gbk_lines = batch.encoding.gbk_lines;
    let duplicates = batch.duplicate_events;
    let title_rows = batch.title_rows_skipped;

    // 「当前时刻」取批次内最新事件时间，保证同一份流水跑出来的结论逐条可复现。
    let as_of = latest_event_time(&events, &unmapped_rows)
        .unwrap_or_else(|| cst_offset().timestamp_opt(0, 0).unwrap());

    let detector = StallDetector::new(
        Duration::hours(cli.stall_threshold_hours),
        cli.upstream_org.clone(),
    );
    let conclusions = detector.detect(&events, &unmapped_rows, as_of);
    let written = write_stalls_csv(&cli.out, &conclusions)
        .with_context(|| format!("写结论文件 {} 失败", cli.out.display()))?;

    print_summary(
        &files,
        events.len(),
        rejected.len(),
        unmapped_rows.len(),
        unidentified.len(),
        duplicates,
        utf8_lines,
        gbk_lines,
        title_rows,
        &conclusions,
        written,
        &cli.out,
        as_of,
    );
    Ok(())
}

/// 投递路径可以是目录（收所有 `*.csv`）或单个文件。
fn collect_drop_files(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_path_buf()]);
    }
    if !path.exists() {
        bail!("投递路径不存在：{}", path.display());
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(path)
        .with_context(|| format!("读取投递目录 {} 失败", path.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("csv"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();
    Ok(files)
}

/// 批次内最新事件时间。
fn latest_event_time(
    events: &[Event],
    unmapped_rows: &[drop::UnmappedRow],
) -> Option<DateTime<FixedOffset>> {
    let mut latest: Option<DateTime<FixedOffset>> = events.iter().map(|e| e.event_time).max();
    for row in unmapped_rows {
        if let Some(t) = row.event_time {
            latest = Some(match latest {
                Some(cur) if cur >= t => cur,
                _ => t,
            });
        }
    }
    latest
}

/// 巡检摘要（中文，直接贴进早班交接也行）。
#[allow(clippy::too_many_arguments)]
fn print_summary(
    files: &[PathBuf],
    event_count: usize,
    rejected_count: usize,
    unmapped_count: usize,
    unidentified_count: usize,
    duplicates: usize,
    utf8_lines: usize,
    gbk_lines: usize,
    title_rows: usize,
    conclusions: &[tsr_core::StallConclusion],
    written: usize,
    out: &Path,
    as_of: DateTime<FixedOffset>,
) {
    println!("远程影像报告卡点定位 · 巡检摘要");
    println!("──────────────────────────────");
    println!(
        "投递文件      : {} 个（{}）",
        files.len(),
        files
            .iter()
            .map(|f| f.display().to_string())
            .collect::<Vec<_>>()
            .join("、")
    );
    println!("读入事件      : {event_count} 条");
    println!(
        "编码嗅探      : UTF-8 {utf8_lines} 行 / GBK·GB18030 {gbk_lines} 行（逐行嗅探）"
    );
    if title_rows > 0 {
        println!("跳过标题行    : {title_rows} 行");
    }
    println!("拒收脏行      : {rejected_count} 行（缺列 / 时间无法解析）");
    println!("未映射状态词  : {unmapped_count} 行（判不了，待院内补映射）");
    println!("未识别机构    : {unidentified_count} 行（机构码为空，禁止自动写回）");
    println!("重复事件      : {duplicates} 条（按事件号去重）");
    println!("判定基准时刻  : {}", as_of.format("%Y-%m-%d %H:%M:%S %z"));
    println!("──────────────────────────────");
    println!("卡点结论      : {} 条", conclusions.len());
    for c in conclusions {
        let missing = c
            .missing_state
            .map(|s| s.label_zh())
            .unwrap_or("—");
        println!(
            "  · [{}] {} {} 缺「{}」 停留 {:.1} h → 责任方 {}（{}）",
            c.stall_category.label_zh(),
            c.org_code,
            c.request_no,
            missing,
            c.stalled_hours,
            c.responsible_org,
            c.responsible_side.label_zh()
        );
        println!(
            "      证据：{} {} → {} {}",
            c.from_event_id, c.from_raw_ref, c.to_event_id.as_deref().unwrap_or("—"),
            c.to_raw_ref.as_deref().unwrap_or("")
        );
        if let Some(reason) = &c.abstain_reason {
            println!("      拒判理由：{reason}");
        }
    }
    println!("──────────────────────────────");
    println!("结论已写入    : {}（{written} 条结论）", out.display());
}
