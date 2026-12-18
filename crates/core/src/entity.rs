//! 实体绑定与歧义拒绝（任务 23）。
//!
//! 跨机构场景下 `request_no` 单独不足以定位一张远程诊断单（不同成员院各自编号会撞号）。
//! 撞号就硬绑会让催办单发到错的机构——本模块把它做成硬约束：
//! `(request_no, org_code)` 联合唯一；单 `request_no` 出现两个 `org_code` → 判歧义，不猜；
//! 三键 `accession_no ↔ request_no ↔ org_code` 互证，不一致拒绝绑定并记冲突。

use std::collections::{BTreeMap, BTreeSet};

use crate::event::Event;

/// 实体绑定裁决。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingVerdict {
    /// 绑定成立。
    Bound,
    /// 同号多机构：歧义，隔离待核。
    Ambiguous { orgs: Vec<String> },
    /// 三键冲突。
    Conflict { field: String, detail: String },
}

/// 实体绑定器：收集事件后统一裁决。
#[derive(Debug, Default)]
pub struct EntityBinder {
    events: Vec<Event>,
}

impl EntityBinder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, event: Event) {
        self.events.push(event);
    }

    /// 对某个 `request_no` 裁决。
    pub fn bind(&self, request_no: &str) -> BindingVerdict {
        let subset: Vec<&Event> = self
            .events
            .iter()
            .filter(|e| e.request_no == request_no)
            .collect();

        // 单号多机构 → 歧义。
        let orgs: BTreeSet<&str> = subset.iter().map(|e| e.org_code.as_str()).collect();
        if orgs.len() > 1 {
            return BindingVerdict::Ambiguous {
                orgs: orgs.into_iter().map(str::to_string).collect(),
            };
        }

        // 三键互证：同一 (org, request) 下的 accession_no 必须一致。
        let mut accessions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for e in &subset {
            if let Some(acc) = &e.accession_no {
                accessions
                    .entry(e.org_code.clone())
                    .or_default()
                    .insert(acc.clone());
            }
        }
        for (org, accs) in accessions {
            if accs.len() > 1 {
                return BindingVerdict::Conflict {
                    field: "accession_no".to_string(),
                    detail: format!("{org}/{request_no} 出现多个检查号：{accs:?}"),
                };
            }
        }

        BindingVerdict::Bound
    }

    /// 判定为歧义的单号集合。
    pub fn ambiguous_requests(&self) -> Vec<String> {
        let requests: BTreeSet<&str> = self.events.iter().map(|e| e.request_no.as_str()).collect();
        requests
            .into_iter()
            .filter(|r| matches!(self.bind(r), BindingVerdict::Ambiguous { .. }))
            .map(str::to_string)
            .collect()
    }

    /// 构造写回请求体时，歧义单命中数必须为 0（硬断言依据）。
    pub fn writeback_eligible(&self, request_no: &str) -> bool {
        matches!(self.bind(request_no), BindingVerdict::Bound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_store::make_event;
    use crate::event::CanonicalStatus;

    #[test]
    fn entity_binding_rejects_cross_org_same_request() {
        let mut binder = EntityBinder::new();
        binder.add(make_event("E1", "ORG_0331", "RD-X", CanonicalStatus::Submitted, "2026-11-21T07:00:00+08:00"));
        binder.add(make_event("E2", "ORG_0417", "RD-X", CanonicalStatus::Submitted, "2026-11-21T07:05:00+08:00"));
        let verdict = binder.bind("RD-X");
        match verdict {
            BindingVerdict::Ambiguous { orgs } => assert_eq!(orgs.len(), 2),
            other => panic!("期望歧义，实际 {other:?}"),
        }
        // 硬断言：歧义单不进写回请求体。
        assert!(!binder.writeback_eligible("RD-X"));
    }

    #[test]
    fn entity_binding_three_key_conflict_is_detected() {
        let mut binder = EntityBinder::new();
        let mut e1 = make_event("E1", "ORG_0331", "RD-Y", CanonicalStatus::Submitted, "2026-11-21T07:00:00+08:00");
        e1.accession_no = Some("ACC-A".to_string());
        let mut e2 = make_event("E2", "ORG_0331", "RD-Y", CanonicalStatus::Accepted, "2026-11-21T08:00:00+08:00");
        e2.accession_no = Some("ACC-B".to_string());
        binder.add(e1);
        binder.add(e2);
        match binder.bind("RD-Y") {
            BindingVerdict::Conflict { field, .. } => assert_eq!(field, "accession_no"),
            other => panic!("期望三键冲突，实际 {other:?}"),
        }
    }

    #[test]
    fn entity_binding_bound_case_is_eligible() {
        let mut binder = EntityBinder::new();
        let mut e = make_event("E1", "ORG_0331", "RD-Z", CanonicalStatus::Submitted, "2026-11-21T07:00:00+08:00");
        e.accession_no = Some("ACC-Z".to_string());
        binder.add(e);
        assert_eq!(binder.bind("RD-Z"), BindingVerdict::Bound);
        assert!(binder.writeback_eligible("RD-Z"));
        assert!(binder.ambiguous_requests().is_empty());
    }
}
