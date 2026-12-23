# PanelMate Open HMI

An open-source HMI runtime and configuration converter that turns legacy **PanelMate Power Pro** configurations into a transport-agnostic JSON project and runs them as a fast, accessible, shop-floor-ready HMI.

> **Latest Release:** [**PanelMate Open HMI v0.3.7**](https://github.com/RustedKeyboard/panelmate-hmi/releases/tag/v0.3.7) — Standalone Windows x64 `PanelMateHMI.exe` (statically linked `libplctag` + static MSVC runtime + native Edge WebView2, zero external DLLs) and `SHA256SUMS.txt`. Browse all builds on the [**Releases page**](https://github.com/RustedKeyboard/panelmate-hmi/releases).

- **Windows 10/11 Single-EXE Runtime (Recommended):** Self-contained native Rust executable (`PanelMateHMI.exe`) with an embedded **Configuration Wizard (`/setup`)**, statically linked **`libplctag`** (plus a pure-Rust native CIP/PCCC fallback) for **ControlLogix `1756-DHRIO` → DH+ → PLC-5 / SLC 500**, native Edge WebView2 windowing (with Edge/Chrome `--app` fallback), optional Supervisor PIN, and a portable `data/` folder right beside the `.exe`.
- **Python Reference Runtime & Converter:** FastAPI + WebSocket backend with `pycomm3` multi-PLC `1756-DHRIO` routing, OPC-UA (`asyncua`), Linux kiosk deployment (`Cage` + `Chromium`), and build-time CLI conversion.

Both runtimes share the **same zero-build vanilla HTML5/CSS3/SVG/ES6 HMI frontend** (`runtime/static/`), supporting both **640×464 Pixel-Exact Classic Mode** (original PanelMate navigation and right-side Control Softkeys) and **Accessible High-Contrast Mode**.

---

## Screenshots

*All screenshots below are captured from the included mock-up demo project (`sample_project.json`) running with the built-in Mock PLC driver.*

| Main Operator Screen (Classic Mode) | Process & Valves Screen |
| :---: | :---: |
| ![Main Operator Screen](docs/screenshots/main-operator-screen.png) | ![Tank Process & Valves](docs/screenshots/tank-process-valves.png) |

| In-Browser Edit Mode (`Alt+E`) | Accessible High-Contrast Mode (`Alt+A`) |
| :---: | :---: |
| ![In-Browser Edit Mode](docs/screenshots/in-browser-edit-mode.png) | ![Accessible High-Contrast Mode](docs/screenshots/accessible-high-contrast.png) |

---

## Quick Start — Windows Single-EXE (`PanelMateHMI.exe`)

1. Download **`PanelMateHMI.exe`** and **`SHA256SUMS.txt`** from [**Release v0.3.7**](https://github.com/RustedKeyboard/panelmate-hmi/releases/tag/v0.3.7) (or build locally on Windows 10/11 with `packaging\build_windows.bat`).
2. *(Optional)* Verify the download checksum in PowerShell or Command Prompt:
   ```bat
   certutil -hashfile PanelMateHMI.exe SHA256
   type SHA256SUMS.txt
   ```
3. Place `PanelMateHMI.exe` in any writable folder (for example, `C:\PanelMateHMI\`) and **double-click** it.
4. On first run, the native desktop window opens directly to the **Configuration Wizard (`/setup`)**:
   - **Step 1 — Import & Convert:** Drop a PanelMate Power Pro **Configuration Report (`.txt`)** (e.g., `DEMO.PPS` printed via Generic / Text Only) or an existing `project.json`. The converter extracts pages, templates, static graphics, Message Library styles, and pre-fills the PLC Route Table from the report header while keeping `project.json` transport-agnostic.
   - **Step 2 — Communication & Safety Settings:**
     - **Read-Only Shadow Mode** defaults to **ON** so you can safely test in parallel alongside an existing PanelMate with zero PLC writes.
     - Choose **`1756-DHRIO Bridge`** (enter gateway IP such as `192.168.1.10`, chassis slot, channel `A`/`B`, octal DH+ nodes, and PLC aliases such as `PLC1` / `PLC2`) or **Mock PLC Simulator**.
     - Optionally set a **Supervisor PIN** to lock `/setup` on the shop floor, and toggle fullscreen **Kiosk Mode**.
   - **Step 3 — Test & Launch:** Click **Test Connections** to verify each PLC link in read-only mode, then click **Save & Launch HMI**.
5. Your configuration (`config.json`), converted `project.json`, and audit logs (`hmi_logs.jsonl`) are stored in a portable **`data/`** folder next to `PanelMateHMI.exe` (ideal for copying a configured station folder onto a USB drive). If the executable folder is read-only (e.g., `C:\Program Files\`), it automatically falls back to `%LOCALAPPDATA%\PanelMateHMI\`.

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

### Environment Variables

| Variable | Runtime(s) | Purpose |
| :--- | :--- | :--- |
| `HMI_DATA_DIR` | Rust | Override the portable `data/` directory path. |
| `HMI_CONFIG` | Rust & Python | Path to a custom `config.json` file. |
| `HMI_DRIVER` | Rust & Python | Override `driver.type` (`mock`, `pycomm3_dhplus`, or `opcua` in Python). |
| `HMI_PROJECT` | Rust & Python | Override `project_file` path. |
| `HMI_DB` | Rust & Python | Override audit log file path (`hmi_logs.jsonl` in Rust; SQLite file in Python). |
| `HMI_READ_ONLY` | Rust & Python | Force Read-Only Shadow Mode (`1`, `true`, `yes`, or `on`). |

---

## Exporting a PanelMate Power Pro Configuration Report (`.txt`)

On an offline Windows XP engineering PC running the PanelMate Power Pro Configuration Editor:

1. **Install a plain-text printer driver:**
   - Open **Control Panel → Printers and Faxes → Add a Printer**.
   - Choose **Local printer** (uncheck Plug and Play auto-detect).
   - Select port **`FILE: (Print to File)`**.
   - Pick Manufacturer **`Generic`** and Printer **`Generic / Text Only`**.
   - Do **not** use *Microsoft XPS Document Writer* — XPS wraps text in XML/vector layout and strips the exact column formatting needed for reliable conversion.
2. **Print the report from PanelMate Power Pro Configuration Editor:**
   - Open your station configuration (e.g., `DEMO.PPS`).
   - Select **File → Print** and choose **Generic / Text Only**.
   - Print **Configuration Details** (required) to a `.txt` file (for example, `C:\exports\DEMO_report.txt`).
   - *(Optional)* Print **PLC Cross Reference** to a separate `.txt` file if you want to cross-check extracted tag addresses against the original project.
3. **Why `.txt` reports instead of `.pps` / Paradox `.DB` / `.MB` files?**
   - `.pps` archives and the unpacked Paradox `.DB`/`.MB` tables store templates and graphic elements inside opaque binary MFC `CArchive` blobs.
   - The **Configuration Details** plain-text printout contains 100% of page definitions, coordinates, z-order, templates, control definitions, bargraph calibrations, Message Library entries, static graphics, and the `PLC Name and Port Table` header needed to auto-fill `/setup`.

---

## Parallel Shop-Floor Testing (Read-Only Shadow Mode + `1756-DHRIO`)

You can test **PanelMate Open HMI** side-by-side with an active legacy PanelMate without removing the original unit:

1. **Keep Read-Only Shadow Mode ON** (`"read_only": true` in `config.json`, checked in `/setup`, or `--read-only`). Writes are blocked at **both** the server and driver layers while screen navigation and live tag updates remain fully functional. An amber **`READ-ONLY SHADOW`** pill stays visible in the top bar.
2. **Route through a ControlLogix `1756-DHRIO` bridge:** Connect the HMI PC over plant Ethernet to the `1756-ENBT` / `1756-EN2T` gateway IP; the bridge forwards CIP requests across the backplane (`bp/<slot>`) and out `1756-DHRIO` Channel A (`dhrio-a`) or Channel B (`dhrio-b`) to each PLC-5 or SLC 500 on DH+.
3. **Use a conservative poll interval:** Set `polling.interval_ms` to **`500` ms or higher** on shared DH+ networks so the shadow HMI does not congest the DH+ token rotation or slow down the original PanelMate.
4. **Verify before cutover:** Confirm live values, message text, dual readouts, bargraphs, and page navigation match the original PanelMate across critical screens before ever disabling Read-Only Shadow Mode.

### Sample `config.json` (Multi-PLC `1756-DHRIO`)

```json
{
  "project_file": "project.json",
  "database_path": "hmi_logs.jsonl",
  "read_only": true,
  "setup_pin": "",
  "kiosk_fullscreen": false,
  "server": {
    "host": "127.0.0.1",
    "port": 8000
  },
  "polling": {
    "interval_ms": 500,
    "reconnect_delay_ms": 2000
  },
  "watchdog": {
    "momentary_timeout_ms": 400,
    "check_interval_ms": 50
  },
  "driver": {
    "type": "pycomm3_dhplus",
    "mock": {
      "simulate_process": true
    },
    "pycomm3_dhplus": {
      "path": "192.168.1.10/bp/3/dhrio-a/2",
      "plc_type": "plc5",
      "gateway_ip": "192.168.1.10",
      "dhrio_slot": 3,
      "dhrio_channel": "a",
      "dhplus_nodes_octal": true,
      "default_plc": "PLC1",
      "plcs": {
        "PLC1": { "plc_type": "plc5", "dhplus_node": "2" },
        "PLC2": { "plc_type": "slc500", "dhplus_node": "21" }
      },
      "init_tags": false,
      "timeout": 5.0,
      "backend": "auto"
    },
    "opcua": {
      "endpoint": "opc.tcp://192.168.1.20:4840",
      "namespace_index": 2,
      "topic_prefix": "[TopicName]",
      "timeout": 5.0
    }
  }
}
```

> **Note:** On the Rust binary, `backend: "auto"` uses statically linked **`libplctag`** when compiled in (default in Windows releases) and falls back to the pure-Rust native CIP/PCCC driver otherwise. Set `"backend": "native"` to force pure-Rust PCCC explicitly. For Python (`runtime/app.py`), use `"database_path": "hmi_logs.sqlite3"`.

---

## Operator UI, Controls & Keyboard Shortcuts

- **640×464 Classic Pixel Mode:** Faithfully reproduces PanelMate Power Pro screens using original on-screen navigation buttons, a `PREV PAGE` history stack, `OFFLINE` diagnostics access, right-side **5-slot Control Softkeys** (`Control Definitions`), calibrated vertical/horizontal **Bargraphs**, **Message Library** status displays, and a **numeric keypad modal** (with quick bump buttons) for editable readouts (`Target Word Address`).
- **Accessible High-Contrast Mode:** Switch instantly to a WCAG-friendly high-contrast palette with explicit status cues, scalable fonts (`90%`–`145%`), and ARIA live regions.
- **Setup / Comms Access:** Open `/setup` directly from the top toolbar button or from the disconnect overlay (protected by your optional Supervisor PIN).

| Shortcut | Action |
| :--- | :--- |
| `Alt + A` | Toggle Classic / Accessible High-Contrast Mode |
| `Alt + L` | Open / close **Logs & Diag** drawer (Alarms, Operator Log, Comms Faults, Mock PLC) |
| `Alt + 1..9` | Jump to pages 1–9 (in grid mode or direct navigation) |
| `Space` / `Enter` | Hold focused `MOMENTARY` pushbutton (auto-releases on blur/disconnect) |
| `Esc` | Close diagnostics drawer or parameter keypad modal |

---

## PLC Drivers & Communications

Communication settings live exclusively in **`config.json`** — never inside `project.json`.

| Driver | `driver.type` | Runtime(s) | Use Case |
| :--- | :--- | :--- | :--- |
| **ControlLogix `1756-DHRIO` Bridge** | `"pycomm3_dhplus"` | Rust (`libplctag` static or native CIP/PCCC) & Python (`pycomm3`) | Multi-PLC DH+ routing through a `1756-ENBT`/`EN2T` + `1756-DHRIO` bridge (e.g., `192.168.1.10/bp/3/dhrio-a/2`). Supports octal or decimal DH+ nodes, logical PLC aliases (e.g., `PLC1.N7:10`, `PLC2.B3:0/1`), **PLC-5 files `0..999`**, and **SLC 500 / 5/04**. |
| **Mock PLC Simulator** | `"mock"` | Rust & Python | Local development, offline demos, and UI/alarm/watchdog testing without hardware. |
| **OPC-UA** | `"opcua"` | Python (`asyncua`) | Ethernet / FactoryTalk Linx Gateway migration with configurable `topic_prefix`. |

---

## Building Locally & Cutting Releases

### Windows Single-EXE (`packaging\build_windows.bat`)

Prerequisites on Windows 10/11 (64-bit):
- **Rust MSVC toolchain** (`https://rustup.rs`, `x86_64-pc-windows-msvc`)
- *(Optional, for static `libplctag`)* **CMake** + **LLVM/Clang** (`LIBCLANG_PATH=C:\Program Files\LLVM\bin`)

```bat
packaging\build_windows.bat
```

When CMake is available, the script builds `dist\PanelMateHMI.exe` with statically linked **`libplctag`** (`LIBPLCTAG_STATIC=1`) and native **Edge WebView2**. Without CMake, it automatically falls back to the zero-C-dependency pure-Rust CIP/PCCC `1756-DHRIO` driver + Edge WebView2.

### Linux Release Binary

```bash
cargo build --release
# Output: target/release/PanelMateHMI
```

### Automated GitHub Releases

The workflow in `.github/workflows/build-windows-exe.yml` runs Rust + Python tests on Ubuntu, tests and builds `PanelMateHMI.exe` (with static `libplctag` + native Edge WebView2) on Windows x64, generates `SHA256SUMS.txt`, and automatically publishes a **GitHub Release** whenever a `v*` tag is pushed:

1. Bump the 3-part SemVer version in `Cargo.toml`, `packaging/windows-release/Cargo.toml`, and `runtime/app.py`.
2. Merge your changes into `main`.
3. Create and push an annotated tag:
   ```bash
   git tag -a v0.4 origin/main -m "PanelMate Open HMI v0.4"
   git push origin v0.4
   ```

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

## Python Reference Runtime & CLI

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
PanelMateHMI --convert path\to\DEMO_report.txt path\to\project.json
```

---

## Safety & Industrial Design Highlights

- **Transport-Agnostic `project.json`:** Rejects IP addresses, `/bp/` CIP paths, `opc.tcp://`, and bracketed OPC topic prefixes inside project files.
- **Read-Only Shadow Mode:** Blocks 100% of write attempts at both the server and driver layers while keeping live reads and screen navigation active.
- **Demand-Based Polling:** Polls only tags referenced by currently viewed page(s) plus global alarm trigger tags, deduplicating reads across multiple connected WebSocket clients.
- **Safe Expression Evaluator:** Strictly parses PanelMate expressions without `eval()` (recursive-descent in Rust; whitelisted AST in Python), supporting `BIT`, `BITS`, `ABS`, `MIN`, `MAX`, `ROUND`, `AND`/`OR`/`NOT`, comparisons, math, shorthand `B3/7`, and `PLC.ADDR` aliases.
- **Momentary Pushbutton Watchdog:** Sends 150 ms heartbeats while a `MOMENTARY` button is held; automatically writes `0` on missed heartbeat (`>400 ms`), WebSocket drop, or window/server shutdown.
- **Unmistakable Comms Loss Overlay:** Locks out operator controls behind a full-screen **"PLC / SERVER DISCONNECTED"** overlay on any transport or PLC read failure.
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

---

## Troubleshooting

- **Windows SmartScreen / Defender warning on first launch:** Release binaries are currently unsigned. Verify `SHA256SUMS.txt`, then click **More info → Run anyway** (or sign `PanelMateHMI.exe` internally with your organization's code-signing certificate).
- **`plctag.dll was not found` error (v0.3 only):** Release `v0.3` accidentally linked `libplctag` dynamically. Upgrade to **`v0.3.1` or newer**, which statically links both `libplctag` and the MSVC runtime directly into `PanelMateHMI.exe` (verified via PE import inspection and an isolated clean-folder smoke test in CI).
- **WebView2 Runtime not installed (older Windows 10 builds):** `PanelMateHMI.exe` automatically falls back to launching Microsoft Edge or Google Chrome in `--app` window mode so it still runs without installing anything extra.
- **DH+ node connection fails on `1756-DHRIO`:** Check whether the processor's rotary-switch node address is **octal (`0..77`)** or decimal (`0..63`) and match `dhplus_nodes_octal` in `/setup` (PanelMate and PLC-5 rotary switches use octal by default). Also double-check the `1756-DHRIO` chassis slot number and Channel A vs. Channel B.
- **Forgot the Supervisor PIN:** Stop `PanelMateHMI.exe`, open `data/config.json` (or `%LOCALAPPDATA%\PanelMateHMI\config.json`) in a text editor, set `"setup_pin": ""`, save, and relaunch.
- **Windows XP / older OS:** `PanelMateHMI.exe` targets **Windows 10 / 11 (64-bit)**. Use the XP machine only to print the `.txt` report, then run `PanelMateHMI.exe` on a modern Windows PC or panel PC.

---

## License

Licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0`)** — see [LICENSE](LICENSE) for full terms.
