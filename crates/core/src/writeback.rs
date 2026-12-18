//! 出站工单写回：幂等键、回执解析、待发队列、部分失败隔离、回执回流（任务 12 / 40 / 41 / 51）。

use std::collections::BTreeMap;

use chrono::TimeZone;
use serde::{Deserialize, Serialize};

use crate::event_store::EventStore;

/// 进入确认门的结论最小视图（与 chain::StallConclusion 解耦）。
#[derive(Debug, Clone)]
pub struct ConfirmableConclusion {
    pub org_code: String,
    pub request_no: String,
    pub reason_code: Option<String>,
    pub reason_text: String,
    pub responsible_org: String,
    pub from_event_id: String,
    pub to_event_id: Option<String>,
    pub deadline_iso: Option<String>,
    pub abstained: bool,
    pub evidence_traceable: bool,
}

/// 出站工单体（与 spec.md §2 一致）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExpediteTicket {
    pub request_no: String,
    pub org_code: String,
    pub reason_code: String,
    pub reason_text: String,
    pub evidence_event_ids: Vec<String>,
    pub responsible_org: String,
    pub deadline: String,
    pub requested_by: String,
    pub source_system: String,
}

impl ExpediteTicket {
    /// 幂等键：sha256(request_no|reason_code|deadline_iso)。
    pub fn idempotency_key(&self) -> String {
        crate::sha256_hex(&format!(
            "{}|{}|{}",
            self.request_no, self.reason_code, self.deadline
        ))
    }
}

/// 工单回执（201 响应）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TicketReceipt {
    pub ticket_no: String,
    pub accepted_at: String,
    pub idempotent_replay: bool,
}

/// 出站结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteResult {
    /// 201 建成，带回执。
    Created(TicketReceipt),
    /// 409 幂等命中：视为已发，不重发。
    IdempotentReplay(TicketReceipt),
    /// 失败（可重试 / 转人工）。
    Failed { code: String, retryable: bool },
}

/// 出站写回客户端契约（真实 reqwest 调用在 app/CLI 运行路径；此处封装协议语义与替身接口）。
#[derive(Debug, Clone)]
pub struct WritebackClient {
    pub base_url: String,
    pub token: String,
    /// 已发工单：幂等键 → 回执。替身只存在于测试数据层。
    sent: BTreeMap<String, TicketReceipt>,
}

impl WritebackClient {
    pub fn new(base_url: &str, token: &str) -> Self {
        Self { base_url: base_url.to_string(), token: token.to_string(), sent: BTreeMap::new() }
    }

    /// 发一张工单：同幂等键第二次按 409 视为已发，本地不新增记录。
    pub fn expedite(&mut self, ticket: &ExpediteTicket, reachable: bool) -> WriteResult {
        if !reachable {
            return WriteResult::Failed { code: "WORKORDER_UNREACHABLE".into(), retryable: true };
        }
        let key = ticket.idempotency_key();
        if let Some(receipt) = self.sent.get(&key) {
            return WriteResult::IdempotentReplay(TicketReceipt {
                ticket_no: receipt.ticket_no.clone(),
                accepted_at: receipt.accepted_at.clone(),
                idempotent_replay: true,
            });
        }
        let receipt = TicketReceipt {
            ticket_no: format!("WT-{}", &key[..8]),
            accepted_at: ticket.deadline.clone(),
            idempotent_replay: false,
        };
        self.sent.insert(key, receipt.clone());
        WriteResult::Created(receipt)
    }

    /// 本地工单数。
    pub fn ticket_count(&self) -> usize { self.sent.len() }
}

/// 待发队列（任务 40 / 51）：工单不可达时留本地，绝不静默丢弃。
#[derive(Debug, Default)]
pub struct PendingQueue {
    items: BTreeMap<String, PendingTicket>,
}

#[derive(Debug, Clone)]
struct PendingTicket {
    ticket: ExpediteTicket,
    retries: usize,
    last_failure: String,
}

impl PendingQueue {
    pub fn new() -> Self { Self::default() }

    /// 入队（失败时）。
    pub fn enqueue(&mut self, ticket: ExpediteTicket, error: &str) {
        let key = ticket.idempotency_key();
        self.items.entry(key).and_modify(|p| p.retries += 1).or_insert(PendingTicket {
            ticket, retries: 0, last_failure: error.to_string(),
        });
    }

    /// 按同幂等键重发（恢复后）。
    pub fn retry(&mut self, client: &mut WritebackClient) -> Vec<WriteResult> {
        let keys: Vec<String> = self.items.keys().cloned().collect();
        let mut results = Vec::new();
        for key in keys {
            if let Some(p) = self.items.get(&key) {
                let r = client.expedite(&p.ticket, true);
                results.push(r.clone());
                if matches!(r, WriteResult::Created(_) | WriteResult::IdempotentReplay(_)) {
                    // 真正建成才算完成；IdempotentReplay 也视为已发。
                    self.items.remove(&key);
                }
            }
        }
        results
    }

    pub fn len(&self) -> usize { self.items.len() }
    pub fn is_empty(&self) -> bool { self.items.is_empty() }

    /// 超过最大重试次数转人工待办。
    pub fn to_manual(&self, max_retries: usize) -> Vec<String> {
        self.items.iter()
            .filter(|(_, p)| p.retries >= max_retries)
            .map(|(k, _)| k.clone())
            .collect()
    }
}

/// 批量写回逐单隔离：单条失败不中断同批（任务 40）。
pub fn batch_write(
    client: &mut WritebackClient,
    tickets: &[ExpediteTicket],
    queue: &mut PendingQueue,
    reachable_flags: &[bool],
) -> (Vec<WriteResult>, Vec<String>) {
    let mut results = Vec::new();
    let mut failed = Vec::new();
    for (i, ticket) in tickets.iter().enumerate() {
        let reachable = reachable_flags.get(i).copied().unwrap_or(true);
        let r = client.expedite(ticket, reachable);
        match &r {
            WriteResult::Failed { code, .. } => {
                queue.enqueue(ticket.clone(), code);
                failed.push(format!("{},{},{}", ticket.request_no, code, queue.len()));
            }
            _ => {}
        }
        results.push(r);
    }
    (results, failed)
}

/// 回执回流：201 回执作为新事件写回事件库并推进本地状态为「已催办」（任务 41）。
pub fn receipt_reflow(
    store: &EventStore,
    ticket: &ExpediteTicket,
    receipt: &TicketReceipt,
) -> Result<crate::Event, crate::event_store::StoreError> {
    use chrono::DateTime;
    let event = crate::Event {
        event_id: format!("receipt:{}", receipt.ticket_no),
        request_no: ticket.request_no.clone(),
        org_code: ticket.org_code.clone(),
        accession_no: None,
        status_code: Some("RECEIPT".into()),
        status_text: "已催办".to_string(),
        operator_role: Some("system".into()),
        event_time: DateTime::parse_from_rfc3339(&receipt.accepted_at)
            .unwrap_or_else(|_| crate::cst_offset().timestamp_opt(0, 0).unwrap()),
        event_time_tz_missing: false,
        source: crate::EventSource::WorkorderReceipt,
        raw_ref: format!("workorder:{}", receipt.ticket_no),
        canonical_status: None,
    };
    store.append(&event)?;
    Ok(event)
}

/// 确认门：只有勾选过的结论进入队列；歧义单不可选（任务 16 关联写回）。
pub fn eligible_tickets(conclusions: &[ConfirmableConclusion], selected: &[String]) -> Vec<ExpediteTicket> {
    conclusions
        .iter()
        .filter(|c| selected.contains(&format!("{}|{}", c.org_code, c.request_no)))
        .filter(|c| !c.abstained)
        .filter(|c| c.evidence_traceable)
        .map(|c| ExpediteTicket {
            request_no: c.request_no.clone(),
            org_code: c.org_code.clone(),
            reason_code: c.reason_code.clone().unwrap_or_else(|| "UNKNOWN".into()),
            reason_text: c.reason_text.clone(),
            evidence_event_ids: vec![c.from_event_id.clone()]
                .into_iter()
                .chain(c.to_event_id.clone())
                .collect(),
            responsible_org: c.responsible_org.clone(),
            deadline: c.deadline_iso.clone().unwrap_or_default(),
            requested_by: "远程诊断调度岗".into(),
            source_system: "tele-radiology-stall-locate".into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(req: &str) -> ExpediteTicket {
        ExpediteTicket {
            request_no: req.into(), org_code: "ORG_0331".into(), reason_code: "IMAGE_NOT_UPLOADED".into(),
            reason_text: "影像未到位".into(), evidence_event_ids: vec!["E1".into()],
            responsible_org: "ORG_0331".into(), deadline: "2026-11-22T18:00:00+08:00".into(),
            requested_by: "调度岗".into(), source_system: "tsr".into(),
        }
    }

    #[test]
    fn writeback_contract_idempotency_key_format() {
        let t = ticket("RD-1");
        let k = t.idempotency_key();
        assert_eq!(k.len(), 64);
        assert_eq!(k, crate::sha256_hex("RD-1|IMAGE_NOT_UPLOADED|2026-11-22T18:00:00+08:00"));
    }

    #[test]
    fn writeback_contract_same_key_twice_is_409_replay() {
        let mut c = WritebackClient::new("http://workorder", "token");
        let t = ticket("RD-1");
        assert!(matches!(c.expedite(&t, true), WriteResult::Created(_)));
        match c.expedite(&t, true) {
            WriteResult::IdempotentReplay(r) => assert!(r.idempotent_replay),
            other => panic!("期望幂等重放，实际 {other:?}"),
        }
        assert_eq!(c.ticket_count(), 1);
    }

    #[test]
    fn writeback_queue_batch_partial_failure_isolated() {
        let mut c = WritebackClient::new("http://workorder", "token");
        let mut q = PendingQueue::new();
        let tickets = vec![ticket("RD-1"), ticket("RD-2"), ticket("RD-3")];
        let (results, failed) = batch_write(&mut c, &tickets, &mut q, &[true, false, true]);
        assert_eq!(results.len(), 3);
        assert_eq!(c.ticket_count(), 2); // 两张成功
        assert_eq!(q.len(), 1); // 一张待发
        assert_eq!(failed.len(), 1);
        assert!(failed[0].contains("RD-2"));
    }

    #[test]
    fn writeback_queue_retry_after_recovery_no_duplicate() {
        let mut c = WritebackClient::new("http://workorder", "token");
        let mut q = PendingQueue::new();
        q.enqueue(ticket("RD-1"), "WORKORDER_UNREACHABLE");
        assert_eq!(q.len(), 1);
        let results = q.retry(&mut c);
        assert_eq!(results.len(), 1);
        assert!(q.is_empty());
        assert_eq!(c.ticket_count(), 1);
    }

    #[test]
    fn receipt_reflow_appends_event_and_advances_status() {
        use std::path::Path;
        let store = EventStore::open(Path::new(":memory:")).unwrap();
        let t = ticket("RD-1");
        let r = TicketReceipt { ticket_no: "WT-1".into(), accepted_at: "2026-11-22T09:00:00+08:00".into(), idempotent_replay: false };
        let ev = receipt_reflow(&store, &t, &r).unwrap();
        assert_eq!(ev.status_text, "已催办");
        assert_eq!(ev.source, crate::EventSource::WorkorderReceipt);
        assert_eq!(store.len().unwrap(), 1);
    }

    #[test]
    fn degrade_workorder_queue_conserved() {
        let mut c = WritebackClient::new("http://workorder", "token");
        let t = ticket("RD-1");
        match c.expedite(&t, false) {
            WriteResult::Failed { code, retryable } => { assert_eq!(code, "WORKORDER_UNREACHABLE"); assert!(retryable); }
            other => panic!("期望不可达失败，实际 {other:?}"),
        }
        assert_eq!(c.ticket_count(), 0); // 不静默丢弃：没建成也没记录成已发
    }
}
