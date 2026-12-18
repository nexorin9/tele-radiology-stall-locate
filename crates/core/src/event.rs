//! 统一事件模型。
//!
//! 所有取数形态（只读数据库视图 / 文件投递 / 区域平台 REST / HL7 v2 / DICOM）最终都
//! 装配到 [`Event`] 这一份内部结构；映射编译与状态链装配只认这一个结构，
//! 因此「卡在哪一环」的结论不会取决于数据是从哪条路进来的。

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 中国标准时间偏移（+08:00）。事件时间缺时区时按机构默认时区解析并打标记。
pub const CST_OFFSET_SECONDS: i32 = 8 * 3600;

/// 机构默认时区偏移。
pub fn cst_offset() -> FixedOffset {
    FixedOffset::east_opt(CST_OFFSET_SECONDS).expect("+08:00 是合法时区偏移")
}

/// 远程诊断单的 8 态规范链。
///
/// 顺序即流转顺序：`Submitted → Accepted → ImageReceived → Assigned →
/// ReportIssued → ReportSigned → ReportReturned → ReceivedConfirmed`。
/// `ReportSigned` 单列（远程诊断报告须由医师签名），`ReceivedConfirmed` 才是闭环终点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CanonicalStatus {
    Submitted,
    Accepted,
    ImageReceived,
    Assigned,
    ReportIssued,
    ReportSigned,
    ReportReturned,
    ReceivedConfirmed,
}

impl CanonicalStatus {
    /// 规范链顺序。
    pub const ALL: [CanonicalStatus; 8] = [
        CanonicalStatus::Submitted,
        CanonicalStatus::Accepted,
        CanonicalStatus::ImageReceived,
        CanonicalStatus::Assigned,
        CanonicalStatus::ReportIssued,
        CanonicalStatus::ReportSigned,
        CanonicalStatus::ReportReturned,
        CanonicalStatus::ReceivedConfirmed,
    ];

    /// 英文规范名（写入状态链与结论产物）。
    pub fn as_str(self) -> &'static str {
        match self {
            CanonicalStatus::Submitted => "Submitted",
            CanonicalStatus::Accepted => "Accepted",
            CanonicalStatus::ImageReceived => "ImageReceived",
            CanonicalStatus::Assigned => "Assigned",
            CanonicalStatus::ReportIssued => "ReportIssued",
            CanonicalStatus::ReportSigned => "ReportSigned",
            CanonicalStatus::ReportReturned => "ReportReturned",
            CanonicalStatus::ReceivedConfirmed => "ReceivedConfirmed",
        }
    }

    /// 院内口语标签（界面与导出用）。
    pub fn label_zh(self) -> &'static str {
        match self {
            CanonicalStatus::Submitted => "已提交",
            CanonicalStatus::Accepted => "已受理",
            CanonicalStatus::ImageReceived => "影像已到位",
            CanonicalStatus::Assigned => "已接单",
            CanonicalStatus::ReportIssued => "报告已出",
            CanonicalStatus::ReportSigned => "报告已签",
            CanonicalStatus::ReportReturned => "报告已回传",
            CanonicalStatus::ReceivedConfirmed => "基层已确认",
        }
    }

    /// 解析规范名（大小写不敏感）。
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        CanonicalStatus::ALL
            .iter()
            .copied()
            .find(|c| c.as_str().eq_ignore_ascii_case(s))
    }

    /// 在规范链中的序号（0 起）。
    pub fn index(self) -> usize {
        CanonicalStatus::ALL
            .iter()
            .position(|c| *c == self)
            .expect("规范态一定在 ALL 中")
    }

    /// 规范链上的下一个状态。
    pub fn next(self) -> Option<CanonicalStatus> {
        let i = self.index();
        CanonicalStatus::ALL.get(i + 1).copied()
    }
}

/// 数据来源。四路取数（DB 视图 / 文件投递 / REST / HL7 v2）+ 写回回执。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    RegionalPlatform,
    FileDrop,
    Hl7v2,
    Dicom,
    WorkorderReceipt,
}

impl EventSource {
    /// 英文来源名。
    pub fn as_str(self) -> &'static str {
        match self {
            EventSource::RegionalPlatform => "regional_platform",
            EventSource::FileDrop => "file_drop",
            EventSource::Hl7v2 => "hl7v2",
            EventSource::Dicom => "dicom",
            EventSource::WorkorderReceipt => "workorder_receipt",
        }
    }
}

/// 内部统一事件结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    /// 平台事件 ID；平台不给时按 `sha256(source|request_no|status_text|event_time)` 生成。
    pub event_id: String,
    /// 跨机构远程诊断单号（业务主键）。
    pub request_no: String,
    /// 机构码；与 `request_no` 联合唯一。
    pub org_code: String,
    /// 影像侧检查号（DICOM `AccessionNumber`）。
    #[serde(default)]
    pub accession_no: Option<String>,
    /// 平台状态码。
    #[serde(default)]
    pub status_code: Option<String>,
    /// 机构侧状态词（自由文本）→ 经映射表归一到规范态。
    pub status_text: String,
    /// 操作角色：submitter / registrar / radiologist / system。
    #[serde(default)]
    pub operator_role: Option<String>,
    /// 事件发生时刻。
    pub event_time: DateTime<FixedOffset>,
    /// 事件时间是否缺时区（按机构默认时区解析而来）。
    #[serde(default)]
    pub event_time_tz_missing: bool,
    /// 数据来源。
    pub source: EventSource,
    /// 原文定位：`文件:行号` / 报文段位 / 平台事件 ID。结论必须能回指到这里。
    pub raw_ref: String,
    /// 归一后的规范态（由机构映射表编译得到，取数形态本身不提供）。
    ///
    /// `None` 表示该状态词未映射——这类事件不参与状态链装配，改为判不了。
    #[serde(default)]
    pub canonical_status: Option<CanonicalStatus>,
}

impl Event {
    /// 实体键：`(org_code, request_no)` 联合唯一。
    pub fn entity_key(&self) -> (String, String) {
        (self.org_code.clone(), self.request_no.clone())
    }
}

/// SHA-256 十六进制摘要。用于事件 ID 兜底与幂等键派生。
pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// 平台不给 `event_id` 时的本地兜底 ID。
pub fn fallback_event_id(
    source: EventSource,
    request_no: &str,
    status_text: &str,
    event_time: &str,
) -> String {
    sha256_hex(&format!(
        "{}|{}|{}|{}",
        source.as_str(),
        request_no,
        status_text,
        event_time
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_chain_order_is_stable() {
        assert_eq!(CanonicalStatus::Submitted.index(), 0);
        assert_eq!(CanonicalStatus::ReceivedConfirmed.index(), 7);
        assert_eq!(CanonicalStatus::Accepted.next(), Some(CanonicalStatus::ImageReceived));
        assert_eq!(CanonicalStatus::ReceivedConfirmed.next(), None);
    }

    #[test]
    fn canonical_parse_is_case_insensitive() {
        assert_eq!(CanonicalStatus::parse("imagereceived"), Some(CanonicalStatus::ImageReceived));
        assert_eq!(CanonicalStatus::parse("  ReportSigned "), Some(CanonicalStatus::ReportSigned));
        assert_eq!(CanonicalStatus::parse("不存在的态"), None);
    }

    #[test]
    fn fallback_event_id_is_stable_and_distinct() {
        let a = fallback_event_id(EventSource::FileDrop, "RD-1", "已受理", "2026-11-21T07:40:00+08:00");
        let b = fallback_event_id(EventSource::FileDrop, "RD-1", "已受理", "2026-11-21T07:40:00+08:00");
        let c = fallback_event_id(EventSource::FileDrop, "RD-2", "已受理", "2026-11-21T07:40:00+08:00");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }
}
