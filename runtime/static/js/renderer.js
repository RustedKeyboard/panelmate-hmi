/**
 * Modular PanelMate Template & Static SVG Primitive Renderer.
 *
 * Supports all five PanelMate template types:
 *  - indicator
 *  - readout
 *  - bargraph (precision SVG vertical & horizontal bargraphs with alarm markers)
 *  - control_button (SET, RESET, MOMENTARY with heartbeat, TOGGLE, GOTO_PAGE)
 *  - alarm_banner
 */

const SVG_NS = "http://www.w3.org/2000/svg";

function createSvgEl(tag, attrs = {}) {
  const el = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    el.setAttribute(k, String(v));
  }
  return el;
}

function clamp(val, min, max) {
  return Math.max(min, Math.min(max, val));
}

function formatNumber(val, decimals = 0) {
  if (val === null || val === undefined || Number.isNaN(Number(val))) return "--";
  return Number(val).toFixed(decimals);
}

/**
 * Derive an explicit non-color accessibility cue from label/state so
 * color-blind operators in Accessible Mode always have redundant text cues.
 */
function inferStatusCue(label = "", blink = false) {
  const upper = label.toUpperCase();
  if (blink || upper.includes("FAULT") || upper.includes("TRIP") || upper.includes("E-STOP") || upper.includes("OVER")) {
    return "[FAULT]";
  }
  if (upper.includes("HIGH") || upper.includes("LOW") || upper.includes("WARN")) {
    return "[WARN]";
  }
  if (upper.includes("RUN") || upper.includes("OPEN") || upper.includes("ON") || upper.includes("ACTIVE") || upper.includes("OK") || upper.includes("LOCKED")) {
    return "[OK]";
  }
  return "[IDLE]";
}

export class PageRenderer {
  constructor({
    canvasEl,
    gridEl,
    svgEl,
    overlaySvgEl,
    getProject,
    onDiscreteAction,
    onMomentaryPress,
    onMomentaryRelease,
    onAckAlarm,
    onEditValue,
    onEditorSelect,
    onEditorGeometryChange,
  }) {
    this.canvasEl = canvasEl || gridEl?.parentElement || null;
    this.gridEl = gridEl;
    this.svgEl = svgEl;
    this.overlaySvgEl = overlaySvgEl || null;
    this.getProject = getProject || null;
    this.onDiscreteAction = onDiscreteAction;
    this.onMomentaryPress = onMomentaryPress;
    this.onMomentaryRelease = onMomentaryRelease;
    this.onAckAlarm = onAckAlarm;
    this.onEditValue = onEditValue;
    this.onEditorSelect = onEditorSelect || null;
    this.onEditorGeometryChange = onEditorGeometryChange || null;

    this.currentPage = null;
    this.selectedTemplateId = null;
    this.selectedRow = null; // "primary" | "secondary" | null
    this.controlPanelEl = null;
    this.widgetRefs = new Map(); // templateId -> { tpl, root, refs }

    // Edit Mode state
    this.editMode = false;
    this.editorSelection = null; // { kind: "template"|"primitive"|"page", id?, index? }
    this.editorPreviewState = null; // { templateId, index }
    this.editorPreviewMessage = null; // { templateId, messageId }
    this.editorSnapPx = 4;
    this._bindEditorPointerHandlers();
  }

  setEditMode(enabled) {
    this.editMode = Boolean(enabled);
    if (this.canvasEl) {
      this.canvasEl.classList.toggle("is-edit-mode", this.editMode);
    }
    if (!this.editMode) {
      this.editorSelection = null;
      this.editorPreviewState = null;
      this.editorPreviewMessage = null;
    }
    if (this.currentPage) {
      this.renderPage(this.currentPage);
    }
  }

  setEditorPreviewState(templateId, stateIndex) {
    if (templateId && typeof stateIndex === "number" && stateIndex >= 0) {
      this.editorPreviewState = { templateId, index: stateIndex };
    } else {
      this.editorPreviewState = null;
    }
  }

  setEditorPreviewMessage(templateId, messageId) {
    if (templateId && messageId !== null && messageId !== undefined && String(messageId).trim() !== "") {
      this.editorPreviewMessage = { templateId, messageId: String(messageId) };
    } else {
      this.editorPreviewMessage = null;
    }
  }

  setEditorSnap(snapPx) {
    this.editorSnapPx = Math.max(1, Number(snapPx) || 1);
  }

  setEditorSelection(sel) {
    this.editorSelection = sel || null;
    this._applyEditorSelectionHighlight();
  }

  _applyEditorSelectionHighlight() {
    // Clear existing template highlights & resize handles
    for (const entry of this.widgetRefs.values()) {
      entry.root.classList.remove("pm-editor-selected");
      entry.root.querySelectorAll(".pm-resize-handle").forEach((h) => h.remove());
    }
    // Clear existing primitive highlights
    for (const svg of [this.svgEl, this.overlaySvgEl]) {
      if (!svg) continue;
      svg.querySelectorAll(".pm-prim-selected").forEach((el) => el.classList.remove("pm-prim-selected"));
    }

    if (!this.editMode || !this.editorSelection) return;

    if (this.editorSelection.kind === "template" && this.editorSelection.id) {
      const entry = this.widgetRefs.get(this.editorSelection.id);
      if (entry) {
        entry.root.classList.add("pm-editor-selected");
        for (const dir of ["nw", "ne", "sw", "se"]) {
          const handle = document.createElement("span");
          handle.className = `pm-resize-handle dir-${dir}`;
          handle.dataset.dir = dir;
          handle.setAttribute("aria-hidden", "true");
          entry.root.appendChild(handle);
        }
      }
    } else if (this.editorSelection.kind === "primitive" && this.editorSelection.index !== undefined) {
      const selIdx = String(this.editorSelection.index);
      for (const svg of [this.svgEl, this.overlaySvgEl]) {
        if (!svg) continue;
        svg.querySelectorAll(`[data-prim-index="${selIdx}"]`).forEach((el) => {
          el.classList.add("pm-prim-selected");
        });
      }
    }
  }

  _snapVal(val, snap) {
    return snap <= 1 ? Math.round(val) : Math.round(val / snap) * snap;
  }

  _bindEditorPointerHandlers() {
    if (!this.canvasEl) return;
    this.canvasEl.addEventListener(
      "pointerdown",
      (ev) => {
        if (!this.editMode || !this.currentPage) return;
        if (ev.button !== undefined && ev.button !== 0) return;

        // Ignore clicks inside the PanelMate control softkeys panel when selecting widgets behind it?
        // Actually stop propagation so no PLC action ever fires while in Edit Mode.
        ev.preventDefault();
        ev.stopPropagation();

        const page = this.currentPage;
        const isPixel = page.layout_mode === "pixel";
        const cw = page.canvas_width || 640;
        const ch = page.canvas_height || 464;
        const cols = page.grid_cols || 12;
        const rows = page.grid_rows || 8;
        const rect = this.canvasEl.getBoundingClientRect();

        // 1. Check resize handle on selected template
        const handleEl = ev.target.closest?.(".pm-resize-handle");
        if (handleEl && this.editorSelection?.kind === "template") {
          const tplId = this.editorSelection.id;
          const entry = this.widgetRefs.get(tplId);
          if (!entry) return;
          const dir = handleEl.dataset.dir || "se";
          const startX = ev.clientX;
          const startY = ev.clientY;
          const orig = {
            x: Number(entry.tpl.x || 0),
            y: Number(entry.tpl.y || 0),
            w: Number(entry.tpl.w || (isPixel ? 48 : 2)),
            h: Number(entry.tpl.h || (isPixel ? 24 : 1)),
          };
          let cur = { ...orig };

          const onMove = (mEv) => {
            const dxPx = ((mEv.clientX - startX) / Math.max(rect.width, 1)) * (isPixel ? cw : cols);
            const dyPx = ((mEv.clientY - startY) / Math.max(rect.height, 1)) * (isPixel ? ch : rows);
            let { x, y, w, h } = orig;
            const minW = isPixel ? 12 : 1;
            const minH = isPixel ? 12 : 1;
            const snap = isPixel ? this.editorSnapPx : 1;

            if (dir.includes("e")) w = orig.w + dxPx;
            if (dir.includes("s")) h = orig.h + dyPx;
            if (dir.includes("w")) {
              x = orig.x + dxPx;
              w = orig.w - dxPx;
            }
            if (dir.includes("n")) {
              y = orig.y + dyPx;
              h = orig.h - dyPx;
            }

            x = clamp(this._snapVal(x, snap), 0, (isPixel ? cw : cols) - minW);
            y = clamp(this._snapVal(y, snap), 0, (isPixel ? ch : rows) - minH);
            w = clamp(this._snapVal(w, snap), minW, (isPixel ? cw : cols) - x);
            h = clamp(this._snapVal(h, snap), minH, (isPixel ? ch : rows) - y);
            cur = { x, y, w, h };

            if (isPixel) {
              entry.root.style.left = `${(x / cw) * 100}%`;
              entry.root.style.top = `${(y / ch) * 100}%`;
              entry.root.style.width = `${(w / cw) * 100}%`;
              entry.root.style.height = `${(h / ch) * 100}%`;
            } else {
              entry.root.style.gridColumn = `${x + 1} / span ${w}`;
              entry.root.style.gridRow = `${y + 1} / span ${h}`;
            }
          };

          const onUp = () => {
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", onUp);
            if (
              (cur.x !== orig.x || cur.y !== orig.y || cur.w !== orig.w || cur.h !== orig.h) &&
              this.onEditorGeometryChange
            ) {
              this.onEditorGeometryChange({ kind: "template", id: tplId, ...cur });
            }
          };
          window.addEventListener("pointermove", onMove);
          window.addEventListener("pointerup", onUp);
          return;
        }

        // 2. Check template widget click/drag
        const widgetEl = ev.target.closest?.("[data-template-id]");
        if (widgetEl) {
          const tplId = widgetEl.dataset.templateId;
          const entry = this.widgetRefs.get(tplId);
          if (!entry) return;
          this.setEditorSelection({ kind: "template", id: tplId });
          if (this.onEditorSelect) {
            this.onEditorSelect({ kind: "template", id: tplId });
          }

          const startX = ev.clientX;
          const startY = ev.clientY;
          const orig = {
            x: Number(entry.tpl.x || 0),
            y: Number(entry.tpl.y || 0),
            w: Number(entry.tpl.w || (isPixel ? 48 : 2)),
            h: Number(entry.tpl.h || (isPixel ? 24 : 1)),
          };
          let cur = { ...orig };
          let moved = false;

          const onMove = (mEv) => {
            if (Math.hypot(mEv.clientX - startX, mEv.clientY - startY) < 3 && !moved) return;
            moved = true;
            const dx = ((mEv.clientX - startX) / Math.max(rect.width, 1)) * (isPixel ? cw : cols);
            const dy = ((mEv.clientY - startY) / Math.max(rect.height, 1)) * (isPixel ? ch : rows);
            const snap = isPixel ? this.editorSnapPx : 1;
            const x = clamp(this._snapVal(orig.x + dx, snap), 0, (isPixel ? cw : cols) - orig.w);
            const y = clamp(this._snapVal(orig.y + dy, snap), 0, (isPixel ? ch : rows) - orig.h);
            cur = { x, y, w: orig.w, h: orig.h };
            if (isPixel) {
              entry.root.style.left = `${(x / cw) * 100}%`;
              entry.root.style.top = `${(y / ch) * 100}%`;
            } else {
              entry.root.style.gridColumn = `${x + 1} / span ${orig.w}`;
              entry.root.style.gridRow = `${y + 1} / span ${orig.h}`;
            }
          };

          const onUp = () => {
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", onUp);
            if (moved && (cur.x !== orig.x || cur.y !== orig.y) && this.onEditorGeometryChange) {
              this.onEditorGeometryChange({ kind: "template", id: tplId, ...cur });
            }
          };
          window.addEventListener("pointermove", onMove);
          window.addEventListener("pointerup", onUp);
          return;
        }

        // 3. Check static SVG primitive click/drag
        const primEl = ev.target.closest?.("[data-prim-index]");
        if (primEl) {
          const pIdx = Number(primEl.dataset.primIndex);
          const prim = (page.primitives || [])[pIdx];
          if (prim) {
            this.setEditorSelection({ kind: "primitive", index: pIdx });
            if (this.onEditorSelect) {
              this.onEditorSelect({ kind: "primitive", index: pIdx });
            }
            const startX = ev.clientX;
            const startY = ev.clientY;
            const origX = Number(prim.x || 0);
            const origY = Number(prim.y || 0);
            const origX1 = Number(prim.x1 || 0);
            const origY1 = Number(prim.y1 || 0);
            const origX2 = Number(prim.x2 || 0);
            const origY2 = Number(prim.y2 || 0);
            let moved = false;
            let lastDx = 0;
            let lastDy = 0;

            const onMove = (mEv) => {
              if (Math.hypot(mEv.clientX - startX, mEv.clientY - startY) < 3 && !moved) return;
              moved = true;
              const snap = isPixel ? this.editorSnapPx : 1;
              lastDx = this._snapVal(
                ((mEv.clientX - startX) / Math.max(rect.width, 1)) * (isPixel ? cw : cols),
                snap
              );
              lastDy = this._snapVal(
                ((mEv.clientY - startY) / Math.max(rect.height, 1)) * (isPixel ? ch : rows),
                snap
              );
            };
            const onUp = () => {
              window.removeEventListener("pointermove", onMove);
              window.removeEventListener("pointerup", onUp);
              if (moved && (lastDx !== 0 || lastDy !== 0) && this.onEditorGeometryChange) {
                if (prim.type === "line") {
                  this.onEditorGeometryChange({
                    kind: "primitive",
                    index: pIdx,
                    x1: origX1 + lastDx,
                    y1: origY1 + lastDy,
                    x2: origX2 + lastDx,
                    y2: origY2 + lastDy,
                  });
                } else {
                  this.onEditorGeometryChange({
                    kind: "primitive",
                    index: pIdx,
                    x: Math.max(0, origX + lastDx),
                    y: Math.max(0, origY + lastDy),
                  });
                }
              }
            };
            window.addEventListener("pointermove", onMove);
            window.addEventListener("pointerup", onUp);
            return;
          }
        }

        // 4. Empty canvas click selects page settings & background
        this.setEditorSelection({ kind: "page" });
        if (this.onEditorSelect) {
          this.onEditorSelect({ kind: "page" });
        }
      },
      true
    );
  }

  setSelectedTemplate(templateId, row = null) {
    this.selectedTemplateId = templateId;
    this.selectedRow = row;
    for (const [id, entry] of this.widgetRefs.entries()) {
      const isSel = id === templateId;
      entry.root.classList.toggle("pm-selected", isSel);
      if (entry.refs?.row1) {
        entry.refs.row1.classList.toggle("pm-row-active", isSel && row === "primary");
      }
      if (entry.refs?.row2) {
        entry.refs.row2.classList.toggle("pm-row-active", isSel && row === "secondary");
      }
    }
    this._updateControlPanel();
  }

  _updateControlPanel() {
    if (!this.controlPanelEl) return;
    this.controlPanelEl.innerHTML = "";

    const entry = this.selectedTemplateId ? this.widgetRefs.get(this.selectedTemplateId) : null;
    const tpl = entry?.tpl;
    const controls = tpl?.options?.controls || [];

    if (!tpl || controls.length === 0) {
      const hint = document.createElement("div");
      hint.className = "pm-ctrl-empty-hint";
      hint.textContent = "SELECT A\nCOMPONENT\nTO ADJUST";
      this.controlPanelEl.appendChild(hint);
      for (let s = 1; s <= 5; s++) {
        const slot = document.createElement("div");
        slot.className = "pm-ctrl-slot empty";
        this.controlPanelEl.appendChild(slot);
      }
      return;
    }

    const bySlot = new Map();
    for (const cd of controls) {
      bySlot.set(Number(cd.slot), cd);
    }

    for (let s = 1; s <= 5; s++) {
      const cd = bySlot.get(s);
      if (!cd) {
        const empty = document.createElement("div");
        empty.className = "pm-ctrl-slot empty";
        this.controlPanelEl.appendChild(empty);
        continue;
      }

      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "pm-ctrl-slot pm-ctrl-key";
      const isPrimaryKey = s === 1 || s === 2;
      const isSecondaryKey = s === 3 || s === 4;
      if (
        (this.selectedRow === "primary" && isPrimaryKey) ||
        (this.selectedRow === "secondary" && isSecondaryKey)
      ) {
        btn.classList.add("pm-ctrl-highlighted");
      }

      btn.style.backgroundColor = cd.bg || "#145ad8";
      btn.style.color = cd.fg || "#ffffff";
      btn.textContent = cd.label || `CONTROL ${s}`;
      btn.setAttribute("aria-label", `${(tpl.name || "").replace(/\n/g, " ")} — ${(cd.label || "").replace(/\n/g, " ")} (${cd.address})`);
      btn.dataset.controlSlot = String(s);
      btn.dataset.controlAddress = cd.address || "";

      const ctrlId = `${tpl.id}_ctrl_${s}`;
      let active = false;
      const press = (ev) => {
        if (this.editMode) return;
        if (ev) ev.preventDefault();
        if (active) return;
        active = true;
        btn.classList.add("is-pressed");
        if (this.onMomentaryPress && cd.address) {
          this.onMomentaryPress(ctrlId, cd.address, { template: tpl, control: cd, slot: s });
        }
      };
      const release = () => {
        if (!active) return;
        active = false;
        btn.classList.remove("is-pressed");
        if (this.onMomentaryRelease) {
          this.onMomentaryRelease(ctrlId);
        }
      };

      btn.addEventListener("pointerdown", press);
      btn.addEventListener("pointerup", release);
      btn.addEventListener("pointercancel", release);
      btn.addEventListener("pointerleave", release);
      btn.addEventListener("keydown", (ev) => {
        if ((ev.key === " " || ev.key === "Enter") && !ev.repeat) {
          press(ev);
        }
      });
      btn.addEventListener("keyup", (ev) => {
        if (ev.key === " " || ev.key === "Enter") {
          release();
        }
      });

      this.controlPanelEl.appendChild(btn);
    }
  }

  renderPage(page) {
    this.currentPage = page;
    this.widgetRefs.clear();
    this.controlPanelEl = null;

    const isPixel = page.layout_mode === "pixel";
    const cw = page.canvas_width || 640;
    const ch = page.canvas_height || 464;
    const cols = page.grid_cols || 12;
    const rows = page.grid_rows || 8;

    if (this.canvasEl) {
      this.canvasEl.classList.toggle("pixel-mode", isPixel);
      if (isPixel) {
        this.canvasEl.style.setProperty("--canvas-w", String(cw));
        this.canvasEl.style.setProperty("--canvas-h", String(ch));
        this.canvasEl.style.background = page.background_color || "#081b4d";
      } else {
        this.canvasEl.style.removeProperty("--canvas-w");
        this.canvasEl.style.removeProperty("--canvas-h");
        this.canvasEl.style.removeProperty("background");
      }
    }

    if (isPixel) {
      this._renderPixelPrimitives(page.primitives || [], cw, ch, page.templates || [], page.background_color || "#081b4d");
    } else {
      if (this.overlaySvgEl) this.overlaySvgEl.innerHTML = "";
      this.gridEl.style.setProperty("--grid-cols", String(cols));
      this.gridEl.style.setProperty("--grid-rows", String(rows));
      this._renderPrimitives(page.primitives || [], cols, rows);
    }

    this.gridEl.innerHTML = "";
    let defaultSelected = null;
    let hasControlDefs = false;
    for (const tpl of page.templates || []) {
      if (tpl.options?.controls && tpl.options.controls.length > 0) {
        hasControlDefs = true;
      }
      const built = this._buildTemplate(tpl);
      if (!built) continue;
      const { root, refs } = built;

      if (isPixel) {
        root.classList.add("pixel-widget");
        if (tpl.options?.visibility_text) {
          root.classList.add("pixel-vtxt");
        }
        root.style.left = `${(tpl.x / cw) * 100}%`;
        root.style.top = `${(tpl.y / ch) * 100}%`;
        root.style.width = `${(tpl.w / cw) * 100}%`;
        root.style.height = `${(tpl.h / ch) * 100}%`;
        if (tpl.z_index) root.style.zIndex = String(tpl.z_index);
      } else {
        // 1-indexed CSS grid coordinates matching PanelMate cell positions
        root.style.gridColumn = `${tpl.x + 1} / span ${tpl.w}`;
        root.style.gridRow = `${tpl.y + 1} / span ${tpl.h}`;
      }

      root.dataset.templateId = tpl.id;
      root.dataset.templateType = tpl.type;
      if (tpl.options?.selected) {
        defaultSelected = tpl.id;
      }

      this.gridEl.appendChild(root);
      this.widgetRefs.set(tpl.id, { tpl, root, refs });
    }

    if (isPixel && hasControlDefs) {
      const panel = document.createElement("aside");
      panel.className = "pm-control-panel";
      panel.setAttribute("role", "region");
      panel.setAttribute("aria-label", "PanelMate Control Softkeys");
      this.gridEl.appendChild(panel);
      this.controlPanelEl = panel;
    }

    this.setSelectedTemplate(defaultSelected);
    this._applyEditorSelectionHighlight();
    if (this.editMode && this.editorPreviewMessage) {
      this._applyEditorPreviewOnly();
    }
  }

  _applyEditorPreviewOnly() {
    if (!this.editMode || !this.editorPreviewMessage) return;
    const entry = this.widgetRefs.get(this.editorPreviewMessage.templateId);
    if (!entry || entry.tpl.type !== "indicator") return;
    const accessible = document.documentElement.dataset.mode === "accessible";
    this._updateIndicator(entry.root, entry.refs, entry.tpl, null, accessible);
  }

  _renderPixelPrimitives(primitives, cw, ch, templates = [], pageBg = "#081b4d") {
    this.svgEl.innerHTML = "";
    this.svgEl.setAttribute("viewBox", `0 0 ${cw} ${ch}`);
    if (this.overlaySvgEl) {
      this.overlaySvgEl.innerHTML = "";
      this.overlaySvgEl.setAttribute("viewBox", `0 0 ${cw} ${ch}`);
    }

    const isInsideTemplate = (px, py) =>
      templates.some(
        (t) =>
          (t.type === "control_button" || t.options?.style === "panelmate_dual") &&
          px >= t.x - 1 &&
          px <= t.x + t.w + 1 &&
          py >= t.y - 1 &&
          py <= t.y + t.h + 1
      );

    const isOccludedByHigherTemplate = (prim) =>
      prim.z_index > 0 &&
      templates.some(
        (t) =>
          t.z_index > prim.z_index &&
          !t.options?.visibility_text &&
          (t.type === "control_button" || t.type === "readout") &&
          prim.x >= t.x &&
          prim.x <= t.x + t.w &&
          prim.y >= t.y &&
          prim.y <= t.y + t.h
      );

    for (let primIdx = 0; primIdx < primitives.length; primIdx++) {
      const prim = primitives[primIdx];
      if (prim.type === "rect") {
        const attrs = {
          x: prim.x,
          y: prim.y,
          width: prim.w,
          height: prim.h,
          fill: prim.fill || "none",
          stroke: prim.stroke || "none",
          "stroke-width": prim.stroke_width || 1,
          "data-prim-index": String(primIdx),
        };
        if (prim.stroke_dasharray) attrs["stroke-dasharray"] = prim.stroke_dasharray;
        this.svgEl.appendChild(createSvgEl("rect", attrs));
      } else if (prim.type === "line") {
        const attrs = {
          x1: prim.x1,
          y1: prim.y1,
          x2: prim.x2,
          y2: prim.y2,
          stroke: prim.stroke || "#475569",
          "stroke-width": prim.stroke_width || 1,
          "data-prim-index": String(primIdx),
        };
        if (prim.stroke_dasharray) attrs["stroke-dasharray"] = prim.stroke_dasharray;
        this.svgEl.appendChild(createSvgEl("line", attrs));
      } else if (prim.type === "text") {
        if (!this.editMode && isOccludedByHigherTemplate(prim)) continue;
        const targetSvg = this.overlaySvgEl || this.svgEl;
        const lines = String(prim.text || "").split("\n");
        const rawFs = prim.font_size || 11;
        const fs = Math.max(8, Number((rawFs * 0.80).toFixed(1)));
        const lineH = Number((fs * 1.12).toFixed(1));

        // Draw opaque PanelMate text background box when not sitting over a button/readout template
        if (
          prim.bg_color &&
          prim.bg_color !== "none" &&
          prim.bg_color !== "transparent" &&
          prim.bg_color.toLowerCase() !== pageBg.toLowerCase() &&
          !isInsideTemplate(prim.x + 2, prim.y + 4)
        ) {
          const maxLen = Math.max(...lines.map((l) => l.length), 1);
          const estW = Math.ceil(maxLen * fs * 0.62) + 4;
          const estH = Math.ceil(lines.length * lineH) + 2;
          targetSvg.appendChild(
            createSvgEl("rect", {
              x: Math.max(0, prim.x - 2),
              y: Math.max(0, prim.y - 1),
              width: estW,
              height: estH,
              fill: prim.bg_color,
              "data-prim-index": String(primIdx),
            })
          );
        }

        const textEl = createSvgEl("text", {
          x: prim.x,
          y: Number((prim.y + fs * 0.94).toFixed(1)),
          fill: prim.color || "#f1f5f9",
          "font-size": fs,
          "font-weight": prim.bold ? "700" : "600",
          "font-family": "var(--font-mono)",
          "data-prim-index": String(primIdx),
        });
        lines.forEach((ln, i) => {
          const tspan = createSvgEl("tspan", {
            x: prim.x,
            dy: i === 0 ? 0 : lineH,
          });
          tspan.textContent = ln;
          textEl.appendChild(tspan);
        });
        targetSvg.appendChild(textEl);
      }
    }
  }

  _renderPrimitives(primitives, cols, rows) {
    this.svgEl.innerHTML = "";
    this.svgEl.setAttribute("viewBox", `0 0 ${cols * 100} ${rows * 100}`);

    for (let primIdx = 0; primIdx < primitives.length; primIdx++) {
      const prim = primitives[primIdx];
      if (prim.type === "rect") {
        const attrs = {
          x: prim.x * 100,
          y: prim.y * 100,
          width: prim.w * 100,
          height: prim.h * 100,
          fill: prim.fill || "none",
          stroke: prim.stroke || "#334155",
          "stroke-width": (prim.stroke_width || 1) * 1.5,
          rx: 0,
          "data-prim-index": String(primIdx),
        };
        if (prim.stroke_dasharray) attrs["stroke-dasharray"] = prim.stroke_dasharray;
        this.svgEl.appendChild(createSvgEl("rect", attrs));
      } else if (prim.type === "line") {
        const attrs = {
          x1: prim.x1 * 100,
          y1: prim.y1 * 100,
          x2: prim.x2 * 100,
          y2: prim.y2 * 100,
          stroke: prim.stroke || "#475569",
          "stroke-width": (prim.stroke_width || 2) * 1.5,
          "data-prim-index": String(primIdx),
        };
        if (prim.stroke_dasharray) attrs["stroke-dasharray"] = prim.stroke_dasharray;
        this.svgEl.appendChild(createSvgEl("line", attrs));
      } else if (prim.type === "text") {
        const textEl = createSvgEl("text", {
          x: prim.x * 100,
          y: prim.y * 100,
          fill: prim.color || "#e2e8f0",
          "font-size": (prim.font_size || 14) * 1.85,
          "font-weight": prim.bold ? "700" : "500",
          "font-family": "var(--font-mono)",
          "letter-spacing": "1.2",
          "data-prim-index": String(primIdx),
        });
        textEl.textContent = prim.text || "";
        this.svgEl.appendChild(textEl);
      }
    }
  }

  _buildTemplate(tpl) {
    switch (tpl.type) {
      case "alarm_banner":
        return this._buildAlarmBanner(tpl);
      case "indicator":
        return this._buildIndicator(tpl);
      case "readout":
        return this._buildReadout(tpl);
      case "bargraph":
        return this._buildBargraph(tpl);
      case "control_button":
        return this._buildControlButton(tpl);
      default:
        return null;
    }
  }

  _buildAlarmBanner(tpl) {
    const root = document.createElement("section");
    root.className = "pm-widget pm-alarm-banner";
    root.setAttribute("role", "region");
    root.setAttribute("aria-label", tpl.name || "Active Alarms");
    root.setAttribute("aria-live", "assertive");

    const content = document.createElement("div");
    content.className = "alarm-banner-content";

    const pill = document.createElement("span");
    pill.className = "alarm-pill-label";
    pill.textContent = "ALARMS: 0";

    const ticker = document.createElement("span");
    ticker.className = "alarm-ticker";
    ticker.textContent = "NO ACTIVE ALARMS — SYSTEM NORMAL";

    content.append(pill, ticker);
    root.appendChild(content);

    let ackBtn = null;
    if (tpl.options?.show_ack !== false) {
      ackBtn = document.createElement("button");
      ackBtn.type = "button";
      ackBtn.className = "alarm-ack-btn hidden";
      ackBtn.textContent = "ACK ALARM";
      ackBtn.setAttribute("aria-label", "Acknowledge active alarms");
      ackBtn.addEventListener("click", () => {
        if (this.editMode) return;
        this.onAckAlarm(null);
      });
      root.appendChild(ackBtn);
    }

    return { root, refs: { pill, ticker, ackBtn } };
  }

  _buildIndicator(tpl) {
    const isMsgDisp = Boolean(tpl.options?.message_display);
    const root = document.createElement("section");
    root.className = `pm-widget pm-indicator${isMsgDisp ? " pm-message-display" : ""}`;
    root.setAttribute("role", "status");
    root.setAttribute("aria-live", "polite");
    root.setAttribute("aria-label", tpl.name);

    const header = document.createElement("div");
    header.className = "pm-widget-header";

    const title = document.createElement("span");
    title.textContent = tpl.name;

    const tagBadge = document.createElement("span");
    tagBadge.className = "pm-tag-badge";
    tagBadge.textContent = (tpl.tags || [])[0] || "";

    header.append(title, tagBadge);

    const body = document.createElement("div");
    body.className = "pm-indicator-body";

    const led = document.createElement("span");
    led.className = "pm-led";
    led.setAttribute("aria-hidden", "true");

    const label = document.createElement("span");
    label.className = "pm-indicator-label";
    const previewLabel =
      tpl.states?.find((s) => s.label && s.label.trim())?.label || tpl.name || tpl.id;
    if (tpl.options?.visibility_text) {
      label.textContent = this.editMode ? previewLabel : "";
    } else if (isMsgDisp && this.editMode) {
      label.textContent = tpl.value_expression || tpl.name || "--";
      root.classList.add("pm-edit-empty-msg");
    } else {
      label.textContent = "--";
    }

    const plcAddrEl = document.createElement("span");
    plcAddrEl.className = "pm-indicator-plc-addr hidden";

    body.append(led, label, plcAddrEl);

    const cue = document.createElement("span");
    cue.className = "pm-a11y-cue";
    cue.textContent = "[IDLE]";

    root.append(header, body, cue);

    if (tpl.options?.visibility_text) {
      if (this.editMode) {
        root.style.visibility = "visible";
        root.classList.add("pm-edit-ghost-vtxt");
      } else {
        root.style.visibility = "hidden";
      }
    }

    if (Array.isArray(tpl.options?.controls) && tpl.options.controls.length > 0) {
      root.style.cursor = "pointer";
      root.classList.add("pm-selectable-indicator");
      root.addEventListener("click", () => {
        if (this.editMode) return;
        this.setSelectedTemplate(tpl.id, "primary");
      });
    }

    return { root, refs: { led, label, plcAddrEl, cue } };
  }

  _buildReadout(tpl) {
    const opts = tpl.options || {};
    const style = opts.style || "standard";

    if (style === "panelmate_dual") {
      return this._buildPanelMateDualReadout(tpl, opts);
    }
    if (style === "panelmate_stacked") {
      return this._buildPanelMateStackedReadout(tpl, opts);
    }

    const root = document.createElement("section");
    root.className = "pm-widget pm-readout";
    root.setAttribute("role", "status");
    root.setAttribute("aria-live", "polite");
    root.setAttribute("aria-label", tpl.name);

    const header = document.createElement("div");
    header.className = "pm-widget-header";

    const title = document.createElement("span");
    title.textContent = tpl.name;

    const tagBadge = document.createElement("span");
    tagBadge.className = "pm-tag-badge";
    tagBadge.textContent = tpl.value_expression || (tpl.tags || [])[0] || "";

    header.append(title, tagBadge);

    const main = document.createElement("div");
    main.className = "pm-readout-main";
    if (opts.bg) main.style.backgroundColor = opts.bg;

    const valEl = document.createElement("span");
    valEl.className = "pm-readout-value";
    valEl.textContent = "--";
    if (opts.fg) valEl.style.color = opts.fg;

    const unitEl = document.createElement("span");
    unitEl.className = "pm-readout-units";
    unitEl.textContent = opts.units || "";

    main.append(valEl, unitEl);

    const statusEl = document.createElement("div");
    statusEl.className = "pm-readout-status";
    statusEl.textContent = tpl.name.toUpperCase();

    root.append(header, main, statusEl);

    const decimals = Number(opts.decimals ?? 0);
    const refs = { style: "standard", mainEl: main, valEl, unitEl, statusEl, lastVal: 0 };
    if (opts.editable) {
      const writeAddr = opts.write_address || tpl.value_expression || (tpl.tags || [])[0] || "";
      if (writeAddr) {
        root.style.cursor = "pointer";
        root.addEventListener("click", () => {
          if (this.editMode) return;
          this.setSelectedTemplate(tpl.id);
          if (this.onEditValue) {
            this.onEditValue({
              templateId: tpl.id,
              title: tpl.name || writeAddr,
              sublabel: "",
              address: writeAddr,
              currentValue: refs.lastVal,
              decimals,
            });
          }
        });
      }
    }

    return { root, refs };
  }

  _buildPanelMateDualReadout(tpl, opts) {
    const root = document.createElement("section");
    root.className = "pm-widget pm-readout pm-style-dual";
    root.setAttribute("role", "region");
    root.setAttribute("aria-label", tpl.name);

    const cap = document.createElement("div");
    cap.className = "pm-dual-cap";
    cap.textContent = opts.header_text || tpl.name;

    const rows = document.createElement("div");
    rows.className = "pm-dual-rows";

    const primaryLabel = opts.primary_label || "LOWER";
    const secondaryLabel = opts.secondary_label || "UPPER";
    const primaryTag = tpl.value_expression || (tpl.tags || [])[0] || "";
    const secondaryTag = opts.secondary_value_expression || (tpl.tags || [])[1] || "";

    const row1 = document.createElement("button");
    row1.type = "button";
    row1.className = "pm-dual-row primary";
    row1.setAttribute("aria-label", `${tpl.name} ${primaryLabel} (${primaryTag})`);

    const r1Label = document.createElement("span");
    r1Label.className = "pm-dual-row-label";
    r1Label.textContent = primaryLabel;

    const r1Wrap = document.createElement("div");
    r1Wrap.className = "pm-dual-row-valwrap";
    const valEl = document.createElement("span");
    valEl.className = "pm-dual-row-val";
    valEl.textContent = "--";
    r1Wrap.appendChild(valEl);
    row1.append(r1Label, r1Wrap);

    const row2 = document.createElement("button");
    row2.type = "button";
    row2.className = "pm-dual-row secondary";
    row2.setAttribute("aria-label", `${tpl.name} ${secondaryLabel} (${secondaryTag})`);

    const r2Label = document.createElement("span");
    r2Label.className = "pm-dual-row-label";
    r2Label.textContent = secondaryLabel;

    const r2Wrap = document.createElement("div");
    r2Wrap.className = "pm-dual-row-valwrap";
    const arrow = document.createElement("span");
    arrow.className = "pm-entry-arrow";
    arrow.setAttribute("aria-hidden", "true");
    arrow.innerHTML = "&#9654;";
    const secValEl = document.createElement("span");
    secValEl.className = "pm-dual-row-val";
    secValEl.textContent = "--";
    r2Wrap.append(arrow, secValEl);
    row2.append(r2Label, r2Wrap);

    const decimals = Number(opts.decimals ?? 1);
    const hasControls = Array.isArray(opts.controls) && opts.controls.length > 0;
    const refs = {
      style: "panelmate_dual",
      valEl,
      secValEl,
      row1,
      row2,
      lastVal: 0,
      lastSecVal: 0,
      decimals,
    };

    cap.addEventListener("click", () => {
      if (hasControls) {
        this.setSelectedTemplate(tpl.id, opts.hide_primary ? "secondary" : "primary");
      }
    });

    row1.addEventListener("click", () => {
      if (this.editMode) return;
      this.setSelectedTemplate(tpl.id, "primary");
      if (!hasControls && this.onEditValue && primaryTag) {
        this.onEditValue({ templateId: tpl.id, title: tpl.name, sublabel: primaryLabel, address: primaryTag, currentValue: refs.lastVal, decimals });
      }
    });
    row2.addEventListener("click", () => {
      if (this.editMode) return;
      this.setSelectedTemplate(tpl.id, "secondary");
      if (!hasControls && this.onEditValue && secondaryTag) {
        this.onEditValue({ templateId: tpl.id, title: tpl.name, sublabel: secondaryLabel, address: secondaryTag, currentValue: refs.lastSecVal, decimals });
      }
    });

    rows.append(row1, row2);
    root.append(cap, rows);
    return { root, refs };
  }

  _buildPanelMateStackedReadout(tpl, opts) {
    const root = document.createElement("section");
    root.className = "pm-widget pm-readout pm-style-stacked";
    root.setAttribute("role", "region");
    root.setAttribute("aria-label", tpl.name);

    const title = document.createElement("div");
    title.className = "pm-stacked-title";
    title.textContent = opts.header_text || tpl.name;

    const primaryLabel = opts.primary_label || "LOWER";
    const secondaryLabel = opts.secondary_label || "UPPER";
    const primaryTag = tpl.value_expression || (tpl.tags || [])[0] || "";
    const secondaryTag = opts.secondary_value_expression || (tpl.tags || [])[1] || "";

    const makeBox = (labelText, extraClass, ariaTag) => {
      const box = document.createElement("button");
      box.type = "button";
      box.className = `pm-stacked-box ${extraClass}`;
      box.setAttribute("aria-label", `${tpl.name} ${labelText} (${ariaTag})`);

      const lbl = document.createElement("div");
      lbl.className = "pm-stacked-box-label";
      lbl.textContent = labelText;

      const row = document.createElement("div");
      row.className = "pm-stacked-box-row";

      const badge = document.createElement("span");
      badge.className = "pm-stacked-arrow-badge";
      badge.setAttribute("aria-hidden", "true");
      badge.innerHTML = "&#9654;";

      const val = document.createElement("span");
      val.className = "pm-stacked-box-val";
      val.textContent = "--";

      row.append(badge, val);
      box.append(lbl, row);
      return { box, val };
    };

    const b1 = makeBox(primaryLabel, "primary", primaryTag);
    const b2 = makeBox(secondaryLabel, "secondary", secondaryTag);

    const decimals = Number(opts.decimals ?? 1);
    const refs = { style: "panelmate_stacked", valEl: b1.val, secValEl: b2.val, lastVal: 0, lastSecVal: 0, decimals };

    b1.box.addEventListener("click", () => {
      if (this.editMode) return;
      this.setSelectedTemplate(tpl.id);
      if (this.onEditValue && primaryTag) {
        this.onEditValue({ templateId: tpl.id, title: tpl.name, sublabel: primaryLabel, address: primaryTag, currentValue: refs.lastVal, decimals });
      }
    });
    b2.box.addEventListener("click", () => {
      if (this.editMode) return;
      this.setSelectedTemplate(tpl.id);
      if (this.onEditValue && secondaryTag) {
        this.onEditValue({ templateId: tpl.id, title: tpl.name, sublabel: secondaryLabel, address: secondaryTag, currentValue: refs.lastSecVal, decimals });
      }
    });

    root.append(title, b1.box, b2.box);
    return { root, refs };
  }

  _buildBargraph(tpl) {
    const opts = tpl.options || {};
    const orientation = opts.orientation === "horizontal" ? "horizontal" : "vertical";
    const min = Number(opts.min ?? 0);
    const max = Number(opts.max ?? 100);
    const highAlarm = opts.high_alarm !== undefined ? Number(opts.high_alarm) : null;
    const lowAlarm = opts.low_alarm !== undefined ? Number(opts.low_alarm) : null;

    const root = document.createElement("section");
    root.className = "pm-widget pm-bargraph";
    root.setAttribute("role", "progressbar");
    root.setAttribute("aria-label", tpl.name);
    root.setAttribute("aria-valuemin", String(min));
    root.setAttribute("aria-valuemax", String(max));
    root.setAttribute("aria-valuenow", String(min));

    const header = document.createElement("div");
    header.className = "pm-widget-header";

    const title = document.createElement("span");
    title.textContent = tpl.name;

    const tagBadge = document.createElement("span");
    tagBadge.className = "pm-tag-badge";
    tagBadge.textContent = tpl.value_expression || (tpl.tags || [])[0] || "";

    header.append(title, tagBadge);

    const svgWrap = document.createElement("div");
    svgWrap.className = "pm-bargraph-svg-wrap";

    let svg, fillRect;

    if (orientation === "vertical") {
      svg = createSvgEl("svg", {
        class: "pm-bargraph-svg",
        viewBox: "0 0 120 180",
        preserveAspectRatio: "xMidYMid meet",
        "aria-hidden": "true",
      });

      // Track background
      svg.appendChild(
        createSvgEl("rect", {
          x: 42,
          y: 10,
          width: 48,
          height: 160,
          rx: 4,
          fill: "#0b1120",
          stroke: "#475569",
          "stroke-width": 2,
        })
      );

      // Dynamic fill bar
      fillRect = createSvgEl("rect", {
        x: 45,
        y: 168,
        width: 42,
        height: 0,
        rx: 2,
        fill: "#0284c7",
      });
      svg.appendChild(fillRect);

      // Graduation ticks & scale labels
      for (let i = 0; i <= 4; i++) {
        const frac = i / 4;
        const y = 170 - frac * 160;
        const tickVal = Math.round(min + frac * (max - min));
        svg.appendChild(
          createSvgEl("line", { x1: 34, y1: y, x2: 42, y2: y, stroke: "#94a3b8", "stroke-width": 1.5 })
        );
        const label = createSvgEl("text", {
          x: 30,
          y: y + 4,
          "text-anchor": "end",
          fill: "#94a3b8",
          "font-size": 10,
          "font-family": "var(--font-mono)",
        });
        label.textContent = String(tickVal);
        svg.appendChild(label);
      }

      // Alarm setpoint markers
      if (highAlarm !== null) {
        const frac = clamp((highAlarm - min) / (max - min || 1), 0, 1);
        const y = 170 - frac * 160;
        svg.appendChild(
          createSvgEl("line", {
            x1: 42,
            y1: y,
            x2: 96,
            y2: y,
            stroke: "#ef4444",
            "stroke-width": 2,
            "stroke-dasharray": "4 2",
          })
        );
      }
      if (lowAlarm !== null) {
        const frac = clamp((lowAlarm - min) / (max - min || 1), 0, 1);
        const y = 170 - frac * 160;
        svg.appendChild(
          createSvgEl("line", {
            x1: 42,
            y1: y,
            x2: 96,
            y2: y,
            stroke: "#f59e0b",
            "stroke-width": 2,
            "stroke-dasharray": "4 2",
          })
        );
      }
    } else {
      // Horizontal SVG bargraph with crisp non-stretched HTML scale ticks
      svgWrap.classList.add("horizontal");
      svg = createSvgEl("svg", {
        class: "pm-bargraph-svg",
        viewBox: "0 0 300 34",
        preserveAspectRatio: "none",
        "aria-hidden": "true",
      });

      svg.appendChild(
        createSvgEl("rect", {
          x: 2,
          y: 4,
          width: 296,
          height: 26,
          rx: 4,
          fill: "#0b1120",
          stroke: "#475569",
          "stroke-width": 2,
        })
      );

      fillRect = createSvgEl("rect", {
        x: 5,
        y: 7,
        width: 0,
        height: 20,
        rx: 2,
        fill: "#0284c7",
      });
      svg.appendChild(fillRect);

      if (highAlarm !== null) {
        const frac = clamp((highAlarm - min) / (max - min || 1), 0, 1);
        const x = 5 + frac * 290;
        svg.appendChild(
          createSvgEl("line", {
            x1: x,
            y1: 1,
            x2: x,
            y2: 33,
            stroke: "#ef4444",
            "stroke-width": 2.5,
            "stroke-dasharray": "4 2",
          })
        );
      }

      const scaleRow = document.createElement("div");
      scaleRow.className = "pm-bargraph-ticks";
      scaleRow.setAttribute("aria-hidden", "true");
      for (let i = 0; i <= 4; i++) {
        const tickSpan = document.createElement("span");
        tickSpan.textContent = String(Math.round(min + (i / 4) * (max - min)));
        scaleRow.appendChild(tickSpan);
      }
      svgWrap.append(svg, scaleRow);
    }

    if (orientation === "vertical") {
      svgWrap.appendChild(svg);
    }

    const footer = document.createElement("div");
    footer.className = "pm-bargraph-footer";

    const valEl = document.createElement("span");
    valEl.className = "pm-bargraph-val";
    valEl.textContent = `-- ${opts.units || ""}`;

    const stateEl = document.createElement("span");
    stateEl.className = "pm-bargraph-state";
    stateEl.textContent = tpl.name.toUpperCase();

    footer.append(valEl, stateEl);
    root.append(header, svgWrap, footer);

    return {
      root,
      refs: {
        fillRect,
        valEl,
        stateEl,
        orientation,
        min,
        max,
        decimals: Number(opts.decimals ?? 1),
        units: opts.units || "",
      },
    };
  }

  _buildControlButton(tpl) {
    const action = tpl.action || { type: "SET" };
    const isMomentary = action.type === "MOMENTARY";

    const btn = document.createElement("button");
    btn.type = "button";
    btn.id = `ctrl-${tpl.id}`;
    btn.className = `pm-control-btn${tpl.options?.classic_clean ? " pm-btn-classic-clean" : ""}${tpl.options?.hide_inline_label ? " pm-hide-inline-label" : ""}`;
    btn.setAttribute(
      "aria-label",
      `${tpl.name} (${action.type}${action.address ? ` ${action.address}` : ""})`
    );
    if (action.type === "TOGGLE" || isMomentary) {
      btn.setAttribute("aria-pressed", "false");
    }

    const typeBadge = document.createElement("span");
    typeBadge.className = "pm-btn-action-type";
    typeBadge.textContent = isMomentary ? "MOMENTARY · HOLD" : action.type.replace("_", " ");

    const label = document.createElement("span");
    label.className = "pm-btn-label";
    label.textContent = tpl.states?.[tpl.states.length - 1]?.label || tpl.name || tpl.id;

    const firstSt = tpl.states?.[0];
    if (firstSt && document.documentElement.dataset.mode !== "accessible") {
      if (firstSt.bg) btn.style.backgroundColor = firstSt.bg;
      if (firstSt.fg) btn.style.color = firstSt.fg;
    }

    const footer = document.createElement("span");
    footer.className = "pm-btn-footer";
    footer.textContent = action.address || action.target_page || "";

    btn.append(typeBadge, label, footer);

    if (isMomentary) {
      let holding = false;

      const beginHold = (e) => {
        if (this.editMode || holding) return;
        holding = true;
        btn.classList.add("is-pressed", "is-holding");
        btn.setAttribute("aria-pressed", "true");
        if (e.pointerId !== undefined && btn.setPointerCapture) {
          try {
            btn.setPointerCapture(e.pointerId);
          } catch {
            // ignore capture error
          }
        }
        this.onMomentaryPress(tpl.id, action.address);
      };

      const endHold = () => {
        if (!holding) return;
        holding = false;
        btn.classList.remove("is-pressed", "is-holding");
        btn.setAttribute("aria-pressed", "false");
        this.onMomentaryRelease(tpl.id);
      };

      btn.addEventListener("pointerdown", (e) => {
        if (this.editMode) return;
        if (e.button !== undefined && e.button !== 0) return;
        e.preventDefault();
        beginHold(e);
      });
      btn.addEventListener("pointerup", endHold);
      btn.addEventListener("pointercancel", endHold);
      btn.addEventListener("lostpointercapture", endHold);
      btn.addEventListener("blur", endHold);

      // Accessible keyboard hold support (Space or Enter)
      btn.addEventListener("keydown", (e) => {
        if (this.editMode) return;
        if ((e.key === " " || e.key === "Enter") && !e.repeat) {
          e.preventDefault();
          beginHold(e);
        }
      });
      btn.addEventListener("keyup", (e) => {
        if (e.key === " " || e.key === "Enter") {
          e.preventDefault();
          endHold();
        }
      });
    } else {
      btn.addEventListener("click", () => {
        if (this.editMode) return;
        this.onDiscreteAction(tpl.id, action);
      });
    }

    return { root: btn, refs: { typeBadge, label, footer, action } };
  }

  applyStateUpdate(payload) {
    const templatesData = payload.templates || {};
    const alarms = payload.alarms || [];
    const accessible = document.documentElement.dataset.mode === "accessible";

    for (const [tplId, entry] of this.widgetRefs.entries()) {
      const { tpl, root, refs } = entry;

      if (tpl.type === "alarm_banner") {
        this._updateAlarmBanner(root, refs, alarms);
        continue;
      }

      const data = templatesData[tplId];
      const hasPreview =
        this.editMode &&
        (this.editorPreviewState?.templateId === tplId ||
          this.editorPreviewMessage?.templateId === tplId);
      if (!data && !hasPreview) continue;
      let st = data?.state || null;
      const val = data?.value;
      const secVal = data?.secondary_value;

      if (this.editMode && this.editorPreviewState?.templateId === tplId) {
        const idx = this.editorPreviewState.index;
        const draftSt = tpl.states?.[idx];
        if (draftSt) {
          st = { ...draftSt, index: idx };
        }
      }

      if (tpl.type === "indicator") {
        this._updateIndicator(root, refs, tpl, st, accessible);
      } else if (tpl.type === "readout") {
        this._updateReadout(root, refs, tpl, st, val, secVal, accessible);
      } else if (tpl.type === "bargraph") {
        this._updateBargraph(root, refs, st, val, accessible);
      } else if (tpl.type === "control_button") {
        this._updateControlButton(root, refs, tpl, st, val, accessible);
      }
    }
  }

  _updateAlarmBanner(root, refs, alarms) {
    const unacked = alarms.filter((a) => !a.acknowledged);
    if (alarms.length === 0) {
      root.classList.remove("has-alarms", "pm-blink");
      refs.pill.textContent = "ALARMS: 0";
      refs.ticker.textContent = "NO ACTIVE ALARMS — SYSTEM NORMAL";
      if (refs.ackBtn) refs.ackBtn.classList.add("hidden");
      return;
    }

    root.classList.add("has-alarms");
    root.classList.toggle("pm-blink", unacked.length > 0);
    refs.pill.textContent = `ALARMS: ${alarms.length}${unacked.length ? ` (${unacked.length} UNACK)` : ""}`;
    refs.ticker.textContent = alarms
      .slice(0, 3)
      .map((a) => `[${a.code} ${a.priority.toUpperCase()}] ${a.text}${a.acknowledged ? " (ACK)" : ""}`)
      .join("   |   ");

    if (refs.ackBtn) {
      refs.ackBtn.classList.toggle("hidden", unacked.length === 0);
    }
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

  _updateIndicator(root, refs, tpl, st, accessible) {
    const isVisText = Boolean(tpl?.options?.visibility_text);
    const isMsgDisp = Boolean(tpl?.options?.message_display);
    let effSt = st;
    let activeMsgId = null;
    let plcAddress = "";
    let isFallbackAddr = false;

    if (isMsgDisp) {
      const previewMsgId =
        this.editMode && this.editorPreviewMessage?.templateId === tpl.id
          ? String(this.editorPreviewMessage.messageId)
          : null;
      activeMsgId =
        previewMsgId ||
        (st?.message_id !== undefined && st?.message_id !== null ? String(st.message_id) : null);

      const proj = this.getProject ? this.getProject() : null;
      const sourcePlcAddr = String(
        (this.editMode
          ? this._extractSourcePlcAddress(tpl) || st?.source_plc_address
          : st?.source_plc_address || this._extractSourcePlcAddress(tpl)) || ""
      ).trim();

      if (activeMsgId && this.editMode && proj) {
        const draftText = proj.messages?.[activeMsgId];
        if (draftText !== undefined) {
          const draftStyle = proj.message_styles?.[activeMsgId] || {};
          effSt = {
            ...(st || {}),
            label: draftText,
            message_id: activeMsgId,
            fg: draftStyle.fg || st?.fg || "#f1f5f9",
            bg: draftStyle.bg || st?.bg || "#0f172a",
            blink: Boolean(st?.blink),
          };
        }
        const customAddr = String(proj.message_addresses?.[activeMsgId] || "").trim();
        plcAddress = customAddr || sourcePlcAddr;
        isFallbackAddr = !customAddr && Boolean(sourcePlcAddr);
      } else {
        const customAddr = String(
          (activeMsgId && proj?.message_addresses?.[activeMsgId]) || ""
        ).trim();
        const serverAddr = String(st?.plc_address || "").trim();
        if (customAddr) {
          plcAddress = customAddr;
        } else if (serverAddr) {
          plcAddress = serverAddr;
          isFallbackAddr = Boolean(sourcePlcAddr) && serverAddr.toUpperCase() === sourcePlcAddr.toUpperCase();
        } else if (activeMsgId && sourcePlcAddr) {
          plcAddress = sourcePlcAddr;
          isFallbackAddr = true;
        }
      }
    } else if (st?.plc_address) {
      plcAddress = String(st.plc_address).trim();
    }

    const label =
      effSt && typeof effSt.label === "string" ? effSt.label : (isVisText ? "" : "OFF");
    const isHiddenVisText =
      isVisText && (!label.trim() || effSt?.fg === "transparent");

    if (isHiddenVisText) {
      if (refs.plcAddrEl) {
        refs.plcAddrEl.textContent = "";
        refs.plcAddrEl.classList.add("hidden");
        refs.plcAddrEl.classList.remove("is-missing", "is-fallback");
        refs.plcAddrEl.removeAttribute("title");
      }
      if (this.editMode) {
        root.style.visibility = "visible";
        root.classList.add("pm-edit-ghost-vtxt");
        root.classList.remove("pm-blink");
        refs.label.textContent =
          tpl.states?.find((s) => s.label && s.label.trim())?.label || tpl.name || tpl.id;
        return;
      }
      root.style.visibility = "hidden";
      root.classList.remove("pm-blink");
      refs.label.textContent = "";
      return;
    }
    if (isVisText) {
      root.style.visibility = "visible";
      root.classList.remove("pm-edit-ghost-vtxt");
    }

    // In Edit Mode, keep empty message_display slots identifiable & clickable
    const isEmptyEditMsg = isMsgDisp && this.editMode && !activeMsgId && !label.trim();
    root.classList.toggle("pm-edit-empty-msg", isEmptyEditMsg);

    const blink = Boolean(effSt?.blink);
    refs.label.textContent = isEmptyEditMsg
      ? (tpl.value_expression || tpl.name || tpl.id)
      : label;
    refs.cue.textContent = inferStatusCue(label, blink);
    root.classList.toggle("pm-blink", blink);

    if (refs.plcAddrEl) {
      if (plcAddress) {
        refs.plcAddrEl.textContent = plcAddress;
        refs.plcAddrEl.classList.remove("hidden", "is-missing");
        refs.plcAddrEl.classList.toggle("is-fallback", isFallbackAddr);
        refs.plcAddrEl.title = isFallbackAddr
          ? `Source PLC tag (${plcAddress}) — override per-message in Edit Mode`
          : `PLC Address: ${plcAddress}`;
      } else if (isMsgDisp && this.editMode && activeMsgId) {
        refs.plcAddrEl.textContent = "NO PLC ADDR";
        refs.plcAddrEl.classList.remove("hidden", "is-fallback");
        refs.plcAddrEl.classList.add("is-missing");
        refs.plcAddrEl.title = "No PLC address configured";
      } else {
        refs.plcAddrEl.textContent = "";
        refs.plcAddrEl.classList.add("hidden");
        refs.plcAddrEl.classList.remove("is-missing", "is-fallback");
        refs.plcAddrEl.removeAttribute("title");
      }
    }

    if (accessible) {
      root.style.backgroundColor = blink ? "#7f0000" : "#0a0a0a";
      root.style.color = blink ? "#ffffff" : "#ffeb3b";
      root.style.borderColor = blink ? "#ff3b30" : "#ffffff";
      refs.led.style.backgroundColor = effSt?.bg || "#ffffff";
    } else {
      root.style.backgroundColor = effSt?.bg || (isVisText ? "transparent" : "#334155");
      root.style.color = effSt?.fg || "#f8fafc";
      root.style.borderColor = isVisText ? "transparent" : "rgba(255,255,255,0.22)";
      refs.led.style.backgroundColor = effSt?.fg || "#ffffff";
    }
  }

  _updateReadout(root, refs, tpl, st, val, secVal, accessible) {
    const decimals = Number(tpl.options?.decimals ?? 0);
    if (refs.style === "panelmate_dual" || refs.style === "panelmate_stacked") {
      refs.lastVal = val ?? 0;
      refs.lastSecVal = secVal ?? 0;
      refs.valEl.textContent = tpl.options?.hide_primary ? "" : formatNumber(val, decimals);
      refs.secValEl.textContent = tpl.options?.hide_secondary ? "" : formatNumber(secVal, decimals);
      root.classList.toggle("pm-blink", Boolean(st?.blink));
      if (!accessible && (st?.bg || tpl.options?.custom_colors)) {
        const bg = st?.bg || tpl.options?.bg;
        const fg = st?.fg || tpl.options?.fg;
        if (bg) root.style.backgroundColor = bg;
        if (fg) {
          refs.valEl.style.color = fg;
          refs.secValEl.style.color = fg;
        }
      }
      return;
    }

    const formatted = formatNumber(val, decimals);
    refs.valEl.textContent = formatted;
    refs.statusEl.textContent = st?.label || tpl.name.toUpperCase();
    root.classList.toggle("pm-blink", Boolean(st?.blink));

    if (accessible) {
      root.style.backgroundColor = "#000000";
      root.style.color = st?.blink ? "#ffeb3b" : "#ffffff";
      root.style.borderColor = st?.blink ? "#ff3b30" : "#ffffff";
      if (refs.mainEl) refs.mainEl.style.backgroundColor = "#000000";
      refs.valEl.style.color = st?.blink ? "#ffeb3b" : "#00e5ff";
    } else {
      const isPixel = this.currentPage?.layout_mode === "pixel";
      const bg = st?.bg || tpl.options?.bg || (isPixel ? "#06132e" : "#1e293b");
      const fg = st?.fg || tpl.options?.fg || "#38bdf8";
      if (refs.mainEl) refs.mainEl.style.backgroundColor = bg;
      root.style.backgroundColor = isPixel ? "transparent" : bg;
      root.style.color = "#f8fafc";
      root.style.borderColor = st?.blink ? "#facc15" : "#4c6ea8";
      refs.valEl.style.color = fg;
    }
  }

  _updateBargraph(root, refs, st, val, accessible) {
    const num = Number(val ?? refs.min);
    const frac = clamp((num - refs.min) / (refs.max - refs.min || 1), 0, 1);

    root.setAttribute("aria-valuenow", String(num));
    root.setAttribute("aria-valuetext", `${formatNumber(num, refs.decimals)} ${refs.units} (${st?.label || ""})`);
    root.classList.toggle("pm-blink", Boolean(st?.blink));

    const fillColor = accessible
      ? (st?.blink ? "#ff3b30" : "#00e5ff")
      : (st?.bg || "#0284c7");
    refs.fillRect.setAttribute("fill", fillColor);

    if (refs.orientation === "vertical") {
      const h = Math.round(frac * 156);
      refs.fillRect.setAttribute("height", String(h));
      refs.fillRect.setAttribute("y", String(168 - h));
    } else {
      const w = Math.round(frac * 290);
      refs.fillRect.setAttribute("width", String(w));
    }

    refs.valEl.textContent = `${formatNumber(num, refs.decimals)} ${refs.units}`.trim();
    refs.stateEl.textContent = st?.label || "";
    if (accessible) {
      root.style.borderColor = st?.blink ? "#ff3b30" : "#ffffff";
    } else {
      root.style.borderColor = st?.blink ? "#ef4444" : "#334155";
    }
  }

  _updateControlButton(root, refs, tpl, st, val, accessible) {
    if (st) {
      refs.label.textContent = (st.label && st.label.trim()) ? st.label : (tpl?.name || root.dataset.templateId);
      root.classList.toggle("pm-blink", Boolean(st.blink));
      if (accessible) {
        root.style.backgroundColor = "#0a0a0a";
        root.style.color = "#ffffff";
        root.style.borderColor = st.index === 0 && refs.action.type !== "GOTO_PAGE" ? "#ffeb3b" : "#00e5ff";
      } else {
        root.style.backgroundColor = st.bg || "#145ad8";
        root.style.color = st.fg || "#ffffff";
        root.style.borderColor = "";
      }
    }
    if (refs.action.type === "TOGGLE") {
      root.setAttribute("aria-pressed", val ? "true" : "false");
    }
  }
}
