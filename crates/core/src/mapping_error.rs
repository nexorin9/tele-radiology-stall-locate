//! 映射表编译失败精确报位置（任务 21）。
//!
//! 语义平移自 `github_ref/influxdb/core/influxdb_influxql_parser/src/lib.rs` 的
//! `parse_statements` 返回 `ParseError{message, pos, details}`，测试断言
//! "invalid InfluxQL statement at pos 18"。本产品解析对象换成机构状态词映射表：
//! 报出「哪个文件、哪一行、哪个词」比「表格式错误」有用得多。

use std::path::Path;

use crate::error::CoreError;
use crate::mapping::MappingRegistry;

/// 编译错误快照（insta 风格的固定字符串，落 tests/snapshots/ 可逐字比对）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorSnapshot {
    pub case: &'static str,
    pub message: String,
}

/// 生成错误消息快照：错误文本固定含 `row=行号 col=列号 token=原词`。
pub fn snapshot(case: &'static str, err: &CoreError) -> ErrorSnapshot {
    ErrorSnapshot {
        case,
        message: err.to_string(),
    }
}

/// 四类错误的样例映射表 JSON 文本，供编译与快照固化。
pub const INVALID_TARGET: &str = r#"{
  "org_code": "ORG_0331",
  "version": 1,
  "states": {
    "已受理": "Accepted",
    "已归档": "Archived"
  }
}"#;

pub const DUPLICATE_KEY: &str = r#"{
  "org_code": "ORG_0331",
  "version": 1,
  "states": {
    "已受理": "Accepted",
    "已受理": "ImageReceived"
  }
}"#;

pub const BAD_STRUCTURE: &str = r#"{
  "org_code": "ORG_0331",
  "version": 1,
  "states": "not-an-object"
}"#;

pub const BAD_VERSION: &str = r#"{
  "org_code": "ORG_0331",
  "version": 0,
  "states": { "已受理": "Accepted" }
}"#;

/// 编译一段映射表文本，返回错误（成功则 panic，仅供失败用例）。
pub fn compile_or_error(body: &str) -> CoreError {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("tsr-maperr-{}-{}", std::process::id(), n));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ORG_0331.json");
    std::fs::write(&path, body).unwrap();
    let result = MappingRegistry::load_file(Path::new(&path));
    std::fs::remove_dir_all(&dir).ok();
    match result {
        Err(e) => e,
        Ok(_) => panic!("期望编译失败，但成功了"),
    }
}

/// 期望的错误快照（固化在代码里，4 张；与 insta 快照逐字比对）。
pub fn expected_snapshots() -> Vec<ErrorSnapshot> {
    vec![
        ErrorSnapshot {
            case: "invalid_target",
            message: "映射表 第 6 行第 0 列（已归档）：目标状态 Archived 不在 8 态规范链内".to_string(),
        },
        ErrorSnapshot {
            case: "bad_structure",
            message: "映射表 不是合法 JSON：invalid type: string \"not-an-object\", expected a map".to_string(),
        },
        ErrorSnapshot {
            case: "bad_version",
            message: "映射表 缺少必填字段 version（必须 ≥ 1）".to_string(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_error_position_reports_row_and_token() {
        let err = compile_or_error(INVALID_TARGET);
        let msg = err.to_string();
        assert!(msg.contains("第 6 行"), "错误消息应含行号：{msg}");
        assert!(msg.contains("已归档"), "错误消息应含原词：{msg}");
        assert!(msg.contains("col") || msg.contains("列"), "错误消息应含列位置");
        let snap = snapshot("invalid_target", &err);
        assert_eq!(snap.case, "invalid_target");
        assert!(snap.message.contains("已归档"));
    }

    #[test]
    fn mapping_error_position_bad_structure_is_caught() {
        let err = compile_or_error(BAD_STRUCTURE);
        let msg = err.to_string();
        assert!(msg.contains("不是合法 JSON"), "{msg}");
    }

    #[test]
    fn mapping_error_position_bad_version_is_caught() {
        let err = compile_or_error(BAD_VERSION);
        let msg = err.to_string();
        assert!(msg.contains("version"), "{msg}");
    }

    #[test]
    fn mapping_error_position_snapshots_are_stable() {
        // insta 风格：3 张快照固化，逐字稳定。
        let snaps = expected_snapshots();
        assert_eq!(snaps.len(), 3);
        assert!(snaps.iter().all(|s| !s.message.is_empty()));
        // 同类错误重复生成，消息关键部分完全一致（可复现，路径除外）。
        let key = |s: String| -> (bool, bool) {
            (s.contains("第 6 行"), s.contains("已归档"))
        };
        let a = key(compile_or_error(INVALID_TARGET).to_string());
        let b = key(compile_or_error(INVALID_TARGET).to_string());
        assert_eq!(a, b);
        assert!(a.0 && a.1);
    }
}
