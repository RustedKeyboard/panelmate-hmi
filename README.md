# PanelMate Open HMI

An open-source HMI runtime and configuration converter that turns legacy **PanelMate Power Pro** configurations into a transport-agnostic JSON project and runs them as a fast, accessible, shop-floor-ready HMI.

- **Windows 10/11 Single-EXE Runtime (Recommended):** Self-contained native Rust executable (`PanelMateHMI.exe`) with an embedded **Configuration Wizard (`/setup`)**, statically linked **`libplctag`** (plus a pure-Rust native CIP/PCCC driver) for **ControlLogix `1756-DHRIO` → DH+ → PLC-5 / SLC 500**, native Edge WebView2 windowing (with Edge/Chrome `--app` fallback), optional Supervisor PIN, and a portable `data/` folder right beside the `.exe`.
- **Python Reference Runtime & Converter:** FastAPI + WebSocket backend with `pycomm3` multi-PLC `1756-DHRIO` routing, OPC-UA (`asyncua`), Linux kiosk deployment (`Cage` + `Chromium`), and build-time CLI conversion.

Both runtimes share the **same embedded vanilla HTML5/CSS3/SVG/ES6 HMI frontend** (`runtime/static/`), supporting both **640×464 Pixel-Exact Classic Mode** (with original PanelMate navigation and right-side Control Softkeys) and **Accessible High-Contrast Mode**.

---

## Quick Start — Windows Single-EXE (`PanelMateHMI.exe`)

1. Download **`PanelMateHMI.exe`** (and optional `SHA256SUMS.txt`) from the latest [**GitHub Release**](https://github.com/RustedKeyboard/panelmate-hmi/releases), or build locally on Windows 10/11 using `packaging\build_windows.bat`.
2. Place `PanelMateHMI.exe` in any writable folder (e.g., `C:\PanelMateHMI\`) and **double-click** it.
3. On first run, the native desktop window opens directly to the **Configuration Wizard (`/setup`)**:
   - **Step 1 — Import & Convert:** Drop a PanelMate Power Pro **Configuration Report (`.txt`)** (e.g., `DEMO.PPS` printed via Generic / Text Only) or an existing `project.json`. The converter automatically extracts pages, templates, static graphics, Message Library styles, and pre-fills the PLC Route Table from the report header while keeping `project.json` transport-agnostic.
   - **Step 2 — Communication & Safety Settings:**
     - **Read-Only Shadow Mode** defaults to **ON** so you can safely test in parallel alongside an existing PanelMate with zero PLC writes.
     - Choose **`1756-DHRIO Bridge`** (enter gateway IP such as `192.168.1.10`, chassis slot, channel `A`/`B`, octal DH+ nodes, and PLC aliases such as `PLC1`) or **Mock PLC Simulator**.
     - Optionally set a **Supervisor PIN** to lock `/setup` on the shop floor, and toggle fullscreen **Kiosk Mode**.
   - **Step 3 — Test & Launch:** Click **Test Connections** to verify each PLC link in read-only mode, then click **Save & Launch HMI**.
4. Your configuration (`config.json`), converted `project.json`, and audit logs are stored in a portable **`data/`** folder next to `PanelMateHMI.exe` (automatically falling back to `%LOCALAPPDATA%\PanelMateHMI\` if the executable folder is read-only).

### `PanelMateHMI.exe` CLI Flags

```text
PanelMateHMI [OPTIONS]

  --port <PORT>                HTTP/WebSocket port (default: 8000, auto-picks free port if busy)
  --host <ADDR>                Bind address (default: 127.0.0.1; use 0.0.0.0 for LAN access)
  --data-dir <PATH>            Override portable data directory (default: <exe_dir>/data)
  --setup                      Launch directly into the Setup Wizard & Communication screen
  --kiosk                      Open desktop window in borderless fullscreen kiosk mode
  --read-only                  Force Read-Only Shadow Mode (blocks all PLC writes)
  --no-browser                 Run embedded HMI server headlessly without opening a window
  --convert <IN> <OUT>         Convert a PanelMate .txt report to project.json and exit
  -V, --version                Print version info
  -h, --help                   Show help message
```

### Building `PanelMateHMI.exe` Locally on Windows

```bat
packaging\build_windows.bat
```

With **CMake** installed, the script builds `dist\PanelMateHMI.exe` with statically linked **`libplctag`** (`PLCTAG_STATIC=1`) and native **Edge WebView2**. Without CMake, it falls back cleanly to the zero-C-dependency pure-Rust CIP/PCCC `1756-DHRIO` driver.

---

## Repository Structure

```text
panelmate-hmi/
├── src/                               # Standalone single-EXE Rust HMI runtime & converter
│   ├── main.rs                        # CLI launcher, standalone --convert mode, integration tests
│   ├── window.rs                      # Native Windows Edge WebView2 window (+ Edge/Chrome --app fallback)
│   ├── paths.rs                       # Portable <exe_dir>/data resolver (+ %LOCALAPPDATA% fallback)
│   ├── config.rs                      # RuntimeConfig (config.json) with atomic saves & env overrides
│   ├── json.rs                        # Zero-dependency RFC 8259 JSON parser & serializer
│   ├── converter/                     # CP1252 PanelMate .txt report parser, schema & comm-hint extractor
│   ├── engine/                        # Safe expression evaluator, demand poller, watchdog, JSONL logger
│   ├── drivers/                       # Mock simulator, static libplctag & pure-Rust 1756-DHRIO PCCC drivers
│   └── server/                        # Multi-threaded HTTP/WebSocket server, Setup Wizard API & embedded assets
├── packaging/
│   ├── build_windows.bat              # One-click local Windows single-EXE builder
│   └── windows-release/Cargo.toml     # Release manifest enabling static libplctag + WebView2
├── .github/workflows/
│   └── build-windows-exe.yml          # CI tests, Windows x64 EXE build, SHA-256 & GitHub Release publishing
├── converter/                         # Python build-time converter CLI (`python -m converter parse|validate`)
│   ├── cli.py                         # CLI entry point
│   ├── parser.py                      # Auto-dispatching PanelMate text report parser (CP1252 fallback)
│   ├── panelmate_report_parser.py     # Full PanelMate Power Pro Configuration Report parser
│   ├── schema.py                      # Transport-agnostic Pydantic project.json schema
│   └── samples/
│       └── sample_panelmate_report.txt
├── runtime/                           # Python FastAPI + WebSocket reference runtime & shared web UI
│   ├── app.py                         # FastAPI server, WebSocket protocol, REST diagnostics API
│   ├── config.py                      # Typed config.json loader (+ env overrides)
│   ├── drivers/                       # Mock, pycomm3 1756-DHRIO multi-PLC, and OPC-UA drivers
│   ├── engine/                        # AST evaluator, demand poller, watchdog, SQLite audit logger
│   └── static/                        # Shared zero-build-step HTML5/CSS3/SVG/ES6 frontend & Setup Wizard
│       ├── index.html                 # Live HMI shell (Classic + Accessible modes)
│       ├── setup.html                 # Built-in Setup Wizard & Communication Settings page
│       ├── css/                       # hmi.css, setup.css
│       └── js/                        # main.js, ws-client.js, renderer.js, setup.js
├── deploy/                            # Linux kiosk deployment (systemd + Cage + Chromium)
├── tests/                             # Automated pytest suite
├── Cargo.toml                         # Zero-dependency Rust core manifest
├── config.json                        # Sample Python runtime configuration
├── sample_project.json                # Sample project generated from sample_panelmate_report.txt
└── requirements.txt
```

---

## PLC Drivers & Communications

Communication settings live exclusively in **`config.json`** — never inside `project.json`.

| Driver | `driver.type` | Runtime(s) | Use Case |
| :--- | :--- | :--- | :--- |
| **ControlLogix `1756-DHRIO` Bridge** | `"pycomm3_dhplus"` | Rust (`libplctag` static or native CIP/PCCC) & Python (`pycomm3`) | Multi-PLC DH+ routing through a `1756-ENBT`/`EN2T` + `1756-DHRIO` bridge (e.g., `192.168.1.10/bp/3/dhrio-a/2`). Supports octal or decimal DH+ nodes, logical PLC aliases (e.g., `PLC1.N7:10`, `PLC2.B3:0/1`), **PLC-5 files `0..999`**, and **SLC 500 / 5/04**. |
| **Mock PLC Simulator** | `"mock"` | Rust & Python | Local development, offline demos, and UI/alarm/watchdog testing without hardware. |
| **OPC-UA** | `"opcua"` | Python (`asyncua`) | Ethernet / FactoryTalk Linx Gateway migration with configurable `topic_prefix`. |

### Read-Only Shadow Mode
Enable `"read_only": true` in `config.json` (or check **Read-Only Shadow Mode** in `/setup`, or pass `--read-only` / `HMI_READ_ONLY=true`) to display an amber **`READ-ONLY SHADOW`** badge in the HMI header and block 100% of PLC write attempts at **both** the server and driver layers while keeping screen navigation and live monitoring active.

---

## Python Quick Start (Local Mock Mode & CLI)

```bash
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt

# Launch the Python reference HMI server using sample_project.json and MockDriver
.venv/bin/uvicorn runtime.app:app --host 0.0.0.0 --port 8000
```

Open `http://localhost:8000` in Chromium/Chrome/Firefox. Open **Logs & Diag** (`Alt+L`) → **Mock PLC** tab to inject test conditions (`B3:0/7`, `F8:2`, `N7:11`) or simulate a PLC link drop.

### Build-Time Converter CLI

```bash
# Python converter
.venv/bin/python -m converter parse converter/samples/sample_panelmate_report.txt -o sample_project.json --pretty
.venv/bin/python -m converter validate sample_project.json

# Rust standalone binary converter
PanelMateHMI --convert path\to\DEMO_REPORT.txt path\to\project.json
```

---

## Safety & Industrial Design Highlights

- **Transport-Agnostic `project.json`:** Rejects IP addresses, `/bp/` CIP paths, `opc.tcp://`, and bracketed OPC topic prefixes inside project files.
- **Demand-Based Polling:** Polls only tags referenced by currently viewed page(s) plus global alarm trigger tags, deduplicating reads across multiple connected WebSocket clients.
- **Safe Expression Evaluator:** Strictly parses PanelMate expressions without `eval()` (recursive-descent in Rust; whitelisted AST in Python), supporting `BIT`, `BITS`, `ABS`, `MIN`, `MAX`, `ROUND`, `AND`/`OR`/`NOT`, comparisons, math, shorthand `B3/7`, and `PLC.ADDR` aliases.
- **Momentary Pushbutton Watchdog:** Sends 150 ms heartbeats while a `MOMENTARY` button is held; automatically writes `0` on missed heartbeat (`>400 ms`), WebSocket drop, or window/server shutdown.
- **Unmistakable Comms Loss Overlay:** Locks out operator controls behind a full-screen **"PLC / SERVER DISCONNECTED"** overlay on any transport or PLC read failure.
- **Classic & Accessible Modes:** Instant toggle (`Alt+A`) between faithful **640×464 PanelMate Classic Mode** (including original screen navigation, `PREV PAGE` history, and right-side Control Softkeys) and **Accessible High-Contrast Mode** (scalable fonts `90%`–`145%`, keyboard shortcuts, ARIA live regions).
- **Local Audit Logging:** Records alarm transitions/acknowledgements, PLC comms faults, and operator write actions (`hmi_logs.jsonl` in Rust; SQLite WAL `hmi_logs.sqlite3` in Python).

---

## Linux Kiosk Deployment (`Cage` + `Chromium --kiosk`)

```bash
sudo apt-get update
sudo apt-get install -y python3-venv cage chromium curl

sudo useradd -m -s /bin/bash -G video,input,render hmi
sudo cp -r . /opt/panelmate-hmi
sudo chmod +x /opt/panelmate-hmi/deploy/launch-kiosk.sh
sudo chown -R hmi:hmi /opt/panelmate-hmi

sudo cp /opt/panelmate-hmi/deploy/panelmate-hmi.service /etc/systemd/system/
sudo cp /opt/panelmate-hmi/deploy/panelmate-kiosk.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now panelmate-hmi.service
sudo systemctl enable --now panelmate-kiosk.service
```

---

## Running Tests

```bash
# Rust unit & integration tests (zero external crates required)
cargo test

# Python test suite
.venv/bin/pytest -v
```
