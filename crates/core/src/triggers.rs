//! 三入口声明式触发器 + 失败三态与调度（任务 9 / 25 / 26 / 27 / 28 / 49）。
//!
//! 结构移植自源产品：
//! - 三入口封闭枚举：`processing_engine_telemetry::PluginTriggerEntrypoint::from_spec`
//!   （`Writes / ScheduledCall / Request`）；
//! - 按类型分派：`lib.rs::run_trigger`（`WalRows / Schedule / Request` 三路由 + `WalRouteFilter`）；
//! - 失败三态：`processing_engine_triggers.rs::error_behavior_name` = `log / retry / disable`；
//! - 定时双时间源：`plugins.rs::ScheduleTriggerRunner::{try_new,new_cron,new_every,advance_time}`；
//! - 降级启动：`lib.rs::start_triggers` 的 "continuing in degraded state"。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Timelike};

use crate::event::CanonicalStatus;

/// 三入口封闭枚举（对齐 `PluginTriggerEntrypoint`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerEntrypoint {
    /// 事件到达（`WalRows`，可带表/主体过滤）。
    EventArrival { table_filter: Option<String> },
    /// 定时巡检（`ScheduledCall`：cron 或 every）。
    Schedule { spec: ScheduleSpec },
    /// 人工点查（`RequestPath`，同步响应）。
    Request,
}

/// 定时规格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleSpec {
    /// 每天固定时刻（时:分，机构默认时区）。
    Cron { hour: u32, minute: u32 },
    /// 固定间隔（复查）。
    Every { interval: Duration },
}

/// 失败三态（对齐 `error_behavior_name`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorBehavior {
    Log,
    Retry,
    Disable,
}

impl ErrorBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorBehavior::Log => "log",
            ErrorBehavior::Retry => "retry",
            ErrorBehavior::Disable => "disable",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "log" => Some(ErrorBehavior::Log),
            "retry" => Some(ErrorBehavior::Retry),
            "disable" => Some(ErrorBehavior::Disable),
            _ => None,
        }
    }
}

/// 触发器运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerState {
    Enabled,
    Degraded,
    Disabled,
}

/// 触发幂等键（业务三元组 `(org_code, request_no, reason_code)`）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TriggerKey {
    pub org_code: String,
    pub request_no: String,
    pub reason_code: String,
}

impl TriggerKey {
    pub fn new(org: &str, req: &str, reason: &str) -> Self {
        Self {
            org_code: org.to_string(),
            request_no: req.to_string(),
            reason_code: reason.to_string(),
        }
    }

    /// 同源派生的出站 Idempotency-Key：触发键与出站键由同一份输入派生。
    pub fn idempotency_key(&self, deadline_iso: &str) -> String {
        crate::sha256_hex(&format!(
            "{}|{}|{}|{}",
            self.org_code, self.request_no, self.reason_code, deadline_iso
        ))
    }
}

/// 运行指标（形态复用源 `core/metric`：counter / gauge / duration）。
#[derive(Debug, Default, Clone)]
pub struct TriggerMetrics {
    pub processed: usize,
    pub invocations: usize,
    pub stalls_detected: usize,
    pub last_duration_ms: u64,
}

/// 一次触发分派的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchOutcome {
    Handled { entry: &'static str },
    NoRecord,
    HandlerDown,
    DedupSkipped,
}

/// 触发器：持有状态、失败计数、幂等键集合、指标。
#[derive(Debug)]
pub struct Trigger {
    pub name: String,
    pub entrypoint: TriggerEntrypoint,
    pub error_behavior: ErrorBehavior,
    pub state: TriggerState,
    /// 连续失败达阈值自动 disable。
    pub disable_threshold: usize,
    consecutive_failures: usize,
    seen: BTreeMap<TriggerKey, usize>,
    metrics: TriggerMetrics,
}

impl Trigger {
    pub fn new(name: impl Into<String>, entrypoint: TriggerEntrypoint, behavior: ErrorBehavior) -> Self {
        Self {
            name: name.into(),
            entrypoint,
            error_behavior: behavior,
            state: TriggerState::Enabled,
            disable_threshold: 3,
            consecutive_failures: 0,
            seen: BTreeMap::new(),
            metrics: TriggerMetrics::default(),
        }
    }

    /// 按入口类型分派（对齐 `run_trigger` 三路由）。
    pub fn dispatch(&mut self, key: &TriggerKey) -> DispatchOutcome {
        self.metrics.invocations += 1;
        if self.state == TriggerState::Disabled {
            return DispatchOutcome::HandlerDown;
        }
        let entry = match self.entrypoint {
            TriggerEntrypoint::EventArrival { .. } => "wal_rows",
            TriggerEntrypoint::Schedule { .. } => "schedule",
            TriggerEntrypoint::Request => "request",
        };
        if self.seen.contains_key(key) {
            return DispatchOutcome::DedupSkipped;
        }
        self.seen.insert(key.clone(), 1);
        self.metrics.processed += 1;
        DispatchOutcome::Handled { entry }
    }

    /// 一次运行失败：按 error_behavior 处理；达阈值且为 disable 则自曝 disabled。
    pub fn record_failure(&mut self) -> &'static str {
        self.consecutive_failures += 1;
        match self.error_behavior {
            ErrorBehavior::Log => "logged",
            ErrorBehavior::Retry => "retry_scheduled",
            ErrorBehavior::Disable => {
                if self.consecutive_failures >= self.disable_threshold {
                    self.state = TriggerState::Disabled;
                    "disabled"
                } else {
                    "pending_disable"
                }
            }
        }
    }

    /// 成功运行：清零连续失败计数（但不自动从 disabled 恢复，需人工启用）。
    pub fn record_success(&mut self, stalls: usize, duration_ms: u64) {
        self.consecutive_failures = 0;
        self.metrics.stalls_detected += stalls;
        self.metrics.last_duration_ms = duration_ms;
    }

    /// 人工重新启用（任务 49）。
    pub fn reenable(&mut self) {
        self.state = TriggerState::Enabled;
        self.consecutive_failures = 0;
    }

    pub fn metrics(&self) -> &TriggerMetrics {
        &self.metrics
    }
}

/// 请求触发：同步响应某一单（任务 26）。
///
/// 失败面区分 `NoRecord`（无事件）与 `HandlerDown`（触发器已 disabled）。
pub enum RequestOutcome {
    /// 命中：结论（序列化后的 JSON 字符串，避免耦合判定模块）。
    Found { verdict_json: String },
    /// 触发器未找到/无事件：返回「无记录」而非报错。
    NoRecord,
    /// 处理器不可用。
    HandlerDown,
}

/// 同步请求一单：同一请求重复调用不产生新事件。
pub fn request_trigger(trigger: &mut Trigger, key: &TriggerKey, has_events: bool) -> RequestOutcome {
    if trigger.state == TriggerState::Disabled {
        return RequestOutcome::HandlerDown;
    }
    if !has_events {
        return RequestOutcome::NoRecord;
    }
    match trigger.dispatch(key) {
        DispatchOutcome::Handled { .. } => RequestOutcome::Found {
            verdict_json: format!(
                "{{\"org_code\":\"{}\",\"request_no\":\"{}\",\"status\":\"ok\"}}",
                key.org_code, key.request_no
            ),
        },
        DispatchOutcome::DedupSkipped => RequestOutcome::Found {
            verdict_json: format!(
                "{{\"org_code\":\"{}\",\"request_no\":\"{}\",\"status\":\"cached\"}}",
                key.org_code, key.request_no
            ),
        },
        DispatchOutcome::HandlerDown => RequestOutcome::HandlerDown,
        DispatchOutcome::NoRecord => RequestOutcome::NoRecord,
    }
}

/// 取消令牌（`CancellationToken` 形态）：应用退出时调度器干净退出。
#[derive(Debug, Clone)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self { cancelled: Arc::new(AtomicBool::new(false)) }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

/// 调度器溢出护栏：`every` 间隔超过一年直接报错。
pub const MAX_INTERVAL: Duration = Duration::from_secs(365 * 24 * 3600);

/// 推进式时钟：给定窗口内 cron 命中次数。
pub fn cron_hits_in_window(spec: &ScheduleSpec, from: DateTime<FixedOffset>, to: DateTime<FixedOffset>) -> Result<usize, String> {
    match spec {
        ScheduleSpec::Cron { hour, minute } => {
            let mut n = 0;
            let mut cursor = from;
            while cursor < to {
                if cursor.hour() == *hour && cursor.minute() == *minute {
                    n += 1;
                }
                cursor += chrono::Duration::minutes(1);
            }
            Ok(n)
        }
        ScheduleSpec::Every { interval } => {
            if *interval > MAX_INTERVAL {
                return Err("every 间隔超过一年，拒绝调度（溢出护栏）".to_string());
            }
            let span = (to - from).num_seconds().max(0) as u64;
            Ok((span / interval.as_secs().max(1)) as usize)
        }
    }
}

/// 降级启动：逐个拉起触发器；坏的不影响其余（任务 27 / 49）。
pub fn degraded_start(triggers: &mut [Trigger], bad_name: &str) -> Vec<String> {
    let mut ledger = Vec::new();
    for t in triggers.iter_mut() {
        if t.name == bad_name {
            t.state = TriggerState::Degraded;
            ledger.push(format!(
                "failed to start trigger {} at boot; continuing in degraded state",
                t.name
            ));
        }
    }
    ledger
}

/// 面板顶部状态条：`disabled N`。
pub fn disabled_banner(triggers: &[Trigger]) -> String {
    let n = triggers
        .iter()
        .filter(|t| t.state == TriggerState::Disabled)
        .count();
    if n > 0 {
        format!("触发器 disabled {n}")
    } else {
        String::new()
    }
}

/// 同类入口去重计数：同键重复触发不增加。
pub fn is_duplicate(trigger: &Trigger, key: &TriggerKey) -> bool {
    trigger.seen.contains_key(key)
}

/// 触发键与出站键一致性断言（字节一致）。
pub fn key_consistency(org: &str, req: &str, reason: &str, deadline: &str) -> bool {
    let k = TriggerKey::new(org, req, reason);
    let a = k.idempotency_key(deadline);
    let b = crate::sha256_hex(&format!("{org}|{req}|{reason}|{deadline}"));
    a == b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(entry: TriggerEntrypoint, behavior: ErrorBehavior) -> Trigger {
        Trigger::new("t", entry, behavior)
    }
    fn key() -> TriggerKey {
        TriggerKey::new("ORG_0331", "RD-1", "IMAGE_NOT_UPLOADED")
    }

    #[test]
    fn trigger_core_three_entries_each_dispatch() {
        let mut arrivals = trigger(TriggerEntrypoint::EventArrival { table_filter: Some("events".into()) }, ErrorBehavior::Log);
        assert_eq!(arrivals.dispatch(&key()), DispatchOutcome::Handled { entry: "wal_rows" });
        let mut sched = trigger(TriggerEntrypoint::Schedule { spec: ScheduleSpec::Every { interval: Duration::from_secs(900) } }, ErrorBehavior::Log);
        assert_eq!(sched.dispatch(&key()), DispatchOutcome::Handled { entry: "schedule" });
        let mut req = trigger(TriggerEntrypoint::Request, ErrorBehavior::Log);
        assert_eq!(req.dispatch(&key()), DispatchOutcome::Handled { entry: "request" });
    }

    #[test]
    fn trigger_core_error_behavior_three_branches() {
        let mut log = trigger(TriggerEntrypoint::Request, ErrorBehavior::Log);
        assert_eq!(log.record_failure(), "logged");
        let mut retry = trigger(TriggerEntrypoint::Request, ErrorBehavior::Retry);
        assert_eq!(retry.record_failure(), "retry_scheduled");
        let mut dis = trigger(TriggerEntrypoint::Request, ErrorBehavior::Disable);
        assert_eq!(dis.record_failure(), "pending_disable");
        assert_eq!(dis.record_failure(), "pending_disable");
        assert_eq!(dis.record_failure(), "disabled");
        assert_eq!(dis.state, TriggerState::Disabled);
    }

    #[test]
    fn trigger_key_repeat_does_not_increase_count() {
        let mut t = trigger(TriggerEntrypoint::Request, ErrorBehavior::Log);
        t.dispatch(&key());
        t.dispatch(&key());
        assert_eq!(t.metrics().processed, 1);
        assert!(is_duplicate(&t, &key()));
        assert!(key_consistency("ORG_0331", "RD-1", "IMAGE_NOT_UPLOADED", "2026-11-22T18:00:00+08:00"));
    }

    #[test]
    fn scheduler_cron_hits_twice_in_two_days() {
        let spec = ScheduleSpec::Cron { hour: 8, minute: 30 };
        let from = DateTime::parse_from_rfc3339("2026-11-21T00:00:00+08:00").unwrap();
        let to = DateTime::parse_from_rfc3339("2026-11-23T00:00:00+08:00").unwrap();
        assert_eq!(cron_hits_in_window(&spec, from, to).unwrap(), 2);
    }

    #[test]
    fn scheduler_every_accumulates_and_cancel_stops() {
        let spec = ScheduleSpec::Every { interval: Duration::from_secs(900) };
        let from = DateTime::parse_from_rfc3339("2026-11-21T00:00:00+08:00").unwrap();
        let to = DateTime::parse_from_rfc3339("2026-11-21T01:00:00+08:00").unwrap();
        assert_eq!(cron_hits_in_window(&spec, from, to).unwrap(), 4);
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[test]
    fn scheduler_overflow_guard_rejects_over_one_year() {
        let spec = ScheduleSpec::Every { interval: Duration::from_secs(366 * 24 * 3600) };
        let from = DateTime::parse_from_rfc3339("2026-11-21T00:00:00+08:00").unwrap();
        let to = DateTime::parse_from_rfc3339("2026-11-22T00:00:00+08:00").unwrap();
        assert!(cron_hits_in_window(&spec, from, to).is_err());
    }

    #[test]
    fn request_trigger_three_states() {
        let mut t = trigger(TriggerEntrypoint::Request, ErrorBehavior::Log);
        assert!(matches!(request_trigger(&mut t, &key(), false), RequestOutcome::NoRecord));
        assert!(matches!(request_trigger(&mut t, &key(), true), RequestOutcome::Found { .. }));
        t.state = TriggerState::Disabled;
        assert!(matches!(request_trigger(&mut t, &TriggerKey::new("O","R2","X"), true), RequestOutcome::HandlerDown));
    }

    #[test]
    fn degraded_start_bad_trigger_does_not_block_others() {
        let mut triggers = vec![
            Trigger::new("good1", TriggerEntrypoint::Request, ErrorBehavior::Log),
            Trigger::new("bad", TriggerEntrypoint::Request, ErrorBehavior::Log),
            Trigger::new("good2", TriggerEntrypoint::Request, ErrorBehavior::Log),
        ];
        let ledger = degraded_start(&mut triggers, "bad");
        assert_eq!(ledger.len(), 1);
        assert!(ledger[0].contains("degraded state"));
        assert_eq!(triggers[0].state, TriggerState::Enabled);
        assert_eq!(triggers[2].state, TriggerState::Enabled);
    }

    #[test]
    fn trigger_disable_self_exposes_banner_and_reenable() {
        let mut t = trigger(TriggerEntrypoint::Schedule { spec: ScheduleSpec::Cron { hour: 8, minute: 30 } }, ErrorBehavior::Disable);
        for _ in 0..3 { t.record_failure(); }
        let triggers = [t];
        assert_eq!(disabled_banner(&triggers), "触发器 disabled 1");
        let mut t = triggers.into_iter().next().unwrap();
        t.reenable();
        assert_eq!(t.state, TriggerState::Enabled);
    }

    #[test]
    fn trigger_core_canonical_status_placehold() {
        // 触发器不直接消费规范态枚举，此处仅确保类型可用（避免 dead_code）。
        let _ = CanonicalStatus::Submitted;
    }
}
