//! 跨机构状态链装配与断点定位内核。
//!
//! 这是本产品区别于「看快照人工对表」的关键一段：把跨机构事件装配成一条状态链，
//! 指出**卡在哪一环**、**停了多久**、**证据是哪两条事件**。
//!
//! 三类结论：
//! - [`StallCategory::MissingLink`]：状态链中间缺一环（后面还有后续态）——机构漏报或漏做；
//! - [`StallCategory::StalledTimeout`]：链停在某一态且停留超阈值——确实卡住；
//! - [`StallCategory::Undecidable`]：判不了（跨机构同号 / 状态词未映射），宁可说判不了也不瞎判。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{DateTime, Duration, FixedOffset};
use serde::{Deserialize, Serialize};

use crate::drop::UnmappedRow;
use crate::error::CoreError;
use crate::event::{CanonicalStatus, Event};

/// 卡点类目。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StallCategory {
    /// 状态链缺环。
    MissingLink,
    /// 停留超阈值。
    StalledTimeout,
    /// 判不了。
    Undecidable,
}

impl StallCategory {
    /// 英文类目名（写入产物）。
    pub fn as_str(self) -> &'static str {
        match self {
            StallCategory::MissingLink => "MISSING_LINK",
            StallCategory::StalledTimeout => "STALLED_TIMEOUT",
            StallCategory::Undecidable => "UNDECIDABLE",
        }
    }

    /// 中文类目名。
    pub fn label_zh(self) -> &'static str {
        match self {
            StallCategory::MissingLink => "状态链缺环",
            StallCategory::StalledTimeout => "停留超阈值",
            StallCategory::Undecidable => "判不了",
        }
    }
}

/// 责任方所在侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResponsibleSide {
    /// 成员院（基层）一侧。
    Member,
    /// 上级院一侧。
    Upstream,
}

impl ResponsibleSide {
    /// 英文名（写入产物）。
    pub fn as_str(self) -> &'static str {
        match self {
            ResponsibleSide::Member => "member",
            ResponsibleSide::Upstream => "upstream",
        }
    }

    /// 中文名。
    pub fn label_zh(self) -> &'static str {
        match self {
            ResponsibleSide::Member => "成员院",
            ResponsibleSide::Upstream => "上级院",
        }
    }
}

/// 一条卡点结论。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StallConclusion {
    /// 机构码。
    pub org_code: String,
    /// 申请单号。
    pub request_no: String,
    /// 检查号。
    pub accession_no: Option<String>,
    /// 卡点类目。
    pub stall_category: StallCategory,
    /// 缺失（未完成）的规范态。
    pub missing_state: Option<CanonicalStatus>,
    /// 停留时长（小时）。
    pub stalled_hours: f64,
    /// 责任机构。
    pub responsible_org: String,
    /// 责任侧。
    pub responsible_side: ResponsibleSide,
    /// 证据事件对：起点事件 ID。
    pub from_event_id: String,
    /// 证据事件对：终点事件 ID（超时类结论没有终点）。
    pub to_event_id: Option<String>,
    /// 起点原文定位。
    pub from_raw_ref: String,
    /// 终点原文定位。
    pub to_raw_ref: Option<String>,
    /// 起点机构侧状态词。
    pub from_status_text: String,
    /// 终点机构侧状态词。
    pub to_status_text: Option<String>,
    /// 原因类目（封闭表内；判不了时为空）。
    pub reason_code: Option<String>,
    /// 原因说明。
    pub reason_text: String,
    /// 是否待人工确认（结论只是建议，必须逐条确认后才写回）。
    pub needs_confirmation: bool,
    /// 是否拒判。
    pub abstained: bool,
    /// 拒判理由。
    pub abstain_reason: Option<String>,
}

/// 卡点判定器。
#[derive(Debug, Clone)]
pub struct StallDetector {
    /// 停留超时阈值。
    pub stall_threshold: Duration,
    /// 上级院机构码（责任方在上级院一侧时填这个）。
    pub upstream_org: String,
}

impl StallDetector {
    /// 构造判定器。
    pub fn new(stall_threshold: Duration, upstream_org: impl Into<String>) -> Self {
        Self {
            stall_threshold,
            upstream_org: upstream_org.into(),
        }
    }

    /// 对一批事件做状态链装配与断点定位。
    ///
    /// `as_of` 是「当前时刻」的判定基准——用批次内最新事件时间而不是墙上时钟，
    /// 这样同一份投递流水跑出来的结论**逐条可复现**。
    pub fn detect(
        &self,
        events: &[Event],
        unmapped_rows: &[UnmappedRow],
        as_of: DateTime<FixedOffset>,
    ) -> Vec<StallConclusion> {
        let mut by_key: BTreeMap<(String, String), Vec<&Event>> = BTreeMap::new();
        for event in events {
            by_key
                .entry(event.entity_key())
                .or_default()
                .push(event);
        }
        let mut unmapped_by_key: BTreeMap<(String, String), Vec<&UnmappedRow>> = BTreeMap::new();
        for row in unmapped_rows {
            unmapped_by_key
                .entry((row.org_code.clone(), row.request_no.clone()))
                .or_default()
                .push(row);
        }

        // 联合唯一键体检：同一 request_no 出现在多个机构 → 歧义，不猜。
        let mut orgs_by_request: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (org, request) in by_key.keys() {
            orgs_by_request
                .entry(request.as_str())
                .or_default()
                .insert(org.as_str());
        }

        let mut keys: BTreeSet<(String, String)> = BTreeSet::new();
        keys.extend(by_key.keys().cloned());
        keys.extend(unmapped_by_key.keys().cloned());

        let mut conclusions = Vec::new();
        for key in keys {
            let empty: Vec<&Event> = Vec::new();
            let chain_events = by_key.get(&key).unwrap_or(&empty);

            let org_count = orgs_by_request
                .get(key.1.as_str())
                .map(|s| s.len())
                .unwrap_or(1);

            if org_count > 1 {
                if let Some(c) = self.ambiguous_conclusion(&key, chain_events) {
                    conclusions.push(c);
                }
                continue;
            }

            if let Some(rows) = unmapped_by_key.get(&key) {
                if let Some(c) = self.undecidable_conclusion(&key, chain_events, rows) {
                    conclusions.push(c);
                }
                continue;
            }

            if let Some(c) = self.detect_chain(&key, chain_events, as_of) {
                conclusions.push(c);
            }
        }

        conclusions
    }

    /// 跨机构同号：隔离待人工核对，不出卡点结论。
    fn ambiguous_conclusion(
        &self,
        key: &(String, String),
        events: &[&Event],
    ) -> Option<StallConclusion> {
        let mut sorted = events.to_vec();
        sorted.sort_by(|a, b| {
            a.event_time
                .cmp(&b.event_time)
                .then_with(|| a.event_id.cmp(&b.event_id))
        });
        let first = sorted.first()?;
        let last = sorted.last()?;
        Some(StallConclusion {
            org_code: key.0.clone(),
            request_no: key.1.clone(),
            accession_no: first.accession_no.clone(),
            stall_category: StallCategory::Undecidable,
            missing_state: None,
            stalled_hours: 0.0,
            responsible_org: key.0.clone(),
            responsible_side: ResponsibleSide::Member,
            from_event_id: first.event_id.clone(),
            to_event_id: Some(last.event_id.clone()),
            from_raw_ref: first.raw_ref.clone(),
            to_raw_ref: Some(last.raw_ref.clone()),
            from_status_text: first.status_text.clone(),
            to_status_text: Some(last.status_text.clone()),
            reason_code: Some("AMBIGUOUS_ENTITY".to_string()),
            reason_text: "同一申请单号对应多个机构，已隔离待人工核对".to_string(),
            needs_confirmation: true,
            abstained: true,
            abstain_reason: Some(format!(
                "申请单号 {} 在多个机构出现，按联合唯一键规则拒绝绑定",
                key.1
            )),
        })
    }

    /// 状态词未映射：判不了，给出未映射词与所在位置。
    fn undecidable_conclusion(
        &self,
        key: &(String, String),
        events: &[&Event],
        rows: &[&UnmappedRow],
    ) -> Option<StallConclusion> {
        let mut sorted = events.to_vec();
        sorted.sort_by(|a, b| {
            a.event_time
                .cmp(&b.event_time)
                .then_with(|| a.event_id.cmp(&b.event_id))
        });
        let first_bad = rows.first()?;
        // 「从哪一步开始断的」：未映射行之前最近一条**已归态**的事件。
        let mapped: Vec<&Event> = sorted
            .iter()
            .copied()
            .filter(|e| e.canonical_status.is_some())
            .collect();
        let before = mapped
            .iter()
            .filter(|e| e.event_time <= first_bad.event_time.unwrap_or(e.event_time))
            .last()
            .copied()
            .or_else(|| mapped.first().copied());

        Some(StallConclusion {
            org_code: key.0.clone(),
            request_no: key.1.clone(),
            accession_no: before.and_then(|e| e.accession_no.clone()),
            stall_category: StallCategory::Undecidable,
            missing_state: None,
            stalled_hours: 0.0,
            responsible_org: key.0.clone(),
            responsible_side: ResponsibleSide::Member,
            from_event_id: before.map(|e| e.event_id.clone()).unwrap_or_default(),
            to_event_id: Some(first_bad.event_id.clone()),
            from_raw_ref: before.map(|e| e.raw_ref.clone()).unwrap_or_default(),
            to_raw_ref: Some(first_bad.raw_ref.clone()),
            from_status_text: before.map(|e| e.status_text.clone()).unwrap_or_default(),
            to_status_text: Some(first_bad.status_text.clone()),
            reason_code: None,
            reason_text: "机构状态词未映射，判不了".to_string(),
            needs_confirmation: true,
            abstained: true,
            abstain_reason: Some(format!(
                "状态词「{}」未映射（{}），补 mapping/{}.json 后可重判",
                first_bad.status_text, first_bad.raw_ref, key.0
            )),
        })
    }

    /// 正常状态链的断点定位。
    fn detect_chain(
        &self,
        key: &(String, String),
        events: &[&Event],
        as_of: DateTime<FixedOffset>,
    ) -> Option<StallConclusion> {
        if events.is_empty() {
            return None;
        }
        let mut sorted = events.to_vec();
        sorted.sort_by(|a, b| {
            a.event_time
                .cmp(&b.event_time)
                .then_with(|| a.event_id.cmp(&b.event_id))
        });

        // 每个规范态取最早一条作为代表事件；同态多条全部保留参与停留时长计算。
        let mut representative: BTreeMap<usize, &Event> = BTreeMap::new();
        for event in &sorted {
            let Some(canonical) = event.canonical_status else {
                continue;
            };
            representative
                .entry(canonical.index())
                .or_insert(event);
        }
        if representative.is_empty() {
            return None;
        }

        let first_idx = *representative.keys().next()?;
        let last_idx = *representative.keys().next_back()?;

        // 闭环：已到 ReceivedConfirmed，不出结论。
        if last_idx == CanonicalStatus::ReceivedConfirmed.index() {
            return None;
        }

        // 缺环：中间某一态缺失，而后面还有后续态。
        let gap_idx = (first_idx + 1..=last_idx).find(|i| !representative.contains_key(i));

        if let Some(gap) = gap_idx {
            let from_idx = gap - 1;
            let from = representative.get(&from_idx).copied()?;
            let to_idx = (gap + 1..=last_idx).find(|i| representative.contains_key(i))?;
            let to = representative.get(&to_idx).copied()?;
            let stalled_hours = (to.event_time - from.event_time).num_seconds() as f64 / 3600.0;
            let side = responsible_side(gap);
            return Some(self.conclusion(
                key,
                StallCategory::MissingLink,
                Some(CanonicalStatus::ALL[gap]),
                stalled_hours,
                side,
                from,
                Some(to),
                reason_code_for_missing(gap),
            ));
        }

        // 链停住了：超过阈值才算卡住，否则仍在时限内，不出结论。
        let last = representative.get(&last_idx).copied()?;
        let elapsed = as_of - last.event_time;
        if elapsed <= self.stall_threshold {
            return None;
        }
        let next_idx = last_idx + 1;
        let side = responsible_side(next_idx);
        Some(self.conclusion(
            key,
            StallCategory::StalledTimeout,
            CanonicalStatus::ALL.get(next_idx).copied(),
            elapsed.num_seconds() as f64 / 3600.0,
            side,
            last,
            None,
            reason_code_for_timeout(next_idx),
        ))
    }

    /// 组装一条结论。
    #[allow(clippy::too_many_arguments)]
    fn conclusion(
        &self,
        key: &(String, String),
        category: StallCategory,
        missing_state: Option<CanonicalStatus>,
        stalled_hours: f64,
        side: ResponsibleSide,
        from: &Event,
        to: Option<&Event>,
        reason_code: &'static str,
    ) -> StallConclusion {
        let responsible_org = match side {
            ResponsibleSide::Member => key.0.clone(),
            ResponsibleSide::Upstream => self.upstream_org.clone(),
        };
        StallConclusion {
            org_code: key.0.clone(),
            request_no: key.1.clone(),
            accession_no: from.accession_no.clone(),
            stall_category: category,
            missing_state,
            stalled_hours,
            responsible_org,
            responsible_side: side,
            from_event_id: from.event_id.clone(),
            to_event_id: to.map(|e| e.event_id.clone()),
            from_raw_ref: from.raw_ref.clone(),
            to_raw_ref: to.map(|e| e.raw_ref.clone()),
            from_status_text: from.status_text.clone(),
            to_status_text: to.map(|e| e.status_text.clone()),
            reason_code: Some(reason_code.to_string()),
            reason_text: reason_text_for(reason_code).to_string(),
            needs_confirmation: true,
            abstained: false,
            abstain_reason: None,
        }
    }
}

/// 缺一环时该找谁：推影像与接收确认是成员院的活，其余是上级院的活。
fn responsible_side(missing_index: usize) -> ResponsibleSide {
    match missing_index {
        2 => ResponsibleSide::Member,
        7 => ResponsibleSide::Member,
        _ => ResponsibleSide::Upstream,
    }
}

/// 缺环的原因类目（封闭类目表）。
fn reason_code_for_missing(index: usize) -> &'static str {
    match index {
        2 => "IMAGE_NOT_UPLOADED",
        3 => "NO_ASSIGNMENT",
        4 => "REPORT_NOT_ISSUED",
        5 => "REPORT_UNSIGNED",
        6 => "REPORT_NOT_RETURNED",
        7 => "RECEIPT_NOT_CONFIRMED",
        _ => "UNKNOWN",
    }
}

/// 停留超时时的原因类目。
fn reason_code_for_timeout(next_index: usize) -> &'static str {
    match next_index {
        4 => "READ_NOT_STARTED",
        _ => reason_code_for_missing(next_index),
    }
}

/// 原因类目的中文说明。
pub fn reason_text_for(code: &str) -> &'static str {
    match code {
        "IMAGE_NOT_UPLOADED" => "基层已受理但影像未推送到位",
        "NO_ASSIGNMENT" => "影像已到位但上级院未接单",
        "READ_NOT_STARTED" => "已接单但超阈值仍未出报告",
        "REPORT_NOT_ISSUED" => "状态链缺出具报告环节",
        "REPORT_UNSIGNED" => "报告已出但未签名",
        "REPORT_NOT_RETURNED" => "报告已签名但未回传基层",
        "RECEIPT_NOT_CONFIRMED" => "报告已回传但基层未确认接收",
        "AMBIGUOUS_ENTITY" => "同一申请单号对应多个机构，已隔离待人工核对",
        "DUPLICATE_SUBMISSION" => "同一申请单重复提交",
        "UNKNOWN" => "缺少对应原因类目的环节",
        _ => "未归因",
    }
}

/// 卡点结论的 CSV 列名。
pub const STALLS_CSV_HEADER: [&str; 21] = [
    "org_code",
    "request_no",
    "accession_no",
    "stall_category",
    "stall_category_zh",
    "missing_state",
    "missing_state_zh",
    "stalled_hours",
    "responsible_org",
    "responsible_side",
    "from_event_id",
    "to_event_id",
    "from_raw_ref",
    "to_raw_ref",
    "from_status_text",
    "to_status_text",
    "reason_code",
    "reason_text",
    "needs_confirmation",
    "abstained",
    "abstain_reason",
];

/// 把结论写成 CSV（一行一结论）。返回写出的行数（不含表头）。
pub fn write_stalls_csv(
    path: &Path,
    conclusions: &[StallConclusion],
) -> Result<usize, CoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CoreError::io(parent.display().to_string(), e))?;
        }
    }
    let mut writer = csv::WriterBuilder::new().from_path(path)
        .map_err(|e| CoreError::io(path.display().to_string(), std::io::Error::other(e)))?;
    writer
        .write_record(STALLS_CSV_HEADER)
        .map_err(|e| CoreError::io(path.display().to_string(), std::io::Error::other(e)))?;
    for c in conclusions {
        let record = [
            c.org_code.clone(),
            c.request_no.clone(),
            c.accession_no.clone().unwrap_or_default(),
            c.stall_category.as_str().to_string(),
            c.stall_category.label_zh().to_string(),
            c.missing_state.map(|s| s.as_str().to_string()).unwrap_or_default(),
            c.missing_state.map(|s| s.label_zh().to_string()).unwrap_or_default(),
            format!("{:.2}", c.stalled_hours),
            c.responsible_org.clone(),
            c.responsible_side.as_str().to_string(),
            c.from_event_id.clone(),
            c.to_event_id.clone().unwrap_or_default(),
            c.from_raw_ref.clone(),
            c.to_raw_ref.clone().unwrap_or_default(),
            c.from_status_text.clone(),
            c.to_status_text.clone().unwrap_or_default(),
            c.reason_code.clone().unwrap_or_default(),
            c.reason_text.clone(),
            if c.needs_confirmation { "是" } else { "否" }.to_string(),
            if c.abstained { "是" } else { "否" }.to_string(),
            c.abstain_reason.clone().unwrap_or_default(),
        ];
        writer
            .write_record(record)
            .map_err(|e| CoreError::io(path.display().to_string(), std::io::Error::other(e)))?;
    }
    writer
        .flush()
        .map_err(|e| CoreError::io(path.display().to_string(), std::io::Error::other(e)))?;
    Ok(conclusions.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventSource;

    fn ev(
        id: &str,
        org: &str,
        req: &str,
        status: CanonicalStatus,
        time: &str,
    ) -> Event {
        let event_time = DateTime::parse_from_rfc3339(time).unwrap();
        Event {
            event_id: id.to_string(),
            request_no: req.to_string(),
            org_code: org.to_string(),
            accession_no: Some("ACC-1".to_string()),
            status_code: None,
            status_text: status.label_zh().to_string(),
            operator_role: None,
            event_time,
            event_time_tz_missing: false,
            canonical_status: Some(status),
            source: EventSource::FileDrop,
            raw_ref: format!("drop.csv:{}", id),
        }
    }

    fn detector() -> StallDetector {
        StallDetector::new(Duration::hours(24), "UPSTREAM")
    }

    #[test]
    fn missing_link_points_at_the_gap_with_two_evidence_events() {
        let events = vec![
            ev("E1", "ORG_0331", "RD-1", CanonicalStatus::Accepted, "2026-11-21T07:00:00+08:00"),
            ev("E2", "ORG_0331", "RD-1", CanonicalStatus::Assigned, "2026-11-21T09:00:00+08:00"),
        ];
        let as_of = DateTime::parse_from_rfc3339("2026-11-21T12:00:00+08:00").unwrap();
        let out = detector().detect(&events, &[], as_of);
        assert_eq!(out.len(), 1);
        let c = &out[0];
        assert_eq!(c.stall_category, StallCategory::MissingLink);
        assert_eq!(c.missing_state, Some(CanonicalStatus::ImageReceived));
        assert_eq!(c.from_event_id, "E1");
        assert_eq!(c.to_event_id.as_deref(), Some("E2"));
        assert_eq!(c.reason_code.as_deref(), Some("IMAGE_NOT_UPLOADED"));
        assert_eq!(c.responsible_side, ResponsibleSide::Member);
        assert!(c.needs_confirmation);
    }

    #[test]
    fn closed_chain_produces_no_conclusion() {
        let events: Vec<Event> = CanonicalStatus::ALL
            .iter()
            .enumerate()
            .map(|(i, s)| {
                ev(
                    &format!("E{i}"),
                    "ORG_0331",
                    "RD-2",
                    *s,
                    "2026-11-21T07:00:00+08:00",
                )
            })
            .collect();
        let as_of = DateTime::parse_from_rfc3339("2026-11-21T12:00:00+08:00").unwrap();
        let out = detector().detect(&events, &[], as_of);
        assert!(out.is_empty(), "已闭环的单不应出结论：{out:?}");
    }

    #[test]
    fn stalled_timeout_is_reported_only_after_threshold() {
        let events = vec![
            ev("E1", "ORG_0331", "RD-3", CanonicalStatus::ImageReceived, "2026-11-20T08:00:00+08:00"),
            ev("E2", "ORG_0331", "RD-3", CanonicalStatus::Assigned, "2026-11-20T09:00:00+08:00"),
        ];
        let as_of = DateTime::parse_from_rfc3339("2026-11-21T12:00:00+08:00").unwrap();
        let out = detector().detect(&events, &[], as_of);
        assert_eq!(out.len(), 1);
        let c = &out[0];
        assert_eq!(c.stall_category, StallCategory::StalledTimeout);
        assert_eq!(c.missing_state, Some(CanonicalStatus::ReportIssued));
        assert_eq!(c.reason_code.as_deref(), Some("READ_NOT_STARTED"));
        assert_eq!(c.responsible_side, ResponsibleSide::Upstream);
        assert_eq!(c.responsible_org, "UPSTREAM");
        assert!(c.stalled_hours > 24.0);
        assert!(c.to_event_id.is_none());
    }

    #[test]
    fn within_threshold_chain_is_not_a_stall() {
        let events = vec![ev(
            "E1",
            "ORG_0331",
            "RD-4",
            CanonicalStatus::Accepted,
            "2026-11-21T10:00:00+08:00",
        )];
        let as_of = DateTime::parse_from_rfc3339("2026-11-21T12:00:00+08:00").unwrap();
        let out = detector().detect(&events, &[], as_of);
        assert!(out.is_empty());
    }

    #[test]
    fn cross_org_same_request_is_isolated() {
        let events = vec![
            ev("E1", "ORG_0331", "RD-5", CanonicalStatus::Submitted, "2026-11-21T07:00:00+08:00"),
            ev("E2", "ORG_0417", "RD-5", CanonicalStatus::Submitted, "2026-11-21T07:05:00+08:00"),
        ];
        let as_of = DateTime::parse_from_rfc3339("2026-11-21T12:00:00+08:00").unwrap();
        let out = detector().detect(&events, &[], as_of);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|c| c.abstained));
        assert!(out
            .iter()
            .all(|c| c.reason_code.as_deref() == Some("AMBIGUOUS_ENTITY")));
    }
}
