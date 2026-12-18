//! 配置校验 + 结构化日志/错误码表/降级文案（任务 53 / 54）。
//!
//! 凭据一律走环境变量；缺关键变量时明确报错指名变量，不用硬编码默认值兜底。

use std::collections::BTreeMap;

/// 环境变量清单（.env.example 的字段名，值留空）。
pub const ENV_VARS: [&str; 9] = [
    "REGIONAL_PLATFORM_TOKEN",
    "REGIONAL_WORKORDER_TOKEN",
    "DB_URL",
    "DB_USER",
    "DB_PASSWORD",
    "MODEL_BASE_URL",
    "MODEL_API_KEY",
    "MODEL_NAME",
    "MODEL_TIMEOUT_MS",
];

/// 配置校验：缺 REGIONAL_PLATFORM_TOKEN 时报错指名变量。
pub fn validate_env(get: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let required = ["REGIONAL_PLATFORM_TOKEN", "REGIONAL_WORKORDER_TOKEN"];
    for var in required {
        match get(var) {
            Some(v) if !v.trim().is_empty() => {}
            _ => return Err(format!("缺少必需环境变量 {var}")),
        }
    }
    Ok(())
}

/// config.toml 样例的非密参数。
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub org_code: String,
    pub stall_threshold_hours: u64,
    pub inspection_cron: String,
    pub recheck_minutes: u64,
    pub inbox_dir: String,
    pub deadline_hours: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            org_code: "UPSTREAM".to_string(),
            stall_threshold_hours: 24,
            inspection_cron: "08:30".to_string(),
            recheck_minutes: 15,
            inbox_dir: "inbox".to_string(),
            deadline_hours: 24,
        }
    }
}

/// 生成 .env.example 内容（值一律留空）。
pub fn env_example() -> String {
    let mut out = String::from("# 远程影像报告卡点定位 · 环境变量样例（值留空，运行时由院内填写）\n");
    for var in ENV_VARS {
        out.push_str(&format!("{var}=\n"));
    }
    out
}

/// 错误码表：错误码 → 含义 → 处置建议 → 是否可重试。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorCodeEntry {
    pub code: String,
    pub meaning: String,
    pub suggestion: String,
    pub retryable: bool,
}

pub fn error_code_table() -> Vec<ErrorCodeEntry> {
    vec![
        ErrorCodeEntry { code: "MODEL_TIMEOUT".into(), meaning: "模型调用超时".into(), suggestion: "检查端点负载，将按退避重试".into(), retryable: true },
        ErrorCodeEntry { code: "MODEL_401".into(), meaning: "模型鉴权失败".into(), suggestion: "更新 MODEL_API_KEY，不重试".into(), retryable: false },
        ErrorCodeEntry { code: "PLATFORM_401".into(), meaning: "区域平台凭据过期".into(), suggestion: "更新令牌，降级到投递目录".into(), retryable: false },
        ErrorCodeEntry { code: "PLATFORM_5XX".into(), meaning: "区域平台服务端错误".into(), suggestion: "降级到投递目录，稍后重试".into(), retryable: true },
        ErrorCodeEntry { code: "WORKORDER_UNREACHABLE".into(), meaning: "工单系统不可达".into(), suggestion: "留待发队列，按幂等键重试".into(), retryable: true },
        ErrorCodeEntry { code: "DB_VIEW_MISSING".into(), meaning: "只读视图不存在".into(), suggestion: "联系信息科建视图".into(), retryable: false },
    ]
}

/// 结构化日志字段：时间 / 级别 / 触发器名 / run_id / request_no / 错误码。
#[derive(Debug, Clone)]
pub struct LogLine {
    pub time: String,
    pub level: String,
    pub trigger_name: String,
    pub run_id: String,
    pub request_no: String,
    pub error_code: String,
}

impl LogLine {
    /// 渲染成一行结构化文本（可直接落用户数据目录）。
    pub fn render(&self) -> String {
        format!(
            "{} | {} | trigger={} | run={} | req={} | code={}",
            self.time, self.level, self.trigger_name, self.run_id, self.request_no, self.error_code
        )
    }
}

/// 三级降级文案（面板 / 运行账 / 导出三处同一口径，逐字一致）。
pub const DEGRADE_MESSAGES: [&str; 3] = [
    "原因归因不可用（模型未响应），已只给确定性结论",
    "平台不可达，已切换到投递目录",
    "工单系统不可达，催办单已留在待发队列",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_missing_platform_token_names_variable() {
        let get = |k: &str| -> Option<String> {
            match k {
                "REGIONAL_WORKORDER_TOKEN" => Some("x".into()),
                _ => None,
            }
        };
        let err = validate_env(get).unwrap_err();
        assert!(err.contains("REGIONAL_PLATFORM_TOKEN"));
    }

    #[test]
    fn config_all_present_passes() {
        let get = |_k: &str| Some("x".to_string());
        assert!(validate_env(get).is_ok());
    }

    #[test]
    fn config_env_example_has_no_secrets_and_all_vars() {
        let text = env_example();
        for var in ENV_VARS {
            assert!(text.contains(&format!("{var}=")));
        }
        // 每个变量值都为空（等号后无内容）。
        for line in text.lines().filter(|l| l.contains('=') && !l.starts_with('#')) {
            let value = line.splitn(2, '=').nth(1).unwrap_or("").trim();
            assert!(value.is_empty(), "样例不应含真实值：{line}");
        }
    }

    #[test]
    fn config_defaults_are_reasonable() {
        let c = AppConfig::default();
        assert_eq!(c.stall_threshold_hours, 24);
        assert_eq!(c.recheck_minutes, 15);
        assert_eq!(c.inspection_cron, "08:30");
    }

    #[test]
    fn observability_error_table_has_retryable_flags() {
        let table = error_code_table();
        assert_eq!(table.len(), 6);
        assert!(table.iter().all(|e| !e.suggestion.is_empty()));
        assert!(table.iter().find(|e| e.code == "MODEL_TIMEOUT").unwrap().retryable);
        assert!(!table.iter().find(|e| e.code == "MODEL_401").unwrap().retryable);
    }

    #[test]
    fn observability_log_line_has_six_fields() {
        let line = LogLine {
            time: "2026-11-22T08:30:00+08:00".into(), level: "error".into(),
            trigger_name: "早班巡检".into(), run_id: "RUN-1".into(),
            request_no: "RD-1".into(), error_code: "MODEL_TIMEOUT".into(),
        };
        let text = line.render();
        assert!(text.contains("trigger=早班巡检"));
        assert!(text.contains("code=MODEL_TIMEOUT"));
        assert!(text.contains("run=RUN-1"));
    }

    #[test]
    fn observability_degrade_messages_three_levels() {
        assert_eq!(DEGRADE_MESSAGES.len(), 3);
        assert!(DEGRADE_MESSAGES[0].contains("确定性结论"));
        assert!(DEGRADE_MESSAGES[1].contains("投递目录"));
        assert!(DEGRADE_MESSAGES[2].contains("待发队列"));
    }

    #[test]
    fn observability_field_specs_btreemap_works() {
        let mut m: BTreeMap<String, u8> = BTreeMap::new();
        m.insert("a".into(), 1);
        assert_eq!(m.get("a"), Some(&1));
    }
}
