/* ===========================================================================
   远程影像报告卡点定位 · 窗口脚本
   ---------------------------------------------------------------------------
   全部数据经 Tauri IPC 取自 tsr-core；本文件不做业务判定，只做呈现与交互。
   契约缺字段时降级为空，不伪造指标、不伪造证据。
   =========================================================================== */

const { invoke } = window.__TAURI__?.core ?? { invoke: async () => null };

const el = (id) => document.getElementById(id);
const PAGE_SIZE = 100;
const LEDGER_PAGE = 200;

const CATEGORY_ZH = {
  MISSING_LINK: "状态链缺环",
  STALLED_TIMEOUT: "停留超阈值",
  UNDECIDABLE: "判不了",
};
const CATEGORY_ICON = {
  MISSING_LINK: "unlink",
  STALLED_TIMEOUT: "alert-triangle",
  UNDECIDABLE: "circle-alert",
};
const STATE_ZH = {
  Submitted: "已提交",
  Accepted: "已受理",
  ImageReceived: "影像已到位",
  Assigned: "已接单",
  ReportIssued: "报告已出",
  ReportSigned: "报告已签",
  ReportReturned: "报告已回传",
  ReceivedConfirmed: "基层已确认",
};

const state = {
  conclusions: [],
  events: new Map(),
  triggers: [],
  status: null,
  page: 1,
  ledgerPage: 1,
  ledger: [],
  selected: new Set(),
  drawerKey: null,
  elapsed: null,
};

function esc(value) {
  return String(value ?? "").replace(/[&<>"']/g, (ch) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[ch]
  );
}

function icon(name, cls = "icon") {
  return `<svg class="${cls}" aria-hidden="true"><use href="icons.svg#i-${name}"></use></svg>`;
}

function keyOf(c) {
  return `${c.org_code}|${c.request_no}`;
}

function call(cmd, args) {
  return invoke(cmd, args).catch(() => null);
}

function tagClass(category) {
  if (category === "STALLED_TIMEOUT") return "tag tag--timeout";
  if (category === "MISSING_LINK") return "tag tag--missing";
  return "tag tag--undecidable";
}

/* ---------------- 状态卡与自曝条 ---------------- */
function renderMetrics(status, data) {
  const s = status ?? {};
  const trigger = el("m-trigger");
  trigger.textContent = s.triggers_disabled
    ? `disabled ${s.triggers_disabled}`
    : `${s.triggers_enabled ?? 0} / ${s.triggers_enabled ?? 0}`;
  trigger.classList.toggle("metric-card__value--alert", Boolean(s.triggers_disabled));
  el("m-trigger-hint").textContent = s.disabled_banner || `${s.triggers_enabled ?? 0} 个触发器在岗`;

  el("m-today").textContent = String(data?.conclusions?.length ?? 0);
  el("m-today-hint").textContent = data?.as_of ? `判定基准 ${data.as_of}` : "判定基准 —";
  el("m-platform").textContent = s.platform ?? "—";
  el("m-platform-hint").textContent = s.degrade_message || "取数通道";
  el("m-model").textContent = s.model ?? "—";
  el("m-model-hint").textContent = s.degrade_message || "原因归因通道";
  el("rail-count").textContent = String(data?.conclusions?.length ?? 0);
  el("rail-next").textContent = s.next_inspection ? `下次巡检 ${s.next_inspection}` : "下次巡检 —";

  const bar = el("alertbar");
  const message = s.degrade_message || (s.triggers_disabled ? s.disabled_last_error : "");
  bar.hidden = !message && !s.triggers_disabled;
  if (!bar.hidden) {
    el("alert-title").textContent = s.degrade_message ? "已降级运行" : "触发器 disabled";
    el("alert-text").textContent = message || "修好配置后可一键恢复，恢复动作会写入运行账。";
    const action = el("alert-action");
    action.hidden = !(s.triggers_disabled && !s.degrade_message);
  }
}

/* ---------------- 清单三态 ---------------- */
function renderLoading() {
  const rows = [1, 2, 3, 4]
    .map(
      () =>
        '<tr><td colspan="9"><div class="skeleton__bar skeleton__bar--long"></div>' +
        '<div class="skeleton__bar skeleton__bar--mid"></div></td></tr>'
    )
    .join("");
  el("result").innerHTML = `<table class="skeleton"><tbody>${rows}</tbody></table>`;
  el("count").textContent = "正在装配状态链…";
}

function renderEmpty() {
  el("result").innerHTML = `
    <div class="state state--empty">
      ${icon("circle-check", "icon icon-lg")}
      <p class="state__title">当前没有卡住的远程诊断单</p>
      <p class="state__hint">把成员院状态流水放进投递目录，或填入区域平台地址后重新巡检。</p>
      <button class="btn btn--secondary" id="empty-retry" type="button">重新巡检</button>
    </div>`;
  el("count").textContent = "0 条结论";
  el("empty-retry").addEventListener("click", run);
}

function renderError(message) {
  el("result").innerHTML = `
    <div class="state state--error">
      ${icon("circle-x", "icon icon-lg")}
      <p class="state__title">巡检失败</p>
      <p class="state__hint">${esc(message)}</p>
      <button class="btn btn--secondary" id="error-retry" type="button">重试巡检</button>
    </div>`;
  el("count").textContent = "巡检失败";
  el("error-retry").addEventListener("click", run);
}

/* ---------------- 清单主体 ---------------- */
function visibleConclusions() {
  const q = el("search").value.trim().toLowerCase();
  const category = el("filter-category").value;
  const pending = el("filter-pending").checked;
  return state.conclusions.filter((c) => {
    if (q && !`${c.org_code} ${c.request_no}`.toLowerCase().includes(q)) return false;
    if (category && c.stall_category !== category) return false;
    if (pending && !c.needs_confirmation) return false;
    return true;
  });
}

function canSelect(c) {
  return !c.abstained && Boolean(c.from_event_id) && Boolean(c.from_raw_ref);
}

function renderRows(list) {
  const rows = list
    .map((c) => {
      const key = keyOf(c);
      const label = CATEGORY_ZH[c.stall_category] ?? c.stall_category;
      const iconName = CATEGORY_ICON[c.stall_category] ?? "circle-alert";
      const selectable = canSelect(c);
      const checked = state.selected.has(key) ? " checked" : "";
      const disabled = selectable ? "" : " disabled";
      const reason = c.abstained ? c.abstain_reason || "证据不足，判不了" : c.reason_text || "—";
      const hours = Number(c.stalled_hours || 0).toFixed(1);
      return `
        <tr data-key="${esc(key)}" class="${c.abstained ? "is-undecidable" : ""}">
          <td class="cell--check"><input type="checkbox" data-select="${esc(key)}"${checked}${disabled} aria-label="勾选确认 ${esc(c.request_no)}" /></td>
          <td><span class="${tagClass(c.stall_category)}">${icon(iconName)}${esc(label)}</span></td>
          <td class="cell--mono">${esc(c.org_code)}</td>
          <td class="cell--mono cell--req">${esc(c.request_no)}</td>
          <td>${esc(STATE_ZH[c.missing_state] ?? "—")}</td>
          <td class="num">${hours}</td>
          <td>${esc(c.responsible_org)}</td>
          <td class="cell--text" title="${esc(reason)}">${esc(reason)}</td>
          <td class="cell--action"><button class="btn btn--ghost" type="button" data-evidence="${esc(key)}">证据 ${icon("chevron-right")}</button></td>
        </tr>`;
    })
    .join("");
  return `
    <table class="table">
      <thead><tr>
        <th class="cell--check"><span class="visually-hidden">选择</span></th>
        <th>卡点类目</th><th>机构</th><th>申请单号</th><th>缺失环节</th>
        <th class="num">停留(h)</th><th>责任方</th><th>说明</th><th>证据</th>
      </tr></thead>
      <tbody>${rows}</tbody>
    </table>`;
}

function renderPager() {
  const pager = el("pager");
  const total = visibleConclusions().length;
  const pages = Math.max(1, Math.ceil(total / PAGE_SIZE));
  pager.hidden = total <= PAGE_SIZE;
  if (pager.hidden) return;
  el("pager-info").textContent = `第 ${state.page} / ${pages} 页 · 每页 ${PAGE_SIZE} 条 · 共 ${total} 条`;
  el("page-prev").disabled = state.page <= 1;
  el("page-next").disabled = state.page >= pages;
}

function syncSelection() {
  el("selected-count").textContent = `已选 ${state.selected.size} 条`;
  el("writeback").disabled = state.selected.size === 0;
  document.querySelectorAll("[data-select]").forEach((box) => {
    box.checked = state.selected.has(box.getAttribute("data-select"));
  });
}

function render() {
  const list = visibleConclusions();
  state.page = Math.min(state.page, Math.max(1, Math.ceil(list.length / PAGE_SIZE)));
  el("count").textContent = `${list.length} 条结论 · 判定基准 ${state.status?.as_of || "—"}`;
  if (!list.length) {
    if (state.conclusions.length) {
      el("result").innerHTML = `
        <div class="state state--empty">
          ${icon("search", "icon icon-lg")}
          <p class="state__title">没有符合筛选条件的结论</p>
          <p class="state__hint">清掉搜索词或把类目筛回「全部类目」。</p>
        </div>`;
    } else {
      renderEmpty();
    }
  } else {
    const start = (state.page - 1) * PAGE_SIZE;
    el("result").innerHTML = renderRows(list.slice(start, start + PAGE_SIZE));
    el("result").querySelectorAll("[data-select]").forEach((box) => {
      box.addEventListener("change", () => {
        const key = box.getAttribute("data-select");
        if (box.checked) state.selected.add(key);
        else state.selected.delete(key);
        syncSelection();
      });
    });
  }
  renderPager();
  syncSelection();
}

/* ---------------- 证据抽屉：真实事件、时间戳、原话、原文定位 ---------------- */
function eventCard(label, ev, fallbackText, fallbackRef) {
  if (!ev) {
    return `
      <article class="event-card event-card--missing">
        <p class="event-card__label">${esc(label)}</p>
        <p class="event-card__status">${esc(fallbackText || "—")}</p>
        <p class="event-card__ref">${esc(fallbackRef || "事件未随结论返回")}</p>
      </article>`;
  }
  const status = ev.status_text ?? "—";
  const time = ev.event_time ? String(ev.event_time).replace("T", " ").slice(0, 25) : "—";
  return `
    <article class="event-card">
      <p class="event-card__label">${esc(label)} · ${esc(ev.source ?? "本地事件")}</p>
      <p class="event-card__status">${esc(status)}</p>
      <dl class="event-card__meta">
        <div><dt>事件号</dt><dd class="cell--mono">${esc(ev.event_id)}</dd></div>
        <div><dt>发生时间</dt><dd class="num">${esc(time)}</dd></div>
        <div><dt>原文定位</dt><dd class="cell--mono">${esc(ev.raw_ref)}</dd></div>
      </dl>
    </article>`;
}

function openDrawer(key) {
  const c = state.conclusions.find((x) => keyOf(x) === key);
  if (!c) return;
  state.drawerKey = key;
  el("drawer-title").textContent = `${c.org_code} · ${c.request_no}`;
  const from = state.events.get(c.from_event_id);
  const to = c.to_event_id ? state.events.get(c.to_event_id) : null;
  const stage = c.abstained ? "拒判 · 不进写回" : state.selected.has(key) ? "已确认 · 待写回" : "建议 · 待确认";
  el("drawer-body").innerHTML = `
    <section class="drawer__events">
      <h3 class="drawer__section-title">证据事件对</h3>
      ${eventCard("起点事件", from, c.from_status_text, c.from_raw_ref)}
      <div class="trace-link">${icon("chevron-right")} <span>状态链在此中断</span></div>
      ${eventCard("终点事件", to, c.to_status_text || "无后续事件", c.to_raw_ref || "超时类结论没有终点事件")}
    </section>
    <section class="drawer__verdict">
      <h3 class="drawer__section-title">结论与处置</h3>
      <dl class="detail">
        <div><dt>卡点类目</dt><dd><span class="${tagClass(c.stall_category)}">${esc(CATEGORY_ZH[c.stall_category] ?? c.stall_category)}</span></dd></div>
        <div><dt>缺失环节</dt><dd>${esc(STATE_ZH[c.missing_state] ?? "—")}</dd></div>
        <div><dt>停留时长</dt><dd class="num">${Number(c.stalled_hours || 0).toFixed(1)} h</dd></div>
        <div><dt>责任机构</dt><dd>${esc(c.responsible_org)}</dd></div>
        <div><dt>原因类目</dt><dd class="cell--mono">${esc(c.reason_code ?? "—")}</dd></div>
        <div><dt>当前阶段</dt><dd>${esc(stage)}</dd></div>
      </dl>
      <p class="drawer__reason">${esc(c.abstain_reason || c.reason_text || "—")}</p>
      <p class="drawer__notice">结论只是建议；写回前必须逐条确认，催办单才是草稿，回执号才是已生效事实。</p>
    </section>`;
  el("drawer-toggle").disabled = !canSelect(c);
  el("drawer-toggle").textContent = state.selected.has(key) ? "移出写回确认" : "加入写回确认";
  if (!el("drawer").open) el("drawer").showModal();
}

/* ---------------- 运行账视图 ---------------- */
function renderLedger() {
  const lines = state.ledger;
  const start = (state.ledgerPage - 1) * LEDGER_PAGE;
  const slice = lines.slice(start, start + LEDGER_PAGE);
  el("ledger-count").textContent = `${lines.length} 条记录`;
  if (!slice.length) {
    el("ledger-result").innerHTML = `
      <div class="state state--empty">
        ${icon("scroll-text", "icon icon-lg")}
        <p class="state__title">运行账暂无记录</p>
        <p class="state__hint">跑一次巡检后，这里会出现每次触发的成败与错误详情。</p>
      </div>`;
    return;
  }
  const rows = slice
    .map(
      (l) => `
      <tr class="${l.log_level === "ERROR" ? "is-error" : ""}">
        <td class="cell--mono">${esc(l.run_id)}</td>
        <td>${esc(l.trigger_name)}</td>
        <td><span class="level level--${esc(l.log_level.toLowerCase())}">${esc(l.log_level)}</span></td>
        <td class="num">${esc(l.event_time)}</td>
        <td class="cell--mono">${esc(l.request_no)}</td>
        <td class="cell--text" title="${esc(l.log_text)}">${esc(l.log_text)}</td>
        <td class="cell--text" title="${esc(l.error_details)}">${esc(l.error_details)}</td>
      </tr>`
    )
    .join("");
  el("ledger-result").innerHTML = `
    <table class="table"><thead><tr>
      <th>run_id</th><th>触发器</th><th>级别</th><th>时间</th><th>申请单</th><th>日志</th><th>错误详情</th>
    </tr></thead><tbody>${rows}</tbody></table>`;
}

async function loadLedger() {
  const lines = await call("query_ledger", {
    level: el("ledger-level").value || null,
    triggerName: el("ledger-trigger").value || null,
    windowHours: el("ledger-window").value ? Number(el("ledger-window").value) : null,
  });
  state.ledger = Array.isArray(lines) ? lines : [];
  state.ledgerPage = 1;
  renderLedger();
}

/* ---------------- 反馈 ---------------- */
let toastTimer = null;
function toast(message, kind = "info") {
  const node = el("toast");
  node.textContent = message;
  node.className = `toast toast--${kind}`;
  node.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (node.hidden = true), 4000);
}

/* ---------------- 主流程 ---------------- */
function renderRunSummary(data, elapsed) {
  el("r-time").textContent = data?.as_of || "—";
  el("r-elapsed").textContent = elapsed == null ? "—" : `${elapsed} ms`;
  el("r-events").textContent = String(data?.event_count ?? 0);
  el("r-rejected").textContent = String(data?.rejected_count ?? 0);
  el("r-unmapped").textContent = String(data?.unmapped_count ?? 0);
  el("r-unidentified").textContent = String(data?.unidentified_count ?? 0);
}

async function run() {
  el("run").disabled = true;
  renderLoading();
  const started = performance.now();
  try {
    const data = await invoke("run_inspection", {
      dropPath: el("drop").value,
      mappingDir: el("mapping").value,
      upstreamOrg: el("upstream").value,
      stallThresholdHours: Number(el("threshold").value),
    });
    state.conclusions = data.conclusions || [];
    state.events = new Map((data.events || []).map((e) => [e.event_id, e]));
    state.selected.clear();
    state.page = 1;
    state.status = (await call("get_status")) || data.status || null;
    if (state.status && !state.status.as_of) state.status.as_of = data.as_of;
    state.triggers = (await call("list_triggers")) || [];
    render();
    renderMetrics(state.status, data);
    renderRunSummary(data, Math.round(performance.now() - started));
    await loadLedger();
  } catch (err) {
    renderError(typeof err === "string" ? err : JSON.stringify(err));
    state.status = await call("get_status");
    renderMetrics(state.status, null);
  } finally {
    el("run").disabled = false;
  }
}

async function writeback() {
  const keys = [...state.selected];
  if (!keys.length) return;
  el("writeback").disabled = true;
  const result = await call("confirm_writeback", { keys, deadlineHours: 24 });
  if (!result) {
    toast("写回通道暂不可用，请查看运行账", "error");
    el("writeback").disabled = false;
    return;
  }
  const parts = [
    `建成 ${result.created ?? 0}`,
    `幂等命中 ${result.replayed ?? 0}`,
    `待发 ${result.queued ?? 0}`,
  ];
  toast(`催办单：${parts.join(" · ")}`, result.queued ? "warn" : "ok");
  if (result.created || result.replayed) state.selected.clear();
  state.status = (await call("get_status")) || state.status;
  render();
  renderMetrics(state.status, null);
  await loadLedger();
}

function switchView(view) {
  const stalls = view === "stalls";
  el("view-stalls").hidden = !stalls;
  el("view-ledger").hidden = stalls;
  document.querySelectorAll(".rail__link").forEach((btn) => {
    const active = btn.getAttribute("data-view") === view;
    btn.classList.toggle("is-active", active);
    if (active) btn.setAttribute("aria-current", "page");
    else btn.removeAttribute("aria-current");
  });
  if (!stalls) loadLedger();
}

/* ---------------- 事件绑定 ---------------- */
el("run").addEventListener("click", run);
el("writeback").addEventListener("click", writeback);
el("search").addEventListener("input", () => { state.page = 1; render(); });
el("filter-category").addEventListener("change", () => { state.page = 1; render(); });
el("filter-pending").addEventListener("change", () => { state.page = 1; render(); });
el("drawer-close").addEventListener("click", () => el("drawer").close());
el("drawer-evidence-close").addEventListener("click", () => el("drawer").close());
el("drawer-toggle").addEventListener("click", () => {
  if (!state.drawerKey) return;
  if (state.selected.has(state.drawerKey)) state.selected.delete(state.drawerKey);
  else state.selected.add(state.drawerKey);
  openDrawer(state.drawerKey);
  render();
});
el("page-prev").addEventListener("click", () => {
  if (state.page > 1) { state.page -= 1; render(); }
});
el("page-next").addEventListener("click", () => {
  if (state.page < Math.ceil(visibleConclusions().length / PAGE_SIZE)) { state.page += 1; render(); }
});
el("result").addEventListener("click", (ev) => {
  const btn = ev.target.closest("[data-evidence]");
  if (btn) openDrawer(btn.getAttribute("data-evidence"));
});
document.querySelectorAll(".rail__link").forEach((btn) =>
  btn.addEventListener("click", () => switchView(btn.getAttribute("data-view")))
);
["ledger-level", "ledger-trigger", "ledger-window"].forEach((id) =>
  el(id).addEventListener("change", loadLedger)
);
el("export-ledger").addEventListener("click", async () => {
  const path = await call("export_ledger", { target: null });
  toast(path ? `已导出到 ${path}` : "导出失败：请先巡检生成运行账", path ? "ok" : "error");
});
el("alert-action").addEventListener("click", async () => {
  const disabled = state.triggers.find((t) => t.state === "disabled");
  if (!disabled) return;
  const status = await call("reenable_trigger", { name: disabled.name });
  if (status) {
    state.status = status;
    renderMetrics(status, null);
    await loadLedger();
    toast(`${disabled.name} 已恢复`, "ok");
  }
});

call("default_paths").then((p) => {
  if (!p) return;
  el("drop").value = p.drop_path ?? "";
  el("mapping").value = p.mapping_dir ?? "";
  el("upstream").value = p.upstream_org ?? "";
});
