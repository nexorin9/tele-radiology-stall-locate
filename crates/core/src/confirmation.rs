//! 结论人工改写留痕与写回前确认门（任务 16）。
//!
//! 三层产物语义：卡点结论＝建议；催办单＝草稿；回执号＝已生效事实。
//! 模型与程序都无权把结论直接变成事实。

use chrono::{DateTime, FixedOffset};

/// 改写审计字段（5 个）。
#[derive(Debug, Clone, PartialEq)]
pub struct RevisionAudit {
    pub editor_role: String,
    pub revised_at: DateTime<FixedOffset>,
    pub original_reason_code: Option<String>,
    pub new_reason_code: String,
    pub reason: String,
}

/// 一条带改写留痕的结论。
#[derive(Debug, Clone)]
pub struct ConclusionWithRevision {
    pub org_code: String,
    pub request_no: String,
    pub reason_code: Option<String>,
    pub responsible_org: String,
    /// 原模型结论（改写后仍可查）。
    pub original_model_reason_code: Option<String>,
    pub original_evidence_quote: String,
    pub revisions: Vec<RevisionAudit>,
    pub confirmed: bool,
    pub abstained: bool,
}

impl ConclusionWithRevision {
    pub fn new(org: &str, req: &str, reason: Option<&str>, resp: &str, quote: &str) -> Self {
        Self {
            org_code: org.to_string(), request_no: req.to_string(),
            reason_code: reason.map(str::to_string), responsible_org: resp.to_string(),
            original_model_reason_code: reason.map(str::to_string),
            original_evidence_quote: quote.to_string(),
            revisions: vec![], confirmed: false, abstained: false,
        }
    }

    /// 人工改写原因类目与责任机构，保留原模型结论与证据句。
    pub fn revise_reason(&mut self, new_code: &str, editor: &str, reason: &str, at: DateTime<FixedOffset>) {
        self.revisions.push(RevisionAudit {
            editor_role: editor.to_string(), revised_at: at,
            original_reason_code: self.reason_code.clone(),
            new_reason_code: new_code.to_string(), reason: reason.to_string(),
        });
        self.reason_code = Some(new_code.to_string());
    }

    pub fn revise_responsible(&mut self, new_org: &str) {
        self.responsible_org = new_org.to_string();
    }

    /// 逐条勾选确认（确认门）。
    pub fn confirm(&mut self) {
        // 歧义单（abstained）不可确认。
        if !self.abstained { self.confirmed = true; }
    }

    /// 三层语义标记。
    pub fn stage(&self, has_receipt: bool) -> &'static str {
        if has_receipt { "已生效事实" } else if self.confirmed { "草稿" } else { "建议" }
    }
}

/// 写回确认门：只有逐条勾选过的结论进入队列；歧义单不可得。
pub fn writeback_gate(conclusions: &[ConclusionWithRevision]) -> Vec<&ConclusionWithRevision> {
    conclusions.iter()
        .filter(|c| c.confirmed && !c.abstained)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-11-22T08:30:00+08:00").unwrap()
    }

    #[test]
    fn confirmation_gate_revision_keeps_original_and_audit() {
        let mut c = ConclusionWithRevision::new("ORG_0331", "RD-1", Some("IMAGE_NOT_UPLOADED"), "ORG_0331", "影像太大");
        c.revise_reason("NO_ASSIGNMENT", "调度岗", "实际影像已到位", at());
        assert_eq!(c.revisions.len(), 1);
        let audit = &c.revisions[0];
        assert_eq!(audit.original_reason_code.as_deref(), Some("IMAGE_NOT_UPLOADED"));
        assert_eq!(audit.new_reason_code, "NO_ASSIGNMENT");
        assert_eq!(audit.editor_role, "调度岗");
        assert!(!audit.reason.is_empty());
        // 原模型结论与证据句仍可查。
        assert_eq!(c.original_model_reason_code.as_deref(), Some("IMAGE_NOT_UPLOADED"));
        assert_eq!(c.original_evidence_quote, "影像太大");
    }

    #[test]
    fn confirmation_gate_unconfirmed_not_in_queue() {
        let c = ConclusionWithRevision::new("ORG_0331", "RD-1", Some("X"), "ORG_0331", "q");
        assert_eq!(writeback_gate(&[c]).len(), 0);
    }

    #[test]
    fn confirmation_gate_abstained_cannot_confirm_or_writeback() {
        let mut c = ConclusionWithRevision::new("ORG_0331", "RD-X", None, "ORG_0331", "");
        c.abstained = true;
        c.confirm();
        assert!(!c.confirmed);
        assert_eq!(writeback_eligible(&[c.clone()], &["ORG_0331|RD-X".to_string()]).len(), 0);
    }

    #[test]
    fn confirmation_gate_three_stages() {
        let mut c = ConclusionWithRevision::new("ORG_0331", "RD-1", Some("X"), "ORG_0331", "q");
        assert_eq!(c.stage(false), "建议");
        c.confirm();
        assert_eq!(c.stage(false), "草稿");
        assert_eq!(c.stage(true), "已生效事实");
    }

    fn eligible(conclusions: &[ConclusionWithRevision], selected: &[String]) -> Vec<String> {
        conclusions.iter().filter(|c| selected.contains(&format!("{}|{}", c.org_code, c.request_no))).map(|c| c.request_no.clone()).collect()
    }
    fn writeback_eligible(conclusions: &[ConclusionWithRevision], selected: &[String]) -> Vec<String> {
        conclusions.iter()
            .filter(|c| selected.contains(&format!("{}|{}", c.org_code, c.request_no)))
            .filter(|c| c.confirmed && !c.abstained)
            .map(|c| c.request_no.clone())
            .collect()
    }

    #[test]
    fn confirmation_gate_only_selected_confirmed_enter_queue() {
        let mut c1 = ConclusionWithRevision::new("ORG_0331", "RD-1", Some("X"), "ORG_0331", "q");
        c1.confirm();
        let mut c2 = ConclusionWithRevision::new("ORG_0331", "RD-2", Some("Y"), "ORG_0331", "q");
        // c2 未确认。
        let selected = vec!["ORG_0331|RD-1".to_string(), "ORG_0331|RD-2".to_string()];
        let eligible = writeback_eligible(&[c1, c2], &selected);
        assert_eq!(eligible, vec!["RD-1"]);
    }
}
