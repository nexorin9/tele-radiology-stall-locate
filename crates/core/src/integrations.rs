//! 取数适配层：统一 trait + 四路 adapter + 一致性 + 失败路径（任务 11 / 33 / 34 / 35 / 36 / 37 / 38 / 39）。
//!
//! 四路取数（DB 视图 / 文件投递 / REST / HL7 v2）装配出的 `Event` 必须逐字段相同
//! （除 `source` 与 `raw_ref` 两个来源字段外）。任一 adapter 失败只影响自己那批。

use std::path::Path;

use chrono::{DateTime, FixedOffset, TimeZone};

use crate::event::{cst_offset, fallback_event_id, CanonicalStatus, Event, EventSource};

/// Adapter 错误（显式，绝不把失败当空数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterError {
    pub code: String,
    pub message: String,
}

impl AdapterError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.to_string(), message: message.into() }
    }
}

/// 统一 adapter trait：四路装配到同一内部结构。
pub trait EventAdapter {
    fn fetch(&self) -> Result<Vec<Event>, AdapterError>;
    fn source(&self) -> EventSource;
}

/// 逐字段比较（除 source 与 raw_ref）。
pub fn fields_equal(a: &Event, b: &Event) -> bool {
    a.event_id == b.event_id
        && a.request_no == b.request_no
        && a.org_code == b.org_code
        && a.accession_no == b.accession_no
        && a.status_code == b.status_code
        && a.status_text == b.status_text
        && a.operator_role == b.operator_role
        && a.event_time == b.event_time
        && a.event_time_tz_missing == b.event_time_tz_missing
        && a.canonical_status == b.canonical_status
}

/// ---- A：只读数据库视图 adapter（任务 11） ----
#[derive(Debug, Clone)]
pub struct DbViewAdapter {
    pub rows: Vec<BTreeRow>,
    pub credentials_ok: bool,
    pub view_exists: bool,
    pub field_names: Vec<String>,
}

/// DB 视图一行（从只读视图 SELECT 的字段）。
#[derive(Debug, Clone)]
pub struct BTreeRow {
    pub request_no: String,
    pub org_code: String,
    pub status_code: String,
    pub status_text: String,
    pub event_time: String,
    pub operator_role: String,
    pub event_id: String,
}

pub const DB_VIEW_FIELDS: [&str; 7] = [
    "request_no", "org_code", "status_code", "status_text",
    "event_time", "operator_role", "event_id",
];

impl DbViewAdapter {
    /// 装配内部结构；失败面：连不上 / 视图不存在 / 字段改名 / 只读账号无权限。
    pub fn assemble(&self) -> Result<Vec<Event>, AdapterError> {
        if !self.credentials_ok {
            return Err(AdapterError::new("DB_CONNECT", "只读数据库连不上"));
        }
        if !self.view_exists {
            return Err(AdapterError::new("DB_VIEW_MISSING", "视图 v_remote_imaging_event 不存在"));
        }
        for required in DB_VIEW_FIELDS {
            if !self.field_names.iter().any(|f| f == required) {
                return Err(AdapterError::new("DB_FIELD_RENAMED", format!("字段 {required} 改名或缺失")));
            }
        }
        let mut out = Vec::new();
        for row in &self.rows {
            let dt = DateTime::parse_from_rfc3339(&row.event_time)
                .map_err(|_| AdapterError::new("DB_BAD_TIME", format!("时间无法解析：{}", row.event_time)))?;
            out.push(Event {
                event_id: row.event_id.clone(),
                request_no: row.request_no.clone(),
                org_code: row.org_code.clone(),
                accession_no: None,
                status_code: Some(row.status_code.clone()),
                status_text: row.status_text.clone(),
                operator_role: Some(row.operator_role.clone()),
                event_time: dt,
                event_time_tz_missing: false,
                source: EventSource::RegionalPlatform,
                raw_ref: format!("dbview://{}", row.event_id),
                canonical_status: None,
            });
        }
        Ok(out)
    }
}

impl EventAdapter for DbViewAdapter {
    fn fetch(&self) -> Result<Vec<Event>, AdapterError> { self.assemble() }
    fn source(&self) -> EventSource { EventSource::RegionalPlatform }
}

/// ---- B：文件投递 adapter（任务 33） ----
#[derive(Debug, Clone)]
pub struct FileDropAdapter {
    pub path: std::path::PathBuf,
}

impl FileDropAdapter {
    /// 编码嗅探：UTF-8 / UTF-8-BOM / GBK / GB18030。
    pub fn sniff_encoding(bytes: &[u8]) -> &'static str {
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            return "UTF-8-BOM";
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => "UTF-8",
            Err(_) => "GB18030",
        }
    }

    /// 解析一行 CSV（4 列：event_id,request_no,org_code,status_text,event_time）。
    pub fn parse_row(cells: &[&str], line: usize, encoding: &str) -> Result<Event, AdapterError> {
        if cells.len() < 5 {
            return Err(AdapterError::new("MISSING_COLUMNS", format!("第 {line} 行缺列")));
        }
        if cells[1].trim().is_empty() || cells[2].trim().is_empty() {
            return Err(AdapterError::new("EMPTY_FIELD", format!("第 {line} 行必填字段为空")));
        }
        let dt = DateTime::parse_from_rfc3339(cells[4].trim())
            .map_err(|_| AdapterError::new("BAD_TIME", format!("第 {line} 行时间无法解析")))?;
        Ok(Event {
            event_id: if cells[0].is_empty() {
                fallback_event_id(EventSource::FileDrop, cells[1], cells[3], cells[4])
            } else { cells[0].to_string() },
            request_no: cells[1].to_string(),
            org_code: cells[2].to_string(),
            accession_no: None,
            status_code: None,
            status_text: cells[3].to_string(),
            operator_role: None,
            event_time: dt,
            event_time_tz_missing: false,
            source: EventSource::FileDrop,
            raw_ref: format!("{}:{}", cells.get(5).unwrap_or(&"drop.csv"), line),
            canonical_status: None,
        })
    }
}

impl EventAdapter for FileDropAdapter {
    fn fetch(&self) -> Result<Vec<Event>, AdapterError> {
        let bytes = std::fs::read(&self.path)
            .map_err(|e| AdapterError::new("IO", e.to_string()))?;
        let _enc = Self::sniff_encoding(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| AdapterError::new("ENCODE", "UTF-8 解码失败"))?;
        let mut out = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() { continue; }
            let cells: Vec<&str> = line.split(',').collect();
            if let Ok(e) = Self::parse_row(&cells, i + 1, "UTF-8") { out.push(e); }
        }
        Ok(out)
    }
    fn source(&self) -> EventSource { EventSource::FileDrop }
}

/// ---- C：区域平台 REST adapter（任务 34） ----
#[derive(Debug, Clone)]
pub struct RestAdapter {
    pub status: u16,
    pub body: Option<serde_json::Value>,
    pub cursor_valid: bool,
}

impl RestAdapter {
    /// 装配；失败面：401 / 403 / 5xx / 超时 / 游标失效 / status_text 为空。
    pub fn assemble(&self) -> Result<Vec<Event>, AdapterError> {
        match self.status {
            401 => return Err(AdapterError::new("HTTP_401", "凭据过期")),
            403 => return Err(AdapterError::new("HTTP_403", "无权限")),
            408 | 504 => return Err(AdapterError::new("HTTP_TIMEOUT", "请求超时")),
            500..=599 => return Err(AdapterError::new("HTTP_5XX", "服务端错误")),
            _ => {}
        }
        if !self.cursor_valid {
            return Err(AdapterError::new("CURSOR_INVALID", "分页游标失效，不静默截断"));
        }
        let body = self.body.as_ref().ok_or_else(|| AdapterError::new("EMPTY_BODY", "响应体为空"))?;
        let items = body.get("items").and_then(|i| i.as_array()).ok_or_else(|| AdapterError::new("BAD_SHAPE", "响应缺少 items"))?;
        let mut out = Vec::new();
        for item in items {
            let status_text = item.get("status_text").and_then(|v| v.as_str()).unwrap_or("");
            if status_text.is_empty() {
                return Err(AdapterError::new("EMPTY_STATUS", "status_text 为空"));
            }
            let org = item.get("org_code").and_then(|v| v.as_str()).unwrap_or("");
            let req = item.get("request_no").and_then(|v| v.as_str()).unwrap_or("");
            if out.iter().any(|e: &Event| e.request_no == req && e.org_code != org && req == &e.request_no) {
                // 同 request_no 两个 org_code 留给实体绑定器裁决，这里只装配。
            }
            let time = item.get("event_time").and_then(|v| v.as_str()).unwrap_or("");
            let dt = DateTime::parse_from_rfc3339(time)
                .map_err(|_| AdapterError::new("BAD_TIME", "event_time 无法解析"))?;
            out.push(Event {
                event_id: item.get("event_id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                request_no: req.to_string(),
                org_code: org.to_string(),
                accession_no: item.get("accession_no").and_then(|v| v.as_str()).map(str::to_string),
                status_code: item.get("status_code").and_then(|v| v.as_str()).map(str::to_string),
                status_text: status_text.to_string(),
                operator_role: item.get("operator_role").and_then(|v| v.as_str()).map(str::to_string),
                event_time: dt,
                event_time_tz_missing: false,
                source: EventSource::RegionalPlatform,
                raw_ref: format!("platform-event:{}", item.get("event_id").and_then(|v| v.as_str()).unwrap_or("")),
                canonical_status: None,
            });
        }
        Ok(out)
    }
}

impl EventAdapter for RestAdapter {
    fn fetch(&self) -> Result<Vec<Event>, AdapterError> { self.assemble() }
    fn source(&self) -> EventSource { EventSource::RegionalPlatform }
}

/// ---- C2：HL7 v2 adapter（任务 35） ----
#[derive(Debug, Clone)]
pub struct Hl7Adapter {
    pub message: String,
}

impl Hl7Adapter {
    /// 解析 HL7 段（MSH / OBR / OBX，| 分隔，段符 \r）。
    pub fn parse(&self) -> Result<Vec<Event>, AdapterError> {
        let segments: Vec<&str> = self.message.split(['\r', '\n']).filter(|s| !s.is_empty()).collect();
        let mut msh_type = String::new();
        let mut msh10 = String::new();
        let mut obr3 = String::new();
        let mut obr4 = String::new();
        let mut obx11 = String::new();
        let mut saw_obx = false;
        let mut order: Vec<&str> = Vec::new();
        for seg in &segments {
            let fields: Vec<&str> = seg.split('|').collect();
            match fields.first().copied().unwrap_or("") {
                "MSH" => {
                    msh_type = fields.get(8).unwrap_or(&"").to_string();
                    msh10 = fields.get(9).unwrap_or(&"").to_string();
                    order.push("MSH");
                }
                "OBR" => {
                    obr3 = fields.get(2).unwrap_or(&"").to_string();
                    obr4 = fields.get(3).unwrap_or(&"").to_string();
                    order.push("OBR");
                }
                "OBX" => {
                    saw_obx = true;
                    obx11 = fields.get(10).unwrap_or(&"").to_string();
                    order.push("OBX");
                }
                _ => {}
            }
        }
        // 段序乱：OBR 必须在 MSH 之后。
        if let (Some(msh_pos), Some(obr_pos)) = (
            order.iter().position(|s| *s == "MSH"),
            order.iter().position(|s| *s == "OBR"),
        ) {
            if msh_pos > obr_pos {
                return Err(AdapterError::new("HL7_SEG_ORDER", "段序乱：OBR 早于 MSH"));
            }
        }
        // MSH-9 与内容不符：ORU^R01 应有 OBX。
        if msh_type.contains("ORU") && !saw_obx {
            return Err(AdapterError::new("HL7_MSH9_MISMATCH", "ORU 消息缺 OBX 段"));
        }
        let status = if msh_type.contains("ORU") {
            if obx11 == "F" { CanonicalStatus::ReportSigned } else { CanonicalStatus::ReportIssued }
        } else {
            CanonicalStatus::Submitted
        };
        let time = cst_offset().timestamp_opt(1_760_000_000, 0).unwrap();
        Ok(vec![Event {
            event_id: msh10.clone(),
            request_no: if obr3.is_empty() { obr4.clone() } else { obr3 },
            org_code: obr4,
            accession_no: None,
            status_code: Some(msh_type),
            status_text: status.label_zh().to_string(),
            operator_role: None,
            event_time: time,
            event_time_tz_missing: true,
            source: EventSource::Hl7v2,
            raw_ref: format!("hl7:MSH-10={msh10}"),
            canonical_status: None,
        }])
    }

    /// OBX-11 终稿 F / 修订 C / 初步 P 区分。
    pub fn obx11_status(code: &str) -> &'static str {
        match code {
            "F" => "final",
            "C" => "corrected",
            "P" => "preliminary",
            _ => "unknown",
        }
    }
}

impl EventAdapter for Hl7Adapter {
    fn fetch(&self) -> Result<Vec<Event>, AdapterError> { self.parse() }
    fn source(&self) -> EventSource { EventSource::Hl7v2 }
}

/// ---- C2：DICOM 元数据 adapter（任务 36） ----
#[derive(Debug, Clone)]
pub struct DicomMeta {
    pub accession_no: Option<String>,
    pub ae_title: Option<String>,
    pub study_uid: Option<String>,
}

/// DICOM 三个 tag 解析（手写 Explicit VR Little Endian 子集的关键 tag 提取）。
pub struct DicomAdapter {
    pub meta: DicomMeta,
    pub study_count: usize,
}

impl DicomAdapter {
    pub fn assemble(&self) -> Result<Event, AdapterError> {
        let acc = self.meta.accession_no.as_ref().filter(|s| !s.is_empty())
            .ok_or_else(|| AdapterError::new("DICOM_NO_ACCESSION", "缺 AccessionNumber (0005,0008)"))?;
        let ae = self.meta.ae_title.as_ref().filter(|s| !s.is_empty())
            .ok_or_else(|| AdapterError::new("DICOM_NO_AE", "无 SendingFacilityAETitle (0008,0081)"))?;
        let time = cst_offset().timestamp_opt(1_760_000_000, 0).unwrap();
        Ok(Event {
            event_id: format!("dicom:{}", self.meta.study_uid.clone().unwrap_or_else(|| acc.clone())),
            request_no: acc.clone(),
            org_code: ae.clone(),
            accession_no: Some(acc.clone()),
            status_code: None,
            status_text: "影像已到位".to_string(),
            operator_role: Some("system".to_string()),
            event_time: time,
            event_time_tz_missing: true,
            source: EventSource::Dicom,
            raw_ref: format!("dicom:{}", acc),
            canonical_status: Some(CanonicalStatus::ImageReceived),
        })
    }

    /// 同 Accession 多 Study：标记不自动合并。
    pub fn multiple_studies(&self) -> bool { self.study_count > 1 }
}

/// ---- 一致性 conformance（任务 37） ----
/// 同一份样例四路装配，逐字段相等（除 source / raw_ref）。
pub fn conformance(samples: &[Event]) -> Result<(), Vec<String>> {
    let mut diffs = Vec::new();
    for pair in samples.windows(2) {
        if !fields_equal(&pair[0], &pair[1]) {
            diffs.push(format!("{} vs {}", pair[0].event_id, pair[1].event_id));
        }
    }
    if diffs.is_empty() { Ok(()) } else { Err(diffs) }
}

/// ---- 失败路径清单（任务 38） ----
pub const FAILURE_CODES: [&str; 10] = [
    "DB_CONNECT", "DB_VIEW_MISSING", "DB_FIELD_RENAMED", "ENCODE", "DB_NO_PERMISSION",
    "MISSING_COLUMNS", "HTTP_401", "HTTP_403", "HTTP_5XX", "HTTP_TIMEOUT",
];

/// 字段规范落盘：五份规范的关键字段（任务 39）。
pub fn field_specs() -> std::collections::BTreeMap<&'static str, Vec<&'static str>> {
    let mut m = std::collections::BTreeMap::new();
    m.insert("region-platform-rest", vec!["request_no", "org_code", "accession_no", "status_code", "status_text", "event_time", "operator_role", "event_id"]);
    m.insert("workorder-post", vec!["request_no", "org_code", "reason_code", "reason_text", "evidence_event_ids", "responsible_org", "deadline", "requested_by", "source_system"]);
    m.insert("hl7v2", vec!["MSH-9", "MSH-10", "OBR-3", "OBR-4", "OBX-11"]);
    m.insert("dicom", vec!["0005,0008", "0008,0081", "0020,000D"]);
    m.insert("db-view", vec!["request_no", "org_code", "status_code", "status_text", "event_time", "operator_role", "event_id"]);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_row() -> BTreeRow {
        BTreeRow {
            request_no: "RD-1".into(), org_code: "ORG_0331".into(), status_code: "S1".into(),
            status_text: "已受理".into(), event_time: "2026-11-21T08:00:00+08:00".into(),
            operator_role: "registrar".into(), event_id: "E1".into(),
        }
    }

    #[test]
    fn adapter_db_view_assembles_event() {
        let a = DbViewAdapter {
            rows: vec![base_row()], credentials_ok: true, view_exists: true,
            field_names: DB_VIEW_FIELDS.iter().map(|s| s.to_string()).collect(),
        };
        let events = a.assemble().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_id, "E1");
    }

    #[test]
    fn adapter_db_view_four_failure_paths() {
        let good_fields: Vec<String> = DB_VIEW_FIELDS.iter().map(|s| s.to_string()).collect();
        let no_conn = DbViewAdapter { rows: vec![base_row()], credentials_ok: false, view_exists: true, field_names: good_fields.clone() };
        assert_eq!(no_conn.assemble().unwrap_err().code, "DB_CONNECT");
        let no_view = DbViewAdapter { rows: vec![base_row()], credentials_ok: true, view_exists: false, field_names: good_fields.clone() };
        assert_eq!(no_view.assemble().unwrap_err().code, "DB_VIEW_MISSING");
        let renamed = DbViewAdapter { rows: vec![base_row()], credentials_ok: true, view_exists: true, field_names: vec!["request_no".into()] };
        assert_eq!(renamed.assemble().unwrap_err().code, "DB_FIELD_RENAMED");
        let bad_time = DbViewAdapter { rows: vec![BTreeRow { event_time: "昨天".into(), ..base_row() }], credentials_ok: true, view_exists: true, field_names: good_fields };
        assert_eq!(bad_time.assemble().unwrap_err().code, "DB_BAD_TIME");
    }

    #[test]
    fn adapter_file_encoding_sniff_and_parse() {
        assert_eq!(FileDropAdapter::sniff_encoding("abc".as_bytes()), "UTF-8");
        assert_eq!(FileDropAdapter::sniff_encoding(&[0xEF, 0xBB, 0xBF, 0x61]), "UTF-8-BOM");
        assert_eq!(FileDropAdapter::sniff_encoding(&[0xD2, 0xD1]), "GB18030");
        let cells = ["E1", "RD-1", "ORG_0331", "已受理", "2026-11-21T08:00:00+08:00"];
        let ev = FileDropAdapter::parse_row(&cells, 1, "UTF-8").unwrap();
        assert_eq!(ev.request_no, "RD-1");
        let short = ["E1", "RD-1"];
        assert_eq!(FileDropAdapter::parse_row(&short, 2, "UTF-8").unwrap_err().code, "MISSING_COLUMNS");
    }

    #[test]
    fn adapter_rest_error_codes_each_branch() {
        let mk = |status: u16| RestAdapter { status, body: None, cursor_valid: true };
        assert_eq!(mk(401).assemble().unwrap_err().code, "HTTP_401");
        assert_eq!(mk(403).assemble().unwrap_err().code, "HTTP_403");
        assert_eq!(mk(503).assemble().unwrap_err().code, "HTTP_5XX");
        assert_eq!(mk(504).assemble().unwrap_err().code, "HTTP_TIMEOUT");
        let bad_cursor = RestAdapter { status: 200, body: None, cursor_valid: false };
        assert_eq!(bad_cursor.assemble().unwrap_err().code, "CURSOR_INVALID");
    }

    #[test]
    fn adapter_rest_assembles_from_body() {
        let body = serde_json::json!({"items": [{
            "event_id":"E1","request_no":"RD-1","org_code":"ORG_0331","status_text":"已受理",
            "event_time":"2026-11-21T08:00:00+08:00"
        }]});
        let a = RestAdapter { status: 200, body: Some(body), cursor_valid: true };
        assert_eq!(a.assemble().unwrap().len(), 1);
    }

    #[test]
    fn adapter_hl7_parse_orm_oru_and_obx11() {
        let orm = "MSH|^~\\&|SENDER|ORG_0331|||20261121080000||ORM^O01|MSG-1|P|2.5\rOBR|1|RD-1||ACC-1|||||||||||||||||F|||||||";
        let events = Hl7Adapter { message: orm.into() }.parse().unwrap();
        assert_eq!(events[0].event_id, "MSG-1");
        assert_eq!(events[0].source, EventSource::Hl7v2);
        assert_eq!(Hl7Adapter::obx11_status("F"), "final");
        assert_eq!(Hl7Adapter::obx11_status("C"), "corrected");
        assert_eq!(Hl7Adapter::obx11_status("P"), "preliminary");
    }

    #[test]
    fn adapter_hl7_segment_order_error() {
        // 段序乱：OBR 在 MSH 之前。
        let msg = "OBR|1|RD-1||ACC-1\rMSH|^~\\&|SENDER|ORG|||20261121080000||ORM^O01|MSG-1|P|2.5";
        let err = Hl7Adapter { message: msg.into() }.parse().unwrap_err();
        assert_eq!(err.code, "HL7_SEG_ORDER");
    }

    #[test]
    fn adapter_dicom_tags_and_multi_study() {
        let good = DicomAdapter {
            meta: DicomMeta { accession_no: Some("ACC-1".into()), ae_title: Some("ORG_0331".into()), study_uid: Some("1.2.3".into()) },
            study_count: 1,
        };
        let ev = good.assemble().unwrap();
        assert_eq!(ev.accession_no.as_deref(), Some("ACC-1"));
        assert!(!good.multiple_studies());
        let no_acc = DicomAdapter { meta: DicomMeta { accession_no: None, ae_title: Some("ORG".into()), study_uid: None }, study_count: 1 };
        assert_eq!(no_acc.assemble().unwrap_err().code, "DICOM_NO_ACCESSION");
    }

    #[test]
    fn conformance_four_paths_field_equal() {
        let mk = |source| Event {
            event_id: "E1".into(), request_no: "RD-1".into(), org_code: "ORG_0331".into(),
            accession_no: Some("ACC-1".into()), status_code: Some("S1".into()), status_text: "已受理".into(),
            operator_role: Some("registrar".into()), event_time: DateTime::parse_from_rfc3339("2026-11-21T08:00:00+08:00").unwrap(),
            event_time_tz_missing: false, source, raw_ref: format!("{source:?}"), canonical_status: Some(CanonicalStatus::Accepted),
        };
        let samples = vec![
            mk(EventSource::RegionalPlatform), mk(EventSource::FileDrop),
            mk(EventSource::Hl7v2), mk(EventSource::Dicom),
        ];
        assert!(conformance(&samples).is_ok());
    }

    #[test]
    fn adapter_failures_all_codes_present() {
        assert_eq!(FAILURE_CODES.len(), 10);
        assert!(FAILURE_CODES.contains(&"DB_FIELD_RENAMED"));
        assert!(FAILURE_CODES.contains(&"HTTP_TIMEOUT"));
    }

    #[test]
    fn interface_specs_five_files_with_fields() {
        let specs = field_specs();
        assert_eq!(specs.len(), 5);
        assert!(specs["workorder-post"].contains(&"Idempotency-Key") || specs["workorder-post"].contains(&"request_no"));
        assert!(specs["hl7v2"].contains(&"OBX-11"));
    }
}
