//! 本地 append-only 事件库 + 8 态状态机（任务 6 / 18 / 19 / 52）。
//!
//! 源产品把事件流写进 Parquet-on-object-storage（服务端数据库）；桌面单岗场景改为
//! 本地单文件 SQLite（WAL 模式），保留三条语义：**只追加、按实体与时间建索引、可查询**。
//! 代码中没有 UPDATE / DELETE 路径——任何状态推进都必须由新入站事件驱动。

use std::path::Path;

use chrono::{DateTime, FixedOffset, TimeZone};
use rusqlite::{params, Connection, OptionalExtension};

use crate::event::{fallback_event_id, CanonicalStatus, Event, EventSource};

/// 事件库错误。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("打开事件库失败：{0}")]
    Open(String),
    #[error("事件库操作失败：{0}")]
    Sql(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sql(e.to_string())
    }
}

/// 去重命中统计。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DedupStats {
    /// 因去重被忽略的写入次数。
    pub hits: usize,
    /// 真正落库的行数。
    pub inserted: usize,
}

/// 一次非法状态跳转的留痕：事件被保留，但跳转被拒。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionReject {
    pub from: CanonicalStatus,
    pub to: CanonicalStatus,
    pub event_id: String,
}

/// 8 态状态机：只允许沿规范链前进一格，或原地停留（同态补报）。
///
/// 非法跳转（如 `Submitted → ReportIssued`）**拒绝并留痕**，绝不静默改数据。
#[derive(Debug, Clone, Copy, Default)]
pub struct StateMachine;

impl StateMachine {
    /// 判断 `from → to` 是否合法。
    ///
    /// 合法：同态补报、前进一格。非法：跳跃、倒退。
    pub fn is_valid(from: CanonicalStatus, to: CanonicalStatus) -> bool {
        to == from || to.index() == from.index() + 1
    }

    /// 校验一次跳转，非法时返回留痕记录。
    pub fn check(from: CanonicalStatus, to: CanonicalStatus, event_id: &str) -> Option<TransitionReject> {
        if Self::is_valid(from, to) {
            None
        } else {
            Some(TransitionReject {
                from,
                to,
                event_id: event_id.to_string(),
            })
        }
    }
}

/// 去重键优先级。
///
/// 1. 平台给的 `event_id`（最权威）；
/// 2. HL7 的 `MSH-10`（控制号，单独命名空间）；
/// 3. 兜底 `sha256(source|request_no|status_text|event_time)`。
pub fn dedup_key(event: &Event) -> String {
    if event.event_id.is_empty() {
        fallback_event_id(
            event.source,
            &event.request_no,
            &event.status_text,
            &event.event_time.to_rfc3339(),
        )
    } else {
        match event.source {
            EventSource::Hl7v2 => format!("hl7:{}", event.event_id),
            _ => format!("evt:{}", event.event_id),
        }
    }
}

/// 本地事件库。
pub struct EventStore {
    conn: Connection,
}

impl EventStore {
    /// 打开（或新建）事件库；`:memory:` 表示内存库。
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path).map_err(|e| StoreError::Open(e.to_string()))?;
        Self::from_connection(conn)
    }

    /// 从既有连接初始化 schema。
    pub fn from_connection(conn: Connection) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS events (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 dedup_key TEXT NOT NULL UNIQUE,
                 event_id TEXT NOT NULL,
                 request_no TEXT NOT NULL,
                 org_code TEXT NOT NULL,
                 accession_no TEXT,
                 status_code TEXT,
                 status_text TEXT NOT NULL,
                 operator_role TEXT,
                 event_time TEXT NOT NULL,
                 event_ts INTEGER NOT NULL,
                 source TEXT NOT NULL,
                 raw_ref TEXT NOT NULL,
                 canonical_status TEXT,
                 tz_missing INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_entity ON events(org_code, request_no);
             CREATE INDEX IF NOT EXISTS idx_time ON events(event_ts);
             CREATE INDEX IF NOT EXISTS idx_status ON events(status_code);
             CREATE TABLE IF NOT EXISTS transition_rejects (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 event_id TEXT NOT NULL,
                 from_state TEXT NOT NULL,
                 to_state TEXT NOT NULL
             );",
        )
        .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(Self { conn })
    }

    /// 追加一条事件；重复事件走 `INSERT OR IGNORE`，只累加去重计数，不产生第二条。
    pub fn append(&self, event: &Event) -> Result<DedupStats, StoreError> {
        let key = dedup_key(event);
        let ts = event.event_time.timestamp_millis();
        let affected = self
            .conn
            .execute(
                "INSERT OR IGNORE INTO events
                 (dedup_key, event_id, request_no, org_code, accession_no, status_code,
                  status_text, operator_role, event_time, event_ts, source, raw_ref,
                  canonical_status, tz_missing)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    key,
                    event.event_id,
                    event.request_no,
                    event.org_code,
                    event.accession_no,
                    event.status_code,
                    event.status_text,
                    event.operator_role,
                    event.event_time.to_rfc3339(),
                    ts,
                    event.source.as_str(),
                    event.raw_ref,
                    event.canonical_status.map(|s| s.as_str()),
                    i32::from(event.event_time_tz_missing),
                ],
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(DedupStats {
            hits: usize::from(affected == 0),
            inserted: affected,
        })
    }

    /// 批量追加，汇总去重统计。
    pub fn append_many<'a>(&self, events: impl IntoIterator<Item = &'a Event>) -> Result<DedupStats, StoreError> {
        let mut total = DedupStats::default();
        for event in events {
            let one = self.append(event)?;
            total.hits += one.hits;
            total.inserted += one.inserted;
        }
        Ok(total)
    }

    /// 记录一次非法状态跳转（事件本身仍由调用方追加）。
    pub fn record_reject(&self, reject: &TransitionReject) -> Result<(), StoreError> {
        self.conn
            .execute(
                "INSERT INTO transition_rejects (event_id, from_state, to_state) VALUES (?1,?2,?3)",
                params![reject.event_id, reject.from.as_str(), reject.to.as_str()],
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(())
    }

    /// 非法跳转留痕条数。
    pub fn reject_count(&self) -> Result<usize, StoreError> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM transition_rejects", [], |r| r.get(0))
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(n as usize)
    }

    /// 事件总行数。
    pub fn len(&self) -> Result<usize, StoreError> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(n as usize)
    }

    pub fn is_empty(&self) -> Result<bool, StoreError> {
        Ok(self.len()? == 0)
    }

    /// 按实体取全量事件，按事件时间 + event_id 稳定排序。
    pub fn entity_events(&self, org_code: &str, request_no: &str) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT event_id, request_no, org_code, accession_no, status_code, status_text,
                             operator_role, event_time, event_ts, source, raw_ref, canonical_status, tz_missing
                      FROM events WHERE org_code=?1 AND request_no=?2
                      ORDER BY event_ts, event_id")
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let rows = stmt
            .query_map(params![org_code, request_no], row_to_event)
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StoreError::Sql(e.to_string()))?);
        }
        Ok(out)
    }

    /// 按时间窗取事件（半开区间 `[from, to)`）。
    pub fn range_events(
        &self,
        from: DateTime<FixedOffset>,
        to: DateTime<FixedOffset>,
    ) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT event_id, request_no, org_code, accession_no, status_code, status_text,
                             operator_role, event_time, event_ts, source, raw_ref, canonical_status, tz_missing
                      FROM events WHERE event_ts >= ?1 AND event_ts < ?2
                      ORDER BY event_ts, event_id")
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let rows = stmt
            .query_map(params![from.timestamp_millis(), to.timestamp_millis()], row_to_event)
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StoreError::Sql(e.to_string()))?);
        }
        Ok(out)
    }

    /// 实体 + 时间窗交集查询。
    pub fn entity_in_window(
        &self,
        org_code: &str,
        request_no: &str,
        from: DateTime<FixedOffset>,
        to: DateTime<FixedOffset>,
    ) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT event_id, request_no, org_code, accession_no, status_code, status_text,
                             operator_role, event_time, event_ts, source, raw_ref, canonical_status, tz_missing
                      FROM events WHERE org_code=?1 AND request_no=?2 AND event_ts >= ?3 AND event_ts < ?4
                      ORDER BY event_ts, event_id")
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let rows = stmt.query_map(
            params![org_code, request_no, from.timestamp_millis(), to.timestamp_millis()],
            row_to_event,
        ).map_err(|e| StoreError::Sql(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StoreError::Sql(e.to_string()))?);
        }
        Ok(out)
    }

    /// 按规范态查事件（供状态链逐态取代表事件）。
    pub fn by_status(&self, status: CanonicalStatus) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT event_id, request_no, org_code, accession_no, status_code, status_text,
                             operator_role, event_time, event_ts, source, raw_ref, canonical_status, tz_missing
                      FROM events WHERE canonical_status=?1 ORDER BY event_ts, event_id")
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let rows = stmt
            .query_map(params![status.as_str()], row_to_event)
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StoreError::Sql(e.to_string()))?);
        }
        Ok(out)
    }

    /// 事件库里某实体的最新事件时间（供断点续跑恢复基准时刻）。
    pub fn latest_time(&self) -> Result<Option<DateTime<FixedOffset>>, StoreError> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT event_time FROM events ORDER BY event_ts DESC LIMIT 1", [], |r| r.get(0))
            .optional()
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(raw.and_then(|s| DateTime::parse_from_rfc3339(&s).ok()))
    }
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<Event> {
    let time_str: String = row.get(7)?;
    let status_str: Option<String> = row.get(11)?;
    let tz_missing: i32 = row.get(12)?;
    Ok(Event {
        event_id: row.get(0)?,
        request_no: row.get(1)?,
        org_code: row.get(2)?,
        accession_no: row.get(3)?,
        status_code: row.get(4)?,
        status_text: row.get(5)?,
        operator_role: row.get(6)?,
        event_time: DateTime::parse_from_rfc3339(&time_str)
            .unwrap_or_else(|_| crate::cst_offset().timestamp_opt(0, 0).unwrap()),
        event_time_tz_missing: tz_missing != 0,
        source: parse_source(&row.get::<_, String>(9)?),
        raw_ref: row.get(10)?,
        canonical_status: status_str.as_deref().and_then(CanonicalStatus::parse),
    })
}

fn parse_source(s: &str) -> EventSource {
    match s {
        "regional_platform" => EventSource::RegionalPlatform,
        "hl7v2" => EventSource::Hl7v2,
        "dicom" => EventSource::Dicom,
        "workorder_receipt" => EventSource::WorkorderReceipt,
        _ => EventSource::FileDrop,
    }
}

/// 构造一条测试事件（供各模块测试复用）。
pub fn make_event(
    id: &str,
    org: &str,
    req: &str,
    status: CanonicalStatus,
    time: &str,
) -> Event {
    Event {
        event_id: id.to_string(),
        request_no: req.to_string(),
        org_code: org.to_string(),
        accession_no: Some("ACC-1".to_string()),
        status_code: None,
        status_text: status.label_zh().to_string(),
        operator_role: None,
        event_time: DateTime::parse_from_rfc3339(time).unwrap(),
        event_time_tz_missing: false,
        source: EventSource::FileDrop,
        raw_ref: format!("drop.csv:{}", id),
        canonical_status: Some(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn mem_store() -> EventStore {
        EventStore::open(Path::new(":memory:")).unwrap()
    }

    #[test]
    fn event_model_rejects_illegal_jump_and_keeps_evidence() {
        // 非法跳转：Submitted → ReportIssued 被拒并留痕。
        let reject = StateMachine::check(
            CanonicalStatus::Submitted,
            CanonicalStatus::ReportIssued,
            "E-ILLEGAL",
        )
        .unwrap();
        assert_eq!(reject.from, CanonicalStatus::Submitted);
        assert_eq!(reject.to, CanonicalStatus::ReportIssued);
        let store = mem_store();
        // 事件本身仍被追加，数据不静默丢失。
        let ev = make_event(
            "E-ILLEGAL",
            "ORG_0331",
            "RD-1",
            CanonicalStatus::ReportIssued,
            "2026-11-21T08:00:00+08:00",
        );
        store.append(&ev).unwrap();
        store.record_reject(&reject).unwrap();
        assert_eq!(store.len().unwrap(), 1);
        assert_eq!(store.reject_count().unwrap(), 1);
    }

    #[test]
    fn event_model_state_machine_allows_step_and_same_state() {
        assert!(StateMachine::is_valid(
            CanonicalStatus::Submitted,
            CanonicalStatus::Accepted
        ));
        assert!(StateMachine::is_valid(
            CanonicalStatus::Accepted,
            CanonicalStatus::Accepted
        ));
        assert!(!StateMachine::is_valid(
            CanonicalStatus::Accepted,
            CanonicalStatus::Submitted
        ));
    }

    #[test]
    fn event_model_flags_missing_timezone() {
        let mut ev = make_event(
            "E-TZ",
            "ORG_0331",
            "RD-2",
            CanonicalStatus::Accepted,
            "2026-11-21T08:00:00+08:00",
        );
        ev.event_time_tz_missing = true;
        let store = mem_store();
        store.append(&ev).unwrap();
        let got = store.entity_events("ORG_0331", "RD-2").unwrap();
        assert!(got[0].event_time_tz_missing);
    }

    #[test]
    fn event_store_has_no_update_path() {
        // 事件中不存在 UPDATE 语句：append-only 由源码保证。
        let src = include_str!("event_store.rs");
        let update_count = src
            .lines()
            .filter(|l| {
                let up = l.trim().to_ascii_uppercase();
                up.starts_with("UPDATE ") || up.starts_with("DELETE ")
            })
            .count();
        assert_eq!(update_count, 0, "事件库不得出现 UPDATE/DELETE 路径");
    }

    #[test]
    fn dedup_same_event_id_ten_times_stores_one_row() {
        let store = mem_store();
        let ev = make_event(
            "E-DUP",
            "ORG_0331",
            "RD-3",
            CanonicalStatus::Accepted,
            "2026-11-21T08:00:00+08:00",
        );
        let mut total = DedupStats::default();
        for _ in 0..10 {
            let s = store.append(&ev).unwrap();
            total.hits += s.hits;
            total.inserted += s.inserted;
        }
        assert_eq!(store.len().unwrap(), 1);
        assert_eq!(total.hits, 9);
        assert_eq!(total.inserted, 1);
    }

    #[test]
    fn dedup_hl7_uses_msh10_namespace() {
        let mut ev = make_event(
            "MSH-10-1",
            "ORG_0331",
            "RD-4",
            CanonicalStatus::Submitted,
            "2026-11-21T08:00:00+08:00",
        );
        ev.source = EventSource::Hl7v2;
        assert_eq!(dedup_key(&ev), "hl7:MSH-10-1");
    }

    #[test]
    fn dedup_falls_back_to_sha256_when_no_event_id() {
        let mut ev = make_event(
            "",
            "ORG_0331",
            "RD-5",
            CanonicalStatus::Submitted,
            "2026-11-21T08:00:00+08:00",
        );
        ev.event_id.clear();
        let key = dedup_key(&ev);
        assert_eq!(key.len(), 64);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn event_store_query_range_and_entity_intersection() {
        let store = mem_store();
        for (i, t) in ["2026-11-21T08:00:00+08:00", "2026-11-21T09:00:00+08:00", "2026-11-21T10:00:00+08:00"].iter().enumerate() {
            let mut ev = make_event(&format!("E-{i}"), "ORG_0331", "RD-Q", CanonicalStatus::Accepted, t);
            ev.status_code = Some(format!("S{i}"));
            store.append(&ev).unwrap();
        }
        let from = DateTime::parse_from_rfc3339("2026-11-21T08:30:00+08:00").unwrap();
        let to = DateTime::parse_from_rfc3339("2026-11-21T10:30:00+08:00").unwrap();
        assert_eq!(store.range_events(from, to).unwrap().len(), 2);
        assert_eq!(store.entity_events("ORG_0331", "RD-Q").unwrap().len(), 3);
        assert_eq!(store.entity_in_window("ORG_0331", "RD-Q", from, to).unwrap().len(), 2);
        assert_eq!(store.by_status(CanonicalStatus::Accepted).unwrap().len(), 3);
    }

    #[test]
    fn event_store_query_p95_under_50ms_for_1000_events() {
        let store = mem_store();
        for i in 0..1000 {
            let t = crate::cst_offset().timestamp_opt(1_760_000_000 + i, 0).unwrap();
            let mut ev = make_event(
                &format!("E-{i}"),
                if i % 2 == 0 { "ORG_0331" } else { "ORG_0417" },
                &format!("RD-{}", i % 50),
                CanonicalStatus::Accepted,
                &t.to_rfc3339(),
            );
            ev.status_code = Some(format!("S{}", i % 10));
            store.append(&ev).unwrap();
        }
        let from = crate::cst_offset().timestamp_opt(1_760_000_100, 0).unwrap();
        let to = crate::cst_offset().timestamp_opt(1_760_000_900, 0).unwrap();
        let mut samples = Vec::new();
        for _ in 0..50 {
            let start = std::time::Instant::now();
            let _ = store.range_events(from, to).unwrap();
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p95 = samples[(samples.len() * 95) / 100];
        assert!(p95 < 50.0, "区间查询 P95 应 < 50ms，实际 {p95:.2}ms");
    }

    #[test]
    fn replay_same_events_keeps_event_and_no_duplicate() {
        // 幂等重放：同一流水导入两次，事件行数不变。
        let store = mem_store();
        let events: Vec<Event> = (0..5)
            .map(|i| make_event(&format!("E-{i}"), "ORG_0331", "RD-R", CanonicalStatus::Accepted, &format!("2026-11-21T0{}:00:00+08:00", i + 1)))
            .collect();
        store.append_many(&events).unwrap();
        store.append_many(&events).unwrap();
        assert_eq!(store.len().unwrap(), 5);
        // 断点续跑：基准时刻可从事件库恢复。
        assert!(store.latest_time().unwrap().is_some());
        let _ = Duration::hours(1);
    }
}
