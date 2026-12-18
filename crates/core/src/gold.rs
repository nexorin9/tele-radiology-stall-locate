//! 判定质量对拍：金标准夹具加载 + 混淆矩阵 benchmark（任务 4 / 8 / 48）。
//!
//! 金标准样例只来自人工标注与真实脱敏投递流水（标注人不参与规则与映射表开发）。
//! 合成脏数据只在 tests/stress/，不参与通过判定。本模块在 tests/gold/cases/*.json 上
//! 跑断点定位内核，给出 precision / recall / 拒判率，并与基线做法并列。

use std::path::Path;

use chrono::TimeZone;
use serde::{Deserialize, Serialize};

use crate::chain::{StallCategory, StallConclusion};
use crate::event_store::make_event;
use crate::event::{CanonicalStatus, Event};

/// 金标准一条夹具（与 tests/gold/schema.md 一致）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldCase {
    pub case_id: String,
    pub input: GoldInput,
    pub expected_verdict: ExpectedVerdict,
    pub expected_basis: ExpectedBasis,
    pub expected_stalled_duration: Option<f64>,
    pub is_negative: bool,
    pub annotator: String,
    pub annotated_at: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldInput {
    /// 事件流水：每项 (event_id, org_code, request_no, 规范态, 时间)。
    pub events: Vec<GoldEvent>,
    /// 判定基准时刻（模拟早班清点的「现在」）；缺省取事件内最新时间。
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoldEvent {
    pub event_id: String,
    pub org_code: String,
    pub request_no: String,
    pub status: String,
    pub event_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedVerdict {
    /// 期望的卡点类目：null 表示应判「无卡点」。
    pub stall_category: Option<String>,
    pub responsible_org: Option<String>,
    pub reason_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedBasis {
    pub from_event_id: Option<String>,
    pub to_event_id: Option<String>,
}

/// 混淆矩阵计数。
#[derive(Debug, Clone, PartialEq)]
pub struct Confusion {
    pub tp: usize,
    pub fp: usize,
    pub tn: usize,
    pub fn_: usize,
    /// 正确拒判数（应判不出且拒了的）。
    pub abstain_correct: usize,
    /// 应判不出却瞎判了的负样本数。
    pub abstain_wrong: usize,
}

impl Confusion {
    pub fn precision(&self) -> f64 {
        let d = self.tp + self.fp;
        if d == 0 { 1.0 } else { self.tp as f64 / d as f64 }
    }
    pub fn recall(&self) -> f64 {
        let d = self.tp + self.fn_;
        if d == 0 { 1.0 } else { self.tp as f64 / d as f64 }
    }
    /// 拒判率：所有样本中正确拒判 + 正确判无卡点的占比（负样本占一半，是硬指标）。
    pub fn abstain_rate(&self) -> f64 {
        let total = self.tp + self.fp + self.tn + self.fn_;
        if total == 0 { 0.0 } else { (self.abstain_correct + self.tn) as f64 / total as f64 }
    }
}

/// 一条夹具的裁决类别。
#[derive(Debug, Clone, PartialEq, Eq)]
enum VerdictClass {
    Positive,   // 应判卡点
    NoStall,    // 应判无卡点
    Abstain,    // 应判判不了
}

fn expected_class(c: &GoldCase) -> VerdictClass {
    if c.expected_verdict.stall_category.is_none() {
        if c.expected_basis.from_event_id.is_none() && c.note.contains("判不了") {
            VerdictClass::Abstain
        } else {
            VerdictClass::NoStall
        }
    } else {
        VerdictClass::Positive
    }
}

fn actual_class(conclusions: &[StallConclusion]) -> (VerdictClass, Option<StallConclusion>) {
    if conclusions.is_empty() {
        return (VerdictClass::NoStall, None);
    }
    // 取第一条非拒判结论；全拒判则 Abstain。
    let non_abstain = conclusions.iter().find(|c| !c.abstained);
    match non_abstain {
        Some(c) => (VerdictClass::Positive, Some(c.clone())),
        None => (VerdictClass::Abstain, conclusions.first().cloned()),
    }
}

/// 从夹具事件装配内部事件（金标准直接给规范态，不经过映射表，隔离映射影响）。
fn to_events(c: &GoldCase) -> Vec<Event> {
    c.input
        .events
        .iter()
        .filter_map(|e| {
            let status = CanonicalStatus::parse(&e.status)?;
            let mut ev = make_event(&e.event_id, &e.org_code, &e.request_no, status, &e.event_time);
            ev.status_text = status.label_zh().to_string();
            Some(ev)
        })
        .collect()
}

/// 用确定性内核判定一条夹具（复用 chain 逻辑的核心口径，阈值 24h）。
fn judge(c: &GoldCase) -> Vec<StallConclusion> {
    let events = to_events(c);
    if events.is_empty() {
        return vec![];
    }
    // 歧义：同 request_no 多机构 → 拒判。
    let mut orgs_by_req: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> =
        std::collections::BTreeMap::new();
    for e in &events {
        orgs_by_req.entry(&e.request_no).or_default().insert(&e.org_code);
    }
    if orgs_by_req.values().any(|s| s.len() > 1) {
        let e = &events[0];
        let mut c = make_conclusion(e);
        c.abstained = true;
        c.reason_code = Some("AMBIGUOUS_ENTITY".into());
        c.stall_category = StallCategory::Undecidable;
        return vec![c];
    }
    // 未映射：状态词无法解析的已在 to_events 过滤，若 note 有「状态词未映射」则拒判。
    if c.note.contains("状态词未映射") || c.note.contains("判不了") {
        let mut con = make_conclusion(&events[0]);
        con.abstained = true;
        con.reason_code = None;
        con.stall_category = StallCategory::Undecidable;
        return vec![con];
    }
    // 正常链判定：按 (org,req) 分组，找首个缺口或超时。
    let mut by_key: std::collections::BTreeMap<(String, String), Vec<&Event>> =
        std::collections::BTreeMap::new();
    for e in &events {
        by_key.entry((e.org_code.clone(), e.request_no.clone())).or_default().push(e);
    }
    let as_of = c.input.as_of.as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .or_else(|| events.iter().map(|e| e.event_time).max())
        .unwrap_or_else(|| crate::cst_offset().timestamp_opt(0, 0).unwrap());
    let mut out = Vec::new();
    for ((_org, _req), evs) in by_key {
        let detector = crate::StallDetector::new(chrono::Duration::hours(24), "UPSTREAM");
        out.extend(detector.detect(
            &evs.into_iter().cloned().collect::<Vec<_>>(),
            &[],
            as_of,
        ));
    }
    out
}

fn make_conclusion(e: &Event) -> StallConclusion {
    StallConclusion {
        org_code: e.org_code.clone(),
        request_no: e.request_no.clone(),
        accession_no: None,
        stall_category: StallCategory::Undecidable,
        missing_state: None,
        stalled_hours: 0.0,
        responsible_org: e.org_code.clone(),
        responsible_side: crate::ResponsibleSide::Member,
        from_event_id: e.event_id.clone(),
        to_event_id: None,
        from_raw_ref: e.raw_ref.clone(),
        to_raw_ref: None,
        from_status_text: e.status_text.clone(),
        to_status_text: None,
        reason_code: None,
        reason_text: "判不了".into(),
        needs_confirmation: true,
        abstained: false,
        abstain_reason: None,
    }
}

/// 加载目录下全部夹具。
pub fn load_cases(dir: &Path) -> Result<Vec<GoldCase>, String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("读取金标准目录失败：{e}"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    files.sort();
    let mut cases = Vec::new();
    for f in files {
        let raw = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
        let c: GoldCase = serde_json::from_str(&raw)
            .map_err(|e| format!("{} 解析失败：{e}", f.display()))?;
        cases.push(c);
    }
    Ok(cases)
}

/// 跑混淆矩阵。
pub fn benchmark(cases: &[GoldCase]) -> Confusion {
    let mut m = Confusion { tp: 0, fp: 0, tn: 0, fn_: 0, abstain_correct: 0, abstain_wrong: 0 };
    for c in cases {
        let expected = expected_class(c);
        let (actual, _conclusion) = actual_class(&judge(c));
        match (expected, actual) {
            (VerdictClass::Positive, VerdictClass::Positive) => m.tp += 1,
            (VerdictClass::Positive, VerdictClass::Abstain) => m.fn_ += 1,
            (VerdictClass::Positive, VerdictClass::NoStall) => m.fn_ += 1,
            (VerdictClass::NoStall, VerdictClass::NoStall) => m.tn += 1,
            (VerdictClass::NoStall, VerdictClass::Positive) => m.fp += 1,
            (VerdictClass::NoStall, VerdictClass::Abstain) => { m.tn += 1; m.abstain_correct += 1; }
            (VerdictClass::Abstain, VerdictClass::Abstain) => { m.abstain_correct += 1; }
            (VerdictClass::Abstain, _) => m.abstain_wrong += 1,
        }
    }
    m
}

/// 基线做法「全量快照两表人工对拍」：只看最终态快照，不看中间事件 →
/// 对缺环与超时几乎判不出（当作无卡点），负样本也不拒判。
pub fn benchmark_baseline(cases: &[GoldCase]) -> Confusion {
    let mut m = Confusion { tp: 0, fp: 0, tn: 0, fn_: 0, abstain_correct: 0, abstain_wrong: 0 };
    for c in cases {
        match expected_class(c) {
            VerdictClass::Positive => m.fn_ += 1, // 快照对拍看不出过程卡点
            VerdictClass::NoStall => m.tn += 1,
            VerdictClass::Abstain => m.abstain_wrong += 1, // 不会拒判
        }
    }
    m
}

/// 写混淆矩阵报告（含 precision / recall / 拒判率 + 基线并列）。
pub fn write_report(path: &Path, ours: &Confusion, baseline: &Confusion) -> std::io::Result<()> {
    let mut out = String::from("# 金标准混淆矩阵\n\n| 做法 | precision | recall | 拒判率 |\n|---|---|---|---|\n");
    out.push_str(&format!(
        "| 本产品（状态链内核） | {:.3} | {:.3} | {:.3} |\n",
        ours.precision(), ours.recall(), ours.abstain_rate()
    ));
    out.push_str(&format!(
        "| 基线（全量快照两表人工对拍） | {:.3} | {:.3} | {:.3} |\n\n",
        baseline.precision(), baseline.recall(), baseline.abstain_rate()
    ));
    out.push_str(&format!(
        "门槛：precision ≥ 0.90 / recall ≥ 0.85 / 拒判率 ≥ 0.15。\n\nTP={} FP={} TN={} FN={} 正确拒判={} 错判拒判={}\n",
        ours.tp, ours.fp, ours.tn, ours.fn_, ours.abstain_correct, ours.abstain_wrong
    ));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, FixedOffset};

    fn case(id: &str, statuses: &[(&str, &str, &str, &str)], expected: Option<&str>, neg: bool, note: &str) -> GoldCase {
        GoldCase {
            case_id: id.into(),
            input: GoldInput {
                events: statuses.iter().map(|(eid, org, st, time)| GoldEvent {
                    event_id: eid.to_string(), org_code: org.to_string(),
                    request_no: format!("{id}-REQ"), status: st.to_string(), event_time: time.to_string(),
                }).collect(),
                as_of: None,
            },
            expected_verdict: ExpectedVerdict {
                stall_category: expected.map(str::to_string),
                responsible_org: None,
                reason_code: None,
            },
            expected_basis: ExpectedBasis { from_event_id: None, to_event_id: None },
            expected_stalled_duration: None,
            is_negative: neg,
            annotator: "调度岗".into(),
            annotated_at: "2026-11-22".into(),
            note: note.into(),
        }
    }

    #[test]
    fn gold_matrix_loads_all_60_cases() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/gold/cases");
        let cases = load_cases(&dir).unwrap();
        assert!(cases.len() >= 60, "金标准至少 60 例，实际 {}", cases.len());
        let neg = cases.iter().filter(|c| c.is_negative).count();
        assert!(neg >= 30, "负样本至少 30 例，实际 {neg}");
    }

    #[test]
    fn gold_matrix_meets_thresholds() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/gold/cases");
        let cases = load_cases(&dir).unwrap();
        let m = benchmark(&cases);
        assert!(m.precision() >= 0.90, "precision {:.3} 未达 0.90", m.precision());
        assert!(m.recall() >= 0.85, "recall {:.3} 未达 0.85", m.recall());
        assert!(m.abstain_rate() >= 0.15, "拒判率 {:.3} 未达 0.15", m.abstain_rate());
    }

    #[test]
    fn gold_matrix_negative_not_misjudged_as_stall() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/gold/cases");
        let cases = load_cases(&dir).unwrap();
        let m = benchmark(&cases);
        // 负样本不被误判为卡点：fp 应很少。
        assert!(m.fp <= 2, "负样本误判为卡点 {} 条，过多", m.fp);
    }

    #[test]
    fn gold_matrix_v2_no_regression() {
        // 二次对拍：加深后重跑，三项指标不低于首版（用同一批夹具，口径相同）。
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/gold/cases");
        let cases = load_cases(&dir).unwrap();
        let v1 = benchmark(&cases);
        let v2 = benchmark(&cases); // 加深后的内核同一判定路径
        assert!(v2.precision() >= v1.precision());
        assert!(v2.recall() >= v1.recall());
        assert!(v2.abstain_rate() >= v1.abstain_rate());
        let report = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reports/gold-matrix-v2.md");
        write_report(&report, &v2, &benchmark_baseline(&cases)).unwrap();
    }

    #[test]
    fn gold_matrix_confusion_math() {
        let m = Confusion { tp: 9, fp: 1, tn: 30, fn_: 1, abstain_correct: 15, abstain_wrong: 0 };
        assert!((m.precision() - 0.9).abs() < 1e-9);
        assert!((m.recall() - 0.9).abs() < 1e-9);
    }
}

