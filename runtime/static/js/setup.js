/**
 * PanelMate Open HMI — Built-in Configuration Wizard & Communication Setup Controller
 */

let currentPin = "";
let pinRequired = false;
let hasStagedOrActiveProject = false;

const el = {
  backendPill: document.getElementById("backend-pill"),
  btnBackHmi: document.getElementById("btn-back-hmi"),
  pinGate: document.getElementById("pin-gate"),
  pinUnlockInput: document.getElementById("pin-unlock-input"),
  btnPinUnlock: document.getElementById("btn-pin-unlock"),
  pinError: document.getElementById("pin-error"),
  wizardMain: document.getElementById("wizard-main"),
  dataDirLabel: document.getElementById("data-dir-label"),
  activeProjectLabel: document.getElementById("active-project-label"),
  dropzone: document.getElementById("dropzone"),
  fileInput: document.getElementById("file-input"),
  convertSummary: document.getElementById("convert-summary"),
  statName: document.getElementById("stat-name"),
  statPages: document.getElementById("stat-pages"),
  statTemplates: document.getElementById("stat-templates"),
  statMessages: document.getElementById("stat-messages"),
  statTags: document.getElementById("stat-tags"),
  convertMsg: document.getElementById("convert-msg"),
  convertError: document.getElementById("convert-error"),
  chkReadOnly: document.getElementById("chk-read-only"),
  selDriver: document.getElementById("sel-driver"),
  inpPollMs: document.getElementById("inp-poll-ms"),
  inpReconnectMs: document.getElementById("inp-reconnect-ms"),
  inpTimeoutS: document.getElementById("inp-timeout-s"),
  inpPageToPlc: document.getElementById("inp-page-to-plc"),
  inpPageFromPlc: document.getElementById("inp-page-from-plc"),
  hintPageToPlc: document.getElementById("hint-page-to-plc"),
  hintPageFromPlc: document.getElementById("hint-page-from-plc"),
  panelDhrio: document.getElementById("panel-dhrio"),
  inpGatewayIp: document.getElementById("inp-gateway-ip"),
  inpDhrioSlot: document.getElementById("inp-dhrio-slot"),
  selDhrioChannel: document.getElementById("sel-dhrio-channel"),
  inpDefaultPlc: document.getElementById("inp-default-plc"),
  chkOctal: document.getElementById("chk-octal"),
  plcRows: document.getElementById("plc-rows"),
  btnAddPlc: document.getElementById("btn-add-plc"),
  inpSetupPin: document.getElementById("inp-setup-pin"),
  pinStatusHint: document.getElementById("pin-status-hint"),
  chkKiosk: document.getElementById("chk-kiosk"),
  btnTestComms: document.getElementById("btn-test-comms"),
  btnSaveLaunch: document.getElementById("btn-save-launch"),
  testResults: document.getElementById("test-results"),
  applyStatus: document.getElementById("apply-status"),
};

function authHeaders(extra = {}) {
  const h = { ...extra };
  if (currentPin) {
    h["X-Setup-Pin"] = currentPin;
  }
  return h;
}

function updateDriverVisibility() {
  const isDhrio = el.selDriver.value === "pycomm3_dhplus";
  el.panelDhrio.classList.toggle("hidden", !isDhrio);
}

function addPlcRow(row = {}) {
  const tr = document.createElement("tr");
  tr.innerHTML = `
    <td><input type="text" class="plc-alias" value="${escapeAttr(row.alias || "")}" placeholder="PLC1" /></td>
    <td>
      <select class="plc-type">
        <option value="plc5"${(row.plc_type || "plc5") === "plc5" ? " selected" : ""}>PLC-5 (PCCC 0..999)</option>
        <option value="slc500"${row.plc_type === "slc500" ? " selected" : ""}>SLC 500 / 5/04</option>
      </select>
    </td>
    <td><input type="text" class="plc-node" value="${escapeAttr(row.dhplus_node ?? "")}" placeholder="2" /></td>
    <td>
      <select class="plc-ch">
        <option value=""${!row.dhrio_channel ? " selected" : ""}>Default</option>
        <option value="a"${row.dhrio_channel === "a" ? " selected" : ""}>Channel A</option>
        <option value="b"${row.dhrio_channel === "b" ? " selected" : ""}>Channel B</option>
      </select>
    </td>
    <td><input type="number" class="plc-slot" min="0" max="16" value="${escapeAttr(row.dhrio_slot ?? "")}" placeholder="Default" /></td>
    <td><button type="button" class="btn danger small btn-del-row" title="Remove row">&times;</button></td>
  `;
  tr.querySelector(".btn-del-row").addEventListener("click", () => tr.remove());
  el.plcRows.appendChild(tr);
}

function escapeAttr(v) {
  return String(v ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll('"', "&quot;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

function updatePageRegisterHints(summary) {
  const toReg = summary?.page_change_to_plc || "";
  const fromReg = summary?.page_change_from_plc || "";
  if (el.inpPageToPlc) {
    el.inpPageToPlc.placeholder = toReg
      ? `Auto from project: ${toReg}`
      : "Auto from report (e.g. N452:0)";
  }
  if (el.hintPageToPlc) {
    el.hintPageToPlc.textContent = toReg
      ? `Detected in project: ${toReg} (leave blank to use project setting; writes when Shadow Mode is off)`
      : "Writes active page # to PLC when Read-Only Shadow Mode is off";
  }
  if (el.inpPageFromPlc) {
    el.inpPageFromPlc.placeholder = fromReg
      ? `Auto from project: ${fromReg}`
      : "Auto from report (e.g. N453:0)";
  }
  if (el.hintPageFromPlc) {
    el.hintPageFromPlc.textContent = fromReg
      ? `Detected in project: ${fromReg} (leave blank to use project setting)`
      : "Navigates HMI when PLC changes this register to a valid page #";
  }
}

function collectFormConfig() {
  const plcs = {};
  for (const tr of el.plcRows.querySelectorAll("tr")) {
    const alias = tr.querySelector(".plc-alias").value.trim().toUpperCase();
    const node = tr.querySelector(".plc-node").value.trim();
    if (!alias) continue;
    const entry = {
      plc_type: tr.querySelector(".plc-type").value,
      dhplus_node: node || "0",
    };
    const ch = tr.querySelector(".plc-ch").value;
    if (ch) entry.dhrio_channel = ch;
    const slotStr = tr.querySelector(".plc-slot").value.trim();
    if (slotStr !== "") entry.dhrio_slot = Number(slotStr);
    plcs[alias] = entry;
  }

  const gatewayIp = el.inpGatewayIp.value.trim();
  const slot = Number(el.inpDhrioSlot.value || 3);
  const channel = el.selDhrioChannel.value || "a";
  const defaultPlc = el.inpDefaultPlc.value.trim().toUpperCase() || Object.keys(plcs)[0] || "";
  const pageToPlc = (el.inpPageToPlc?.value || "").trim().toUpperCase();
  const pageFromPlc = (el.inpPageFromPlc?.value || "").trim().toUpperCase();

  const payload = {
    read_only: el.chkReadOnly.checked,
    kiosk_fullscreen: el.chkKiosk.checked,
    page_change_to_plc: pageToPlc || null,
    page_change_from_plc: pageFromPlc || null,
    polling: {
      interval_ms: Number(el.inpPollMs.value || 200),
      reconnect_delay_ms: Number(el.inpReconnectMs.value || 2000),
    },
    driver: {
      type: el.selDriver.value,
      mock: { simulate_process: true },
      pycomm3_dhplus: {
        gateway_ip: gatewayIp || null,
        dhrio_slot: slot,
        dhrio_channel: channel,
        dhplus_nodes_octal: el.chkOctal.checked,
        default_plc: defaultPlc,
        plc_type: plcs[defaultPlc]?.plc_type || "plc5",
        timeout: Number(el.inpTimeoutS.value || 5),
        plcs,
      },
    },
  };

  // Only overwrite setup_pin if user explicitly typed one (or cleared via placeholder note)
  if (el.inpSetupPin.dataset.dirty === "true") {
    payload.setup_pin = el.inpSetupPin.value.trim();
  }
  return payload;
}

function populateFromState(data) {
  el.backendPill.textContent = `RUST · ${(data.dhrio_backend || "native").toUpperCase()}`;
  el.dataDirLabel.textContent = data.data_dir || "--";
  pinRequired = Boolean(data.pin_required);
  hasStagedOrActiveProject = !data.setup_required;
  el.btnBackHmi.classList.toggle("hidden", Boolean(data.setup_required));

  if (pinRequired && !currentPin) {
    el.pinGate.classList.remove("hidden");
    el.wizardMain.classList.add("hidden");
    el.pinUnlockInput.focus();
  } else {
    el.pinGate.classList.add("hidden");
    el.wizardMain.classList.remove("hidden");
  }

  if (data.project_summary && data.project_summary.pages > 0) {
    el.activeProjectLabel.textContent =
      `${data.project_summary.name} (${data.project_summary.pages} pages, ${data.project_summary.templates} templates)`;
    showConversionStats(data.project_summary, "Loaded current HMI project.");
  }
  updatePageRegisterHints(data.project_summary);

  const cfg = data.config || {};
  el.chkReadOnly.checked = cfg.read_only !== false;
  el.chkKiosk.checked = Boolean(cfg.kiosk_fullscreen);
  el.inpPollMs.value = cfg.polling?.interval_ms ?? 200;
  el.inpReconnectMs.value = cfg.polling?.reconnect_delay_ms ?? 2000;
  if (el.inpPageToPlc) el.inpPageToPlc.value = cfg.page_change_to_plc || "";
  if (el.inpPageFromPlc) el.inpPageFromPlc.value = cfg.page_change_from_plc || "";

  const drv = cfg.driver || {};
  el.selDriver.value = drv.type === "mock" ? "mock" : "pycomm3_dhplus";
  const dh = drv.pycomm3_dhplus || {};
  el.inpGatewayIp.value = dh.gateway_ip || "";
  el.inpDhrioSlot.value = dh.dhrio_slot ?? 3;
  el.selDhrioChannel.value = dh.dhrio_channel || "a";
  el.inpDefaultPlc.value = dh.default_plc || "";
  el.chkOctal.checked = dh.dhplus_nodes_octal !== false;
  el.inpTimeoutS.value = dh.timeout ?? 5;

  el.plcRows.innerHTML = "";
  const plcs = dh.plcs || {};
  const aliases = Object.keys(plcs);
  if (aliases.length > 0) {
    for (const alias of aliases) {
      addPlcRow({ alias, ...plcs[alias] });
    }
  } else {
    addPlcRow({ alias: "PLC1", plc_type: "plc5", dhplus_node: "2" });
  }

  if (pinRequired) {
    el.pinStatusHint.textContent = "A Supervisor PIN is currently set. Leave untouched to keep it, or type a new PIN (enter space & clear to remove).";
  }

  updateDriverVisibility();
}

function showConversionStats(summary, message) {
  el.statName.textContent = summary.name || "Project";
  el.statPages.textContent = String(summary.pages ?? 0);
  el.statTemplates.textContent = String(summary.templates ?? 0);
  el.statMessages.textContent = String(summary.messages ?? 0);
  el.statTags.textContent = String(summary.unique_tags ?? 0);
  el.convertMsg.textContent = message;
  el.convertSummary.classList.remove("hidden");
  el.convertError.classList.add("hidden");
}

async function loadState() {
  try {
    const res = await fetch("/api/setup/state");
    const data = await res.json();
    populateFromState(data);
  } catch (err) {
    el.applyStatus.textContent = `Unable to contact HMI backend: ${err.message}`;
    el.applyStatus.className = "status-banner error";
    el.applyStatus.classList.remove("hidden");
  }
}

async function unlockWithPin() {
  const pin = el.pinUnlockInput.value.trim();
  el.pinError.classList.add("hidden");
  try {
    const res = await fetch("/api/setup/verify-pin", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ pin }),
    });
    const data = await res.json();
    if (res.ok && data.ok) {
      currentPin = pin;
      el.pinGate.classList.add("hidden");
      el.wizardMain.classList.remove("hidden");
    } else {
      el.pinError.textContent = data.error || "Incorrect Supervisor PIN.";
      el.pinError.classList.remove("hidden");
    }
  } catch (err) {
    el.pinError.textContent = `Verification error: ${err.message}`;
    el.pinError.classList.remove("hidden");
  }
}

async function handleFileUpload(file) {
  if (!file) return;
  el.convertError.classList.add("hidden");
  el.convertSummary.classList.add("hidden");
  try {
    const buf = await file.arrayBuffer();
    const res = await fetch("/api/setup/convert", {
      method: "POST",
      headers: authHeaders({
        "Content-Type": "application/octet-stream",
        "X-Filename": file.name,
      }),
      body: buf,
    });
    const data = await res.json();
    if (!res.ok || !data.ok) {
      throw new Error(data.error || `Conversion failed (HTTP ${res.status})`);
    }
    hasStagedOrActiveProject = true;
    showConversionStats(
      data.summary,
      `Converted "${file.name}" (${data.detected_format}). Ready to configure communications & launch.`
    );
    updatePageRegisterHints(data.summary);

    // Auto-populate PLC route table from the report's PLC Name and Port Table
    const hints = data.comm_hints;
    if (hints && Array.isArray(hints.plcs) && hints.plcs.length > 0) {
      el.plcRows.innerHTML = "";
      for (const p of hints.plcs) {
        addPlcRow({
          alias: p.name,
          plc_type: p.plc_type || "plc5",
          dhplus_node: p.dhplus_node,
        });
      }
      if (hints.default_plc) {
        el.inpDefaultPlc.value = hints.default_plc;
      }
      el.selDriver.value = "pycomm3_dhplus";
      updateDriverVisibility();
      el.convertMsg.textContent += ` Auto-detected ${hints.plcs.length} PLC node(s) from the report header.`;
    }
  } catch (err) {
    el.convertError.textContent = err.message;
    el.convertError.classList.remove("hidden");
  }
}

async function runTestComms() {
  el.btnTestComms.disabled = true;
  el.testResults.innerHTML = `<div class="status-banner info">Testing PLC connections (read-only)...</div>`;
  el.testResults.classList.remove("hidden");
  try {
    const cfg = collectFormConfig();
    const res = await fetch("/api/setup/test-comms", {
      method: "POST",
      headers: authHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify(cfg),
    });
    const data = await res.json();
    if (!res.ok) {
      throw new Error(data.error || `Test failed (HTTP ${res.status})`);
    }
    el.testResults.innerHTML = (data.routes || [])
      .map(
        (r) => `
        <div class="test-row ${r.ok ? "pass" : "fail"}">
          <div>
            <strong>${escapeAttr(r.alias)}</strong> (${escapeAttr(r.plc_type.toUpperCase())})
            &middot; <code>${escapeAttr(r.cip_path)}</code>
            <div>${escapeAttr(r.detail)}</div>
          </div>
          <strong>${r.ok ? "PASS" : "FAIL"}</strong>
        </div>`
      )
      .join("");
  } catch (err) {
    el.testResults.innerHTML = `<div class="status-banner error">${escapeAttr(err.message)}</div>`;
  } finally {
    el.btnTestComms.disabled = false;
  }
}

async function saveAndLaunch() {
  if (!hasStagedOrActiveProject) {
    el.applyStatus.textContent = "Please import a PanelMate .txt report or project.json in Step 1 first.";
    el.applyStatus.className = "status-banner error";
    el.applyStatus.classList.remove("hidden");
    return;
  }
  el.btnSaveLaunch.disabled = true;
  el.applyStatus.textContent = "Saving configuration & hot-reloading HMI runtime...";
  el.applyStatus.className = "status-banner info";
  el.applyStatus.classList.remove("hidden");

  try {
    const cfg = collectFormConfig();
    const res = await fetch("/api/setup/apply", {
      method: "POST",
      headers: authHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify(cfg),
    });
    const data = await res.json();
    if (!res.ok || !data.ok) {
      throw new Error(data.error || `Apply failed (HTTP ${res.status})`);
    }
    el.applyStatus.textContent = "Saved! Launching live HMI...";
    el.applyStatus.className = "status-banner success";
    setTimeout(() => {
      window.location.href = "/";
    }, 450);
  } catch (err) {
    el.applyStatus.textContent = err.message;
    el.applyStatus.className = "status-banner error";
    el.btnSaveLaunch.disabled = false;
  }
}

// Event bindings
el.selDriver.addEventListener("change", updateDriverVisibility);
el.btnAddPlc.addEventListener("click", () => addPlcRow());
el.btnTestComms.addEventListener("click", runTestComms);
el.btnSaveLaunch.addEventListener("click", saveAndLaunch);
el.btnPinUnlock.addEventListener("click", unlockWithPin);
el.pinUnlockInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter") unlockWithPin();
});
el.inpSetupPin.addEventListener("input", () => {
  el.inpSetupPin.dataset.dirty = "true";
});

el.dropzone.addEventListener("click", () => el.fileInput.click());
el.dropzone.addEventListener("keydown", (e) => {
  if (e.key === "Enter" || e.key === " ") {
    e.preventDefault();
    el.fileInput.click();
  }
});
el.fileInput.addEventListener("change", (e) => handleFileUpload(e.target.files?.[0]));
el.dropzone.addEventListener("dragover", (e) => {
  e.preventDefault();
  el.dropzone.classList.add("dragover");
});
el.dropzone.addEventListener("dragleave", () => el.dropzone.classList.remove("dragover"));
el.dropzone.addEventListener("drop", (e) => {
  e.preventDefault();
  el.dropzone.classList.remove("dragover");
  handleFileUpload(e.dataTransfer?.files?.[0]);
});

loadState();
