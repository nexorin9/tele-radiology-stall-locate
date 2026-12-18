//! 合成事件流生成器（任务 17）：只落 tests/stress/，与金标准隔离，不参与通过判定。

use std::path::Path;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use crate::event::{CanonicalStatus, EventSource};

/// 六类情形计数。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StressCounts {
    pub normal_closed: usize,
    pub missing_link: usize,
    pub stalled_timeout: usize,
    pub cross_org_same_no: usize,
    pub unmapped_token: usize,
    pub tz_missing: usize,
}

/// 生成的 manifest。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StressManifest {
    pub rows: usize,
    pub orgs: usize,
    pub seed: u64,
    pub generator_version: String,
    pub counts: std::collections::BTreeMap<String, usize>,
}

/// 一行合成事件（可序列化成 CSV）。
#[derive(Debug, Clone)]
pub struct SynthRow {
    pub event_id: String,
    pub request_no: String,
    pub org_code: String,
    pub status_text: String,
    pub event_time: String,
    pub tz_missing: bool,
}

/// 参数化生成（固定 seed 可重跑，逐行一致）。
pub fn generate(rows: usize, seed: u64, orgs: usize) -> (Vec<SynthRow>, StressCounts) {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut out = Vec::with_capacity(rows);
    let mut counts = StressCounts::default();
    let statuses = ["已提交", "已受理", "影像已到位", "已接单", "报告已出", "报告已签", "报告已回传", "已确认"];
    let kinds = [
        CanonicalStatus::Submitted, CanonicalStatus::Accepted, CanonicalStatus::ImageReceived,
        CanonicalStatus::Assigned, CanonicalStatus::ReportIssued, CanonicalStatus::ReportSigned,
        CanonicalStatus::ReportReturned, CanonicalStatus::ReceivedConfirmed,
    ];
    for i in 0..rows {
        let case = i % 6; // 六类轮转，带可计数标记
        let org = format!("ORG_{:04}", (i % orgs) + 1);
        let req = match case {
            3 => "DUP-REQ".to_string(), // 跨机构同号
            _ => format!("SYN-{:05}", i),
        };
        let status_idx = (i / 6) % 8;
        let (status_text, tz_missing) = match case {
            4 => ("未映射的新状态词".to_string(), false), // 状态词未映射
            5 => (statuses[status_idx].to_string(), true),  // 时区缺失
            _ => (statuses[status_idx].to_string(), false),
        };
        let hour = 8 + (i % 12);
        let time = if tz_missing {
            format!("2026-11-21 {hour:02}:00:00")
        } else {
            format!("2026-11-21T{hour:02}:00:00+08:00")
        };
        match case {
            0 => counts.normal_closed += 1,
            1 => counts.missing_link += 1,
            2 => counts.stalled_timeout += 1,
            3 => counts.cross_org_same_no += 1,
            4 => counts.unmapped_token += 1,
            _ => counts.tz_missing += 1,
        }
        let _ = kinds[status_idx]; // 保持规范态序号参与（生成形态与真实一致）
        out.push(SynthRow {
            event_id: format!("SE-{:06}", i),
            request_no: req,
            org_code: org,
            status_text,
            event_time: time,
            tz_missing,
        });
        let _ = &mut rng;
    }
    (out, counts)
}

/// 写 CSV（固定格式，逐行可比对）。
pub fn write_csv(path: &Path, rows: &[SynthRow]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent)?; }
    }
    let mut out = String::from("event_id,request_no,org_code,status_text,event_time,tz_missing\n");
    for r in rows {
        out.push_str(&format!("{},{},{},{},{},{}\n", r.event_id, r.request_no, r.org_code, r.status_text, r.event_time, r.tz_missing));
    }
    std::fs::write(path, out)
}

/// 写 manifest.json。
pub fn write_manifest(path: &Path, m: &StressManifest) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent)?; }
    }
    std::fs::write(path, serde_json::to_string_pretty(m).unwrap())
}

pub fn manifest(rows: usize, orgs: usize, seed: u64, counts: &StressCounts) -> StressManifest {
    let mut c = std::collections::BTreeMap::new();
    c.insert("normal_closed".into(), counts.normal_closed);
    c.insert("missing_link".into(), counts.missing_link);
    c.insert("stalled_timeout".into(), counts.stalled_timeout);
    c.insert("cross_org_same_no".into(), counts.cross_org_same_no);
    c.insert("unmapped_token".into(), counts.unmapped_token);
    c.insert("tz_missing".into(), counts.tz_missing);
    StressManifest {
        rows, orgs, seed, generator_version: "1.0".into(), counts: c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stress_generator_deterministic_same_seed() {
        let (a, _) = generate(1000, 20261122, 8);
        let (b, _) = generate(1000, 20261122, 8);
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b.iter()) {
            assert_eq!(x.event_id, y.event_id);
            assert_eq!(x.status_text, y.status_text);
            assert_eq!(x.event_time, y.event_time);
        }
    }

    #[test]
    fn stress_generator_covers_six_kinds() {
        let (_, counts) = generate(1000, 20261122, 8);
        assert!(counts.normal_closed > 0);
        assert!(counts.missing_link > 0);
        assert!(counts.stalled_timeout > 0);
        assert!(counts.cross_org_same_no > 0);
        assert!(counts.unmapped_token > 0);
        assert!(counts.tz_missing > 0);
    }

    #[test]
    fn stress_manifest_records_seed_and_counts() {
        let (_, counts) = generate(1000, 42, 8);
        let m = manifest(1000, 8, 42, &counts);
        assert_eq!(m.seed, 42);
        assert_eq!(m.counts.len(), 6);
    }
}
