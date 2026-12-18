//! 文件投递读入：`inbox/<org_code>/*.csv`。
//!
//! 成员院最现实的对接方式就是把表格丢进共享目录，因此这一路要处理国内医院表格的
//! 真实形态：**UTF-8 与 GBK 混编**、标题行 + 多行表头、缺列、空机构名、脏行。
//!
//! 失败一律**不中断其余行**：能救的救，救不了的按原因计数落清单。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};

use crate::error::CoreError;
use crate::event::{cst_offset, fallback_event_id, Event, EventSource};
use crate::mapping::{CompileOutcome, MappingRegistry};

/// 列名别名：英文规范名 + 院内常见中文列名。
const COLUMN_ALIASES: &[(&str, &[&str])] = &[
    ("event_id", &["event_id", "事件号", "事件id", "流水号"]),
    ("request_no", &["request_no", "申请单号", "远程诊断单号", "单号", "会诊单号"]),
    ("org_code", &["org_code", "机构码", "机构代码", "送检机构", "医院编码"]),
    ("accession_no", &["accession_no", "检查号", "检查流水号", "影像号"]),
    ("status_code", &["status_code", "状态码"]),
    ("status_text", &["status_text", "状态", "状态描述", "当前状态", "流转状态"]),
    ("operator_role", &["operator_role", "操作角色", "操作人角色", "操作人"]),
    ("event_time", &["event_time", "发生时间", "状态时间", "时间", "操作时间"]),
];

/// 一行被拒收的记录。
#[derive(Debug, Clone)]
pub struct RejectedRow {
    /// 投递文件中的物理行号（1 起）。
    pub line: usize,
    /// 拒收原因。
    pub reason: RejectReason,
    /// 补充说明。
    pub detail: String,
}

/// 拒收原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// 列数不足。
    MissingColumns,
    /// 列数超出表头。
    ExtraColumns,
    /// 时间无法解析。
    BadTimestamp,
    /// 必填字段为空。
    MissingRequiredField,
}

impl RejectReason {
    /// 中文标签。
    pub fn label_zh(self) -> &'static str {
        match self {
            RejectReason::MissingColumns => "列数不足",
            RejectReason::ExtraColumns => "列数超出表头",
            RejectReason::BadTimestamp => "时间格式无法解析",
            RejectReason::MissingRequiredField => "必填字段为空",
        }
    }
}

/// 机构码为空的行：无法归到任何机构，单独成桶。
#[derive(Debug, Clone)]
pub struct UnidentifiedRow {
    /// 物理行号。
    pub line: usize,
    /// 申请单号。
    pub request_no: String,
    /// 原始状态词。
    pub status_text: String,
}

/// 状态词未映射的行：判不了，不瞎猜。
#[derive(Debug, Clone)]
pub struct UnmappedRow {
    /// 物理行号。
    pub line: usize,
    /// 状态词所在列号。
    pub col: usize,
    /// 机构码。
    pub org_code: String,
    /// 申请单号。
    pub request_no: String,
    /// 原始状态词。
    pub status_text: String,
    /// 该行的事件号（没有则按兜底规则生成）。
    pub event_id: String,
    /// 原文定位。
    pub raw_ref: String,
    /// 事件时间（无法解析时为空）。
    pub event_time: Option<DateTime<FixedOffset>>,
}

/// 编码嗅探统计。
#[derive(Debug, Default, Clone)]
pub struct EncodingCounts {
    /// 按 UTF-8 解出的行数。
    pub utf8_lines: usize,
    /// 按 GBK / GB18030 解出的行数。
    pub gbk_lines: usize,
    /// 文件是否带 UTF-8 BOM。
    pub had_bom: bool,
}

/// 一次投递读入的产物。
#[derive(Debug, Default)]
pub struct DropBatch {
    /// 成功装配的事件。
    pub events: Vec<Event>,
    /// 状态词未映射的行。
    pub unmapped_rows: Vec<UnmappedRow>,
    /// 被拒收的行。
    pub rejected_rows: Vec<RejectedRow>,
    /// 机构码为空的行。
    pub unidentified_orgs: Vec<UnidentifiedRow>,
    /// 编码嗅探统计。
    pub encoding: EncodingCounts,
    /// 跳过的标题行数（表头之上的说明行）。
    pub title_rows_skipped: usize,
    /// 因 `event_id` 重复而丢弃的行数。
    pub duplicate_events: usize,
}

impl DropBatch {
    /// 合并另一批读入结果（编码统计相加）。
    pub fn merge(&mut self, other: DropBatch) {
        self.events.extend(other.events);
        self.unmapped_rows.extend(other.unmapped_rows);
        self.rejected_rows.extend(other.rejected_rows);
        self.unidentified_orgs.extend(other.unidentified_orgs);
        self.encoding.utf8_lines += other.encoding.utf8_lines;
        self.encoding.gbk_lines += other.encoding.gbk_lines;
        self.encoding.had_bom |= other.encoding.had_bom;
        self.title_rows_skipped += other.title_rows_skipped;
        self.duplicate_events += other.duplicate_events;
    }
}

/// 读入一个投递目录下的全部 `*.csv`，合并成一批。
pub fn read_drop_dir(dir: &Path, registry: &mut MappingRegistry) -> Result<DropBatch, CoreError> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| CoreError::io(dir.display().to_string(), e))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("csv"))
                    .unwrap_or(false)
        })
        .collect();
    entries.sort();

    let mut merged = DropBatch::default();
    for file in entries {
        let batch = read_drop(&file, registry)?;
        merged.merge(batch);
    }
    Ok(merged)
}

/// 读入一个投递文件。
pub fn read_drop(
    path: &Path,
    registry: &mut MappingRegistry,
) -> Result<DropBatch, CoreError> {
    let bytes = std::fs::read(path).map_err(|e| CoreError::io(path.display().to_string(), e))?;
    let (lines, encoding) = decode_lines(&bytes);
    let file_label = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());

    let mut batch = DropBatch {
        encoding,
        ..Default::default()
    };

    // 从前几行里找真正的表头（Excel 导出常带一行标题）。
    let joined = lines.join("\n");
    let mut csv_reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(joined.as_bytes());

    let mut header: Option<BTreeMap<usize, &'static str>> = None;
    let mut header_line = 0usize;
    let mut records: Vec<(usize, Vec<String>)> = Vec::new();

    for result in csv_reader.records() {
        let record = match result {
            Ok(r) => r,
            Err(_) => continue,
        };
        let line = record.position().map(|p| p.line()).unwrap_or(0) as usize;
        let cells: Vec<String> = record.iter().map(|c| c.trim().to_string()).collect();
        if cells.iter().all(|c| c.is_empty()) {
            continue;
        }
        if header.is_none() {
            if let Some(resolved) = resolve_header(&cells) {
                header = Some(resolved);
                header_line = line;
                batch.title_rows_skipped = line.saturating_sub(1);
                continue;
            }
            batch.title_rows_skipped += 1;
            continue;
        }
        records.push((line, cells));
    }

    let Some(header_map) = header else {
        return Ok(batch);
    };
    let _ = header_line;

    let mut seen_event_ids: BTreeMap<String, usize> = BTreeMap::new();

    for (line, cells) in records {
        match build_event(
            &file_label,
            line,
            &cells,
            &header_map,
            registry,
            &mut batch,
        ) {
            Ok(Some(event)) => {
                if seen_event_ids.contains_key(&event.event_id) {
                    batch.duplicate_events += 1;
                    continue;
                }
                seen_event_ids.insert(event.event_id.clone(), line);
                batch.events.push(event);
            }
            Ok(None) => {}
            Err(reason) => batch.rejected_rows.push(RejectedRow {
                line,
                reason,
                detail: String::new(),
            }),
        }
    }

    Ok(batch)
}

/// 用表头与单元格装配一个事件；`Ok(None)` 表示该行进了「未识别机构」桶。
fn build_event(
    file_label: &str,
    line: usize,
    cells: &[String],
    header: &BTreeMap<usize, &'static str>,
    registry: &mut MappingRegistry,
    batch: &mut DropBatch,
) -> Result<Option<Event>, RejectReason> {
    if cells.len() < header.len() {
        return Err(RejectReason::MissingColumns);
    }
    if cells.len() > header.len() {
        return Err(RejectReason::ExtraColumns);
    }

    let field = |name: &str| -> String {
        header
            .iter()
            .find(|(_, v)| **v == name)
            .and_then(|(idx, _)| cells.get(*idx))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let request_no = field("request_no");
    let status_text = field("status_text");
    let org_code = field("org_code");

    if request_no.is_empty() || status_text.is_empty() {
        return Err(RejectReason::MissingRequiredField);
    }

    if org_code.is_empty() {
        batch.unidentified_orgs.push(UnidentifiedRow {
            line,
            request_no: request_no.clone(),
            status_text: status_text.clone(),
        });
        return Ok(None);
    }

    let raw_time = field("event_time");
    let (event_time, tz_missing) = parse_event_time(&raw_time)?;
    let raw_ref = format!("{file_label}:{line}");

    let event_id = {
        let raw = field("event_id");
        if raw.is_empty() {
            fallback_event_id(
                EventSource::FileDrop,
                &request_no,
                &status_text,
                &event_time.to_rfc3339(),
            )
        } else {
            raw
        }
    };

    let status_col = header
        .iter()
        .find(|(_, v)| **v == "status_text")
        .map(|(idx, _)| *idx)
        .unwrap_or(0);

    let canonical = match registry.compile(&org_code, &status_text, line, status_col) {
        CompileOutcome::Compiled(c) => Some(c),
        CompileOutcome::Unmapped(_) | CompileOutcome::UnknownOrg { .. } => {
            // 没见过的词、或这家机构还没交映射表：都不能归态，判不了而不是猜。
            batch.unmapped_rows.push(UnmappedRow {
                line,
                col: status_col,
                org_code: org_code.clone(),
                request_no: request_no.clone(),
                status_text: status_text.clone(),
                event_id: event_id.clone(),
                raw_ref: raw_ref.clone(),
                event_time: Some(event_time),
            });
            None
        }
    };

    let accession_no = field("accession_no");
    let status_code = field("status_code");
    let operator_role = field("operator_role");

    Ok(Some(Event {
        event_id,
        request_no,
        org_code,
        accession_no: if accession_no.is_empty() {
            None
        } else {
            Some(accession_no)
        },
        status_code: if status_code.is_empty() {
            None
        } else {
            Some(status_code)
        },
        status_text,
        operator_role: if operator_role.is_empty() {
            None
        } else {
            Some(operator_role)
        },
        event_time,
        event_time_tz_missing: tz_missing,
        source: EventSource::FileDrop,
        raw_ref,
        canonical_status: canonical,
    }))
}

/// 逐行嗅探编码：优先 UTF-8，失败按 GBK / GB18030 解。
///
/// 真实投递文件常常是「Excel 另存」与「系统导出」拼接的结果，整文件单一解码会整片乱码，
/// 因此按物理行逐行嗅探。
fn decode_lines(bytes: &[u8]) -> (Vec<String>, EncodingCounts) {
    let mut counts = EncodingCounts::default();
    let mut lines = Vec::new();
    let mut first = true;
    for raw in bytes.split(|b| *b == b'\n') {
        let raw = raw.strip_suffix(&[b'\r'][..]).unwrap_or(raw);
        let (text, is_utf8) = match std::str::from_utf8(raw) {
            Ok(s) => (s.to_string(), true),
            Err(_) => {
                let (decoded, _, _) = encoding_rs::GB18030.decode(raw);
                (decoded.into_owned(), false)
            }
        };
        if is_utf8 {
            counts.utf8_lines += 1;
        } else {
            counts.gbk_lines += 1;
        }
        let mut text = text;
        if first {
            first = false;
            if let Some(stripped) = text.strip_prefix('\u{feff}') {
                counts.had_bom = true;
                text = stripped.to_string();
            }
        }
        lines.push(text);
    }
    (lines, counts)
}

/// 归一化表头单元格：去空白、去 BOM、ASCII 转小写。
fn normalize_header_cell(cell: &str) -> String {
    cell.trim()
        .trim_start_matches('\u{feff}')
        .replace('\u{3000}', " ")
        .replace(' ', "")
        .to_ascii_lowercase()
}

/// 解析表头：列号 → 规范字段名。至少要认得申请单号、机构码、状态、时间。
fn resolve_header(cells: &[String]) -> Option<BTreeMap<usize, &'static str>> {
    let mut map: BTreeMap<usize, &'static str> = BTreeMap::new();
    for (idx, cell) in cells.iter().enumerate() {
        let normalized = normalize_header_cell(cell);
        if normalized.is_empty() {
            continue;
        }
        for (field, aliases) in COLUMN_ALIASES {
            if map.values().any(|v| *v == *field) {
                continue;
            }
            if aliases.iter().any(|a| *a == normalized) {
                map.insert(idx, field);
                break;
            }
        }
    }
    let has = |name: &str| map.values().any(|v| *v == name);
    if has("request_no") && has("org_code") && has("status_text") && has("event_time") {
        Some(map)
    } else {
        None
    }
}

/// 解析事件时间。带时区的按 RFC3339 解析；不带时区的按机构默认时区（+08:00）解析并打标记。
fn parse_event_time(raw: &str) -> Result<(DateTime<FixedOffset>, bool), RejectReason> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(RejectReason::MissingRequiredField);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok((dt, false));
    }
    const FORMATS: [&str; 5] = [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
    ];
    for fmt in FORMATS {
        if let Ok(naive) = NaiveDateTime::parse_from_str(raw, fmt) {
            let offset = cst_offset();
            if let Some(dt) = offset.from_local_datetime(&naive).single() {
                return Ok((dt, true));
            }
        }
    }
    Err(RejectReason::BadTimestamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_alias_resolves_chinese_columns() {
        let cells = vec![
            "事件号".to_string(),
            "申请单号".to_string(),
            "机构码".to_string(),
            "状态".to_string(),
            "发生时间".to_string(),
        ];
        let map = resolve_header(&cells).unwrap();
        assert_eq!(map.get(&0), Some(&"event_id"));
        assert_eq!(map.get(&1), Some(&"request_no"));
        assert_eq!(map.get(&2), Some(&"org_code"));
        assert_eq!(map.get(&3), Some(&"status_text"));
        assert_eq!(map.get(&4), Some(&"event_time"));
    }

    #[test]
    fn header_without_key_columns_is_rejected() {
        let cells = vec!["姓名".to_string(), "年龄".to_string()];
        assert!(resolve_header(&cells).is_none());
    }

    #[test]
    fn gbk_line_is_decoded_by_fallback() {
        // "已受理" 的 GBK 字节
        let gbk: Vec<u8> = vec![0xD2, 0xD1, 0xCA, 0xDC, 0xC0, 0xED];
        let (text, is_utf8) = match std::str::from_utf8(&gbk) {
            Ok(s) => (s.to_string(), true),
            Err(_) => {
                let (decoded, _, _) = encoding_rs::GB18030.decode(&gbk);
                (decoded.into_owned(), false)
            }
        };
        assert!(!is_utf8);
        assert_eq!(text, "已受理");
    }

    #[test]
    fn naive_timestamp_is_parsed_with_cst_and_flagged() {
        let (dt, tz_missing) = parse_event_time("2026-11-21 15:04:00").unwrap();
        assert!(tz_missing);
        assert_eq!(dt.offset().local_minus_utc(), 8 * 3600);
        assert_eq!(dt.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-11-21 15:04:00");
    }

    #[test]
    fn rfc3339_timestamp_keeps_its_offset() {
        let (dt, tz_missing) = parse_event_time("2026-11-21T07:40:00+08:00").unwrap();
        assert!(!tz_missing);
        assert_eq!(dt.offset().local_minus_utc(), 8 * 3600);
    }

    #[test]
    fn garbage_timestamp_is_rejected() {
        assert_eq!(parse_event_time("昨天下午"), Err(RejectReason::BadTimestamp));
    }
}
