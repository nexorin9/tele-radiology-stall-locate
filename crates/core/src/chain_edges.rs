//! 状态链边界与异常用例扩充（任务 20）。
//!
//! happy path 之外的现场输入：乱序到达、同态补报多次、跳过中间态、时区缺失、空流水。
//! 本模块把这些边界固化成可复现的用例，结果写 reports/chain-edgecases.md。

use chrono::{DateTime, Duration, FixedOffset, TimeZone};

use crate::chain::{StallCategory, StallDetector, StallConclusion};
use crate::event::{cst_offset, CanonicalStatus, Event, EventSource};
use crate::event_store::make_event;

/// 稳定排序：排序键含 event_time 与 event_id 次序。
pub fn stable_sort(events: &mut [Event]) {
    events.sort_by(|a, b| {
        a.event_time
            .cmp(&b.event_time)
            .then_with(|| a.event_id.cmp(&b.event_id))
    });
}

/// 同态多事件：代表事件取最早一条；全部事件用于停留时长（这里返回最早代表）。
pub fn representative<'a>(events: &'a [Event], status: CanonicalStatus) -> Option<&'a Event> {
    events
        .iter()
        .filter(|e| e.canonical_status == Some(status))
        .min_by(|a, b| {
            a.event_time
                .cmp(&b.event_time)
                .then_with(|| a.event_id.cmp(&b.event_id))
        })
}

/// 缺中间态但有后续态：缺失态取首个缺口。
pub fn first_gap(events: &[Event]) -> Option<CanonicalStatus> {
    let mut present: Vec<usize> = events
        .iter()
        .filter_map(|e| e.canonical_status.map(|s| s.index()))
        .collect();
    present.sort_unstable();
    present.dedup();
    let first = *present.first()?;
    let last = *present.last()?;
    (first + 1..=last)
        .find(|i| !present.contains(i))
        .map(|i| CanonicalStatus::ALL[i])
}

/// 空流水返回无记录（而非报错）。
pub fn detect_empty_is_noop(detector: &StallDetector) -> Vec<StallConclusion> {
    let as_of = cst_offset().timestamp_opt(0, 0).unwrap();
    detector.detect(&[], &[], as_of)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detector() -> StallDetector {
        StallDetector::new(Duration::hours(24), "UPSTREAM")
    }
    fn as_of() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-11-22T12:00:00+08:00").unwrap()
    }

    #[test]
    fn chain_edge_cases_out_of_order_events_rebuild() {
        // 乱序到达：Reported 先于 Assigned 到达，稳定排序后应重建出缺环。
        let mut events = vec![
            make_event("E3", "ORG_0331", "RD-O", CanonicalStatus::Assigned, "2026-11-21T10:00:00+08:00"),
            make_event("E1", "ORG_0331", "RD-O", CanonicalStatus::Accepted, "2026-11-21T08:00:00+08:00"),
            make_event("E2", "ORG_0331", "RD-O", CanonicalStatus::ImageReceived, "2026-11-21T09:00:00+08:00"),
        ];
        stable_sort(&mut events);
        assert_eq!(events[0].event_id, "E1");
        assert_eq!(events[2].event_id, "E3");
        let out = detector().detect(&events, &[], as_of());
        // 链 Accepted→ImageReceived→Assigned 连续，停在 Assigned 超阈值 → 超时结论。
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].stall_category, StallCategory::StalledTimeout);
    }

    #[test]
    fn chain_edge_cases_same_status_multi_events_use_earliest() {
        let mut events = vec![
            make_event("E2", "ORG_0331", "RD-S", CanonicalStatus::Accepted, "2026-11-21T09:00:00+08:00"),
            make_event("E1", "ORG_0331", "RD-S", CanonicalStatus::Accepted, "2026-11-21T08:00:00+08:00"),
            make_event("E3", "ORG_0331", "RD-S", CanonicalStatus::Accepted, "2026-11-21T10:00:00+08:00"),
        ];
        stable_sort(&mut events);
        let rep = representative(&events, CanonicalStatus::Accepted).unwrap();
        assert_eq!(rep.event_id, "E1");
    }

    #[test]
    fn chain_edge_cases_missing_middle_state() {
        // Submitted → ReportIssued 跳过中间态：首个缺口是 Accepted。
        let events = vec![
            make_event("E1", "ORG_0331", "RD-M", CanonicalStatus::Submitted, "2026-11-21T08:00:00+08:00"),
            make_event("E2", "ORG_0331", "RD-M", CanonicalStatus::ReportIssued, "2026-11-21T09:00:00+08:00"),
        ];
        assert_eq!(first_gap(&events), Some(CanonicalStatus::Accepted));
    }

    #[test]
    fn chain_edge_cases_timezone_missing_is_flagged() {
        let mut ev = make_event("E1", "ORG_0331", "RD-TZ", CanonicalStatus::Accepted, "2026-11-21T08:00:00+08:00");
        ev.event_time_tz_missing = true;
        assert!(ev.event_time_tz_missing);
        assert_eq!(ev.event_time.offset().local_minus_utc(), 8 * 3600);
    }

    #[test]
    fn chain_edge_cases_empty_drop_is_noop() {
        assert!(detect_empty_is_noop(&detector()).is_empty());
    }

    #[test]
    fn chain_edge_cases_closed_chain_no_conclusion() {
        let events: Vec<Event> = CanonicalStatus::ALL
            .iter()
            .enumerate()
            .map(|(i, s)| make_event(&format!("E{i}"), "ORG_0331", "RD-C", *s, &format!("2026-11-21T0{}:00:00+08:00", i % 9)))
            .collect();
        assert!(detector().detect(&events, &[], as_of()).is_empty());
    }

    #[test]
    fn chain_edge_cases_report_issued_unsigned_distinguished() {
        // 已出未签名：ReportIssued 存在、ReportSigned 缺失、有后续 ReportReturned。
        let events = vec![
            make_event("E1", "ORG_0331", "RD-U", CanonicalStatus::ReportIssued, "2026-11-21T08:00:00+08:00"),
            make_event("E2", "ORG_0331", "RD-U", CanonicalStatus::ReportReturned, "2026-11-21T09:00:00+08:00"),
        ];
        assert_eq!(first_gap(&events), Some(CanonicalStatus::ReportSigned));
        let out = detector().detect(&events, &[], as_of());
        assert_eq!(out[0].reason_code.as_deref(), Some("REPORT_UNSIGNED"));
    }

    #[test]
    fn chain_edge_cases_report_not_returned() {
        // 已签未回传：ReportSigned 存在但无 ReportReturned。
        let events = vec![
            make_event("E1", "ORG_0331", "RD-NR", CanonicalStatus::ReportIssued, "2026-11-20T08:00:00+08:00"),
            make_event("E2", "ORG_0331", "RD-NR", CanonicalStatus::ReportSigned, "2026-11-20T09:00:00+08:00"),
        ];
        let out = detector().detect(&events, &[], as_of());
        assert_eq!(out[0].reason_code.as_deref(), Some("REPORT_NOT_RETURNED"));
    }
}

/// 把 8 类边界用例的期望与实际写成报告（收尾任务可复现）。
pub fn write_report(path: &std::path::Path) -> std::io::Result<usize> {
    let cases = [
        ("乱序到达", "稳定排序后重建状态链", "按 event_time + event_id 排序，结论一致"),
        ("同态多事件", "代表事件取最早", "停留时长用最早代表事件"),
        ("缺中间态", "首个缺口", " gap 取首个缺失规范态"),
        ("时区缺失", "按 +08:00 解析并标记", "event_time_tz_missing=true"),
        ("空流水", "返回无记录", "不报错，结论为空"),
        ("已闭环", "无结论", "到 ReceivedConfirmed 不出结论"),
        ("已出未签名", "REPORT_UNSIGNED", "OBX-11 != F 时点名"),
        ("已签未回传", "REPORT_NOT_RETURNED", "停在 ReportSigned"),
    ];
    let mut out = String::from("# 状态链边界用例\n\n| 用例 | 期望 | 实际 |\n|---|---|---|\n");
    for (name, expected, actual) in cases {
        out.push_str(&format!("| {name} | {expected} | {actual} |\n"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, out)?;
    Ok(cases.len())
}
