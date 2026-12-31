/**
 * PanelMate Open HMI — Main Shop-Floor Frontend Controller
 */

import { HMIWebSocketClient } from "./ws-client.js";
import { PageRenderer } from "./renderer.js";
import { HMIEditor } from "./editor.js";

const FONT_SCALES = [90, 100, 115, 130, 145];

const state = {
  project: null,
  currentPageId: null,
  driverType: "unknown",
  readOnly: false,
  pinRequired: false,
  hasProjectBackup: false,
  lastPayload: null,
  drawerOpen: false,
  activeDiagTab: "alarms",
  disconnected: false,
  disconnectSince: null,
};

// DOM References
const dom = {
  projectTitle: document.getElementById("project-title"),
  pageSubtitle: document.getElementById("page-subtitle"),
  commsChip: document.getElementById("comms-chip"),
  commsChipText: document.getElementById("comms-chip-text"),
  driverPill: document.getElementById("driver-pill"),
  tagsPill: document.getElementById("tags-pill"),
  clockPill: document.getElementById("clock-pill"),
  hmiGrid: document.getElementById("hmi-grid"),
  hmiPrimitivesSvg: document.getElementById("hmi-primitives-svg"),
  pageTabs: document.getElementById("page-tabs"),
  btnModeToggle: document.getElementById("btn-mode-toggle"),
  modeToggleLabel: document.getElementById("mode-toggle-label"),
  btnPlcAddrToggle: document.getElementById("btn-plc-addr-toggle"),
  plcAddrToggleLabel: document.getElementById("plc-addr-toggle-label"),
  btnFontDown: document.getElementById("btn-font-down"),
  btnFontUp: document.getElementById("btn-font-up"),
  fontScaleReadout: document.getElementById("font-scale-readout"),
  btnLogsDrawer: document.getElementById("btn-logs-drawer"),
  headerAlarmCount: document.getElementById("header-alarm-count"),
  drawer: document.getElementById("diagnostics-drawer"),
  btnCloseDrawer: document.getElementById("btn-close-drawer"),
  tabSimBtn: document.getElementById("tab-sim-btn"),
  diagAlarmsList: document.getElementById("diag-alarms-list"),
  diagActionsList: document.getElementById("diag-actions-list"),
  diagCommsList: document.getElementById("diag-comms-list"),
  btnAckAllDrawer: document.getElementById("btn-ack-all-drawer"),
  btnRefreshLogs: document.getElementById("btn-refresh-logs"),
  disconnectOverlay: document.getElementById("disconnect-overlay"),
  disconnectReason: document.getElementById("disconnect-reason"),
  disconnectTime: document.getElementById("disconnect-time"),
  disconnectRetry: document.getElementById("disconnect-retry"),
  btnMockRestore: document.getElementById("btn-mock-restore"),
  keypadOverlay: document.getElementById("keypad-overlay"),
  keypadTitle: document.getElementById("keypad-title"),
  keypadTag: document.getElementById("keypad-tag"),
  keypadSublabel: document.getElementById("keypad-sublabel"),
  keypadInput: document.getElementById("keypad-input"),
  keypadSubmit: document.getElementById("keypad-submit"),
  keypadCancel: document.getElementById("keypad-cancel"),
  toastRegion: document.getElementById("toast-region"),
};

function showToast(message, variant = "info") {
  const el = document.createElement("div");
  el.className = `toast-msg ${variant}`;
  el.textContent = message;
  dom.toastRegion.appendChild(el);
  setTimeout(() => el.remove(), 3200);
}

// ---------- Display Mode (Classic vs Accessible) & Font Scale ----------
function applyMode(mode) {
  const normalized = mode === "accessible" ? "accessible" : "classic";
  document.documentElement.dataset.mode = normalized;
  localStorage.setItem("hmi_mode", normalized);
  const isA11y = normalized === "accessible";
  dom.btnModeToggle.setAttribute("aria-pressed", String(isA11y));
  dom.modeToggleLabel.textContent = isA11y ? "Classic Mode" : "Accessible Mode";
  if (state.lastPayload) {
    renderer.applyStateUpdate(state.lastPayload);
  }
}

function applyShowPlcAddr(show) {
  const enabled = Boolean(show);
  document.documentElement.dataset.showPlcAddr = enabled ? "true" : "false";
  localStorage.setItem("hmi_show_plc_addr", enabled ? "true" : "false");
  if (dom.btnPlcAddrToggle) {
    dom.btnPlcAddrToggle.setAttribute("aria-pressed", String(enabled));
  }
  if (dom.plcAddrToggleLabel) {
    dom.plcAddrToggleLabel.textContent = enabled ? "PLC Addr: ON" : "PLC Addr: OFF";
  }
}

function applyFontScale(scale) {
  const valid = FONT_SCALES.includes(scale) ? scale : 100;
  document.documentElement.dataset.fontScale = String(valid);
  localStorage.setItem("hmi_font_scale", String(valid));
  dom.fontScaleReadout.textContent = `${valid}%`;
}

function stepFontScale(delta) {
  const current = Number(document.documentElement.dataset.fontScale || 100);
  const idx = FONT_SCALES.indexOf(current);
  const nextIdx = Math.max(0, Math.min(FONT_SCALES.length - 1, (idx === -1 ? 1 : idx) + delta));
  applyFontScale(FONT_SCALES[nextIdx]);
}

// ---------- Page Navigation ----------
const pageHistory = [];
let editor = null;

function activeProject() {
  return editor?.active && editor.draftProject ? editor.draftProject : state.project;
}

function selectPage(pageId, notifyServer = true, pushHistory = true) {
  const proj = activeProject();
  if (!proj) return;
  const page = proj.pages.find((p) => p.id === pageId) || proj.pages[0];
  if (!page) return;

  if (pushHistory && state.currentPageId && state.currentPageId !== page.id) {
    pageHistory.push(state.currentPageId);
    if (pageHistory.length > 50) pageHistory.shift();
  }

  state.currentPageId = page.id;
  const appEl = document.getElementById("hmi-shell");
  if (appEl) {
    appEl.classList.toggle("pixel-nav-mode", page.layout_mode === "pixel");
  }
  dom.pageSubtitle.textContent = `PAGE ${page.number}: ${page.title.toUpperCase()}`;
  renderer.renderPage(page);
  renderPageTabs();

  if (notifyServer) {
    wsClient.subscribePage(page.id);
  }
  if (state.lastPayload && state.lastPayload.page_id === page.id) {
    renderer.applyStateUpdate(state.lastPayload);
  }
  if (editor?.active) {
    editor.onPageChanged();
  }
}

function goPrevPage() {
  const proj = activeProject();
  if (pageHistory.length > 0) {
    const prevId = pageHistory.pop();
    selectPage(prevId, true, false);
  } else if (proj && proj.pages.length > 0) {
    const defId = proj.metadata?.default_page_id || proj.pages[0].id;
    selectPage(defId, true, false);
  }
}

function renderPageTabs() {
  const proj = activeProject();
  if (!proj) return;
  dom.pageTabs.innerHTML = "";
  for (const page of proj.pages) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.role = "tab";
    btn.className = `page-tab-btn${page.id === state.currentPageId ? " active" : ""}`;
    btn.setAttribute("aria-selected", String(page.id === state.currentPageId));
    btn.innerHTML = `<span class="page-num-key">P${page.number}</span><span>${escapeHtml(page.title)}</span>`;
    btn.addEventListener("click", () => selectPage(page.id, true));
    dom.pageTabs.appendChild(btn);
  }
}

function escapeHtml(str) {
  return String(str ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

// ---------- Disconnect Overlay ----------
function handleDisconnectChange({ disconnected, source, reason, attempts }) {
  if (disconnected) {
    if (!state.disconnected) {
      state.disconnectSince = new Date().toLocaleTimeString();
    }
    state.disconnected = true;
    dom.commsChip.dataset.state = "offline";
    dom.commsChipText.textContent = source === "plc" ? "PLC FAULT" : "SERVER OFFLINE";
    dom.disconnectReason.textContent = `Cause: ${reason}`;
    dom.disconnectTime.textContent = `Detected: ${state.disconnectSince}`;
    dom.disconnectRetry.textContent =
      source === "plc"
        ? "Waiting for PLC driver reconnection..."
        : `Reconnecting to HMI server (attempt ${attempts})...`;

    // Show simulator restore button only when in mock mode & PLC fault injected
    dom.btnMockRestore.classList.toggle("hidden", !(state.driverType === "mock" && source === "plc"));
    dom.disconnectOverlay.classList.remove("hidden");
  } else {
    state.disconnected = false;
    state.disconnectSince = null;
    dom.commsChip.dataset.state = "online";
    dom.commsChipText.textContent = "PLC ONLINE";
    dom.disconnectOverlay.classList.add("hidden");
  }
}

// ---------- Diagnostics & Local SQLite Logs Drawer ----------
function setDrawerOpen(open) {
  state.drawerOpen = open;
  dom.drawer.classList.toggle("hidden", !open);
  dom.btnLogsDrawer.setAttribute("aria-expanded", String(open));
  if (open) {
    refreshDiagnosticsLogs();
  }
}

function selectDiagTab(tabName) {
  state.activeDiagTab = tabName;
  document.querySelectorAll(".diag-tab").forEach((btn) => {
    const active = btn.dataset.tab === tabName;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-selected", String(active));
  });
  ["alarms", "actions", "comms", "simulator"].forEach((name) => {
    const panel = document.getElementById(`diag-panel-${name}`);
    if (panel) panel.classList.toggle("hidden", name !== tabName);
  });
  if (tabName !== "simulator") {
    refreshDiagnosticsLogs();
  }
}

function renderAllLogsData({ alarms, actions, comms }) {
  renderLogList(
    dom.diagAlarmsList,
    alarms,
    (row) => `[${row.code}] ${row.state} — ${row.priority.toUpperCase()}`,
    (row) => `${row.text} · ${formatShortTs(row.timestamp)}${row.acknowledged_by ? ` · Ack: ${row.acknowledged_by}` : ""}`
  );

  renderLogList(
    dom.diagActionsList,
    actions,
    (row) => `${row.action_type} ${row.address || ""} = ${row.value}`,
    (row) => `${row.success ? "OK" : "FAILED"} (${row.detail || ""}) · ${row.client_id} · ${formatShortTs(row.timestamp)}`
  );

  renderLogList(
    dom.diagCommsList,
    comms,
    (row) => `${row.event} [${row.driver}]`,
    (row) => `${row.detail} · ${formatShortTs(row.timestamp)}`
  );
}

async function refreshDiagnosticsLogs() {
  if (wsClient.send({ type: "get_logs", limit: 30 })) {
    return;
  }
  try {
    const [alarms, actions, comms] = await Promise.all([
      fetch("/api/logs/alarms?limit=30").then((r) => (r.ok ? r.json() : Promise.reject(r.status))),
      fetch("/api/logs/actions?limit=30").then((r) => (r.ok ? r.json() : Promise.reject(r.status))),
      fetch("/api/logs/comms?limit=30").then((r) => (r.ok ? r.json() : Promise.reject(r.status))),
    ]);
    renderAllLogsData({ alarms, actions, comms });
  } catch (err) {
    showToast(`Unable to load logs (${err})`, "warn");
  }
}

function renderLogList(container, rows, titleFn, subFn) {
  if (!rows || rows.length === 0) {
    container.innerHTML = `<div class="log-empty">No events recorded yet.</div>`;
    return;
  }
  container.innerHTML = rows
    .map(
      (row) => `
      <div class="log-row">
        <div class="log-row-top"><span>${escapeHtml(titleFn(row))}</span></div>
        <div class="log-row-sub">${escapeHtml(subFn(row))}</div>
      </div>`
    )
    .join("");
}

function formatShortTs(iso) {
  if (!iso) return "";
  try {
    return new Date(iso).toLocaleTimeString();
  } catch {
    return iso;
  }
}

// ---------- PanelMate Numeric Parameter Entry Modal ----------
let pendingEdit = null;

function openKeypad(editCtx) {
  if (state.disconnected) return;
  pendingEdit = editCtx;
  dom.keypadTitle.textContent = editCtx.title.toUpperCase();
  dom.keypadTag.textContent = editCtx.address;
  dom.keypadSublabel.textContent = editCtx.sublabel.toUpperCase();
  dom.keypadInput.value = Number(editCtx.currentValue ?? 0).toFixed(editCtx.decimals ?? 1);
  dom.keypadOverlay.classList.remove("hidden");
  dom.keypadInput.focus();
  dom.keypadInput.select();
}

function closeKeypad() {
  pendingEdit = null;
  dom.keypadOverlay.classList.add("hidden");
}

function submitKeypad() {
  if (!pendingEdit) return;
  const parsed = Number(dom.keypadInput.value);
  if (Number.isNaN(parsed)) {
    showToast("Enter a valid numeric value", "warn");
    return;
  }
  const value = Number(parsed.toFixed(pendingEdit.decimals ?? 1));
  wsClient.send({
    type: "action",
    template_id: pendingEdit.templateId,
    action_type: "SET",
    address: pendingEdit.address,
    value,
  });
  showToast(`Wrote ${pendingEdit.address} = ${value}`);
  closeKeypad();
}

dom.keypadSubmit?.addEventListener("click", submitKeypad);
dom.keypadCancel?.addEventListener("click", closeKeypad);
dom.keypadInput?.addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    e.preventDefault();
    submitKeypad();
  } else if (e.key === "Escape") {
    e.preventDefault();
    closeKeypad();
  }
});
document.querySelectorAll(".keypad-bumps [data-bump]").forEach((btn) => {
  btn.addEventListener("click", () => {
    if (!pendingEdit) return;
    const delta = Number(btn.dataset.bump || 0);
    const cur = Number(dom.keypadInput.value || 0);
    dom.keypadInput.value = (cur + delta).toFixed(pendingEdit.decimals ?? 1);
  });
});

// ---------- Renderer & WebSocket Setup ----------
const renderer = new PageRenderer({
  canvasEl: document.getElementById("hmi-canvas"),
  gridEl: dom.hmiGrid,
  svgEl: dom.hmiPrimitivesSvg,
  overlaySvgEl: document.getElementById("hmi-overlay-svg"),
  getProject: activeProject,
  onDiscreteAction: (templateId, action) => {
    if (action.type === "GOTO_PAGE" && action.target_page) {
      if (action.target_page === "__PREV_PAGE__") {
        goPrevPage();
      } else if (action.target_page === "__OFFLINE__") {
        setDrawerOpen(true);
        showToast("PanelMate Offline / Diagnostics");
      } else {
        selectPage(action.target_page, false);
        wsClient.sendDiscreteAction(templateId, action);
      }
    } else {
      wsClient.sendDiscreteAction(templateId, action);
    }
  },
  onMomentaryPress: (templateId, address) => {
    wsClient.startMomentary(templateId, address);
  },
  onMomentaryRelease: (templateId) => {
    wsClient.stopMomentary(templateId);
  },
  onAckAlarm: (alarmId) => {
    wsClient.acknowledgeAlarm(alarmId);
    showToast("Alarm acknowledged");
  },
  onEditValue: (editCtx) => {
    if (editor?.active) return;
    if (state.readOnly) {
      showToast("Read-Only Shadow Mode: PLC writes are disabled", "warn");
      return;
    }
    openKeypad(editCtx);
  },
  onEditorSelect: (sel) => {
    if (editor?.active) editor.handleCanvasSelect(sel);
  },
  onEditorGeometryChange: (evt) => {
    if (editor?.active) editor.handleGeometryChange(evt);
  },
});

editor = new HMIEditor({
  shellEl: document.getElementById("hmi-shell"),
  btnToggleEl: document.getElementById("btn-edit-mode"),
  toolbarEl: document.getElementById("editor-toolbar"),
  sidebarEl: document.getElementById("editor-sidebar"),
  datalistEl: document.getElementById("editor-known-tags"),
  alarmsModalEl: document.getElementById("alarms-editor-modal"),
  pinModalEl: document.getElementById("editor-pin-modal"),
  renderer,
  getState: () => state,
  onProjectCommitted: (savedProject, hasBackup) => {
    state.project = savedProject;
    state.hasProjectBackup = hasBackup;
    dom.projectTitle.textContent = savedProject?.metadata?.name || "PanelMate Open HMI";
    renderPageTabs();
  },
  onSelectPage: (pageId, notifyServer = false, pushHistory = false) => {
    selectPage(pageId, notifyServer, pushHistory);
  },
  onRenderTabs: () => renderPageTabs(),
  onToast: showToast,
  onReleaseHolds: () => wsClient.releaseAllMomentary(),
});

const wsClient = new HMIWebSocketClient({
  onWelcome: (msg) => {
    if (msg.setup_required) {
      window.location.href = "/setup";
      return;
    }
    state.project = msg.project;
    state.driverType = msg.driver_type || "unknown";
    state.readOnly = Boolean(msg.read_only);
    state.pinRequired = Boolean(msg.pin_required);
    state.hasProjectBackup = Boolean(msg.has_project_backup);
    dom.projectTitle.textContent = msg.project?.metadata?.name || "PanelMate Open HMI";
    dom.driverPill.textContent = `DRIVER: ${state.driverType.toUpperCase()}`;

    const roPill = document.getElementById("readonly-pill");
    if (roPill) {
      roPill.classList.toggle("hidden", !state.readOnly);
    }

    const isMock = state.driverType === "mock";
    dom.tabSimBtn.classList.toggle("hidden", !isMock);

    if (editor?.active) {
      editor._syncToolbarState();
      wsClient.subscribePage(state.currentPageId || msg.project?.metadata?.default_page_id || msg.project?.pages?.[0]?.id);
      return;
    }

    const startPage = state.currentPageId || msg.project?.metadata?.default_page_id || msg.project?.pages?.[0]?.id;
    selectPage(startPage, Boolean(state.currentPageId));
  },
  onStateUpdate: (payload) => {
    state.lastPayload = payload;
    const tagCount = payload.polled_tag_count ?? 0;
    const pollMs = payload.poll_ms;
    dom.tagsPill.textContent =
      typeof pollMs === "number" ? `TAGS: ${tagCount} · ${pollMs}ms` : `TAGS: ${tagCount}`;

    const alarmCount = (payload.alarms || []).length;
    dom.headerAlarmCount.textContent = String(alarmCount);
    dom.headerAlarmCount.classList.toggle("hidden", alarmCount === 0);

    if (payload.page_id === state.currentPageId) {
      renderer.applyStateUpdate(payload);
    }
  },
  onNavigate: (pageId) => {
    if (pageId && pageId !== state.currentPageId) {
      selectPage(pageId, false);
    }
  },
  onWatchdogRelease: (msg) => {
    showToast(`Watchdog released ${msg.address} (${msg.detail})`, "warn");
  },
  onLogsData: (msg) => {
    renderAllLogsData(msg);
  },
  onDisconnectChange: handleDisconnectChange,
  onToast: showToast,
});

// ---------- Event Listeners & Keyboard Shortcuts ----------
dom.btnModeToggle.addEventListener("click", () => {
  const next = document.documentElement.dataset.mode === "accessible" ? "classic" : "accessible";
  applyMode(next);
});
dom.btnPlcAddrToggle?.addEventListener("click", () => {
  const next = document.documentElement.dataset.showPlcAddr !== "true";
  applyShowPlcAddr(next);
});
dom.btnFontDown.addEventListener("click", () => stepFontScale(-1));
dom.btnFontUp.addEventListener("click", () => stepFontScale(1));
dom.btnLogsDrawer.addEventListener("click", () => setDrawerOpen(!state.drawerOpen));
dom.btnCloseDrawer.addEventListener("click", () => setDrawerOpen(false));
dom.btnRefreshLogs.addEventListener("click", refreshDiagnosticsLogs);
dom.btnAckAllDrawer.addEventListener("click", () => {
  wsClient.acknowledgeAlarm(null);
  setTimeout(refreshDiagnosticsLogs, 250);
});

document.querySelectorAll(".diag-tab").forEach((btn) => {
  btn.addEventListener("click", () => selectDiagTab(btn.dataset.tab));
});

// Simulator controls (only functional in mock mode; routed over WebSocket with HTTP fallback)
async function mockWrite(address, value) {
  if (wsClient.send({ type: "mock_write", address, value })) {
    return;
  }
  try {
    const res = await fetch("/api/mock/write", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ address, value }),
    });
    if (!res.ok) showToast(`Mock write failed (HTTP ${res.status})`, "warn");
  } catch (err) {
    showToast(`Mock write error: ${err.message}`, "warn");
  }
}

async function mockFault(disconnected, reason = "Simulated PLC link loss") {
  if (wsClient.send({ type: "mock_fault", disconnected, reason })) {
    return;
  }
  try {
    const res = await fetch("/api/mock/fault", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ disconnected, reason }),
    });
    if (!res.ok) showToast(`Mock fault toggle failed (HTTP ${res.status})`, "warn");
  } catch (err) {
    showToast(`Mock fault error: ${err.message}`, "warn");
  }
}

document.getElementById("sim-estop-on")?.addEventListener("click", () => mockWrite("B3:0/7", 1));
document.getElementById("sim-estop-off")?.addEventListener("click", () => mockWrite("B3:0/7", 0));
document.getElementById("sim-high-tank")?.addEventListener("click", () => mockWrite("F8:2", 92.0));
document.getElementById("sim-norm-tank")?.addEventListener("click", () => mockWrite("F8:2", 54.0));
document.getElementById("sim-overload-on")?.addEventListener("click", () => mockWrite("B3:0/9", 1));
document.getElementById("sim-overspeed")?.addEventListener("click", () => mockWrite("N7:11", 1650));
document.getElementById("sim-plc-drop")?.addEventListener("click", () => {
  setDrawerOpen(false);
  mockFault(true, "Simulated 1756-DHRIO DH+ bridge cable disconnect");
});
dom.btnMockRestore.addEventListener("click", () => mockFault(false, "Restored"));

// Global fail-safe: release momentary holds if browser tab loses focus or visibility
window.addEventListener("blur", () => wsClient.releaseAllMomentary());
document.addEventListener("visibilitychange", () => {
  if (document.hidden) wsClient.releaseAllMomentary();
});

// Accessible keyboard shortcuts
window.addEventListener("keydown", (e) => {
  if (e.altKey && e.key.toLowerCase() === "a") {
    e.preventDefault();
    applyMode(document.documentElement.dataset.mode === "accessible" ? "classic" : "accessible");
  } else if (e.altKey && e.key.toLowerCase() === "p") {
    e.preventDefault();
    applyShowPlcAddr(document.documentElement.dataset.showPlcAddr !== "true");
  } else if (e.altKey && e.key.toLowerCase() === "l") {
    e.preventDefault();
    setDrawerOpen(!state.drawerOpen);
  } else if (e.altKey && /^[1-9]$/.test(e.key)) {
    const proj = activeProject();
    const idx = Number(e.key) - 1;
    if (proj?.pages?.[idx]) {
      e.preventDefault();
      selectPage(proj.pages[idx].id, true);
    }
  } else if (e.key === "Escape" && state.drawerOpen) {
    setDrawerOpen(false);
  }
});

// Live shop-floor wall clock
function updateClock() {
  dom.clockPill.textContent = new Date().toLocaleTimeString([], { hour12: false });
}
updateClock();
setInterval(updateClock, 1000);

// Initialize persisted display preferences and connect WebSocket
applyMode(localStorage.getItem("hmi_mode") || "classic");
applyShowPlcAddr(localStorage.getItem("hmi_show_plc_addr") === "true");
applyFontScale(Number(localStorage.getItem("hmi_font_scale") || 100));
wsClient.connect();
