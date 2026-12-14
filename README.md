# PanelMate Open HMI

A modular, open-source Python and web-based HMI platform that converts legacy **PanelMate Power Pro** configurations into a transport-agnostic JSON project and runs them as a fast, accessible, shop-floor-ready web application.

## Repository Structure

```text
panelmate-hmi/
├── converter/                     # Build-time CLI tool (PanelMate text report -> project.json)
│   ├── cli.py                     # CLI entry point: `python -m converter parse|validate`
│   ├── parser.py                  # Plain-text PanelMate Power Pro Configuration Report parser
│   ├── schema.py                  # Transport-agnostic Pydantic project.json schema
│   └── samples/
│       └── sample_panelmate_report.txt
├── runtime/                       # Shop-floor FastAPI + WebSocket server & vanilla web UI
│   ├── app.py                     # FastAPI server, WebSocket protocol, REST diagnostics API
│   ├── config.py                  # Typed config.json loader (+ env overrides)
│   ├── drivers/                   # Pluggable async PLC drivers
│   │   ├── base.py                # Async BaseDriver interface
│   │   ├── mock_driver.py         # In-memory PLC simulator (N7, B3, F8 + ladder interlocks)
│   │   ├── pycomm3_dhplus.py      # pycomm3 SLCDriver over EtherNet/IP -> 1756-DHRIO -> DH+
│   │   └── opcua_driver.py        # asyncua OPC UA stub with configurable [TopicName] prefix
│   ├── engine/
│   │   ├── evaluator.py           # Safe AST-based expression evaluator (strictly no eval())
│   │   ├── poller.py              # Demand-based tag poller with multi-client deduplication
│   │   ├── watchdog.py            # Fail-safe momentary pushbutton heartbeat watchdog (>400ms)
│   │   └── logger.py              # Local SQLite audit logger (alarms, comms, operator writes)
│   └── static/                    # Zero-build-step HTML5/CSS3/SVG/ES6 frontend
│       ├── index.html
│       ├── css/hmi.css            # Classic Mode + Accessible High-Contrast Mode
│       └── js/                    # main.js, ws-client.js, renderer.js
├── deploy/                        # Minimal Linux kiosk deployment (systemd + Cage + Chromium)
│   ├── panelmate-hmi.service
│   ├── panelmate-kiosk.service
│   └── launch-kiosk.sh
├── tests/                         # Automated pytest suite (evaluator, drivers, watchdog, API, CLI)
├── config.json                    # Active driver, polling, and watchdog settings
├── sample_project.json            # Generated from sample_panelmate_report.txt (ready out of the box)
└── requirements.txt
```

## Quick Start (Local Mock Mode)

```bash
python3 -m venv .venv
.venv/bin/pip install -r requirements.txt

# Launch the HMI server using sample_project.json and MockDriver
.venv/bin/uvicorn runtime.app:app --host 0.0.0.0 --port 8000
```

Open `http://localhost:8000` in Chromium/Chrome/Firefox.

### Testing Alarms & Disconnect Overlay in Mock Mode
Open **Logs & Diag** (`Alt+L`) → **Mock PLC** tab to inject live test conditions:
- Trip/Clear Emergency Stop (`B3:0/7`)
- Set High Mix Tank Level (`F8:2 = 92%`) or Overspeed (`N7:11 = 1650`)
- Simulate PLC Link Loss to trigger the full-screen **"PLC / SERVER DISCONNECTED"** hazard overlay (and restore the link directly from the overlay)

## Build-Time Converter CLI

Convert a plain-text PanelMate Power Pro Configuration Report into a normalized, transport-agnostic `project.json`:

```bash
# Parse a PanelMate report into project.json
.venv/bin/python -m converter parse converter/samples/sample_panelmate_report.txt -o sample_project.json --pretty

# Validate any project.json against the transport-agnostic schema
.venv/bin/python -m converter validate sample_project.json
```

The converter automatically strips legacy driver prefixes (such as `[PLC1]`) so `project.json` remains 100% transport-agnostic.

## Switching PLC Drivers (`config.json`)

Update `driver.type` in `config.json` (or override via `HMI_DRIVER`):

| Driver | `driver.type` | Use Case |
| --- | --- | --- |
| `MockDriver` | `"mock"` | Local development & shop-floor UI testing without hardware (`N7`, `B3`, `F8` registers) |
| `Pycomm3DHPlusDriver` | `"pycomm3_dhplus"` | Legacy PLC-5 / SLC 500 via EtherNet/IP routed through a `1756-DHRIO` bridge (e.g. `192.168.1.10/bp/3/a/12`). Blocking `pycomm3` calls run in a dedicated thread executor. |
| `OpcUaDriver` | `"opcua"` | Future Ethernet / FactoryTalk Linx Gateway migration via `asyncua`; automatically prepends `topic_prefix` (e.g. `[Line4_PLC5]`) to canonical tags. |

## Safety & Industrial Design Highlights

- **Demand-Based Polling:** Polls only tags referenced by currently viewed page(s) plus global alarm trigger tags, deduplicating reads across multiple connected WebSocket clients.
- **Safe AST Expression Evaluator:** Strictly parses PanelMate expressions via Python's `ast` module with an explicit node/operator whitelist (`BIT`, `BITS`, `ABS`, `MIN`, `MAX`, `ROUND`, `AND`/`OR`/`NOT`, comparisons, math) and top-to-bottom first-match state priority — zero `eval()`.
- **Momentary Pushbutton Watchdog:** While a `MOMENTARY` button is held (mouse, touch, or keyboard `Space`/`Enter`), the frontend transmits a heartbeat every `150ms`. If the backend misses a heartbeat (`>400ms`) or the WebSocket disconnects, it immediately writes `0` to the PLC to prevent stuck bits.
- **Unmistakable Comms Loss Overlay:** Any WebSocket drop, stalled heartbeat, or PLC driver read fault locks out operator controls behind a full-screen **"PLC / SERVER DISCONNECTED"** overlay.
- **Accessible Shop-Floor UI:** Toggle instantly between **Classic Mode** (faithful PanelMate grid & button layout) and **Accessible Mode** (`Alt+A`, high-contrast WCAG AAA palette, explicit non-color status cues `[OK]`/`[WARN]`/`[FAULT]`, scalable fonts `90%`–`145%`, keyboard shortcuts, and ARIA live regions).
- **Local SQLite Audit Logging:** Automatically logs alarm transitions/acknowledgements, PLC comms faults, and operator write actions to `hmi_logs.sqlite3` in WAL mode.

## Linux Kiosk Deployment (`Cage` + `Chromium --kiosk`)

On a minimal Debian/Ubuntu industrial PC:

```bash
sudo apt-get update
sudo apt-get install -y python3-venv cage chromium curl

# Create dedicated kiosk user and install application under /opt/panelmate-hmi
sudo useradd -m -s /bin/bash -G video,input,render hmi
sudo cp -r . /opt/panelmate-hmi
sudo chmod +x /opt/panelmate-hmi/deploy/launch-kiosk.sh
sudo chown -R hmi:hmi /opt/panelmate-hmi

# Install and enable systemd services
sudo cp /opt/panelmate-hmi/deploy/panelmate-hmi.service /etc/systemd/system/
sudo cp /opt/panelmate-hmi/deploy/panelmate-kiosk.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now panelmate-hmi.service
sudo systemctl enable --now panelmate-kiosk.service
```

## Running Tests

```bash
.venv/bin/pytest -v
```
