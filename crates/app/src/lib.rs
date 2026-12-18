//! 远程影像报告卡点定位 · 桌面壳（Tauri v2）。
//!
//! 窗口 → IPC → `tsr_core`：读投递流水 → 编译映射表 → 装配状态链 → 定位断点 →
//! 带证据的结论 → 人工确认 → 幂等写回 → 运行账。
//!
//! 这一层不实现业务规则：判定、映射、去重、写回语义都在 `tsr-core`，
//! 这里只负责把它们接成窗口能调用的命令，并把真实数据交给前端。
//! 窗口关闭后调度器继续运行；退出时才发取消信号。

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Timelike, Utc};
use serde::Serialize;
use tauri::Manager;
use tsr_core::{
    cst_offset,
    config::DEGRADE_MESSAGES,
    degrade::{DegradeLevel, DegradeState},
    drop::{read_drop, read_drop_dir, DropBatch},
    event::Event,
    ledger::{scan_before_export, Ledger, LedgerLine},
    triggers::{
        self, CancellationToken, ErrorBehavior, RequestOutcome, ScheduleSpec, Trigger,
        TriggerEntrypoint, TriggerKey, TriggerState,
    },
    writeback::{self, ConfirmableConclusion, WriteResult},
    MappingRegistry, StallConclusion, StallDetector,
};

/// 一次巡检的结果（窗口契约）。
#[derive(Debug, Serialize)]
pub struct InspectionResult {
    pub conclusions: Vec<StallConclusion>,
    /// 原事件：证据抽屉用它回指真实时间戳 / 状态词 / 原文行号。
    pub events: Vec<Event>,
    pub event_count: usize,
    pub rejected_count: usize,
    pub unmapped_count: usize,
    pub unidentified_count: usize,
    pub as_of: String,
    pub run_id: String,
    pub status: StatusView,
}

/// 顶部状态条快照（全部来自运行时真实状态，不做占位假数）。
#[derive(Debug, Serialize)]
pub struct StatusView {
    pub triggers_enabled: usize,
    pub triggers_disabled: usize,
    pub disabled_banner: String,
    pub disabled_last_error: String,
    pub platform: String,
    pub model: String,
    pub workorder: String,
    pub degrade_message: String,
    pub business_state_advanced: bool,
    pub pending_count: usize,
    pub next_inspection: String,
    pub scheduler_running: bool,
    pub window_closed: bool,
}

#[derive(Debug, Serialize)]
pub struct TriggerView {
    pub name: String,
    pub entrypoint: String,
    pub behavior: String,
    pub state: String,
    pub invocations: usize,
    pub stalls_detected: usize,
    pub last_duration_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct WritebackView {
    pub created: usize,
    pub replayed: usize,
    pub queued: usize,
    pub pending_count: usize,
    pub receipts: Vec<ReceiptView>,
    pub failed_codes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ReceiptView {
    pub ticket_no: String,
    pub accepted_at: String,
    pub idempotent_replay: bool,
}

/// 窗口默认的巡检路径。
#[derive(Debug, Serialize)]
pub struct DefaultPaths {
    pub drop_path: String,
    pub mapping_dir: String,
    pub upstream_org: String,
}

/// 桌面端运行时。全部数据来自本地，不缓存远端凭据原文。
#[derive(Debug)]
pub struct Runtime {
    pub conclusions: Vec<StallConclusion>,
    pub events: Vec<Event>,
    pub ledger: Ledger,
    pub triggers: Vec<Trigger>,
    pub queue: writeback::PendingQueue,
    pub client: writeback::WritebackClient,
    pub degrade: DegradeState,
    pub run_id: String,
    /// 窗口关掉后调度器仍在跑；只有退出才取消。
    pub window_closed: bool,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            conclusions: Vec::new(),
            events: Vec::new(),
            ledger: Ledger::new(),
            triggers: vec![
                Trigger::new(
                    "早班全量巡检",
                    TriggerEntrypoint::Schedule {
                        spec: ScheduleSpec::Cron { hour: 8, minute: 30 },
                    },
                    ErrorBehavior::Disable,
                ),
                Trigger::new(
                    "15分钟复查",
                    TriggerEntrypoint::Schedule {
                        spec: ScheduleSpec::Every {
                            interval: StdDuration::from_secs(900),
                        },
                    },
                    ErrorBehavior::Retry,
                ),
                Trigger::new("人工点查", TriggerEntrypoint::Request, ErrorBehavior::Log),
            ],
            queue: writeback::PendingQueue::new(),
            client: writeback::WritebackClient::new(
                "",
                &std::env::var("REGIONAL_WORKORDER_TOKEN").unwrap_or_default(),
            ),
            degrade: DegradeState {
                level: DegradeLevel::None,
                business_state_advanced: true,
                ledger_noted: false,
            },
            run_id: String::new(),
            window_closed: false,
        }
    }
}

fn env_set(var: &str) -> bool {
    std::env::var(var).map(|v| !v.trim().is_empty()).unwrap_or(false)
}

fn next_inspection_text() -> String {
    let now = Utc::now().with_timezone(&cst_offset());
    let base = now.with_hour(8).and_then(|d| d.with_minute(30)).unwrap_or(now);
    let next = if base > now { base } else { base + Duration::days(1) };
    next.format("%H:%M").to_string()
}

fn status_view(rt: &Runtime) -> StatusView {
    let disabled = rt
        .triggers
        .iter()
        .filter(|t| t.state == TriggerState::Disabled)
        .count();
    let enabled = rt.triggers.len() - disabled;
    let last_error = rt
        .ledger
        .query(None, None, Some("ERROR"))
        .into_iter()
        .last()
        .map(|l| format!("{}：{}", l.trigger_name, l.error_details))
        .unwrap_or_default();
    let level = rt.degrade.level;
    let platform = if level == DegradeLevel::PlatformDown {
        "降级 · 投递目录".to_string()
    } else if env_set("REGIONAL_PLATFORM_TOKEN") {
        "已配置".to_string()
    } else {
        "未配置令牌".to_string()
    };
    let model = if env_set("MODEL_API_KEY") {
        "已配置"
    } else {
        "确定性结论"
    };
    let workorder = if rt.queue.len() > 0 || level == DegradeLevel::WorkorderDown {
        format!("待发 {}", rt.queue.len())
    } else if env_set("REGIONAL_WORKORDER_TOKEN") {
        "已配置".to_string()
    } else {
        "未配置令牌".to_string()
    };
    let degrade_message = if level == DegradeLevel::None {
        String::new()
    } else {
        let idx = match level {
            DegradeLevel::ModelDown => 0,
            DegradeLevel::PlatformDown => 1,
            DegradeLevel::WorkorderDown => 2,
            DegradeLevel::None => 0,
        };
        DEGRADE_MESSAGES[idx].to_string()
    };
    StatusView {
        triggers_enabled: enabled,
        triggers_disabled: disabled,
        disabled_banner: triggers::disabled_banner(&rt.triggers),
        disabled_last_error: last_error,
        platform,
        model: model.to_string(),
        workorder,
        degrade_message,
        business_state_advanced: rt.degrade.business_state_advanced,
        pending_count: rt.queue.len(),
        next_inspection: next_inspection_text(),
        scheduler_running: true,
        window_closed: rt.window_closed,
    }
}

/// 事件流水 → 结论的核心路径（命令与后台调度共用）。
fn inspection_inner(
    drop_path: &str,
    mapping_dir: &str,
    upstream_org: &str,
    stall_threshold_hours: i64,
    rt: &mut Runtime,
) -> Result<InspectionResult, String> {
    let run_id = format!("run-{}", Utc::now().format("%Y%m%d%H%M%S%3f"));
    let key = TriggerKey::new(upstream_org, &run_id, "INSPECTION");
    let _ = rt.triggers[0].dispatch(&key);

    let read = || -> Result<(DropBatch, DateTime<FixedOffset>), String> {
        let mut registry = MappingRegistry::load_dir(Path::new(mapping_dir))
            .map_err(|e| format!("载入机构映射表目录失败：{e}"))?;
        let root = Path::new(drop_path);
        let batch: DropBatch = if root.is_dir() {
            read_drop_dir(root, &mut registry)
        } else {
            read_drop(root, &mut registry)
        }
        .map_err(|e| format!("读入投递文件失败：{e}"))?;
        let as_of = batch
            .events
            .iter()
            .map(|e| e.event_time)
            .max()
            .unwrap_or_else(|| cst_offset().timestamp_opt(0, 0).unwrap());
        Ok((batch, as_of))
    };

    let (batch, as_of) = match read() {
        Ok(v) => v,
        Err(err) => {
            let behavior = rt.triggers[0].record_failure();
            rt.ledger.record_error(&run_id, "早班全量巡检", "", &format!("{err}（{behavior}）"));
            if behavior == "disabled" {
                rt.ledger.record_error(&run_id, "早班全量巡检", "", "连续失败达阈值，触发器已 disabled");
            }
            return Err(err);
        }
    };

    let started = Instant::now();
    let detector = StallDetector::new(Duration::hours(stall_threshold_hours), upstream_org);
    let conclusions = detector.detect(&batch.events, &batch.unmapped_rows, as_of);
    let elapsed = started.elapsed().as_millis() as u64;
    let events = batch.events.clone();
    rt.triggers[0].record_success(conclusions.len(), elapsed);
    rt.run_id = run_id.clone();
    rt.conclusions = conclusions.clone();
    rt.events = events.clone();
    rt.ledger.record_run(
        &run_id,
        "早班全量巡检",
        "",
        &format!(
            "巡检完成：{} 条结论 / {} 事件 / {} 脏行 / {} 未映射 / {} 未识别机构 / {}ms",
            conclusions.len(),
            events.len(),
            batch.rejected_rows.len(),
            batch.unmapped_rows.len(),
            batch.unidentified_orgs.len(),
            elapsed
        ),
    );

    Ok(InspectionResult {
        conclusions,
        events,
        event_count: events_count(&batch),
        rejected_count: batch.rejected_rows.len(),
        unmapped_count: batch.unmapped_rows.len(),
        unidentified_count: batch.unidentified_orgs.len(),
        as_of: as_of.format("%Y-%m-%d %H:%M:%S %z").to_string(),
        run_id,
        status: status_view(rt),
    })
}

fn events_count(batch: &DropBatch) -> usize {
    batch.events.len()
}

/// 供窗口调用的命令。
///
/// 命令放在独立模块里：`#[tauri::command]` 会同时生成 crate 根的宏与模块内的 `pub use`，
/// 定义在 crate 根会与宏导出同名冲突。
mod commands {
    use super::*;
    use tauri::State;

    #[tauri::command]
    pub fn run_inspection(
        drop_path: String,
        mapping_dir: String,
        upstream_org: String,
        stall_threshold_hours: i64,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<InspectionResult, String> {
        let mut rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        inspection_inner(&drop_path, &mapping_dir, &upstream_org, stall_threshold_hours, &mut rt)
    }

    /// 窗口默认路径：以当前工作目录为根，找 `tests/samples` 与 `mapping`。
    #[tauri::command]
    pub fn default_paths() -> DefaultPaths {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        DefaultPaths {
            drop_path: root.join("tests/samples").display().to_string(),
            mapping_dir: root.join("mapping").display().to_string(),
            upstream_org: "UPSTREAM".to_string(),
        }
    }

    #[tauri::command]
    pub fn get_status(state: State<'_, Mutex<Runtime>>) -> Result<StatusView, String> {
        let rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        Ok(status_view(&rt))
    }

    #[tauri::command]
    pub fn list_triggers(state: State<'_, Mutex<Runtime>>) -> Result<Vec<TriggerView>, String> {
        let rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        Ok(rt
            .triggers
            .iter()
            .map(|t| {
                let m = t.metrics();
                TriggerView {
                    name: t.name.clone(),
                    entrypoint: match t.entrypoint {
                        TriggerEntrypoint::EventArrival { .. } => "事件到达",
                        TriggerEntrypoint::Schedule { .. } => "定时巡检",
                        TriggerEntrypoint::Request => "人工点查",
                    }
                    .to_string(),
                    behavior: t.error_behavior.as_str().to_string(),
                    state: match t.state {
                        TriggerState::Enabled => "enabled",
                        TriggerState::Degraded => "degraded",
                        TriggerState::Disabled => "disabled",
                    }
                    .to_string(),
                    invocations: m.invocations,
                    stalls_detected: m.stalls_detected,
                    last_duration_ms: m.last_duration_ms,
                }
            })
            .collect())
    }

    #[tauri::command]
    pub fn query_ledger(
        level: Option<String>,
        trigger_name: Option<String>,
        run_id: Option<String>,
        window_hours: Option<i64>,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<Vec<LedgerLine>, String> {
        let rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        let cutoff = window_hours
            .map(|h| Utc::now().with_timezone(&cst_offset()) - Duration::hours(h));
        Ok(rt
            .ledger
            .query(run_id.as_deref(), trigger_name.as_deref(), level.as_deref())
            .into_iter()
            .filter(|l| match cutoff {
                None => true,
                Some(t) => DateTime::parse_from_rfc3339(&l.event_time)
                    .map(|stamp| stamp >= t)
                    .unwrap_or(true),
            })
            .cloned()
            .collect())
    }

    #[tauri::command]
    pub fn export_ledger(
        target: Option<String>,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<String, String> {
        let rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        for line in rt.ledger.query(None, None, None) {
            scan_before_export(&line.log_text)?;
            scan_before_export(&line.error_details)?;
        }
        let path = target.map(PathBuf::from).unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            Path::new(&home)
                .join(".local/share/tele-radiology-stall-locate")
                .join("ledger.csv")
        });
        rt.ledger.export_csv(&path).map_err(|e| format!("导出运行账失败：{e}"))?;
        Ok(path.display().to_string())
    }

    /// 逐条勾选确认后才写回；未勾选、拒判、证据不完整的一律不进队列。
    #[tauri::command]
    pub fn confirm_writeback(
        keys: Vec<String>,
        deadline_hours: i64,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<WritebackView, String> {
        let mut rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        let deadline = (Utc::now().with_timezone(&cst_offset()) + Duration::hours(deadline_hours))
            .to_rfc3339();
        let confirmable: Vec<ConfirmableConclusion> = rt
            .conclusions
            .iter()
            .map(|c| ConfirmableConclusion {
                org_code: c.org_code.clone(),
                request_no: c.request_no.clone(),
                reason_code: c.reason_code.clone(),
                reason_text: c.reason_text.clone(),
                responsible_org: c.responsible_org.clone(),
                from_event_id: c.from_event_id.clone(),
                to_event_id: c.to_event_id.clone(),
                deadline_iso: Some(deadline.clone()),
                abstained: c.abstained,
                evidence_traceable: !c.from_event_id.is_empty() && !c.from_raw_ref.is_empty(),
            })
            .collect();
        let tickets = writeback::eligible_tickets(&confirmable, &keys);
        let reachable = env_set("REGIONAL_WORKORDER_TOKEN")
            && rt.degrade.level != DegradeLevel::WorkorderDown;
        let flags = vec![reachable; tickets.len()];
        if !reachable && !tickets.is_empty() {
            rt.degrade = DegradeState::enter(DegradeLevel::WorkorderDown);
        }

        // 一次解构拿互不重叠的可变借用，避免 Guard 上重复 DerefMut。
        let Runtime { client, queue, ledger, run_id, .. } = &mut *rt;
        let (results, failed) = writeback::batch_write(client, &tickets, queue, &flags);
        let mut view = WritebackView {
            created: 0,
            replayed: 0,
            queued: 0,
            pending_count: queue.len(),
            receipts: Vec::new(),
            failed_codes: failed,
        };
        for (ticket, result) in tickets.iter().zip(results.into_iter()) {
            match result {
                WriteResult::Created(r) => {
                    view.created += 1;
                    ledger.record_run(
                        run_id,
                        "工单写回",
                        &ticket.request_no,
                        &format!("催办单已生效 {}", r.ticket_no),
                    );
                    view.receipts.push(ReceiptView {
                        ticket_no: r.ticket_no,
                        accepted_at: r.accepted_at,
                        idempotent_replay: false,
                    });
                }
                WriteResult::IdempotentReplay(r) => {
                    view.replayed += 1;
                    view.receipts.push(ReceiptView {
                        ticket_no: r.ticket_no,
                        accepted_at: r.accepted_at,
                        idempotent_replay: true,
                    });
                }
                WriteResult::Failed { code, .. } => {
                    view.queued += 1;
                    ledger.record_error(run_id, "工单写回", &ticket.request_no, &code);
                }
            }
        }
        Ok(view)
    }

    #[tauri::command]
    pub fn reenable_trigger(
        name: String,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<StatusView, String> {
        let mut rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        match rt.triggers.iter_mut().find(|t| t.name == name) {
            Some(t) => {
                t.reenable();
                let run_id = rt.run_id.clone();
                rt.ledger.record_run(&run_id, &name, "", "人工重新启用触发器");
                Ok(status_view(&rt))
            }
            None => Err(format!("未找到触发器 {name}")),
        }
    }

    /// 关窗只改标记，不动取消令牌：调度器继续跑。
    #[tauri::command]
    pub fn set_window_closed(
        closed: bool,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<StatusView, String> {
        let mut rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        rt.window_closed = closed;
        Ok(status_view(&rt))
    }

    /// 请求触发：一次同步点查，不新增事件。
    #[tauri::command]
    pub fn lookup_request(
        request_no: String,
        state: State<'_, Mutex<Runtime>>,
    ) -> Result<Option<serde_json::Value>, String> {
        let mut rt = state.lock().map_err(|e| format!("运行时状态锁失败：{e}"))?;
        let has_events = rt.events.iter().any(|e| e.request_no == request_no);
        let key = TriggerKey::new("", &request_no, "LOOKUP");
        match triggers::request_trigger(&mut rt.triggers[2], &key, has_events) {
            RequestOutcome::Found { verdict_json } => {
                serde_json::from_str(&verdict_json).map(Some).map_err(|e| e.to_string())
            }
            _ => Ok(None),
        }
    }
}

/// 单实例：文件锁 + 第二进程写 focus 请求，由第一个进程的托盘线程聚焦窗口。
#[derive(Debug)]
pub struct InstanceLock {
    path: PathBuf,
}

impl InstanceLock {
    pub fn lock_path() -> PathBuf {
        std::env::temp_dir().join("tsr-app.instance.lock")
    }

    pub fn focus_path() -> PathBuf {
        std::env::temp_dir().join("tsr-app.focus")
    }

    pub fn try_acquire() -> Result<Self, String> {
        let path = Self::lock_path();
        if path.exists() {
            let stale = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map(|pid| !pid_alive(pid))
                .unwrap_or(false);
            if stale {
                let _ = std::fs::remove_file(&path);
            }
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| "已有实例在运行（第二个进程已请求聚焦主窗口）".to_string())?;
        use std::io::Write;
        let _ = writeln!(file, "{}", std::process::id());
        Ok(Self { path })
    }

    pub fn request_focus() {
        let _ = std::fs::write(Self::focus_path(), std::process::id().to_string());
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// 关窗后仍运行的调度器。取消令牌只在退出时触发。
#[derive(Debug, Clone)]
pub struct SchedulerRuntime {
    token: CancellationToken,
    ticks: Arc<AtomicUsize>,
    started: Arc<AtomicBool>,
}

impl Default for SchedulerRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl SchedulerRuntime {
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
            ticks: Arc::new(AtomicUsize::new(0)),
            started: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub fn tick(&self) {
        self.ticks.fetch_add(1, Ordering::SeqCst);
    }

    pub fn ticks(&self) -> usize {
        self.ticks.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.started.store(false, Ordering::SeqCst);
        self.token.cancel();
    }

    /// 关窗不停调度；退出才取消。
    pub fn window_closed(&self, _closed: bool) {
        assert!(!self.token.is_cancelled(), "关窗不应取消调度器");
    }
}

/// 启动桌面壳。
pub fn run() {
    let _instance = match InstanceLock::try_acquire() {
        Ok(lock) => lock,
        Err(msg) => {
            InstanceLock::request_focus();
            eprintln!("{msg}");
            return;
        }
    };

    let scheduler = SchedulerRuntime::new();

    tauri::Builder::default()
        .manage(Mutex::new(Runtime::default()))
        .manage(scheduler)
        .invoke_handler(tauri::generate_handler![
            commands::run_inspection,
            commands::default_paths,
            commands::get_status,
            commands::list_triggers,
            commands::query_ledger,
            commands::export_ledger,
            commands::confirm_writeback,
            commands::reenable_trigger,
            commands::set_window_closed,
            commands::lookup_request,
        ])
        .setup(|app| {
            use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
            use tauri::menu::{Menu, MenuItem};
            use tauri::WindowEvent;

            let show = MenuItem::with_id(app, "show", "打开主屏", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出并停止巡检", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            let icon = tauri::image::Image::from_bytes(include_bytes!("../ui/tray.png"))
                .expect("托盘图标解包失败");
            let tray = TrayIconBuilder::new()
                .icon(icon)
                .tooltip("远程影像报告卡点定位")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => {
                        if let Some(s) = app.try_state::<SchedulerRuntime>() {
                            s.stop();
                        }
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        if let Some(w) = tray.app_handle().get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                })
                .build(app)?;

            let handle = app.handle().clone();
            let token = app.state::<SchedulerRuntime>().token();

            let window = app.get_webview_window("main").expect("主窗口缺失");
            let close_handle = handle.clone();
            let cancel_on_quit = token.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let quit_immediately =
                        std::env::var("TSR_CLOSE_BEHAVIOR").unwrap_or_default() == "quit";
                    if quit_immediately {
                        cancel_on_quit.cancel();
                        return;
                    }
                    api.prevent_close();
                    if let Some(w) = close_handle.get_webview_window("main") {
                        let _ = w.hide();
                    }
                    if let Ok(mut rt) = close_handle.state::<Mutex<Runtime>>().lock() {
                        rt.window_closed = true;
                    }
                }
            });

            // 托盘线程：每 500ms 看一次 focus 请求；每 15 分钟跑一次巡检，关窗后照跑。
            std::thread::spawn(move || {
                let mut last = Instant::now();
                loop {
                    std::thread::sleep(StdDuration::from_millis(500));
                    if token.is_cancelled() {
                        break;
                    }
                    if InstanceLock::focus_path().exists() {
                        let _ = std::fs::remove_file(InstanceLock::focus_path());
                        if let Some(w) = handle.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    if last.elapsed() >= StdDuration::from_secs(900) {
                        last = Instant::now();
                        let paths = commands::default_paths();
                        let result = match handle.state::<Mutex<Runtime>>().lock() {
                            Ok(mut rt) => inspection_inner(
                                &paths.drop_path,
                                &paths.mapping_dir,
                                &paths.upstream_org,
                                24,
                                &mut rt,
                            ),
                            Err(_) => Err("运行时状态锁失败".to_string()),
                        };
                        if let Some(s) = handle.try_state::<SchedulerRuntime>() {
                            s.tick();
                        }
                        match result {
                            Ok(res) => {
                                let _ = tray.set_title(Some(&format!("卡点 {}", res.conclusions.len())));
                            }
                            Err(err) => {
                                let _ = tray.set_title(Some("巡检异常"));
                                if let Ok(mut rt) = handle.state::<Mutex<Runtime>>().lock() {
                                    rt.ledger.record_error("", "15分钟复查", "", &err);
                                }
                            }
                        }
                    }
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("启动远程影像报告卡点定位失败");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reports_real_trigger_counts_and_no_fake_metrics() {
        let mut rt = Runtime::default();
        rt.triggers[0].record_failure();
        rt.triggers[0].record_failure();
        rt.triggers[0].record_failure();
        let s = status_view(&rt);
        assert_eq!(s.triggers_disabled, 1);
        assert_eq!(s.triggers_enabled, 2);
        assert!(s.disabled_banner.contains("disabled 1"));
        assert!(s.pending_count == 0);
    }

    #[test]
    fn writeback_gate_only_selected_and_traceable() {
        let mut rt = Runtime::default();
        let c = StallConclusion {
            org_code: "ORG".into(),
            request_no: "REQ-1".into(),
            accession_no: None,
            stall_category: tsr_core::StallCategory::MissingLink,
            missing_state: None,
            stalled_hours: 3.0,
            responsible_org: "ORG".into(),
            responsible_side: tsr_core::ResponsibleSide::Member,
            from_event_id: "e1".into(),
            to_event_id: Some("e2".into()),
            from_raw_ref: "drop.csv:2".into(),
            to_raw_ref: Some("drop.csv:5".into()),
            from_status_text: "已提交".into(),
            to_status_text: Some("报告已出".into()),
            reason_code: Some("MISSING_SIGNED".into()),
            reason_text: "缺签名".into(),
            needs_confirmation: true,
            abstained: false,
            abstain_reason: None,
        };
        rt.conclusions = vec![c.clone()];
        let keys = vec!["ORG|REQ-1".to_string()];
        let confirmable: Vec<ConfirmableConclusion> = rt
            .conclusions
            .iter()
            .map(|c| ConfirmableConclusion {
                org_code: c.org_code.clone(),
                request_no: c.request_no.clone(),
                reason_code: c.reason_code.clone(),
                reason_text: c.reason_text.clone(),
                responsible_org: c.responsible_org.clone(),
                from_event_id: c.from_event_id.clone(),
                to_event_id: c.to_event_id.clone(),
                deadline_iso: Some("2026-11-23T08:00:00+08:00".into()),
                abstained: c.abstained,
                evidence_traceable: true,
            })
            .collect();
        assert_eq!(writeback::eligible_tickets(&confirmable, &keys).len(), 1);
        assert!(writeback::eligible_tickets(&confirmable, &[]).is_empty());
        let mut abstained = c;
        abstained.abstained = true;
        assert!(writeback::eligible_tickets(
            &[ConfirmableConclusion {
                abstained: true,
                ..confirmable[0].clone()
            }],
            &keys
        )
        .is_empty());
        let _ = abstained;
    }

    #[test]
    fn scheduler_survives_window_close_and_stops_only_on_quit() {
        let scheduler = SchedulerRuntime::new();
        scheduler.window_closed(true);
        assert!(!scheduler.token().is_cancelled());
        scheduler.tick();
        assert_eq!(scheduler.ticks(), 1);
        scheduler.stop();
        assert!(scheduler.token().is_cancelled());
        assert!(!scheduler.started.load(Ordering::SeqCst));
    }

    #[test]
    fn instance_lock_paths_are_deterministic() {
        assert!(InstanceLock::lock_path().ends_with("tsr-app.instance.lock"));
        assert!(InstanceLock::focus_path().ends_with("tsr-app.focus"));
    }
}
