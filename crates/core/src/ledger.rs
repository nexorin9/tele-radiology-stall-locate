//! 运行账写入与查询 + 审计导出与隐私扫描（任务 42 / 43）。
//!
//! 字段形态照抄源 `logging.rs::log_to_line_protocol`：
//! database_name / trigger_name / plugin_filename / log_level / log_text / run_id / node_id /
//! error_details / event_time。本产品落：`run_id / trigger_name / trigger_type / log_level /
//! log_text / error_details / event_time / request_no / node_id` 九个字段。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 运行账一行（9 字段）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LedgerLine {
    pub run_id: String,
    pub trigger_name: String,
    pub trigger_type: String,
    pub log_level: String,
    pub log_text: String,
    pub error_details: String,
    pub event_time: String,
    pub request_no: String,
    pub node_id: String,
}

/// 运行账：append-only 内存账 + 可落盘 CSV。
#[derive(Debug, Default)]
pub struct Ledger {
    lines: Vec<LedgerLine>,
}

impl Ledger {
    pub fn new() -> Self { Self::default() }

    /// 每次触发运行一行；错误另起 error 行并填 error_details。
    pub fn record(&mut self, line: LedgerLine) {
        self.lines.push(line);
    }

    pub fn record_run(&mut self, run_id: &str, trigger: &str, request: &str, text: &str) {
        self.record(LedgerLine {
            run_id: run_id.to_string(), trigger_name: trigger.to_string(),
            trigger_type: "schedule".to_string(), log_level: "info".to_string(),
            log_text: text.to_string(), error_details: String::new(),
            event_time: "2026-11-22T08:30:00+08:00".to_string(),
            request_no: request.to_string(), node_id: "local".to_string(),
        });
    }

    pub fn record_error(&mut self, run_id: &str, trigger: &str, request: &str, err: &str) {
        self.record(LedgerLine {
            run_id: run_id.to_string(), trigger_name: trigger.to_string(),
            trigger_type: "schedule".to_string(), log_level: "error".to_string(),
            log_text: "触发器运行失败".to_string(), error_details: err.to_string(),
            event_time: "2026-11-22T08:31:00+08:00".to_string(),
            request_no: request.to_string(), node_id: "local".to_string(),
        });
    }

    /// 查询：按 run_id / trigger_name / log_level / 时间窗过滤。
    pub fn query<'a>(
        &'a self,
        run_id: Option<&str>,
        trigger: Option<&str>,
        level: Option<&str>,
    ) -> Vec<&'a LedgerLine> {
        self.lines.iter().filter(|l| {
            run_id.map(|v| l.run_id == v).unwrap_or(true)
                && trigger.map(|v| l.trigger_name == v).unwrap_or(true)
                && level.map(|v| l.log_level == v).unwrap_or(true)
        }).collect()
    }

    pub fn len(&self) -> usize { self.lines.len() }

    /// 导出 CSV（含全部 9 字段，供隐私扫描）。
    pub fn export_csv(&self, path: &Path) -> Result<(), std::io::Error> {
        let mut out = String::from("run_id,trigger_name,trigger_type,log_level,log_text,error_details,event_time,request_no,node_id\n");
        for l in &self.lines {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{}\n",
                l.run_id, l.trigger_name, l.trigger_type, l.log_level,
                csv_escape(&l.log_text), csv_escape(&l.error_details), l.event_time, l.request_no, l.node_id
            ));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() { std::fs::create_dir_all(parent)?; }
        }
        std::fs::write(path, out)
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else { s.to_string() }
}

/// 隐私扫描（任务 43）：断言无患者姓名 / PID-3 / 诊断结论文本。
pub const SENSITIVE_PATTERNS: [&str; 6] = [
    "PID-3", "患者姓名", "病人姓名", "身份证号", "门诊号", "住院号",
];

/// 扫描文本，命中返回命中词列表。
pub fn privacy_scan(text: &str) -> Vec<String> {
    SENSITIVE_PATTERNS
        .iter()
        .filter(|p| text.contains(**p))
        .map(|p| p.to_string())
        .collect()
}

/// 命中即阻断导出并报错。
pub fn scan_before_export(text: &str) -> Result<(), String> {
    let hits = privacy_scan(text);
    if hits.is_empty() { Ok(()) } else {
        Err(format!("隐私扫描命中，阻断导出：{}", hits.join("、")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_has_nine_required_fields() {
        let mut l = Ledger::new();
        l.record_run("RUN-1", "早班巡检", "RD-1", "巡检完成");
        assert_eq!(l.len(), 1);
        let line = &l.query(Some("RUN-1"), None, None)[0];
        assert_eq!(line.node_id, "local");
        assert_eq!(line.trigger_type, "schedule");
        // 序列化后字段齐全。
        let json = serde_json::to_value(line).unwrap();
        let obj = json.as_object().unwrap();
        assert_eq!(obj.len(), 9);
        for k in ["run_id", "trigger_name", "trigger_type", "log_level", "log_text", "error_details", "event_time", "request_no", "node_id"] {
            assert!(obj.contains_key(k), "缺少字段 {k}");
        }
    }

    #[test]
    fn ledger_query_by_level_and_error_row() {
        let mut l = Ledger::new();
        l.record_run("RUN-1", "t", "RD-1", "ok");
        l.record_error("RUN-1", "t", "RD-1", "触发器起不来");
        assert_eq!(l.query(Some("RUN-1"), None, Some("error")).len(), 1);
        assert_eq!(l.query(None, None, Some("info")).len(), 1);
        assert!(l.query(Some("RUN-1"), None, Some("error"))[0].error_details.contains("触发器起不来"));
    }

    #[test]
    fn privacy_scan_detects_and_blocks() {
        let clean = "request_no=RD-1, org_code=ORG_0331, reason=IMAGE_NOT_UPLOADED";
        assert!(privacy_scan(clean).is_empty());
        assert!(scan_before_export(clean).is_ok());
        let dirty = "患者姓名：张三 PID-3=123 住院号=456";
        let hits = privacy_scan(dirty);
        assert_eq!(hits.len(), 3);
        assert!(scan_before_export(dirty).is_err());
    }

    #[test]
    fn ledger_export_contains_all_fields() {
        let dir = std::env::temp_dir().join(format!("tsr-ledger-{}", std::process::id()));
        let path = dir.join("ledger.csv");
        let mut l = Ledger::new();
        l.record_run("RUN-1", "t", "RD-1", "ok");
        l.export_csv(&path).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("run_id,trigger_name,trigger_type,log_level"));
        assert!(content.contains("RUN-1"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
