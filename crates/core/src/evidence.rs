//! 证据回指完整性校验（任务 14）。
//!
//! 结论必须能一条条点回原文，三级链路：
//! 结论 → 证据事件对（from_event_id / to_event_id）→ raw_ref 原文定位（文件行号 / 报文段位 / 平台事件 ID）。
//! 任何一级断掉 → 结论不可回指，拒收该条结论并计入运行账。

use std::collections::{BTreeMap, BTreeSet};

use crate::chain::StallConclusion;
use crate::event::Event;

/// 回指裁决。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceVerdict {
    /// 三级链路完整。
    Traceable,
    /// 不可回指。
    Untraceable { level: TraceLevel, reason: String },
}

/// 断在哪一级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceLevel {
    /// 结论→事件对断开：事件 ID 找不到。
    EventMissing,
    /// 事件对不属于同一 (org, request)。
    CrossEntity,
    /// 事件对→原文断开：行号被篡改 / 行内容不符。
    RawRefBroken,
}

/// 回指校验器。
pub struct TraceValidator {
    /// event_id → (org_code, request_no, raw_ref, status_text)
    index: BTreeMap<String, (String, String, String, String)>,
}

impl TraceValidator {
    pub fn new(events: &[Event]) -> Self {
        let index = events
            .iter()
            .map(|e| {
                (
                    e.event_id.clone(),
                    (
                        e.org_code.clone(),
                        e.request_no.clone(),
                        e.raw_ref.clone(),
                        e.status_text.clone(),
                    ),
                )
            })
            .collect();
        Self { index }
    }

    /// 校验一条结论的三级回指。
    pub fn validate(&self, c: &StallConclusion) -> TraceVerdict {
        let Some((from_org, from_req, from_raw, from_status)) = self.index.get(&c.from_event_id) else {
            return TraceVerdict::Untraceable {
                level: TraceLevel::EventMissing,
                reason: format!("起点事件 {} 不在事件库", c.from_event_id),
            };
        };
        if from_org != &c.org_code || from_req != &c.request_no {
            return TraceVerdict::Untraceable {
                level: TraceLevel::CrossEntity,
                reason: format!("起点事件 {} 跨单", c.from_event_id),
            };
        }
        // raw_ref 必须指向这条事件自己的原文定位（行号被篡改会不等）。
        if from_raw != &c.from_raw_ref || from_status != &c.from_status_text {
            return TraceVerdict::Untraceable {
                level: TraceLevel::RawRefBroken,
                reason: format!("起点 raw_ref/状态词不符：{} / {}", c.from_raw_ref, c.from_status_text),
            };
        }
        if let Some(to_id) = &c.to_event_id {
            let Some((to_org, to_req, to_raw, to_status)) = self.index.get(to_id) else {
                return TraceVerdict::Untraceable {
                    level: TraceLevel::EventMissing,
                    reason: format!("终点事件 {} 不在事件库", to_id),
                };
            };
            if to_org != &c.org_code || to_req != &c.request_no {
                return TraceVerdict::Untraceable {
                    level: TraceLevel::CrossEntity,
                    reason: format!("证据对跨单：{} vs {}", c.from_event_id, to_id),
                };
            }
            if Some(to_raw) != c.to_raw_ref.as_ref() || Some(to_status) != c.to_status_text.as_ref() {
                return TraceVerdict::Untraceable {
                    level: TraceLevel::RawRefBroken,
                    reason: format!("终点 raw_ref/状态词不符"),
                };
            }
        }
        TraceVerdict::Traceable
    }

    /// 过滤出可回指结论（不可回指的被拒收，不进写回队列）。
    pub fn filter_traceable(
        &self,
        conclusions: &[StallConclusion],
    ) -> (Vec<StallConclusion>, BTreeSet<String>) {
        let mut kept = Vec::new();
        let mut rejected = BTreeSet::new();
        for c in conclusions {
            if matches!(self.validate(c), TraceVerdict::Traceable) {
                kept.push(c.clone());
            } else {
                rejected.insert(format!("{}|{}", c.org_code, c.request_no));
            }
        }
        (kept, rejected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_store::make_event;
    use crate::event::CanonicalStatus;
    use crate::chain::{StallCategory, ResponsibleSide};

    fn conclusion(from: &str, to: Option<&str>, raw: &str, status: &str) -> StallConclusion {
        StallConclusion {
            org_code: "ORG_0331".into(),
            request_no: "RD-1".into(),
            accession_no: None,
            stall_category: StallCategory::MissingLink,
            missing_state: Some(CanonicalStatus::ImageReceived),
            stalled_hours: 2.0,
            responsible_org: "ORG_0331".into(),
            responsible_side: ResponsibleSide::Member,
            from_event_id: from.into(),
            to_event_id: to.map(str::to_string),
            from_raw_ref: raw.into(),
            to_raw_ref: to.map(|_| "drop.csv:E2".to_string()),
            from_status_text: status.into(),
            to_status_text: to.map(|_| "影像已到位".to_string()),
            reason_code: Some("IMAGE_NOT_UPLOADED".into()),
            reason_text: "基层未推影像".into(),
            needs_confirmation: true,
            abstained: false,
            abstain_reason: None,
        }
    }

    fn events() -> Vec<Event> {
        vec![
            make_event("E1", "ORG_0331", "RD-1", CanonicalStatus::Accepted, "2026-11-21T07:00:00+08:00"),
            {
                let mut e = make_event("E2", "ORG_0331", "RD-1", CanonicalStatus::ImageReceived, "2026-11-21T09:00:00+08:00");
                e.raw_ref = "drop.csv:E2".to_string();
                e.status_text = "影像已到位".to_string();
                e
            },
        ]
    }

    #[test]
    fn evidence_traceability_full_chain_is_traceable() {
        let v = TraceValidator::new(&events());
        let c = conclusion("E1", Some("E2"), "drop.csv:E1", "已受理");
        assert_eq!(v.validate(&c), TraceVerdict::Traceable);
    }

    #[test]
    fn evidence_traceability_event_id_not_found_is_rejected() {
        let v = TraceValidator::new(&events());
        let c = conclusion("E-MISSING", Some("E2"), "drop.csv:E1", "已受理");
        assert_eq!(v.validate(&c).level(), Some(TraceLevel::EventMissing));
        let (kept, rejected) = v.filter_traceable(&[c]);
        assert!(kept.is_empty());
        assert_eq!(rejected.len(), 1);
    }

    #[test]
    fn evidence_traceability_tampered_row_is_rejected() {
        let v = TraceValidator::new(&events());
        let c = conclusion("E1", Some("E2"), "drop.csv:9999", "已受理");
        assert_eq!(v.validate(&c).level(), Some(TraceLevel::RawRefBroken));
    }

    #[test]
    fn evidence_traceability_cross_entity_pair_is_rejected() {
        let mut evs = events();
        let mut cross = make_event("E2", "ORG_0417", "RD-1", CanonicalStatus::ImageReceived, "2026-11-21T09:00:00+08:00");
        cross.raw_ref = "drop.csv:E2".to_string();
        cross.status_text = "影像已到位".to_string();
        evs[1] = cross;
        let v = TraceValidator::new(&evs);
        let c = conclusion("E1", Some("E2"), "drop.csv:E1", "已受理");
        assert_eq!(v.validate(&c).level(), Some(TraceLevel::CrossEntity));
    }

    impl TraceVerdict {
        fn level(&self) -> Option<TraceLevel> {
            match self {
                TraceVerdict::Traceable => None,
                TraceVerdict::Untraceable { level, .. } => Some(*level),
            }
        }
    }
}
