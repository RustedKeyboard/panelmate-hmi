/**
 * PanelMate Open HMI — In-Browser Screen, Tag, Color & Alarm Editor (Zero Dependencies).
 *
 * Lets engineers and supervisors edit buttons, widgets, PLC tags/expressions,
 * multi-state colors, 5-slot softkey controls, static text/graphics, page colors,
 * Global Expression Alarms (`project.alarms`), and the PanelMate Message Library
 * (`project.messages` + `project.message_styles`) directly in the browser.
 */

const PM_COLOR_PALETTE = [
  "#081b4d", "#0f172a", "#145ad8", "#0284c7",
  "#0ed1b2", "#16a34a", "#22c55e", "#facc15",
  "#f59e0b", "#dc2626", "#ef4444", "#7c3aed",
  "#cbd5e1", "#94a3b8", "#f8fafc", "#000000",
];

const TAG_EXTRACT_RE = /\b(?:[A-Za-z0-9_]+\.)?[BNFSTCION]\d*(?::\d+(?:\.[A-Za-z]+)?(?:\/\d+)?|\/\d+)\b/gi;

function deepClone(obj) {
  if (typeof structuredClone === "function") return structuredClone(obj);
  return JSON.parse(JSON.stringify(obj));
}

function escapeHtml(str) {
  return String(str ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function escapeAttr(str) {
  return escapeHtml(str).replaceAll("'", "&#39;");
}

function normalizeHex(val, fallback = "#145ad8") {
  const s = String(val ?? "").trim();
  if (/^#[0-9a-fA-F]{6}$/.test(s)) return s;
  if (/^#[0-9a-fA-F]{3}$/.test(s)) {
    return `#${s[1]}${s[1]}${s[2]}${s[2]}${s[3]}${s[3]}`;
  }
  return fallback;
}

function extractTagsFromExpr(expr) {
  if (!expr) return [];
  const matches = String(expr).match(TAG_EXTRACT_RE) || [];
  const out = [];
  for (const m of matches) {
    const up = m.toUpperCase();
    if (!out.includes(up)) out.push(up);
  }
  return out;
}

function uniqueId(prefix, existingIds) {
  let n = 1;
  while (existingIds.has(`${prefix}_${n}`)) n += 1;
  return `${prefix}_${n}`;
}

export class HMIEditor {
  constructor({
    shellEl,
    btnToggleEl,
    toolbarEl,
    sidebarEl,
    datalistEl,
    alarmsModalEl,
    pinModalEl,
    renderer,
    getState,
    onProjectCommitted,
    onSelectPage,
    onRenderTabs,
    onToast,
    onReleaseHolds,
  }) {
    this.shellEl = shellEl;
    this.btnToggleEl = btnToggleEl;
    this.toolbarEl = toolbarEl;
    this.sidebarEl = sidebarEl;
    this.datalistEl = datalistEl;
    this.alarmsModalEl = alarmsModalEl;
    this.pinModalEl = pinModalEl;
    this.renderer = renderer;
    this.getState = getState;
    this.onProjectCommitted = onProjectCommitted;
    this.onSelectPage = onSelectPage;
    this.onRenderTabs = onRenderTabs;
    this.onToast = onToast;
    this.onReleaseHolds = onReleaseHolds;

    this.active = false;
    this.draftProject = null;
    this.undoStack = [];
    this.dirty = false;
    this.selection = { kind: "page" };
    this.sessionPin = "";
    this.alarmTab = "alarms"; // "alarms" | "messages"
    this.msgSearch = "";
    this.msgFilter = "all"; // "all" | "faults" | "has_addr" | "missing_addr"
    this.msgPage = 0;
    this.msgPageSize = 50;
    this.sideMsgSearch = "";
    this.sideMsgScope = "range"; // "range" | "all" | "missing_addr" | "has_addr"
    this.sideMsgPage = 0;
    this.sideMsgPageSize = 30;

    this._initToolbar();
    this._bindGlobalEvents();
  }

  getActiveProject() {
    return this.active && this.draftProject ? this.draftProject : this.getState().project;
  }

  getCurrentPage() {
    const proj = this.getActiveProject();
    if (!proj || !Array.isArray(proj.pages) || proj.pages.length === 0) return null;
    const cid = this.getState().currentPageId;
    return proj.pages.find((p) => p.id === cid) || proj.pages[0];
  }

  _initToolbar() {
    if (!this.toolbarEl) return;
    this.toolbarEl.innerHTML = `
      <div class="editor-tb-group">
        <span class="editor-badge">EDIT MODE</span>
        <span class="editor-dirty-pill hidden" id="ed-dirty-pill">UNSAVED CHANGES</span>
        <button type="button" class="ed-btn" id="ed-add-btn">+ Button</button>
        <button type="button" class="ed-btn" id="ed-add-ind">+ Indicator</button>
        <button type="button" class="ed-btn" id="ed-add-ro">+ Readout</button>
        <button type="button" class="ed-btn" id="ed-add-bar">+ Bargraph</button>
        <button type="button" class="ed-btn" id="ed-add-alm">+ Banner</button>
        <button type="button" class="ed-btn" id="ed-add-txt">+ Text</button>
      </div>
      <div class="editor-tb-group">
        <button type="button" class="ed-btn accent" id="ed-btn-page">Page &amp; Colors</button>
        <button type="button" class="ed-btn accent" id="ed-btn-alarms">Alarms &amp; Messages (<span id="ed-alm-count">0</span>)</button>
        <label class="ed-hint" for="ed-snap-sel" style="display:flex;align-items:center;gap:4px;">
          Snap:
          <select id="ed-snap-sel" class="ed-select-inline">
            <option value="1">1px</option>
            <option value="4" selected>4px</option>
            <option value="8">8px</option>
          </select>
        </label>
        <button type="button" class="ed-btn" id="ed-btn-undo" disabled>Undo</button>
        <button type="button" class="ed-btn" id="ed-btn-restore">Restore Backup</button>
        <button type="button" class="ed-btn" id="ed-btn-export">Export JSON</button>
        <button type="button" class="ed-btn" id="ed-btn-cancel">Cancel</button>
        <button type="button" class="ed-btn primary" id="ed-btn-save">Save &amp; Apply</button>
        <button type="button" class="ed-btn" id="ed-btn-done">Done</button>
      </div>
    `;

    this.toolbarEl.querySelector("#ed-add-btn").addEventListener("click", () => this.addTemplate("control_button"));
    this.toolbarEl.querySelector("#ed-add-ind").addEventListener("click", () => this.addTemplate("indicator"));
    this.toolbarEl.querySelector("#ed-add-ro").addEventListener("click", () => this.addTemplate("readout"));
    this.toolbarEl.querySelector("#ed-add-bar").addEventListener("click", () => this.addTemplate("bargraph"));
    this.toolbarEl.querySelector("#ed-add-alm").addEventListener("click", () => this.addTemplate("alarm_banner"));
    this.toolbarEl.querySelector("#ed-add-txt").addEventListener("click", () => this.addTextPrimitive());
    this.toolbarEl.querySelector("#ed-btn-page").addEventListener("click", () => {
      this.select({ kind: "page" });
    });
    this.toolbarEl.querySelector("#ed-btn-alarms").addEventListener("click", () => this.openAlarmsModal());
    this.toolbarEl.querySelector("#ed-snap-sel").addEventListener("change", (e) => {
      this.renderer.setEditorSnap(Number(e.target.value));
    });
    this.toolbarEl.querySelector("#ed-btn-undo").addEventListener("click", () => this.undo());
    this.toolbarEl.querySelector("#ed-btn-restore").addEventListener("click", () => this.restoreBackup());
    this.toolbarEl.querySelector("#ed-btn-export").addEventListener("click", () => this.exportJson());
    this.toolbarEl.querySelector("#ed-btn-cancel").addEventListener("click", () => this.cancelChanges());
    this.toolbarEl.querySelector("#ed-btn-save").addEventListener("click", () => this.saveProject(false));
    this.toolbarEl.querySelector("#ed-btn-done").addEventListener("click", () => this.requestExit());
  }

  _bindGlobalEvents() {
    if (this.btnToggleEl) {
      this.btnToggleEl.addEventListener("click", () => this.toggle());
    }
    window.addEventListener("keydown", (e) => {
      if (e.altKey && e.key.toLowerCase() === "e") {
        e.preventDefault();
        this.toggle();
        return;
      }
      if (!this.active) return;
      const tag = (document.activeElement?.tagName || "").toUpperCase();
      const inInput = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z" && !inInput) {
        e.preventDefault();
        this.undo();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        this.saveProject(false);
      } else if (e.key === "Delete" && !inInput && this.selection?.kind === "template") {
        e.preventDefault();
        this.deleteSelected();
      } else if (e.key === "Escape" && this.alarmsModalEl && !this.alarmsModalEl.classList.contains("hidden")) {
        this.closeAlarmsModal();
      }
    });
  }

  async toggle() {
    if (this.active) {
      this.requestExit();
    } else {
      await this.enter();
    }
  }

  async enter() {
    const st = this.getState();
    if (!st.project) {
      this.onToast("No project loaded to edit", "warn");
      return;
    }
    if (st.pinRequired && !this.sessionPin) {
      const ok = await this._promptPin();
      if (!ok) return;
    }

    if (this.onReleaseHolds) this.onReleaseHolds();
    this.draftProject = deepClone(st.project);
    if (!this.draftProject.messages) this.draftProject.messages = {};
    if (!this.draftProject.message_styles) this.draftProject.message_styles = {};
    if (!this.draftProject.message_addresses) this.draftProject.message_addresses = {};
    this.undoStack = [];
    this.dirty = false;
    this.active = true;
    this.selection = { kind: "page" };
    this.sideMsgSearch = "";
    this.sideMsgScope = "range";
    this.sideMsgPage = 0;

    this.shellEl?.classList.add("edit-mode-active");
    this.toolbarEl?.classList.remove("hidden");
    this.sidebarEl?.classList.remove("hidden");
    if (this.btnToggleEl) {
      this.btnToggleEl.setAttribute("aria-pressed", "true");
      this.btnToggleEl.textContent = "Exit Edit";
    }

    this._refreshTagDatalist();
    this._syncToolbarState();
    this.renderer.setEditMode(true);
    this.onSelectPage(st.currentPageId, false, false);
    this.renderer.setEditorSelection(this.selection);
    this.renderInspector();
    this.onToast("Edit Mode active — PLC operator writes are locked out on this tab");
  }

  requestExit() {
    if (!this.active) return;
    if (this.dirty) {
      const ok = window.confirm("You have unsaved changes. Discard them and exit Edit Mode?");
      if (!ok) return;
    }
    this._exitNow();
  }

  cancelChanges() {
    if (!this.active) return;
    if (this.dirty && !window.confirm("Discard all unsaved edits?")) return;
    this._exitNow();
  }

  _exitNow() {
    this.active = false;
    this.draftProject = null;
    this.undoStack = [];
    this.dirty = false;
    this.selection = null;
    this.closeAlarmsModal();

    this.shellEl?.classList.remove("edit-mode-active");
    this.toolbarEl?.classList.add("hidden");
    this.sidebarEl?.classList.add("hidden");
    if (this.btnToggleEl) {
      this.btnToggleEl.setAttribute("aria-pressed", "false");
      this.btnToggleEl.textContent = "Edit Screen";
    }

    this.renderer.setEditMode(false);
    const st = this.getState();
    if (st.project) {
      this.onSelectPage(st.currentPageId, false, false);
    }
  }

  _promptPin() {
    return new Promise((resolve) => {
      if (!this.pinModalEl) {
        resolve(false);
        return;
      }
      const input = this.pinModalEl.querySelector("#ed-pin-input");
      const errEl = this.pinModalEl.querySelector("#ed-pin-error");
      const btnOk = this.pinModalEl.querySelector("#ed-pin-submit");
      const btnCancel = this.pinModalEl.querySelector("#ed-pin-cancel");
      errEl.classList.add("hidden");
      input.value = "";
      this.pinModalEl.classList.remove("hidden");
      input.focus();

      const cleanup = () => {
        btnOk.removeEventListener("click", onSubmit);
        btnCancel.removeEventListener("click", onCancel);
        input.removeEventListener("keydown", onKey);
        this.pinModalEl.classList.add("hidden");
      };
      const onCancel = () => {
        cleanup();
        resolve(false);
      };
      const onSubmit = async () => {
        const pin = input.value.trim();
        try {
          const res = await fetch("/api/setup/verify-pin", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ pin }),
          });
          const data = await res.json();
          if (res.ok && data.ok) {
            this.sessionPin = pin;
            cleanup();
            resolve(true);
          } else {
            errEl.textContent = data.error || "Incorrect Supervisor PIN.";
            errEl.classList.remove("hidden");
          }
        } catch (err) {
          errEl.textContent = `PIN check failed: ${err.message}`;
          errEl.classList.remove("hidden");
        }
      };
      const onKey = (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          onSubmit();
        } else if (e.key === "Escape") {
          e.preventDefault();
          onCancel();
        }
      };
      btnOk.addEventListener("click", onSubmit);
      btnCancel.addEventListener("click", onCancel);
      input.addEventListener("keydown", onKey);
    });
  }

  _authHeaders(extra = {}) {
    const h = { ...extra };
    if (this.sessionPin) h["X-Setup-Pin"] = this.sessionPin;
    return h;
  }

  _pushUndo() {
    if (!this.draftProject) return;
    this.undoStack.push(deepClone(this.draftProject));
    if (this.undoStack.length > 40) this.undoStack.shift();
    this.dirty = true;
    this._syncToolbarState();
  }

  _markDirty() {
    this.dirty = true;
    this._syncToolbarState();
  }

  _syncToolbarState() {
    if (!this.toolbarEl) return;
    const dirtyPill = this.toolbarEl.querySelector("#ed-dirty-pill");
    if (dirtyPill) dirtyPill.classList.toggle("hidden", !this.dirty);
    const undoBtn = this.toolbarEl.querySelector("#ed-btn-undo");
    if (undoBtn) undoBtn.disabled = this.undoStack.length === 0;
    const restoreBtn = this.toolbarEl.querySelector("#ed-btn-restore");
    if (restoreBtn) restoreBtn.disabled = !this.getState().hasProjectBackup;
    const almCount = this.toolbarEl.querySelector("#ed-alm-count");
    if (almCount && this.draftProject) {
      const nAlarms = (this.draftProject.alarms || []).length;
      const nMsgs = Object.keys(this.draftProject.messages || {}).length;
      almCount.textContent = `${nAlarms} / ${nMsgs}`;
    }
  }

  undo() {
    if (!this.active || this.undoStack.length === 0) return;
    this.draftProject = this.undoStack.pop();
    this.dirty = this.undoStack.length > 0;
    this._refreshTagDatalist();
    this._rerenderCanvas();
    this.renderInspector();
    this._syncToolbarState();
    this.onToast("Undid last edit");
  }

  _refreshTagDatalist() {
    if (!this.datalistEl || !this.draftProject) return;
    const tags = new Set();
    for (const a of this.draftProject.alarms || []) {
      for (const t of a.tags || []) tags.add(String(t).toUpperCase());
      for (const t of extractTagsFromExpr(a.expression)) tags.add(t);
    }
    for (const addr of Object.values(this.draftProject.message_addresses || {})) {
      const up = String(addr || "").trim().toUpperCase();
      if (up) tags.add(up);
    }
    for (const p of this.draftProject.pages || []) {
      for (const tpl of p.templates || []) {
        for (const t of tpl.tags || []) tags.add(String(t).toUpperCase());
        for (const t of extractTagsFromExpr(tpl.value_expression)) tags.add(t);
        for (const t of extractTagsFromExpr(tpl.options?.secondary_value_expression)) tags.add(t);
        if (tpl.action?.address) tags.add(String(tpl.action.address).toUpperCase());
        if (tpl.options?.write_address) tags.add(String(tpl.options.write_address).toUpperCase());
        for (const c of tpl.options?.controls || []) {
          if (c?.address) tags.add(String(c.address).toUpperCase());
        }
      }
    }
    this.datalistEl.innerHTML = Array.from(tags)
      .sort()
      .map((t) => `<option value="${escapeAttr(t)}"></option>`)
      .join("");
  }

  _rerenderCanvas() {
    const page = this.getCurrentPage();
    if (!page) return;
    this.renderer.renderPage(page);
    const st = this.getState();
    if (st.lastPayload && st.lastPayload.page_id === page.id) {
      this.renderer.applyStateUpdate(st.lastPayload);
    }
    this.renderer.setEditorSelection(this.selection);
    if (this.onRenderTabs) this.onRenderTabs();
  }

  handleCanvasSelect(sel) {
    if (!this.active) return;
    if (
      sel?.kind !== "template" ||
      sel.id !== this.renderer.editorPreviewState?.templateId
    ) {
      this.renderer.setEditorPreviewState(null, null);
    }
    if (
      sel?.kind !== "template" ||
      sel.id !== this.renderer.editorPreviewMessage?.templateId
    ) {
      this.renderer.setEditorPreviewMessage(null, null);
    }
    this.selection = sel || { kind: "page" };
    this.renderInspector();
  }

  handleGeometryChange(evt) {
    if (!this.active) return;
    const page = this.getCurrentPage();
    if (!page) return;
    this._pushUndo();
    if (evt.kind === "template") {
      const tpl = (page.templates || []).find((t) => t.id === evt.id);
      if (!tpl) return;
      tpl.x = evt.x;
      tpl.y = evt.y;
      tpl.w = evt.w;
      tpl.h = evt.h;
    } else if (evt.kind === "primitive") {
      const prim = (page.primitives || [])[evt.index];
      if (!prim) return;
      if (prim.type === "line") {
        prim.x1 = evt.x1;
        prim.y1 = evt.y1;
        prim.x2 = evt.x2;
        prim.y2 = evt.y2;
      } else {
        prim.x = evt.x;
        prim.y = evt.y;
      }
    }
    this._rerenderCanvas();
    this.renderInspector();
  }

  onPageChanged() {
    if (!this.active) return;
    this.renderer.setEditorPreviewState(null, null);
    this.renderer.setEditorPreviewMessage(null, null);
    this.sideMsgPage = 0;
    this.selection = { kind: "page" };
    this.renderer.setEditorSelection(this.selection);
    this.renderInspector();
  }

  select(sel) {
    if (
      sel?.kind !== "template" ||
      sel.id !== this.renderer.editorPreviewState?.templateId
    ) {
      this.renderer.setEditorPreviewState(null, null);
    }
    if (
      sel?.kind !== "template" ||
      sel.id !== this.renderer.editorPreviewMessage?.templateId
    ) {
      this.renderer.setEditorPreviewMessage(null, null);
    }
    this.selection = sel || { kind: "page" };
    this.renderer.setEditorSelection(this.selection);
    this.renderInspector();
  }

  _syncTemplateTagsLocal(tpl) {
    const out = [];
    const push = (raw) => {
      const up = String(raw || "").trim().toUpperCase();
      if (up && !out.includes(up)) out.push(up);
    };
    for (const t of extractTagsFromExpr(tpl.value_expression)) push(t);
    for (const t of extractTagsFromExpr(tpl.options?.secondary_value_expression)) push(t);
    for (const st of tpl.states || []) {
      for (const t of extractTagsFromExpr(st.expression)) push(t);
    }
    for (const c of tpl.options?.controls || []) {
      for (const t of extractTagsFromExpr(c?.address)) push(t);
    }
    if (tpl.action?.type === "TOGGLE" && tpl.action.address) push(tpl.action.address);
    if (out.length === 0 && Array.isArray(tpl.tags) && tpl.tags.length > 0 && !tpl.value_expression) {
      push(tpl.tags[0]);
    }
    tpl.tags = out;
  }

  _findOverlappingTextPrimitives(page, tpl) {
    const res = [];
    const minX = tpl.x - 4;
    const maxX = tpl.x + tpl.w + 4;
    const minY = tpl.y - 4;
    const maxY = tpl.y + tpl.h + 4;
    (page.primitives || []).forEach((p, idx) => {
      if (p.type === "text" && p.x >= minX && p.x <= maxX && p.y >= minY && p.y <= maxY) {
        res.push(idx);
      }
    });
    return res;
  }

  _convertLegacyButtonLabel(page, tpl) {
    if (!tpl.options) tpl.options = {};
    if (tpl.options.hide_inline_label) {
      tpl.options.hide_inline_label = false;
      const overlapIdxs = this._findOverlappingTextPrimitives(page, tpl);
      if (overlapIdxs.length > 0) {
        page.primitives = (page.primitives || []).filter((_, i) => !overlapIdxs.includes(i));
      }
    }
  }

  addTemplate(type) {
    const page = this.getCurrentPage();
    if (!page) return;
    this._pushUndo();
    if (!Array.isArray(page.templates)) page.templates = [];
    const ids = new Set(page.templates.map((t) => t.id));
    const isPixel = page.layout_mode === "pixel";
    const id = uniqueId(`p${page.number}_${type.slice(0, 3)}`, ids);
    const maxZ = page.templates.reduce((m, t) => Math.max(m, Number(t.z_index || 0)), 10);

    const base = {
      id,
      type,
      name:
        type === "control_button"
          ? "NEW BUTTON"
          : type === "indicator"
          ? "STATUS"
          : type === "readout"
          ? "VALUE"
          : type === "bargraph"
          ? "LEVEL"
          : "ALARM BANNER",
      x: isPixel ? 40 : 0,
      y: isPixel ? 40 : 0,
      w: isPixel
        ? type === "alarm_banner"
          ? 420
          : type === "bargraph"
          ? 70
          : 100
        : type === "alarm_banner"
        ? 12
        : 3,
      h: isPixel ? (type === "bargraph" ? 130 : 38) : type === "bargraph" ? 3 : 1,
      z_index: maxZ + 1,
      tags: [],
      value_expression: null,
      states: [],
      action: null,
      options: isPixel ? { pixel_style: true } : {},
    };

    if (type === "control_button") {
      base.options.hide_inline_label = false;
      base.options.classic_clean = false;
      base.action = {
        type: "MOMENTARY",
        address: "B3:0/0",
        value: null,
        press_value: 1,
        release_value: 0,
        target_page: null,
        confirm: false,
      };
      base.states = [
        { expression: "true", label: "NEW BUTTON", message_id: null, fg: "#ffffff", bg: "#145ad8", blink: false },
      ];
    } else if (type === "indicator") {
      base.tags = ["B3:0/0"];
      base.states = [
        { expression: "B3:0/0 == 1", label: "ON", message_id: null, fg: "#000000", bg: "#22c55e", blink: false },
        { expression: "true", label: "OFF", message_id: null, fg: "#f8fafc", bg: "#334155", blink: false },
      ];
    } else if (type === "readout") {
      base.tags = ["N7:0"];
      base.value_expression = "N7:0";
      base.options.decimals = 0;
      base.options.units = "";
      base.options.editable = false;
      base.options.bg = "#06132e";
      base.options.fg = "#38bdf8";
    } else if (type === "bargraph") {
      base.tags = ["F8:0"];
      base.value_expression = "F8:0";
      base.options.orientation = "vertical";
      base.options.min = 0;
      base.options.max = 100;
      base.options.decimals = 1;
      base.options.units = "%";
    } else if (type === "alarm_banner") {
      base.options.show_ack = true;
    }

    page.templates.push(base);
    this.selection = { kind: "template", id: base.id };
    this._refreshTagDatalist();
    this._rerenderCanvas();
    this.renderInspector();
    this.onToast(`Added ${type.replace("_", " ")} (${base.id})`);
  }

  addTextPrimitive() {
    const page = this.getCurrentPage();
    if (!page) return;
    this._pushUndo();
    if (!Array.isArray(page.primitives)) page.primitives = [];
    const isPixel = page.layout_mode === "pixel";
    page.primitives.push({
      type: "text",
      x: isPixel ? 40 : 1,
      y: isPixel ? 20 : 1,
      w: 0,
      h: 0,
      x1: 0,
      y1: 0,
      x2: 0,
      y2: 0,
      fill: "none",
      stroke: "none",
      stroke_width: 1,
      stroke_dasharray: null,
      text: "NEW LABEL",
      color: "#f8fafc",
      bg_color: null,
      font_size: 14,
      bold: true,
      z_index: 5,
    });
    this.selection = { kind: "primitive", index: page.primitives.length - 1 };
    this._rerenderCanvas();
    this.renderInspector();
  }

  duplicateSelected() {
    const page = this.getCurrentPage();
    if (!page || !this.selection) return;
    this._pushUndo();
    if (this.selection.kind === "template") {
      const src = (page.templates || []).find((t) => t.id === this.selection.id);
      if (!src) return;
      const copy = deepClone(src);
      const ids = new Set(page.templates.map((t) => t.id));
      copy.id = uniqueId(`${src.id}_copy`, ids);
      const step = page.layout_mode === "pixel" ? 16 : 1;
      copy.x = Number(copy.x || 0) + step;
      copy.y = Number(copy.y || 0) + step;
      copy.z_index = Number(copy.z_index || 0) + 1;
      page.templates.push(copy);
      this.selection = { kind: "template", id: copy.id };
    } else if (this.selection.kind === "primitive") {
      const src = (page.primitives || [])[this.selection.index];
      if (!src) return;
      const copy = deepClone(src);
      if (copy.type === "line") {
        copy.x1 += 10;
        copy.y1 += 10;
        copy.x2 += 10;
        copy.y2 += 10;
      } else {
        copy.x += 12;
        copy.y += 12;
      }
      page.primitives.push(copy);
      this.selection = { kind: "primitive", index: page.primitives.length - 1 };
    }
    this._rerenderCanvas();
    this.renderInspector();
  }

  deleteSelected() {
    const page = this.getCurrentPage();
    if (!page || !this.selection) return;
    if (this.selection.kind === "template") {
      this._pushUndo();
      page.templates = (page.templates || []).filter((t) => t.id !== this.selection.id);
      this.selection = { kind: "page" };
      this._rerenderCanvas();
      this.renderInspector();
    } else if (this.selection.kind === "primitive") {
      this._pushUndo();
      page.primitives = (page.primitives || []).filter((_, i) => i !== this.selection.index);
      this.selection = { kind: "page" };
      this._rerenderCanvas();
      this.renderInspector();
    }
  }

  _colorControlHtml(idAttr, label, hexValue, allowNone = false) {
    const clean = normalizeHex(hexValue, "#145ad8");
    const swatches = PM_COLOR_PALETTE.map(
      (c) => `<button type="button" class="ed-swatch" data-swatch-target="${idAttr}" data-swatch-color="${c}" style="background:${c}" title="${c}"></button>`
    ).join("");
    return `
      <div class="ed-field">
        <label for="${idAttr}">${escapeHtml(label)}</label>
        <div class="ed-color-row">
          <input type="color" id="${idAttr}-picker" value="${clean}" />
          <input type="text" id="${idAttr}" value="${escapeAttr(hexValue ?? "")}" placeholder="${allowNone ? "none" : clean}" />
        </div>
        <div class="ed-swatches">${swatches}</div>
      </div>
    `;
  }

  _bindColorControl(container, idAttr, onChange) {
    const textInp = container.querySelector(`#${idAttr}`);
    const picker = container.querySelector(`#${idAttr}-picker`);
    if (!textInp || !picker) return;
    picker.addEventListener("input", () => {
      textInp.value = picker.value;
      onChange(picker.value);
    });
    textInp.addEventListener("change", () => {
      const val = textInp.value.trim();
      if (/^#[0-9a-fA-F]{3,6}$/.test(val)) {
        picker.value = normalizeHex(val, picker.value);
      }
      onChange(val);
    });
    container.querySelectorAll(`[data-swatch-target="${idAttr}"]`).forEach((btn) => {
      btn.addEventListener("click", () => {
        const c = btn.dataset.swatchColor;
        textInp.value = c;
        picker.value = c;
        onChange(c);
      });
    });
  }

  renderInspector() {
    if (!this.sidebarEl || !this.draftProject) return;
    const page = this.getCurrentPage();
    if (!page) {
      this.sidebarEl.innerHTML = `<div class="ed-section">No page selected.</div>`;
      return;
    }

    // Top element jumper dropdown so stacked/tiny elements are always easy to select
    let selValue = "page";
    if (this.selection?.kind === "template") selValue = `tpl:${this.selection.id}`;
    if (this.selection?.kind === "primitive") selValue = `prim:${this.selection.index}`;

    const tplOpts = (page.templates || [])
      .map(
        (t) =>
          `<option value="tpl:${escapeAttr(t.id)}"${selValue === `tpl:${t.id}` ? " selected" : ""}>[${escapeHtml(t.type)}] ${escapeHtml(t.name || t.id)}</option>`
      )
      .join("");
    const primOpts = (page.primitives || [])
      .map(
        (p, i) =>
          `<option value="prim:${i}"${selValue === `prim:${i}` ? " selected" : ""}>[static ${escapeHtml(p.type)}] ${escapeHtml(p.text ? p.text.slice(0, 22) : `#${i}`)}</option>`
      )
      .join("");

    const headHtml = `
      <div class="ed-section">
        <div class="ed-section-title">
          <span>Inspector</span>
          <span class="ed-hint">P${page.number} (${escapeHtml(page.layout_mode)})</span>
        </div>
        <div class="ed-field">
          <label for="ed-el-jump">Selected Element</label>
          <select id="ed-el-jump">
            <option value="page"${selValue === "page" ? " selected" : ""}>[Page Settings &amp; Background]</option>
            ${tplOpts ? `<optgroup label="Widgets &amp; Buttons">${tplOpts}</optgroup>` : ""}
            ${primOpts ? `<optgroup label="Static Text &amp; Graphics">${primOpts}</optgroup>` : ""}
          </select>
        </div>
      </div>
    `;

    let bodyHtml = "";
    if (this.selection?.kind === "template") {
      const tpl = (page.templates || []).find((t) => t.id === this.selection.id);
      if (tpl) {
        bodyHtml = this._renderTemplateInspectorHtml(page, tpl);
      } else {
        this.selection = { kind: "page" };
        bodyHtml = this._renderPageInspectorHtml(page);
      }
    } else if (this.selection?.kind === "primitive") {
      const prim = (page.primitives || [])[this.selection.index];
      if (prim) {
        bodyHtml = this._renderPrimitiveInspectorHtml(prim, this.selection.index);
      } else {
        this.selection = { kind: "page" };
        bodyHtml = this._renderPageInspectorHtml(page);
      }
    } else {
      bodyHtml = this._renderPageInspectorHtml(page);
    }

    this.sidebarEl.innerHTML = headHtml + bodyHtml;

    // Bind element jumper
    this.sidebarEl.querySelector("#ed-el-jump")?.addEventListener("change", (e) => {
      const val = e.target.value;
      if (val === "page") this.select({ kind: "page" });
      else if (val.startsWith("tpl:")) this.select({ kind: "template", id: val.slice(4) });
      else if (val.startsWith("prim:")) this.select({ kind: "primitive", index: Number(val.slice(5)) });
    });

    if (this.selection?.kind === "template") {
      const tpl = (page.templates || []).find((t) => t.id === this.selection.id);
      if (tpl) this._bindTemplateInspectorEvents(page, tpl);
    } else if (this.selection?.kind === "primitive") {
      const prim = (page.primitives || [])[this.selection.index];
      if (prim) this._bindPrimitiveInspectorEvents(prim);
    } else {
      this._bindPageInspectorEvents(page);
    }
  }

  _detectMessageOffset(expr) {
    if (!expr) return null;
    const m = String(expr).match(/\+\s*(\d+)\s*$/);
    return m ? Number(m[1]) : null;
  }

  _getPageMessageDisplays(page) {
    return (page?.templates || [])
      .filter((t) => t.type === "indicator" && t.options?.message_display)
      .slice()
      .sort((a, b) => Number(a.y || 0) - Number(b.y || 0) || Number(a.x || 0) - Number(b.x || 0));
  }

  _getLiveMessageId(tplId) {
    const st = this.getState().lastPayload?.templates?.[tplId]?.state;
    if (st && st.message_id !== undefined && st.message_id !== null && String(st.message_id) !== "") {
      return String(st.message_id);
    }
    return null;
  }

  _sortedMessageKeys() {
    return Object.keys(this.draftProject?.messages || {}).sort((a, b) => {
      const na = Number(a);
      const nb = Number(b);
      if (!Number.isNaN(na) && !Number.isNaN(nb)) return na - nb;
      return a.localeCompare(b);
    });
  }

  _setMessageAddress(msgKey, rawVal) {
    if (!this.draftProject) return;
    if (!this.draftProject.message_addresses) this.draftProject.message_addresses = {};
    this._pushUndo();
    const cleaned = String(rawVal || "").trim().toUpperCase();
    if (cleaned) {
      this.draftProject.message_addresses[msgKey] = cleaned;
    } else {
      delete this.draftProject.message_addresses[msgKey];
    }
    this._refreshTagDatalist();
    this._rerenderCanvas();
  }

  _setMessageText(msgKey, rawVal) {
    if (!this.draftProject) return;
    if (!this.draftProject.messages) this.draftProject.messages = {};
    this._pushUndo();
    this.draftProject.messages[msgKey] = String(rawVal ?? "");
    this._rerenderCanvas();
  }

  _extractSourcePlcAddress(tpl) {
    const expr = String(tpl?.value_expression || "").trim();
    if (expr) return expr;
    if (Array.isArray(tpl?.tags) && tpl.tags.length > 0) {
      const first = String(tpl.tags[0] || "").trim();
      if (first) return first;
    }
    return "";
  }

  _renderInlineAlarmMessagesHtml(page, targetTpl = null) {
    const msgDisplays = this._getPageMessageDisplays(page);
    if (!targetTpl && msgDisplays.length === 0) return "";

    if (!this.draftProject.messages) this.draftProject.messages = {};
    if (!this.draftProject.message_addresses) this.draftProject.message_addresses = {};

    const previewTpl = targetTpl || msgDisplays[0];
    const previewTplId = previewTpl?.id || null;
    const previewSourceAddr = this._extractSourcePlcAddress(previewTpl);
    const previewingMsgId =
      previewTplId && this.renderer.editorPreviewMessage?.templateId === previewTplId
        ? String(this.renderer.editorPreviewMessage.messageId)
        : null;

    // Detect base offset(s) from message_display expressions (e.g. N453:60+10 -> 10, N287:80+3200 -> 3200)
    const offsetSource = targetTpl ? [targetTpl] : msgDisplays;
    const offsets = Array.from(
      new Set(
        offsetSource
          .map((t) => this._detectMessageOffset(t.value_expression))
          .filter((n) => n !== null && !Number.isNaN(n))
      )
    ).sort((a, b) => a - b);
    const minOffset = offsets.length > 0 ? offsets[0] : null;

    // Part 1: Currently Active / Previewed Alarm(s)
    let activeHtml = "";
    if (targetTpl) {
      const liveId = this._getLiveMessageId(targetTpl.id);
      const focusedId = previewingMsgId || liveId;
      const targetSourceAddr = this._extractSourcePlcAddress(targetTpl);
      if (focusedId && this.draftProject.messages[focusedId] !== undefined) {
        const txt = this.draftProject.messages[focusedId] || "";
        const addr = this.draftProject.message_addresses[focusedId] || "";
        const modeTag = previewingMsgId ? "Preview" : "Live";
        const addrPlaceholder = targetSourceAddr
          ? `Default: ${targetSourceAddr} (override e.g. B353/223)`
          : "e.g. B353/223 or I:012/4";
        activeHtml = `
          <div class="ed-state-card" style="border-color:#0284c7;">
            <div class="ed-state-head">
              <span><strong>Msg #${escapeHtml(focusedId)}</strong> (${modeTag})</span>
              ${
                previewingMsgId
                  ? `<button type="button" class="ed-btn small" id="ed-side-clear-prev">Clear Preview</button>`
                  : ""
              }
            </div>
            <div class="ed-field">
              <label for="ed-active-msg-txt">Alarm Message Text</label>
              <input type="text" id="ed-active-msg-txt" data-active-msg-text="${escapeAttr(focusedId)}" value="${escapeAttr(txt)}" />
            </div>
            <div class="ed-field">
              <label for="ed-active-msg-addr">PLC Address (Shown on Right)</label>
              <input type="text" id="ed-active-msg-addr" list="editor-known-tags" data-active-msg-addr="${escapeAttr(focusedId)}" value="${escapeAttr(addr)}" placeholder="${escapeAttr(addrPlaceholder)}" />
              ${
                !addr && targetSourceAddr
                  ? `<div class="ed-hint" style="margin-top:4px;">Showing source tag <strong>${escapeHtml(targetSourceAddr)}</strong> by default. Enter a fault bit to override.</div>`
                  : ""
              }
            </div>
          </div>
        `;
      } else {
        activeHtml = `<div class="ed-hint">No active alarm message on this row right now. Select any alarm below to preview it on this row and edit its PLC address.</div>`;
      }
    } else {
      const activeRows = [];
      const seenIds = new Set();
      for (const d of msgDisplays) {
        const mid = this._getLiveMessageId(d.id);
        if (mid && this.draftProject.messages[mid] !== undefined && !seenIds.has(mid)) {
          seenIds.add(mid);
          activeRows.push({ tpl: d, mid });
        }
      }
      if (activeRows.length > 0) {
        const cards = activeRows
          .map(({ tpl, mid }) => {
            const txt = this.draftProject.messages[mid] || "";
            const addr = this.draftProject.message_addresses[mid] || "";
            const rowSourceAddr = this._extractSourcePlcAddress(tpl);
            const rowPlaceholder = rowSourceAddr
              ? `Default: ${rowSourceAddr}`
              : "PLC address (e.g. B353/223)";
            return `
              <div class="ed-alarm-item" data-side-row-tpl="${escapeAttr(tpl.id)}">
                <div class="ed-alarm-item-head" data-side-preview-msg="${escapeAttr(mid)}" data-side-preview-tpl="${escapeAttr(tpl.id)}" title="Click to select/preview">
                  <span class="ed-alarm-item-id">#${escapeHtml(mid)}</span>
                  <span class="ed-alarm-item-txt">${escapeHtml(txt)}</span>
                </div>
                <div class="ed-alarm-item-row">
                  <input type="text" list="editor-known-tags" data-side-msg-addr="${escapeAttr(mid)}" data-side-preview-tpl="${escapeAttr(tpl.id)}" value="${escapeAttr(addr)}" placeholder="${escapeAttr(rowPlaceholder)}" />
                </div>
              </div>
            `;
          })
          .join("");
        activeHtml = `
          <div class="ed-hint" style="color:#93c5fd;font-weight:700;">Active Alarms on Screen (${activeRows.length})</div>
          <div class="ed-alarm-list" style="max-height:170px;">${cards}</div>
        `;
      }
    }

    // Part 2: Searchable Alarm Messages list (auto-scoped to screen's base offset)
    const allKeys = this._sortedMessageKeys();
    const q = this.sideMsgSearch.trim().toLowerCase();
    const effectiveScope = minOffset === null && this.sideMsgScope === "range" ? "all" : this.sideMsgScope;

    const filtered = allKeys.filter((k) => {
      const txt = String(this.draftProject.messages[k] || "");
      const addr = String(this.draftProject.message_addresses[k] || "");
      const st = this.draftProject.message_styles?.[k] || {};
      const numK = Number(k);

      if (effectiveScope === "range" && minOffset !== null) {
        if (Number.isNaN(numK) || numK < minOffset) return false;
      } else if (effectiveScope === "has_addr") {
        if (!addr) return false;
      } else if (effectiveScope === "missing_addr") {
        const isRed = (st.bg || "").toLowerCase() === "#dc2626" || /alarm|fault|stop|overtravel/i.test(txt);
        if (addr || (!isRed && (minOffset === null || Number.isNaN(numK) || numK < minOffset))) {
          return false;
        }
      }

      if (!q) return true;
      return k.toLowerCase().includes(q) || txt.toLowerCase().includes(q) || addr.toLowerCase().includes(q);
    });

    const totalPages = Math.max(1, Math.ceil(filtered.length / this.sideMsgPageSize));
    if (this.sideMsgPage >= totalPages) this.sideMsgPage = totalPages - 1;
    const start = this.sideMsgPage * this.sideMsgPageSize;
    const slice = filtered.slice(start, start + this.sideMsgPageSize);

    const listPlaceholder = previewSourceAddr
      ? `Default: ${previewSourceAddr}`
      : "PLC address (right side)";
    const listItems = slice
      .map((k) => {
        const txt = this.draftProject.messages[k] || "";
        const addr = this.draftProject.message_addresses[k] || "";
        const isPrev = previewingMsgId === k;
        return `
          <div class="ed-alarm-item${isPrev ? " is-previewing" : ""}">
            <div class="ed-alarm-item-head" data-side-preview-msg="${escapeAttr(k)}" data-side-preview-tpl="${escapeAttr(previewTplId || "")}" title="Click to preview on alarm row">
              <span class="ed-alarm-item-id">#${escapeHtml(k)}</span>
              <span class="ed-alarm-item-txt">${escapeHtml(txt || "(empty)")}</span>
            </div>
            <div class="ed-alarm-item-row">
              <input type="text" list="editor-known-tags" data-side-msg-addr="${escapeAttr(k)}" data-side-preview-tpl="${escapeAttr(previewTplId || "")}" value="${escapeAttr(addr)}" placeholder="${escapeAttr(listPlaceholder)}" />
            </div>
          </div>
        `;
      })
      .join("");

    return `
      <div class="ed-section">
        <div class="ed-section-title">
          <span>${targetTpl ? "Alarm Message &amp; PLC Address" : "Screen Alarms &amp; PLC Addresses"}</span>
          <button type="button" class="ed-btn small accent" id="ed-side-open-msgs">Full Table</button>
        </div>
        ${activeHtml}
        <div class="ed-field">
          <label for="ed-side-msg-search">Edit PLC Address by Alarm (${filtered.length} matching)</label>
          <input type="text" id="ed-side-msg-search" value="${escapeAttr(this.sideMsgSearch)}" placeholder="Search #, text, or PLC addr..." />
        </div>
        <div class="ed-field">
          <select id="ed-side-msg-scope">
            ${
              minOffset !== null
                ? `<option value="range"${effectiveScope === "range" ? " selected" : ""}>Screen Range (#${minOffset}+)</option>`
                : ""
            }
            <option value="all"${effectiveScope === "all" ? " selected" : ""}>All Messages (${allKeys.length})</option>
            <option value="has_addr"${effectiveScope === "has_addr" ? " selected" : ""}>Has PLC Address</option>
            <option value="missing_addr"${effectiveScope === "missing_addr" ? " selected" : ""}>Missing PLC Address</option>
          </select>
        </div>
        <div class="ed-alarm-list">
          ${listItems || `<div class="ed-hint">No matching messages in this filter.</div>`}
        </div>
        ${
          totalPages > 1
            ? `<div class="ed-pager" style="font-size:0.68rem;">
                 <button type="button" class="ed-btn small" id="ed-side-msg-prev"${this.sideMsgPage === 0 ? " disabled" : ""}>&larr;</button>
                 <span>${this.sideMsgPage + 1} / ${totalPages}</span>
                 <button type="button" class="ed-btn small" id="ed-side-msg-next"${this.sideMsgPage >= totalPages - 1 ? " disabled" : ""}>&rarr;</button>
               </div>`
            : ""
        }
      </div>
    `;
  }

  _bindInlineAlarmMessagesEvents(page, targetTpl = null) {
    const s = this.sidebarEl;
    if (!s) return;

    s.querySelector("#ed-side-open-msgs")?.addEventListener("click", () => {
      this.openAlarmsModal("messages");
    });

    s.querySelector("#ed-side-clear-prev")?.addEventListener("click", () => {
      this.renderer.setEditorPreviewMessage(null, null);
      this._rerenderCanvas();
      this.renderInspector();
    });

    s.querySelectorAll("[data-active-msg-text]").forEach((inp) => {
      inp.addEventListener("change", () => {
        this._setMessageText(inp.dataset.activeMsgText, inp.value);
      });
    });

    s.querySelectorAll("[data-active-msg-addr]").forEach((inp) => {
      inp.addEventListener("change", () => {
        const cleaned = inp.value.trim().toUpperCase();
        inp.value = cleaned;
        this._setMessageAddress(inp.dataset.activeMsgAddr, cleaned);
        // Keep matching row input in the list below synced without losing focus
        const matching = s.querySelector(`[data-side-msg-addr="${CSS.escape(inp.dataset.activeMsgAddr)}"]`);
        if (matching && matching !== inp) matching.value = cleaned;
      });
    });

    const searchEl = s.querySelector("#ed-side-msg-search");
    searchEl?.addEventListener("input", () => {
      this.sideMsgSearch = searchEl.value;
      this.sideMsgPage = 0;
      const pos = searchEl.selectionStart;
      this.renderInspector();
      const next = this.sidebarEl.querySelector("#ed-side-msg-search");
      if (next) {
        next.focus();
        try {
          next.setSelectionRange(pos, pos);
        } catch {
          // ignore
        }
      }
    });

    s.querySelector("#ed-side-msg-scope")?.addEventListener("change", (e) => {
      this.sideMsgScope = e.target.value;
      this.sideMsgPage = 0;
      this.renderInspector();
    });

    s.querySelector("#ed-side-msg-prev")?.addEventListener("click", () => {
      this.sideMsgPage = Math.max(0, this.sideMsgPage - 1);
      this.renderInspector();
    });

    s.querySelector("#ed-side-msg-next")?.addEventListener("click", () => {
      this.sideMsgPage += 1;
      this.renderInspector();
    });

    s.querySelectorAll("[data-side-preview-msg]").forEach((el) => {
      el.addEventListener("click", () => {
        const mid = el.dataset.sidePreviewMsg;
        const tplId = el.dataset.sidePreviewTpl || targetTpl?.id || this._getPageMessageDisplays(page)[0]?.id;
        if (!tplId || !mid) return;
        this.renderer.setEditorPreviewMessage(tplId, mid);
        this._rerenderCanvas();
        this.renderInspector();
      });
    });

    s.querySelectorAll("[data-side-msg-addr]").forEach((inp) => {
      inp.addEventListener("focus", () => {
        const mid = inp.dataset.sideMsgAddr;
        const tplId = inp.dataset.sidePreviewTpl || targetTpl?.id || this._getPageMessageDisplays(page)[0]?.id;
        if (tplId && mid) {
          this.renderer.setEditorPreviewMessage(tplId, mid);
          this._rerenderCanvas();
        }
      });
      inp.addEventListener("change", () => {
        const mid = inp.dataset.sideMsgAddr;
        const cleaned = inp.value.trim().toUpperCase();
        inp.value = cleaned;
        this._setMessageAddress(mid, cleaned);
        const activeInp = s.querySelector(`[data-active-msg-addr="${CSS.escape(mid)}"]`);
        if (activeInp && activeInp !== inp) activeInp.value = cleaned;
      });
    });
  }

  _renderPageInspectorHtml(page) {
    const isDefault = this.draftProject.metadata?.default_page_id === page.id;
    const alarmsSectionHtml = this._renderInlineAlarmMessagesHtml(page, null);
    return `
      ${alarmsSectionHtml}
      <div class="ed-section">
        <div class="ed-section-title"><span>Page Settings &amp; Colors</span></div>
        <div class="ed-field">
          <label for="ed-pg-title">Page Title</label>
          <input type="text" id="ed-pg-title" value="${escapeAttr(page.title)}" />
        </div>
        <div class="ed-row-2">
          <div class="ed-field">
            <label for="ed-pg-num">Page # (PLC)</label>
            <input type="number" id="ed-pg-num" value="${escapeAttr(page.number)}" />
          </div>
          <div class="ed-field">
            <label for="ed-pg-mode">Layout Mode</label>
            <select id="ed-pg-mode">
              <option value="pixel"${page.layout_mode === "pixel" ? " selected" : ""}>Pixel (640×464)</option>
              <option value="grid"${page.layout_mode === "grid" ? " selected" : ""}>Grid (12×8)</option>
            </select>
          </div>
        </div>
        ${this._colorControlHtml("ed-pg-bg", "Page Background Color", page.background_color || "#081b4d")}
        <label class="ed-check">
          <input type="checkbox" id="ed-pg-default"${isDefault ? " checked" : ""} />
          <span>Startup Default Page</span>
        </label>
        <div class="ed-actions-row">
          <button type="button" class="ed-btn" id="ed-pg-add">+ New Page</button>
          <button type="button" class="ed-btn" id="ed-pg-dup">Duplicate Page</button>
          <button type="button" class="ed-btn danger" id="ed-pg-del"${this.draftProject.pages.length <= 1 ? " disabled" : ""}>Delete Page</button>
        </div>
      </div>
      <div class="ed-section">
        <div class="ed-section-title"><span>Page Register Info</span></div>
        <div class="ed-hint">
          To PLC: <code>${escapeHtml(this.draftProject.metadata?.page_change_to_plc || "none")}</code><br/>
          From PLC: <code>${escapeHtml(this.draftProject.metadata?.page_change_from_plc || "none")}</code><br/>
          Click any widget, button, readout, or text on the screen to edit its tag, action, or color.
        </div>
      </div>
    `;
  }

  _bindPageInspectorEvents(page) {
    this._bindInlineAlarmMessagesEvents(page, null);
    const s = this.sidebarEl;
    s.querySelector("#ed-pg-title")?.addEventListener("change", (e) => {
      this._pushUndo();
      page.title = e.target.value;
      this._rerenderCanvas();
    });
    s.querySelector("#ed-pg-num")?.addEventListener("change", (e) => {
      this._pushUndo();
      page.number = Number(e.target.value || 0);
      this._rerenderCanvas();
    });
    s.querySelector("#ed-pg-mode")?.addEventListener("change", (e) => {
      this._pushUndo();
      page.layout_mode = e.target.value;
      this._rerenderCanvas();
    });
    this._bindColorControl(s, "ed-pg-bg", (c) => {
      this._pushUndo();
      page.background_color = c || "#081b4d";
      this._rerenderCanvas();
    });
    s.querySelector("#ed-pg-default")?.addEventListener("change", (e) => {
      if (e.target.checked) {
        this._pushUndo();
        this.draftProject.metadata.default_page_id = page.id;
      }
    });
    s.querySelector("#ed-pg-add")?.addEventListener("click", () => {
      this._pushUndo();
      const maxNum = this.draftProject.pages.reduce((m, p) => Math.max(m, Number(p.number || 0)), 0);
      const nextNum = maxNum + 1;
      const ids = new Set(this.draftProject.pages.map((p) => p.id));
      const newId = uniqueId(`page_${nextNum}`, ids);
      this.draftProject.pages.push({
        id: newId,
        number: nextNum,
        title: `Page ${nextNum}`,
        layout_mode: page.layout_mode || "pixel",
        canvas_width: 640,
        canvas_height: 464,
        grid_cols: 12,
        grid_rows: 8,
        background_color: page.background_color || "#081b4d",
        primitives: [],
        templates: [],
      });
      this.onSelectPage(newId, false, false);
      this.renderInspector();
    });
    s.querySelector("#ed-pg-dup")?.addEventListener("click", () => {
      this._pushUndo();
      const copy = deepClone(page);
      const maxNum = this.draftProject.pages.reduce((m, p) => Math.max(m, Number(p.number || 0)), 0);
      copy.number = maxNum + 1;
      const ids = new Set(this.draftProject.pages.map((p) => p.id));
      copy.id = uniqueId(`page_${copy.number}`, ids);
      copy.title = `${page.title} (Copy)`;
      this.draftProject.pages.push(copy);
      this.onSelectPage(copy.id, false, false);
      this.renderInspector();
    });
    s.querySelector("#ed-pg-del")?.addEventListener("click", () => {
      if (this.draftProject.pages.length <= 1) return;
      if (!window.confirm(`Delete page ${page.number} (${page.title})?`)) return;
      this._pushUndo();
      this.draftProject.pages = this.draftProject.pages.filter((p) => p.id !== page.id);
      const next = this.draftProject.pages[0];
      if (this.draftProject.metadata.default_page_id === page.id) {
        this.draftProject.metadata.default_page_id = next.id;
      }
      this.onSelectPage(next.id, false, false);
      this.renderInspector();
    });
  }

  _renderPrimitiveInspectorHtml(prim, idx) {
    let specific = "";
    if (prim.type === "text") {
      specific = `
        <div class="ed-field">
          <label for="ed-pr-text">Text</label>
          <textarea id="ed-pr-text" rows="2">${escapeHtml(prim.text || "")}</textarea>
        </div>
        <div class="ed-row-4">
          <div class="ed-field"><label for="ed-pr-x">X</label><input type="number" id="ed-pr-x" value="${prim.x}" /></div>
          <div class="ed-field"><label for="ed-pr-y">Y</label><input type="number" id="ed-pr-y" value="${prim.y}" /></div>
          <div class="ed-field"><label for="ed-pr-fs">Size</label><input type="number" id="ed-pr-fs" value="${prim.font_size || 12}" /></div>
          <div class="ed-field"><label for="ed-pr-z">Z</label><input type="number" id="ed-pr-z" value="${prim.z_index || 0}" /></div>
        </div>
        <label class="ed-check"><input type="checkbox" id="ed-pr-bold"${prim.bold ? " checked" : ""} /><span>Bold</span></label>
        ${this._colorControlHtml("ed-pr-color", "Text Color", prim.color || "#f8fafc")}
        ${this._colorControlHtml("ed-pr-bg", "Background Box Color (optional)", prim.bg_color || "", true)}
      `;
    } else if (prim.type === "rect") {
      specific = `
        <div class="ed-row-4">
          <div class="ed-field"><label for="ed-pr-x">X</label><input type="number" id="ed-pr-x" value="${prim.x}" /></div>
          <div class="ed-field"><label for="ed-pr-y">Y</label><input type="number" id="ed-pr-y" value="${prim.y}" /></div>
          <div class="ed-field"><label for="ed-pr-w">W</label><input type="number" id="ed-pr-w" value="${prim.w}" /></div>
          <div class="ed-field"><label for="ed-pr-h">H</label><input type="number" id="ed-pr-h" value="${prim.h}" /></div>
        </div>
        <div class="ed-row-2">
          <div class="ed-field"><label for="ed-pr-sw">Stroke Width</label><input type="number" id="ed-pr-sw" step="0.5" value="${prim.stroke_width || 1}" /></div>
          <div class="ed-field"><label for="ed-pr-z">Z</label><input type="number" id="ed-pr-z" value="${prim.z_index || 0}" /></div>
        </div>
        ${this._colorControlHtml("ed-pr-fill", "Fill Color", prim.fill || "none", true)}
        ${this._colorControlHtml("ed-pr-stroke", "Stroke Color", prim.stroke || "#475569", true)}
      `;
    } else {
      specific = `
        <div class="ed-row-4">
          <div class="ed-field"><label for="ed-pr-x1">X1</label><input type="number" id="ed-pr-x1" value="${prim.x1}" /></div>
          <div class="ed-field"><label for="ed-pr-y1">Y1</label><input type="number" id="ed-pr-y1" value="${prim.y1}" /></div>
          <div class="ed-field"><label for="ed-pr-x2">X2</label><input type="number" id="ed-pr-x2" value="${prim.x2}" /></div>
          <div class="ed-field"><label for="ed-pr-y2">Y2</label><input type="number" id="ed-pr-y2" value="${prim.y2}" /></div>
        </div>
        <div class="ed-field"><label for="ed-pr-sw">Stroke Width</label><input type="number" id="ed-pr-sw" step="0.5" value="${prim.stroke_width || 1}" /></div>
        ${this._colorControlHtml("ed-pr-stroke", "Line Color", prim.stroke || "#475569", true)}
      `;
    }

    return `
      <div class="ed-section">
        <div class="ed-section-title">
          <span>Static ${escapeHtml(prim.type)} #${idx}</span>
          <div class="ed-actions-row">
            <button type="button" class="ed-btn small" id="ed-btn-dup">Dup</button>
            <button type="button" class="ed-btn small danger" id="ed-btn-del">Del</button>
          </div>
        </div>
        ${specific}
      </div>
    `;
  }

  _bindPrimitiveInspectorEvents(prim) {
    const s = this.sidebarEl;
    s.querySelector("#ed-btn-dup")?.addEventListener("click", () => this.duplicateSelected());
    s.querySelector("#ed-btn-del")?.addEventListener("click", () => this.deleteSelected());
    const bindNum = (sel, key) => {
      s.querySelector(sel)?.addEventListener("change", (e) => {
        this._pushUndo();
        prim[key] = Number(e.target.value || 0);
        this._rerenderCanvas();
      });
    };
    if (prim.type === "text") {
      s.querySelector("#ed-pr-text")?.addEventListener("change", (e) => {
        this._pushUndo();
        prim.text = e.target.value;
        this._rerenderCanvas();
      });
      bindNum("#ed-pr-x", "x");
      bindNum("#ed-pr-y", "y");
      bindNum("#ed-pr-fs", "font_size");
      bindNum("#ed-pr-z", "z_index");
      s.querySelector("#ed-pr-bold")?.addEventListener("change", (e) => {
        this._pushUndo();
        prim.bold = e.target.checked;
        this._rerenderCanvas();
      });
      this._bindColorControl(s, "ed-pr-color", (c) => {
        this._pushUndo();
        prim.color = c || "#f8fafc";
        this._rerenderCanvas();
      });
      this._bindColorControl(s, "ed-pr-bg", (c) => {
        this._pushUndo();
        prim.bg_color = c && c !== "none" ? c : null;
        this._rerenderCanvas();
      });
    } else if (prim.type === "rect") {
      bindNum("#ed-pr-x", "x");
      bindNum("#ed-pr-y", "y");
      bindNum("#ed-pr-w", "w");
      bindNum("#ed-pr-h", "h");
      bindNum("#ed-pr-sw", "stroke_width");
      bindNum("#ed-pr-z", "z_index");
      this._bindColorControl(s, "ed-pr-fill", (c) => {
        this._pushUndo();
        prim.fill = c || "none";
        this._rerenderCanvas();
      });
      this._bindColorControl(s, "ed-pr-stroke", (c) => {
        this._pushUndo();
        prim.stroke = c || "none";
        this._rerenderCanvas();
      });
    } else {
      bindNum("#ed-pr-x1", "x1");
      bindNum("#ed-pr-y1", "y1");
      bindNum("#ed-pr-x2", "x2");
      bindNum("#ed-pr-y2", "y2");
      bindNum("#ed-pr-sw", "stroke_width");
      this._bindColorControl(s, "ed-pr-stroke", (c) => {
        this._pushUndo();
        prim.stroke = c || "#475569";
        this._rerenderCanvas();
      });
    }
  }

  _renderTemplateInspectorHtml(page, tpl) {
    const opts = tpl.options || {};
    const overlapCount =
      tpl.type === "control_button" && opts.hide_inline_label
        ? this._findOverlappingTextPrimitives(page, tpl).length
        : 0;

    // Action section for buttons
    let actionHtml = "";
    if (tpl.type === "control_button") {
      const act = tpl.action || { type: "MOMENTARY", address: "", press_value: 1, release_value: 0, target_page: null, confirm: false };
      const pageChoices = (this.draftProject.pages || [])
        .map(
          (p) =>
            `<option value="${escapeAttr(p.id)}"${act.target_page === p.id ? " selected" : ""}>P${p.number}: ${escapeHtml(p.title)}</option>`
        )
        .join("");
      actionHtml = `
        <div class="ed-section">
          <div class="ed-section-title"><span>Button Action &amp; PLC Tag</span></div>
          ${
            opts.hide_inline_label
              ? `<div class="ed-hint">Uses legacy static text overlay (${overlapCount} found). Editing caption below or clicking below moves the label onto the button itself.</div>
                 <button type="button" class="ed-btn small" id="ed-btn-inline-lbl">Convert Static Overlay Text to Button Label</button>`
              : ""
          }
          <div class="ed-field">
            <label for="ed-act-type">Action Type</label>
            <select id="ed-act-type">
              ${["MOMENTARY", "TOGGLE", "SET", "RESET", "GOTO_PAGE"]
                .map((t) => `<option value="${t}"${act.type === t ? " selected" : ""}>${t}</option>`)
                .join("")}
            </select>
          </div>
          ${
            act.type === "GOTO_PAGE"
              ? `<div class="ed-field">
                   <label for="ed-act-page">Target Page</label>
                   <select id="ed-act-page">
                     ${pageChoices}
                     <option value="__PREV_PAGE__"${act.target_page === "__PREV_PAGE__" ? " selected" : ""}>Previous Page</option>
                     <option value="__OFFLINE__"${act.target_page === "__OFFLINE__" ? " selected" : ""}>Diagnostics / Offline</option>
                   </select>
                 </div>`
              : `<div class="ed-field">
                   <label for="ed-act-addr">PLC Write Tag Address</label>
                   <input type="text" id="ed-act-addr" list="editor-known-tags" value="${escapeAttr(act.address || "")}" placeholder="e.g. BOT.B450/1" />
                 </div>
                 <div class="ed-row-2">
                   <div class="ed-field">
                     <label for="ed-act-pv">${act.type === "MOMENTARY" ? "Press Value" : "Write Value"}</label>
                     <input type="text" id="ed-act-pv" value="${escapeAttr(act.type === "MOMENTARY" ? (act.press_value ?? 1) : (act.value ?? 1))}" />
                   </div>
                   ${
                     act.type === "MOMENTARY"
                       ? `<div class="ed-field">
                            <label for="ed-act-rv">Release Value</label>
                            <input type="text" id="ed-act-rv" value="${escapeAttr(act.release_value ?? 0)}" />
                          </div>`
                       : ""
                   }
                 </div>`
          }
          <label class="ed-check">
            <input type="checkbox" id="ed-act-confirm"${act.confirm ? " checked" : ""} />
            <span>Confirm prompt before write</span>
          </label>
        </div>
      `;
    }

    // Tags / widget-specific options
    let tagsHtml = "";
    if (tpl.type !== "alarm_banner") {
      const indMode = opts.visibility_text
        ? "visibility_text"
        : opts.message_display
        ? "message_display"
        : "standard";
      tagsHtml = `
        <div class="ed-section">
          <div class="ed-section-title"><span>PLC Tags &amp; Display</span></div>
          <div class="ed-field">
            <label for="ed-tpl-expr">Primary Tag / Expression</label>
            <input type="text" id="ed-tpl-expr" list="editor-known-tags" value="${escapeAttr(tpl.value_expression || (tpl.tags || [])[0] || "")}" placeholder="e.g. N7:0 or T.F95:18" />
          </div>
          ${
            tpl.type === "indicator"
              ? `<div class="ed-field">
                   <label for="ed-ind-mode">Indicator Mode</label>
                   <select id="ed-ind-mode">
                     <option value="standard"${indMode === "standard" ? " selected" : ""}>Standard Indicator</option>
                     <option value="visibility_text"${indMode === "visibility_text" ? " selected" : ""}>Conditional Overlay Text</option>
                     <option value="message_display"${indMode === "message_display" ? " selected" : ""}>Message Library Lookup</option>
                   </select>
                 </div>`
              : ""
          }
          ${
            tpl.type === "readout"
              ? `<div class="ed-field">
                   <label for="ed-ro-style">Readout Style</label>
                   <select id="ed-ro-style">
                     <option value="standard"${(opts.style || "standard") === "standard" ? " selected" : ""}>Standard</option>
                     <option value="panelmate_dual"${opts.style === "panelmate_dual" ? " selected" : ""}>PanelMate Dual</option>
                     <option value="panelmate_stacked"${opts.style === "panelmate_stacked" ? " selected" : ""}>PanelMate Stacked</option>
                   </select>
                 </div>
                 <div class="ed-field">
                   <label for="ed-ro-sec">Secondary Tag / Expression</label>
                   <input type="text" id="ed-ro-sec" list="editor-known-tags" value="${escapeAttr(opts.secondary_value_expression || "")}" />
                 </div>
                 <div class="ed-row-2">
                   <div class="ed-field"><label for="ed-ro-dec">Decimals</label><input type="number" id="ed-ro-dec" min="0" max="6" value="${escapeAttr(opts.decimals ?? 0)}" /></div>
                   <div class="ed-field"><label for="ed-ro-units">Units</label><input type="text" id="ed-ro-units" value="${escapeAttr(opts.units || "")}" /></div>
                 </div>
                 <label class="ed-check">
                   <input type="checkbox" id="ed-ro-edit"${opts.editable ? " checked" : ""} />
                   <span>Editable Setpoint (Popup Keypad)</span>
                 </label>
                 <div class="ed-field">
                   <label for="ed-ro-waddr">Write Address (Optional)</label>
                   <input type="text" id="ed-ro-waddr" list="editor-known-tags" value="${escapeAttr(opts.write_address || "")}" placeholder="Defaults to primary tag" />
                 </div>
                 ${this._colorControlHtml("ed-ro-bg", "Readout Background Color", opts.bg || "#06132e")}
                 ${this._colorControlHtml("ed-ro-fg", "Readout Text / Number Color", opts.fg || "#38bdf8")}`
              : ""
          }
          ${
            tpl.type === "bargraph"
              ? `<div class="ed-row-2">
                   <div class="ed-field">
                     <label for="ed-bar-orient">Orientation</label>
                     <select id="ed-bar-orient">
                       <option value="vertical"${(opts.orientation || "vertical") === "vertical" ? " selected" : ""}>Vertical</option>
                       <option value="horizontal"${opts.orientation === "horizontal" ? " selected" : ""}>Horizontal</option>
                     </select>
                   </div>
                   <div class="ed-field"><label for="ed-bar-units">Units</label><input type="text" id="ed-bar-units" value="${escapeAttr(opts.units || "")}" /></div>
                 </div>
                 <div class="ed-row-4">
                   <div class="ed-field"><label for="ed-bar-min">Min</label><input type="number" step="any" id="ed-bar-min" value="${escapeAttr(opts.min ?? 0)}" /></div>
                   <div class="ed-field"><label for="ed-bar-max">Max</label><input type="number" step="any" id="ed-bar-max" value="${escapeAttr(opts.max ?? 100)}" /></div>
                   <div class="ed-field"><label for="ed-bar-lo">Low Alm</label><input type="number" step="any" id="ed-bar-lo" value="${escapeAttr(opts.low_alarm ?? "")}" /></div>
                   <div class="ed-field"><label for="ed-bar-hi">High Alm</label><input type="number" step="any" id="ed-bar-hi" value="${escapeAttr(opts.high_alarm ?? "")}" /></div>
                 </div>`
              : ""
          }
        </div>
      `;
    }

    // Multi-state conditions & colors
    const statesHtml = (tpl.states || [])
      .map(
        (st, i) => `
        <div class="ed-state-card" data-state-idx="${i}">
          <div class="ed-state-head">
            <span>State #${i + 1}</span>
            <div class="ed-actions-row">
              <button type="button" class="ed-btn small" data-st-up="${i}"${i === 0 ? " disabled" : ""}>&uarr;</button>
              <button type="button" class="ed-btn small" data-st-dn="${i}"${i === tpl.states.length - 1 ? " disabled" : ""}>&darr;</button>
              <button type="button" class="ed-btn small danger" data-st-del="${i}">&times;</button>
            </div>
          </div>
          <div class="ed-field">
            <label>Condition Expression</label>
            <input type="text" list="editor-known-tags" data-st-field="expression" data-st-idx="${i}" value="${escapeAttr(st.expression || "true")}" />
          </div>
          <div class="ed-row-2">
            <div class="ed-field">
              <label>Label</label>
              <input type="text" data-st-field="label" data-st-idx="${i}" value="${escapeAttr(st.label || "")}" />
            </div>
            <div class="ed-field">
              <label>Msg ID (opt)</label>
              <input type="text" data-st-field="message_id" data-st-idx="${i}" value="${escapeAttr(st.message_id || "")}" />
            </div>
          </div>
          ${this._colorControlHtml(`ed-st-bg-${i}`, "Fill / Background Color", st.bg || "#145ad8")}
          ${this._colorControlHtml(`ed-st-fg-${i}`, "Text / Foreground Color", st.fg || "#f8fafc")}
          <label class="ed-check">
            <input type="checkbox" data-st-field="blink" data-st-idx="${i}"${st.blink ? " checked" : ""} />
            <span>Blink when active</span>
          </label>
        </div>`
      )
      .join("");

    // 5-slot softkey controls editor
    const controls = Array.isArray(opts.controls) ? opts.controls : [];
    const controlsHtml = controls
      .map(
        (c, i) => `
        <div class="ed-state-card">
          <div class="ed-state-head">
            <span>Softkey Slot ${c.slot ?? i + 1}</span>
            <button type="button" class="ed-btn small danger" data-ctrl-del="${i}">&times;</button>
          </div>
          <div class="ed-row-2">
            <div class="ed-field"><label>Slot (1-5)</label><input type="number" min="1" max="5" data-ctrl-field="slot" data-ctrl-idx="${i}" value="${escapeAttr(c.slot ?? i + 1)}" /></div>
            <div class="ed-field"><label>Label</label><input type="text" data-ctrl-field="label" data-ctrl-idx="${i}" value="${escapeAttr(c.label || "")}" /></div>
          </div>
          <div class="ed-field"><label>Momentary PLC Tag</label><input type="text" list="editor-known-tags" data-ctrl-field="address" data-ctrl-idx="${i}" value="${escapeAttr(c.address || "")}" /></div>
          ${this._colorControlHtml(`ed-ctrl-bg-${i}`, "BG Color", c.bg || "#145ad8")}
          ${this._colorControlHtml(`ed-ctrl-fg-${i}`, "FG Color", c.fg || "#ffffff")}
        </div>`
      )
      .join("");

    return `
      <div class="ed-section">
        <div class="ed-section-title">
          <span>${escapeHtml(tpl.id)}</span>
          <div class="ed-actions-row">
            <button type="button" class="ed-btn small" id="ed-btn-dup">Dup</button>
            <button type="button" class="ed-btn small danger" id="ed-btn-del">Del</button>
          </div>
        </div>
        <div class="ed-field">
          <label for="ed-tpl-name">${tpl.type === "control_button" ? "Button Caption / Name" : "Name / Label"}</label>
          <input type="text" id="ed-tpl-name" value="${escapeAttr(tpl.name || "")}" />
        </div>
        <div class="ed-field">
          <label for="ed-tpl-type">Widget Type</label>
          <select id="ed-tpl-type">
            ${["control_button", "indicator", "readout", "bargraph", "alarm_banner"]
              .map((t) => `<option value="${t}"${tpl.type === t ? " selected" : ""}>${t}</option>`)
              .join("")}
          </select>
        </div>
        <div class="ed-row-4">
          <div class="ed-field"><label for="ed-tpl-x">X</label><input type="number" id="ed-tpl-x" value="${tpl.x}" /></div>
          <div class="ed-field"><label for="ed-tpl-y">Y</label><input type="number" id="ed-tpl-y" value="${tpl.y}" /></div>
          <div class="ed-field"><label for="ed-tpl-w">W</label><input type="number" id="ed-tpl-w" value="${tpl.w}" /></div>
          <div class="ed-field"><label for="ed-tpl-h">H</label><input type="number" id="ed-tpl-h" value="${tpl.h}" /></div>
        </div>
        <div class="ed-field"><label for="ed-tpl-z">Z-Index (Layer Order)</label><input type="number" id="ed-tpl-z" value="${tpl.z_index || 0}" /></div>
      </div>
      ${actionHtml}
      ${tagsHtml}
      ${tpl.type === "indicator" && opts.message_display ? this._renderInlineAlarmMessagesHtml(page, tpl) : ""}
      <div class="ed-section">
        <div class="ed-section-title">
          <span>States &amp; Colors (${(tpl.states || []).length})</span>
          <button type="button" class="ed-btn small" id="ed-st-add">+ Add State</button>
        </div>
        ${statesHtml || `<div class="ed-hint">No state rules defined yet. Add a state to set colors or conditional text.</div>`}
      </div>
      <div class="ed-section">
        <div class="ed-section-title">
          <span>Softkey Controls (${controls.length}/5)</span>
          <button type="button" class="ed-btn small" id="ed-ctrl-add"${controls.length >= 5 ? " disabled" : ""}>+ Slot</button>
        </div>
        ${controlsHtml || `<div class="ed-hint">Optional right-hand PanelMate 5-slot momentary softkeys attached to this widget.</div>`}
      </div>
    `;
  }

  _bindTemplateInspectorEvents(page, tpl) {
    const s = this.sidebarEl;
    if (!tpl.options) tpl.options = {};
    if (!Array.isArray(tpl.states)) tpl.states = [];
    if (tpl.type === "indicator" && tpl.options.message_display) {
      this._bindInlineAlarmMessagesEvents(page, tpl);
    }

    s.querySelector("#ed-btn-dup")?.addEventListener("click", () => this.duplicateSelected());
    s.querySelector("#ed-btn-del")?.addEventListener("click", () => this.deleteSelected());
    s.querySelector("#ed-btn-inline-lbl")?.addEventListener("click", () => {
      this._pushUndo();
      this._convertLegacyButtonLabel(page, tpl);
      this._rerenderCanvas();
      this.renderInspector();
    });

    s.querySelector("#ed-tpl-name")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.name = e.target.value;
      if (tpl.type === "control_button") {
        this._convertLegacyButtonLabel(page, tpl);
        if (tpl.states.length === 1 && !tpl.states[0].label) {
          tpl.states[0].label = tpl.name;
        }
      }
      this._rerenderCanvas();
      this.renderInspector();
    });

    s.querySelector("#ed-tpl-type")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.type = e.target.value;
      if (tpl.type === "control_button" && !tpl.action) {
        tpl.action = { type: "MOMENTARY", address: "", value: null, press_value: 1, release_value: 0, target_page: null, confirm: false };
      }
      this._rerenderCanvas();
      this.renderInspector();
    });

    const bindGeo = (sel, key, minVal = 0) => {
      s.querySelector(sel)?.addEventListener("change", (e) => {
        this._pushUndo();
        tpl[key] = Math.max(minVal, Number(e.target.value || 0));
        this._rerenderCanvas();
      });
    };
    bindGeo("#ed-tpl-x", "x", 0);
    bindGeo("#ed-tpl-y", "y", 0);
    bindGeo("#ed-tpl-w", "w", 1);
    bindGeo("#ed-tpl-h", "h", 1);
    s.querySelector("#ed-tpl-z")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.z_index = Number(e.target.value || 0);
      this._rerenderCanvas();
    });

    // Action bindings
    if (tpl.type === "control_button") {
      s.querySelector("#ed-act-type")?.addEventListener("change", (e) => {
        this._pushUndo();
        if (!tpl.action) {
          tpl.action = { type: e.target.value, address: null, value: null, press_value: 1, release_value: 0, target_page: null, confirm: false };
        }
        tpl.action.type = e.target.value;
        if (tpl.action.type === "GOTO_PAGE" && !tpl.action.target_page) {
          tpl.action.target_page = this.draftProject.pages[0]?.id || null;
        }
        this._syncTemplateTagsLocal(tpl);
        this._rerenderCanvas();
        this.renderInspector();
      });
      s.querySelector("#ed-act-page")?.addEventListener("change", (e) => {
        this._pushUndo();
        tpl.action.target_page = e.target.value || null;
        this._rerenderCanvas();
      });
      s.querySelector("#ed-act-addr")?.addEventListener("change", (e) => {
        this._pushUndo();
        tpl.action.address = e.target.value.trim().toUpperCase() || null;
        this._syncTemplateTagsLocal(tpl);
        this._refreshTagDatalist();
        this._rerenderCanvas();
      });
      s.querySelector("#ed-act-pv")?.addEventListener("change", (e) => {
        this._pushUndo();
        const raw = e.target.value.trim();
        const num = Number(raw);
        const parsed = raw !== "" && !Number.isNaN(num) ? num : raw;
        if (tpl.action.type === "MOMENTARY") tpl.action.press_value = parsed;
        else tpl.action.value = parsed;
      });
      s.querySelector("#ed-act-rv")?.addEventListener("change", (e) => {
        this._pushUndo();
        const raw = e.target.value.trim();
        const num = Number(raw);
        tpl.action.release_value = raw !== "" && !Number.isNaN(num) ? num : raw;
      });
      s.querySelector("#ed-act-confirm")?.addEventListener("change", (e) => {
        this._pushUndo();
        tpl.action.confirm = e.target.checked;
      });
    }

    // Tags / widget-specific bindings
    s.querySelector("#ed-tpl-expr")?.addEventListener("change", (e) => {
      this._pushUndo();
      const v = e.target.value.trim();
      tpl.value_expression = v || null;
      this._syncTemplateTagsLocal(tpl);
      this._refreshTagDatalist();
      this._rerenderCanvas();
    });
    s.querySelector("#ed-ind-mode")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.visibility_text = e.target.value === "visibility_text";
      tpl.options.message_display = e.target.value === "message_display";
      this._rerenderCanvas();
      this.renderInspector();
    });
    s.querySelector("#ed-ro-style")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.style = e.target.value;
      this._rerenderCanvas();
    });
    s.querySelector("#ed-ro-sec")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.secondary_value_expression = e.target.value.trim() || null;
      this._syncTemplateTagsLocal(tpl);
      this._refreshTagDatalist();
      this._rerenderCanvas();
    });
    s.querySelector("#ed-ro-dec")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.decimals = Number(e.target.value || 0);
      this._rerenderCanvas();
    });
    s.querySelector("#ed-ro-units")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.units = e.target.value;
      this._rerenderCanvas();
    });
    s.querySelector("#ed-ro-edit")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.editable = e.target.checked;
      this._rerenderCanvas();
    });
    s.querySelector("#ed-ro-waddr")?.addEventListener("change", (e) => {
      this._pushUndo();
      const v = e.target.value.trim().toUpperCase();
      if (v) tpl.options.write_address = v;
      else delete tpl.options.write_address;
      this._refreshTagDatalist();
    });
    this._bindColorControl(s, "ed-ro-bg", (c) => {
      this._pushUndo();
      tpl.options.bg = c || "#06132e";
      tpl.options.custom_colors = true;
      this._rerenderCanvas();
    });
    this._bindColorControl(s, "ed-ro-fg", (c) => {
      this._pushUndo();
      tpl.options.fg = c || "#38bdf8";
      tpl.options.custom_colors = true;
      this._rerenderCanvas();
    });

    s.querySelector("#ed-bar-orient")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.orientation = e.target.value;
      this._rerenderCanvas();
    });
    s.querySelector("#ed-bar-units")?.addEventListener("change", (e) => {
      this._pushUndo();
      tpl.options.units = e.target.value;
      this._rerenderCanvas();
    });
    const bindBarOpt = (sel, key) => {
      s.querySelector(sel)?.addEventListener("change", (e) => {
        this._pushUndo();
        const raw = e.target.value.trim();
        if (raw === "") delete tpl.options[key];
        else tpl.options[key] = Number(raw);
        this._rerenderCanvas();
      });
    };
    bindBarOpt("#ed-bar-min", "min");
    bindBarOpt("#ed-bar-max", "max");
    bindBarOpt("#ed-bar-lo", "low_alarm");
    bindBarOpt("#ed-bar-hi", "high_alarm");

    // States bindings
    s.querySelector("#ed-st-add")?.addEventListener("click", () => {
      this._pushUndo();
      tpl.states.push({
        expression: "true",
        label: tpl.name || "STATE",
        message_id: null,
        fg: "#ffffff",
        bg: "#16a34a",
        blink: false,
      });
      this._rerenderCanvas();
      this.renderInspector();
    });
    s.querySelectorAll("[data-st-del]").forEach((btn) => {
      btn.addEventListener("click", () => {
        this._pushUndo();
        tpl.states.splice(Number(btn.dataset.stDel), 1);
        this._syncTemplateTagsLocal(tpl);
        this._rerenderCanvas();
        this.renderInspector();
      });
    });
    s.querySelectorAll("[data-st-up]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const i = Number(btn.dataset.stUp);
        if (i <= 0) return;
        this._pushUndo();
        [tpl.states[i - 1], tpl.states[i]] = [tpl.states[i], tpl.states[i - 1]];
        this._rerenderCanvas();
        this.renderInspector();
      });
    });
    s.querySelectorAll("[data-st-dn]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const i = Number(btn.dataset.stDn);
        if (i >= tpl.states.length - 1) return;
        this._pushUndo();
        [tpl.states[i], tpl.states[i + 1]] = [tpl.states[i + 1], tpl.states[i]];
        this._rerenderCanvas();
        this.renderInspector();
      });
    });
    s.querySelectorAll("[data-st-field]").forEach((inp) => {
      inp.addEventListener("change", () => {
        this._pushUndo();
        const i = Number(inp.dataset.stIdx);
        const f = inp.dataset.stField;
        if (f === "blink") tpl.states[i].blink = inp.checked;
        else if (f === "message_id") tpl.states[i].message_id = inp.value.trim() || null;
        else tpl.states[i][f] = inp.value;
        if (f === "expression") {
          this._syncTemplateTagsLocal(tpl);
          this._refreshTagDatalist();
        }
        this.renderer.setEditorPreviewState(tpl.id, i);
        this._rerenderCanvas();
      });
    });
    tpl.states.forEach((st, i) => {
      this._bindColorControl(s, `ed-st-bg-${i}`, (c) => {
        this._pushUndo();
        st.bg = c || "#145ad8";
        this.renderer.setEditorPreviewState(tpl.id, i);
        this._rerenderCanvas();
      });
      this._bindColorControl(s, `ed-st-fg-${i}`, (c) => {
        this._pushUndo();
        st.fg = c || "#f8fafc";
        this.renderer.setEditorPreviewState(tpl.id, i);
        this._rerenderCanvas();
      });
    });

    // Softkey controls bindings
    if (!Array.isArray(tpl.options.controls)) tpl.options.controls = [];
    const controls = tpl.options.controls;
    s.querySelector("#ed-ctrl-add")?.addEventListener("click", () => {
      this._pushUndo();
      controls.push({
        slot: Math.min(5, controls.length + 1),
        label: `KEY ${controls.length + 1}`,
        address: "",
        bg: "#145ad8",
        fg: "#ffffff",
      });
      this._rerenderCanvas();
      this.renderInspector();
    });
    s.querySelectorAll("[data-ctrl-del]").forEach((btn) => {
      btn.addEventListener("click", () => {
        this._pushUndo();
        controls.splice(Number(btn.dataset.ctrlDel), 1);
        this._syncTemplateTagsLocal(tpl);
        this._rerenderCanvas();
        this.renderInspector();
      });
    });
    s.querySelectorAll("[data-ctrl-field]").forEach((inp) => {
      inp.addEventListener("change", () => {
        this._pushUndo();
        const i = Number(inp.dataset.ctrlIdx);
        const f = inp.dataset.ctrlField;
        if (f === "slot") controls[i].slot = Math.max(1, Math.min(5, Number(inp.value || 1)));
        else if (f === "address") {
          controls[i].address = inp.value.trim().toUpperCase();
          this._syncTemplateTagsLocal(tpl);
          this._refreshTagDatalist();
        } else {
          controls[i][f] = inp.value;
        }
        this._rerenderCanvas();
      });
    });
    controls.forEach((c, i) => {
      this._bindColorControl(s, `ed-ctrl-bg-${i}`, (col) => {
        this._pushUndo();
        c.bg = col || "#145ad8";
        this._rerenderCanvas();
      });
      this._bindColorControl(s, `ed-ctrl-fg-${i}`, (col) => {
        this._pushUndo();
        c.fg = col || "#ffffff";
        this._rerenderCanvas();
      });
    });
  }

  // ---------- Alarms & PanelMate Message Library Modal ----------
  openAlarmsModal(tab = null) {
    if (!this.alarmsModalEl || !this.draftProject) return;
    if (tab) this.alarmTab = tab;
    this.alarmsModalEl.classList.remove("hidden");
    this.renderAlarmsModal();
  }

  closeAlarmsModal() {
    this.alarmsModalEl?.classList.add("hidden");
    if (this.active) {
      this.renderInspector();
    }
  }

  renderAlarmsModal() {
    if (!this.alarmsModalEl || !this.draftProject) return;
    if (!Array.isArray(this.draftProject.alarms)) this.draftProject.alarms = [];
    if (!this.draftProject.messages) this.draftProject.messages = {};
    if (!this.draftProject.message_styles) this.draftProject.message_styles = {};
    if (!this.draftProject.message_addresses) this.draftProject.message_addresses = {};

    const nAlarms = this.draftProject.alarms.length;
    const nMsgs = Object.keys(this.draftProject.messages).length;

    let bodyHtml = "";
    if (this.alarmTab === "alarms") {
      const rows = this.draftProject.alarms
        .map(
          (a, i) => `
          <tr>
            <td style="width:74px"><input type="number" data-alm-field="code" data-alm-idx="${i}" value="${escapeAttr(a.code ?? 0)}" /></td>
            <td style="width:105px">
              <select data-alm-field="priority" data-alm-idx="${i}">
                ${["critical", "high", "medium", "low"]
                  .map((p) => `<option value="${p}"${a.priority === p ? " selected" : ""}>${p.toUpperCase()}</option>`)
                  .join("")}
              </select>
            </td>
            <td style="width:230px"><input type="text" list="editor-known-tags" data-alm-field="expression" data-alm-idx="${i}" value="${escapeAttr(a.expression || "")}" placeholder="e.g. BOT.B450/7 == 1" /></td>
            <td><input type="text" data-alm-field="text" data-alm-idx="${i}" value="${escapeAttr(a.text || "")}" placeholder="Alarm message text" /></td>
            <td style="width:80px"><input type="text" data-alm-field="message_id" data-alm-idx="${i}" value="${escapeAttr(a.message_id || "")}" placeholder="opt" /></td>
            <td style="width:88px;white-space:nowrap">
              <button type="button" class="ed-btn small" data-alm-dup="${i}">Dup</button>
              <button type="button" class="ed-btn small danger" data-alm-del="${i}">&times;</button>
            </td>
          </tr>`
        )
        .join("");

      bodyHtml = `
        <div class="ed-actions-row" style="justify-content:space-between;">
          <span class="ed-hint">Global expression alarms are continuously polled on every screen and trigger the top alarm badge, banners, and audit log.</span>
          <button type="button" class="ed-btn primary small" id="ed-alm-add">+ Add Global Alarm</button>
        </div>
        <div class="ed-table-wrap">
          <table class="ed-table">
            <thead>
              <tr><th>Code</th><th>Priority</th><th>PLC Condition Expression</th><th>Alarm Text</th><th>Msg ID</th><th>Actions</th></tr>
            </thead>
            <tbody>${rows || `<tr><td colspan="6" style="padding:14px;color:#94a3b8;">No global expression alarms yet. Click "+ Add Global Alarm" to create one.</td></tr>`}</tbody>
          </table>
        </div>
      `;
    } else {
      const q = this.msgSearch.trim().toLowerCase();
      const allKeys = this._sortedMessageKeys();
      const filtered = allKeys.filter((k) => {
        const txt = String(this.draftProject.messages[k] || "");
        const addr = String(this.draftProject.message_addresses[k] || "");
        const st = this.draftProject.message_styles[k] || {};
        const isRed = (st.bg || "").toLowerCase() === "#dc2626" || /alarm|fault|stop|overtravel/i.test(txt);
        if (this.msgFilter === "faults" && !isRed) return false;
        if (this.msgFilter === "has_addr" && !addr) return false;
        if (this.msgFilter === "missing_addr" && (!isRed || addr)) return false;
        if (!q) return true;
        return (
          k.toLowerCase().includes(q) ||
          txt.toLowerCase().includes(q) ||
          addr.toLowerCase().includes(q) ||
          (st.bg || "").toLowerCase().includes(q)
        );
      });

      const totalPages = Math.max(1, Math.ceil(filtered.length / this.msgPageSize));
      if (this.msgPage >= totalPages) this.msgPage = totalPages - 1;
      const start = this.msgPage * this.msgPageSize;
      const slice = filtered.slice(start, start + this.msgPageSize);

      const rows = slice
        .map((k) => {
          const txt = this.draftProject.messages[k] || "";
          const addr = this.draftProject.message_addresses[k] || "";
          const st = this.draftProject.message_styles[k] || { bg: "#0f172a", fg: "#f1f5f9" };
          const bg = normalizeHex(st.bg, "#0f172a");
          const fg = normalizeHex(st.fg, "#f1f5f9");
          return `
            <tr>
              <td style="width:62px;font-family:var(--font-mono);color:#93c5fd;">${escapeHtml(k)}</td>
              <td><input type="text" data-msg-text="${escapeAttr(k)}" value="${escapeAttr(txt)}" /></td>
              <td style="width:130px"><input type="text" list="editor-known-tags" data-msg-addr="${escapeAttr(k)}" value="${escapeAttr(addr)}" placeholder="e.g. B353/223" /></td>
              <td style="width:102px">
                <div class="ed-color-row">
                  <input type="color" data-msg-bg="${escapeAttr(k)}" value="${bg}" />
                  <span style="font-family:var(--font-mono);font-size:0.68rem;">${escapeHtml(bg)}</span>
                </div>
              </td>
              <td style="width:102px">
                <div class="ed-color-row">
                  <input type="color" data-msg-fg="${escapeAttr(k)}" value="${fg}" />
                  <span style="font-family:var(--font-mono);font-size:0.68rem;">${escapeHtml(fg)}</span>
                </div>
              </td>
              <td style="width:215px">
                <span class="ed-msg-preview" style="background:${bg};color:${fg}" data-msg-preview="${escapeAttr(k)}">
                  <span class="ed-msg-preview-txt">${escapeHtml(txt || "(empty)")}</span>
                  ${addr ? `<span class="ed-msg-preview-addr">${escapeHtml(addr)}</span>` : ""}
                </span>
              </td>
              <td style="width:42px">
                <button type="button" class="ed-btn small danger" data-msg-del="${escapeAttr(k)}">&times;</button>
              </td>
            </tr>`;
        })
        .join("");

      bodyHtml = `
        <div class="ed-actions-row" style="justify-content:space-between;">
          <div class="ed-actions-row">
            <input type="text" id="ed-msg-search" value="${escapeAttr(this.msgSearch)}" placeholder="Search ID, text, PLC addr (e.g. B353), or #hex..." style="width:290px;background:#080f1e;color:#f8fafc;border:1px solid #475569;border-radius:3px;padding:5px 8px;font-family:var(--font-mono);font-size:0.75rem;" />
            <select id="ed-msg-filter" class="ed-select-inline">
              <option value="all"${this.msgFilter === "all" ? " selected" : ""}>All Messages (${allKeys.length})</option>
              <option value="faults"${this.msgFilter === "faults" ? " selected" : ""}>Red / Fault / Alarm Messages</option>
              <option value="has_addr"${this.msgFilter === "has_addr" ? " selected" : ""}>Has PLC Address</option>
              <option value="missing_addr"${this.msgFilter === "missing_addr" ? " selected" : ""}>Faults Missing PLC Address</option>
            </select>
          </div>
          <div class="ed-actions-row">
            <input type="text" id="ed-msg-new-id" placeholder="New #" style="width:74px;background:#080f1e;color:#f8fafc;border:1px solid #475569;border-radius:3px;padding:4px 6px;font-family:var(--font-mono);font-size:0.74rem;" />
            <button type="button" class="ed-btn primary small" id="ed-msg-add">+ Add Message</button>
          </div>
        </div>
        <div class="ed-pager">
          <span>Showing ${filtered.length === 0 ? 0 : start + 1}&ndash;${Math.min(start + this.msgPageSize, filtered.length)} of ${filtered.length} matching messages</span>
          <div class="ed-actions-row">
            <button type="button" class="ed-btn small" id="ed-msg-prev"${this.msgPage === 0 ? " disabled" : ""}>&larr; Prev</button>
            <span>Page ${this.msgPage + 1} / ${totalPages}</span>
            <button type="button" class="ed-btn small" id="ed-msg-next"${this.msgPage >= totalPages - 1 ? " disabled" : ""}>Next &rarr;</button>
          </div>
        </div>
        <div class="ed-table-wrap">
          <table class="ed-table">
            <thead>
              <tr><th>Msg #</th><th>Message Text</th><th>PLC Address</th><th>BG Color</th><th>FG Color</th><th>Alarm Row Preview</th><th></th></tr>
            </thead>
            <tbody>${rows || `<tr><td colspan="7" style="padding:14px;color:#94a3b8;">No matching messages.</td></tr>`}</tbody>
          </table>
        </div>
      `;
    }

    this.alarmsModalEl.innerHTML = `
      <div class="ed-modal-card" role="dialog" aria-modal="true" aria-labelledby="ed-alm-modal-title">
        <div class="ed-modal-header">
          <h2 id="ed-alm-modal-title">Alarms &amp; PanelMate Message Library</h2>
          <button type="button" class="ed-btn" id="ed-alm-close">&times; Close</button>
        </div>
        <div class="ed-modal-tabs">
          <button type="button" class="ed-modal-tab${this.alarmTab === "alarms" ? " active" : ""}" data-atab="alarms">Global Expression Alarms (${nAlarms})</button>
          <button type="button" class="ed-modal-tab${this.alarmTab === "messages" ? " active" : ""}" data-atab="messages">PanelMate Message Library (${nMsgs})</button>
        </div>
        <div class="ed-modal-body">${bodyHtml}</div>
        <div class="ed-modal-footer">
          <span class="ed-hint" style="margin-right:auto;">Changes update your draft immediately. Click <strong>Save &amp; Apply</strong> to write <code>project.json</code> and update live polling.</span>
          <button type="button" class="ed-btn" id="ed-alm-done">Close Modal</button>
          <button type="button" class="ed-btn primary" id="ed-alm-save">Save &amp; Apply Project</button>
        </div>
      </div>
    `;

    const m = this.alarmsModalEl;
    m.querySelector("#ed-alm-close")?.addEventListener("click", () => this.closeAlarmsModal());
    m.querySelector("#ed-alm-done")?.addEventListener("click", () => this.closeAlarmsModal());
    m.querySelector("#ed-alm-save")?.addEventListener("click", () => this.saveProject(false));
    m.querySelectorAll("[data-atab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        this.alarmTab = btn.dataset.atab;
        this.renderAlarmsModal();
      });
    });

    if (this.alarmTab === "alarms") {
      m.querySelector("#ed-alm-add")?.addEventListener("click", () => {
        this._pushUndo();
        const ids = new Set(this.draftProject.alarms.map((a) => a.id));
        const maxCode = this.draftProject.alarms.reduce((mx, a) => Math.max(mx, Number(a.code || 0)), 100);
        this.draftProject.alarms.push({
          id: uniqueId("ALM", ids),
          code: maxCode + 1,
          priority: "high",
          expression: "B3:0/0 == 1",
          message_id: null,
          text: "NEW ALARM",
          tags: ["B3:0/0"],
        });
        this._syncToolbarState();
        this.renderAlarmsModal();
      });
      m.querySelectorAll("[data-alm-del]").forEach((btn) => {
        btn.addEventListener("click", () => {
          this._pushUndo();
          this.draftProject.alarms.splice(Number(btn.dataset.almDel), 1);
          this._syncToolbarState();
          this.renderAlarmsModal();
        });
      });
      m.querySelectorAll("[data-alm-dup]").forEach((btn) => {
        btn.addEventListener("click", () => {
          this._pushUndo();
          const src = this.draftProject.alarms[Number(btn.dataset.almDup)];
          const copy = deepClone(src);
          const ids = new Set(this.draftProject.alarms.map((a) => a.id));
          copy.id = uniqueId("ALM", ids);
          copy.code = Number(src.code || 100) + 1;
          this.draftProject.alarms.push(copy);
          this._syncToolbarState();
          this.renderAlarmsModal();
        });
      });
      m.querySelectorAll("[data-alm-field]").forEach((inp) => {
        inp.addEventListener("change", () => {
          this._pushUndo();
          const i = Number(inp.dataset.almIdx);
          const f = inp.dataset.almField;
          const alm = this.draftProject.alarms[i];
          if (f === "code") alm.code = Number(inp.value || 0);
          else if (f === "message_id") alm.message_id = inp.value.trim() || null;
          else if (f === "expression") {
            alm.expression = inp.value.trim();
            alm.tags = extractTagsFromExpr(alm.expression);
            this._refreshTagDatalist();
          } else {
            alm[f] = inp.value;
          }
        });
      });
    } else {
      const updateRowPreview = (k) => {
        const prevEl = m.querySelector(`[data-msg-preview="${CSS.escape(k)}"]`);
        if (!prevEl) return;
        const txt = this.draftProject.messages[k] || "";
        const addr = this.draftProject.message_addresses[k] || "";
        prevEl.innerHTML = `<span class="ed-msg-preview-txt">${escapeHtml(txt || "(empty)")}</span>${addr ? `<span class="ed-msg-preview-addr">${escapeHtml(addr)}</span>` : ""}`;
      };

      const searchEl = m.querySelector("#ed-msg-search");
      searchEl?.addEventListener("input", () => {
        this.msgSearch = searchEl.value;
        this.msgPage = 0;
        const pos = searchEl.selectionStart;
        this.renderAlarmsModal();
        const nextSearch = this.alarmsModalEl.querySelector("#ed-msg-search");
        if (nextSearch) {
          nextSearch.focus();
          try {
            nextSearch.setSelectionRange(pos, pos);
          } catch {
            // ignore
          }
        }
      });
      m.querySelector("#ed-msg-filter")?.addEventListener("change", (e) => {
        this.msgFilter = e.target.value;
        this.msgPage = 0;
        this.renderAlarmsModal();
      });
      m.querySelector("#ed-msg-prev")?.addEventListener("click", () => {
        this.msgPage = Math.max(0, this.msgPage - 1);
        this.renderAlarmsModal();
      });
      m.querySelector("#ed-msg-next")?.addEventListener("click", () => {
        this.msgPage += 1;
        this.renderAlarmsModal();
      });
      m.querySelector("#ed-msg-add")?.addEventListener("click", () => {
        const newId = (m.querySelector("#ed-msg-new-id")?.value || "").trim();
        let key = newId;
        if (!key) {
          const maxNum = Object.keys(this.draftProject.messages).reduce((mx, k) => {
            const n = Number(k);
            return !Number.isNaN(n) ? Math.max(mx, n) : mx;
          }, 0);
          key = String(maxNum + 1);
        }
        if (this.draftProject.messages[key] !== undefined) {
          this.onToast(`Message #${key} already exists`, "warn");
          return;
        }
        this._pushUndo();
        this.draftProject.messages[key] = "NEW MESSAGE";
        this.draftProject.message_styles[key] = { bg: "#dc2626", fg: "#f8fafc" };
        this.msgSearch = key;
        this.msgPage = 0;
        this._syncToolbarState();
        this.renderAlarmsModal();
      });
      m.querySelectorAll("[data-msg-text]").forEach((inp) => {
        inp.addEventListener("change", () => {
          const k = inp.dataset.msgText;
          this._setMessageText(k, inp.value);
          updateRowPreview(k);
        });
      });
      m.querySelectorAll("[data-msg-addr]").forEach((inp) => {
        inp.addEventListener("change", () => {
          const k = inp.dataset.msgAddr;
          const cleaned = inp.value.trim().toUpperCase();
          inp.value = cleaned;
          this._setMessageAddress(k, cleaned);
          updateRowPreview(k);
        });
      });
      m.querySelectorAll("[data-msg-bg]").forEach((inp) => {
        inp.addEventListener("change", () => {
          const k = inp.dataset.msgBg;
          this._pushUndo();
          if (!this.draftProject.message_styles[k]) {
            this.draftProject.message_styles[k] = { bg: inp.value, fg: "#f8fafc" };
          } else {
            this.draftProject.message_styles[k].bg = inp.value;
          }
          this._rerenderCanvas();
          this.renderAlarmsModal();
        });
      });
      m.querySelectorAll("[data-msg-fg]").forEach((inp) => {
        inp.addEventListener("change", () => {
          const k = inp.dataset.msgFg;
          this._pushUndo();
          if (!this.draftProject.message_styles[k]) {
            this.draftProject.message_styles[k] = { bg: "#0f172a", fg: inp.value };
          } else {
            this.draftProject.message_styles[k].fg = inp.value;
          }
          this._rerenderCanvas();
          this.renderAlarmsModal();
        });
      });
      m.querySelectorAll("[data-msg-del]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const k = btn.dataset.msgDel;
          this._pushUndo();
          delete this.draftProject.messages[k];
          delete this.draftProject.message_styles[k];
          delete this.draftProject.message_addresses[k];
          this._syncToolbarState();
          this._rerenderCanvas();
          this.renderAlarmsModal();
        });
      });
    }
  }

  // ---------- Save, Restore Backup & Export ----------
  async saveProject(exitAfter = false) {
    if (!this.active || !this.draftProject) return;
    const saveBtn = this.toolbarEl?.querySelector("#ed-btn-save");
    if (saveBtn) saveBtn.disabled = true;
    try {
      const res = await fetch("/api/project", {
        method: "POST",
        headers: this._authHeaders({ "Content-Type": "application/json" }),
        body: JSON.stringify(this.draftProject),
      });
      const data = await res.json();
      if (!res.ok || !data.ok) {
        if (res.status === 403) this.sessionPin = "";
        throw new Error(data.error || `Save failed (HTTP ${res.status})`);
      }
      this.dirty = false;
      this.undoStack = [];
      this.renderer.setEditorPreviewState(null, null);
      this.renderer.setEditorPreviewMessage(null, null);
      if (this.onProjectCommitted) {
        this.onProjectCommitted(deepClone(this.draftProject), Boolean(data.has_project_backup));
      }
      this._syncToolbarState();
      this.onToast("Saved project.json & updated live poller (backup created)");
      if (exitAfter) this._exitNow();
    } catch (err) {
      this.onToast(`Save error: ${err.message}`, "warn");
    } finally {
      if (saveBtn) saveBtn.disabled = false;
    }
  }

  async restoreBackup() {
    if (!window.confirm("Restore the previous project backup (project.backup.json)? Current unsaved edits will be lost.")) {
      return;
    }
    try {
      const res = await fetch("/api/project/restore-backup", {
        method: "POST",
        headers: this._authHeaders(),
      });
      const data = await res.json();
      if (!res.ok || !data.ok) {
        throw new Error(data.error || `Restore failed (HTTP ${res.status})`);
      }
      const projRes = await fetch("/api/project");
      if (projRes.ok) {
        const restored = await projRes.json();
        this.draftProject = deepClone(restored);
        if (!this.draftProject.message_addresses) this.draftProject.message_addresses = {};
        this.undoStack = [];
        this.dirty = false;
        this.renderer.setEditorPreviewState(null, null);
        this.renderer.setEditorPreviewMessage(null, null);
        this.selection = { kind: "page" };
        if (this.onProjectCommitted) {
          this.onProjectCommitted(restored, Boolean(data.has_project_backup));
        }
        this._refreshTagDatalist();
        this._syncToolbarState();
        this._rerenderCanvas();
        this.renderInspector();
      }
      this.onToast("Restored project backup successfully");
    } catch (err) {
      this.onToast(`Restore error: ${err.message}`, "warn");
    }
  }

  exportJson() {
    if (!this.draftProject) return;
    const blob = new Blob([JSON.stringify(this.draftProject, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "project.json";
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    this.onToast("Exported project.json");
  }
}
