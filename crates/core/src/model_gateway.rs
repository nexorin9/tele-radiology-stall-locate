//! 单一 ModelGateway（OpenAI-compatible）+ 结构化输出契约（任务 10 / 29 / 30）。
//!
//! `ai_role = core`：模型只负责把机构侧自由文本与数字错误码归并到封闭原因类目表，
//! 并抽出责任机构、下一步与证据句。其余 6 项（断点 / 停留 / 唯一键冲突 / 阈值分级 /
//! 幂等键 / 写回与回执解析）全是确定性规则，模型不得触碰。协议只选 OpenAI-compatible。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 封闭原因类目表（11 类，来自 spec.md §2）。
pub const REASON_CODES: [&str; 11] = [
    "IMAGE_NOT_UPLOADED",
    "NO_ASSIGNMENT",
    "READ_NOT_STARTED",
    "REPORT_NOT_ISSUED",
    "REPORT_UNSIGNED",
    "REPORT_NOT_RETURNED",
    "RECEIPT_NOT_CONFIRMED",
    "AMBIGUOUS_ENTITY",
    "DUPLICATE_SUBMISSION",
    "DATA_GAP",
    "UNKNOWN",
];

/// 模型配置（全部环境变量，缺关键项报错指名变量，不硬编码兜底）。
#[derive(Debug, Clone)]
pub struct ModelConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout_ms: u64,
    pub max_retries: u32,
}

/// 配置缺项错误。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("缺少必需环境变量 {0}")]
    MissingEnv(&'static str),
}

impl ModelConfig {
    /// 从环境变量加载；缺 `MODEL_BASE_URL` / `MODEL_API_KEY` 明确报错指名变量。
    pub fn from_env() -> Result<Self, ConfigError> {
        let base_url = std::env::var("MODEL_BASE_URL")
            .map_err(|_| ConfigError::MissingEnv("MODEL_BASE_URL"))?;
        let api_key = std::env::var("MODEL_API_KEY")
            .map_err(|_| ConfigError::MissingEnv("MODEL_API_KEY"))?;
        Ok(Self {
            base_url,
            api_key,
            model: std::env::var("MODEL_NAME").unwrap_or_else(|_| "default".to_string()),
            timeout_ms: std::env::var("MODEL_TIMEOUT_MS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(20000),
            max_retries: std::env::var("MODEL_MAX_RETRIES")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(2),
        })
    }

    /// 显式构造（测试与本地协议替身用）。
    pub fn new(base_url: &str, api_key: &str) -> Self {
        Self {
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            model: "test-model".to_string(),
            timeout_ms: 20000,
            max_retries: 2,
        }
    }
}

/// 模型结构化输出契约。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelVerdict {
    pub reason_code: Option<String>,
    pub reason_text: String,
    pub responsible_org_code: Option<String>,
    pub next_action: String,
    pub evidence_quote: String,
    pub evidence_event_ids: Vec<String>,
    pub confidence: f64,
    pub abstained: bool,
    pub abstain_reason: Option<String>,
}

/// schema 校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaVerdict {
    Valid,
    Invalid(String),
}

/// 校验模型输出：非法 reason_code、abstained=true 但 reason_code 非空、证据句空 均视为失败。
pub fn validate_schema(v: &ModelVerdict) -> SchemaVerdict {
    if v.abstained {
        if v.reason_code.is_some() {
            return SchemaVerdict::Invalid("abstained=true 时 reason_code 必须为 null".into());
        }
        if v.abstain_reason.is_none() || v.abstain_reason.as_deref().unwrap_or("").is_empty() {
            return SchemaVerdict::Invalid("abstained=true 时必须有 abstain_reason".into());
        }
    } else {
        match &v.reason_code {
            None => return SchemaVerdict::Invalid("非拒答时 reason_code 不能为空".into()),
            Some(code) if !REASON_CODES.contains(&code.as_str()) => {
                return SchemaVerdict::Invalid(format!("非法 reason_code：{code}"));
            }
            _ => {}
        }
        if v.evidence_quote.trim().is_empty() {
            return SchemaVerdict::Invalid("证据句 evidence_quote 不能为空".into());
        }
    }
    if !(0.0..=1.0).contains(&v.confidence) {
        return SchemaVerdict::Invalid("confidence 必须落在 0-1".into());
    }
    SchemaVerdict::Valid
}

/// 原因类目归并提示模板（模型唯一职责的入参描述）。
pub fn reason_prompt(candidate_context: &str, org_samples: &[String]) -> String {
    format!(
        "把以下自由文本与错误码归并到封闭原因类目表之一（{}），抽出责任机构、可执行下一步与可在原文定位的证据句；证据不足则明确拒答。\n候选上下文：{candidate_context}\n机构状态词样本：{}\n输出严格 JSON，字段：reason_code/reason_text/responsible_org_code/next_action/evidence_quote/evidence_event_ids/confidence/abstained/abstain_reason。",
        REASON_CODES.join("/"),
        org_samples.join("、")
    )
}

/// 证据句必须能在原文定位；定位失败视为无效输出并转拒答。
pub fn evidence_locates(quote: &str, raw_text: &str) -> bool {
    !quote.is_empty() && raw_text.contains(quote)
}

/// 错误分类（超时/连接失败/5xx 可重试；4xx 不重试）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayErrorKind {
    Timeout,
    Connect,
    Server5xx(u16),
    Client4xx(u16),
    Schema,
}

impl GatewayErrorKind {
    pub fn retryable(&self) -> bool {
        matches!(self, GatewayErrorKind::Timeout | GatewayErrorKind::Connect | GatewayErrorKind::Server5xx(_))
    }
}

/// 退避序列：120ms → 480ms（指数退避，最多 max_retries 次）。
pub fn backoff_schedule(max_retries: u32) -> Vec<u64> {
    (0..max_retries).map(|i| 120 * 2_u64.pow(i)).collect()
}

/// 可审计调用元数据（8 字段；不记 api_key 与原文全文）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditMeta {
    pub model: String,
    pub base_url_host: String,
    pub prompt_hash: String,
    pub response_hash: String,
    pub latency_ms: u64,
    pub tokens: u64,
    pub human_modified: bool,
    pub final_verdict: String,
}

/// 构造审计记录：host 只取主机名，不含密钥；hash 用 sha256。
pub fn build_audit(
    config: &ModelConfig,
    prompt: &str,
    response: &str,
    latency_ms: u64,
    tokens: u64,
    human_modified: bool,
    final_verdict: &str,
) -> AuditMeta {
    let host = url::Url::parse(&config.base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| config.base_url.clone());
    AuditMeta {
        model: config.model.clone(),
        base_url_host: host,
        prompt_hash: crate::sha256_hex(prompt),
        response_hash: crate::sha256_hex(response),
        latency_ms,
        tokens,
        human_modified,
        final_verdict: final_verdict.to_string(),
    }
}

/// 模型网关：用 reqwest blocking 客户端发 OpenAI-compatible chat/completions。
pub struct ModelGateway {
    pub config: ModelConfig,
    client: reqwest::blocking::Client,
}

impl ModelGateway {
    pub fn new(config: ModelConfig) -> Self {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_millis(config.timeout_ms))
            .build()
            .expect("构建 HTTP 客户端失败");
        Self { config, client }
    }

    /// 调用模型并解析结构化输出（本地协议替身只在测试数据层）。
    pub fn complete(&self, prompt: &str) -> Result<ModelVerdict, GatewayErrorKind> {
        let body = serde_json::json!({
            "model": self.config.model,
            "messages": [{"role": "user", "content": prompt}],
            "temperature": 0,
        });
        let endpoint = format!("{}/chat/completions", self.config.base_url.trim_end_matches('/'));
        let resp = self
            .client
            .post(&endpoint)
            .bearer_auth(&self.config.api_key)
            .json(&body)
            .send()
            .map_err(|e| {
                if e.is_timeout() {
                    GatewayErrorKind::Timeout
                } else {
                    GatewayErrorKind::Connect
                }
            })?;
        let status = resp.status().as_u16();
        if (500..600).contains(&status) {
            return Err(GatewayErrorKind::Server5xx(status));
        }
        if (400..500).contains(&status) {
            return Err(GatewayErrorKind::Client4xx(status));
        }
        let json: serde_json::Value = resp.json().map_err(|_| GatewayErrorKind::Schema)?;
        let content = json
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .ok_or(GatewayErrorKind::Schema)?;
        let verdict: ModelVerdict = serde_json::from_str(content).map_err(|_| GatewayErrorKind::Schema)?;
        if validate_schema(&verdict) != SchemaVerdict::Valid {
            return Err(GatewayErrorKind::Schema);
        }
        Ok(verdict)
    }
}

/// 原因类目归并处理器 + abstain 路径（任务 32）。
pub fn map_reason(raw_text: &str, model: &ModelVerdict) -> Result<ModelVerdict, String> {
    if validate_schema(model) != SchemaVerdict::Valid {
        return Err("模型输出 schema 校验失败".to_string());
    }
    if !model.abstained && !evidence_locates(&model.evidence_quote, raw_text) {
        // 证据句定位失败 → 转拒答。
        return Ok(ModelVerdict {
            reason_code: None,
            reason_text: "证据不足，无法归因".to_string(),
            responsible_org_code: None,
            next_action: "请补充原始回执文本后重判".to_string(),
            evidence_quote: String::new(),
            evidence_event_ids: model.evidence_event_ids.clone(),
            confidence: 0.0,
            abstained: true,
            abstain_reason: Some("证据句无法在原文定位".to_string()),
        });
    }
    Ok(model.clone())
}

/// 处理器分层：规则层 / 模型层严格隔离（任务 31）。
#[derive(Debug, Clone)]
pub struct RuleConclusion {
    pub request_no: String,
    pub stall_hours: f64,
}

/// 模型层异常时，规则层结论照常产出并标「未归因」。
pub fn layer_process(
    rules: &[RuleConclusion],
    model_result: Result<ModelVerdict, GatewayErrorKind>,
) -> Vec<(RuleConclusion, Option<ModelVerdict>, bool)> {
    rules
        .iter()
        .map(|r| match &model_result {
            Ok(v) => (r.clone(), Some(v.clone()), false),
            Err(_) => (r.clone(), None, true), // 未归因
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(code: Option<&str>, abstained: bool, quote: &str) -> ModelVerdict {
        ModelVerdict {
            reason_code: code.map(str::to_string),
            reason_text: "基层网络不稳".to_string(),
            responsible_org_code: Some("ORG_0331".to_string()),
            next_action: "催办补传影像".to_string(),
            evidence_quote: quote.to_string(),
            evidence_event_ids: vec!["E1".to_string()],
            confidence: 0.8,
            abstained,
            abstain_reason: if abstained { Some("证据不足".to_string()) } else { None },
        }
    }

    #[test]
    fn model_gateway_schema_valid_legal_category() {
        assert_eq!(validate_schema(&verdict(Some("IMAGE_NOT_UPLOADED"), false, "影像太大没传上来")), SchemaVerdict::Valid);
    }

    #[test]
    fn model_gateway_schema_rejects_illegal_category() {
        assert!(matches!(validate_schema(&verdict(Some("BAD_CODE"), false, "x")), SchemaVerdict::Invalid(_)));
    }

    #[test]
    fn model_gateway_abstain_requires_null_reason_code() {
        assert!(matches!(validate_schema(&verdict(Some("IMAGE_NOT_UPLOADED"), true, "")), SchemaVerdict::Invalid(_)));
        assert_eq!(validate_schema(&verdict(None, true, "")), SchemaVerdict::Valid);
    }

    #[test]
    fn model_gateway_missing_config_names_variable() {
        // 由于环境变量可能由外部设置，这里只验证 ConfigError 携带的是 'static 变量名。
        let e = ConfigError::MissingEnv("MODEL_BASE_URL");
        assert_eq!(e.to_string(), "缺少必需环境变量 MODEL_BASE_URL");
    }

    #[test]
    fn model_degrade_retryable_classification() {
        assert!(GatewayErrorKind::Timeout.retryable());
        assert!(GatewayErrorKind::Connect.retryable());
        assert!(GatewayErrorKind::Server5xx(503).retryable());
        assert!(!GatewayErrorKind::Client4xx(401).retryable());
        assert!(!GatewayErrorKind::Schema.retryable());
        assert_eq!(backoff_schedule(2), vec![120, 240]);
    }

    #[test]
    fn model_audit_has_no_api_key_and_host_only() {
        let cfg = ModelConfig::new("https://llm.example.com/v1", "sk-secret-123");
        let audit = build_audit(&cfg, "prompt", "response", 42, 100, false, "IMAGE_NOT_UPLOADED");
        let json = serde_json::to_string(&audit).unwrap();
        assert!(!json.contains("sk-secret"));
        assert_eq!(audit.base_url_host, "llm.example.com");
        assert_eq!(audit.prompt_hash.len(), 64);
    }

    #[test]
    fn reason_mapping_abstain_when_evidence_not_located() {
        let raw = "他们说影像太大没传上来";
        let bad = verdict(Some("IMAGE_NOT_UPLOADED"), false, "不存在的句子");
        let out = map_reason(raw, &model_err_placeholder(&bad)).unwrap();
        assert!(out.abstained);
        assert_eq!(out.reason_code, None);
    }

    #[test]
    fn reason_mapping_legal_category_ok() {
        let raw = "他们说影像太大没传上来";
        let v = verdict(Some("IMAGE_NOT_UPLOADED"), false, "影像太大没传上来");
        let out = map_reason(raw, &v).unwrap();
        assert_eq!(out.reason_code.as_deref(), Some("IMAGE_NOT_UPLOADED"));
    }

    #[test]
    fn processor_layers_model_failure_keeps_rule_conclusions() {
        let rules = vec![
            RuleConclusion { request_no: "RD-1".into(), stall_hours: 30.0 },
            RuleConclusion { request_no: "RD-2".into(), stall_hours: 26.0 },
        ];
        let out = layer_process(&rules, Err(GatewayErrorKind::Timeout));
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|(_, m, unattributed)| m.is_none() && *unattributed));
    }

    #[test]
    fn processor_layers_model_ok_keeps_attribution() {
        let rules = vec![RuleConclusion { request_no: "RD-1".into(), stall_hours: 3.0 }];
        let out = layer_process(&rules, Ok(verdict(Some("NO_ASSIGNMENT"), false, "证据")));
        assert!(out[0].1.is_some());
        assert!(!out[0].2);
    }

    // 辅助：把合法 verdict 包成 Ok。
    fn model_result_ok(v: ModelVerdict) -> Result<ModelVerdict, GatewayErrorKind> { Ok(v) }

    #[test]
    fn model_audit_has_eight_fields() {
        let cfg = ModelConfig::new("https://llm.example.com/v1", "sk-test");
        let audit = build_audit(&cfg, "p", "r", 12, 100, false, "OK");
        let json = serde_json::to_string(&audit).unwrap();
        let val: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(val.as_object().unwrap().len(), 8);
    }

    fn _unused() {
        let _ = model_result_ok(verdict(None, true, ""));
    }
}

/// 测试辅助：把合法 verdict 包成 Ok 结果（供 map_reason 测试）。
#[cfg(test)]
fn model_err_placeholder(v: &ModelVerdict) -> ModelVerdict { v.clone() }
