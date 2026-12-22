//! Multi-threaded HTTP/1.1 + WebSocket HMI backend server with built-in Setup Wizard API
//! and zero-downtime live runtime hot-reload.

pub mod assets;
pub mod ws;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::config::{load_config, save_config, RuntimeConfig};
use crate::converter::convert_input_bytes;
use crate::converter::schema::{ProjectSchema, TemplateDef};
use crate::drivers::{compiled_dhrio_backend, create_driver, PlcDriver};
use crate::engine::logger::HmiLogger;
use crate::engine::poller::DemandPoller;
use crate::engine::watchdog::{ForceReleaseCallback, MomentaryWatchdog};
use crate::json::JsonValue;
use crate::paths::resolve_relative;
use crate::server::assets::lookup_static_asset;
use crate::server::ws::{compute_accept_key, read_ws_message, WsMessage, WsWriter};

static NEXT_CLIENT_ID: AtomicU64 = AtomicU64::new(1);

pub struct ActiveRuntime {
    pub config: RuntimeConfig,
    pub project: Arc<ProjectSchema>,
    pub driver: Arc<dyn PlcDriver>,
    pub logger: Arc<HmiLogger>,
    pub poller: Arc<DemandPoller>,
    pub watchdog: Arc<MomentaryWatchdog>,
    pub setup_required: bool,
}

impl ActiveRuntime {
    pub fn find_template(&self, page_id: &str, template_id: &str) -> Option<&TemplateDef> {
        if let Some(page) = self.project.get_page(page_id) {
            if let Some(tpl) = page.templates.iter().find(|t| t.id == template_id) {
                return Some(tpl);
            }
        }
        for page in &self.project.pages {
            if let Some(tpl) = page.templates.iter().find(|t| t.id == template_id) {
                return Some(tpl);
            }
        }
        None
    }

    pub fn shutdown(&self) {
        self.watchdog.stop();
        self.poller.stop();
        self.driver.disconnect();
    }
}

pub struct ServerContext {
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub runtime: RwLock<Arc<ActiveRuntime>>,
    pub staged_project: Mutex<Option<ProjectSchema>>,
    pub running: AtomicBool,
}

impl ServerContext {
    pub fn initialize(
        data_dir: PathBuf,
        config_path: PathBuf,
        force_read_only: Option<bool>,
    ) -> Result<Arc<Self>, String> {
        let mut cfg = load_config(&config_path)?;
        if let Some(ro) = force_read_only {
            cfg.read_only = ro;
        }
        let active = build_active_runtime(cfg, &data_dir, None)?;
        Ok(Arc::new(Self {
            data_dir,
            config_path,
            runtime: RwLock::new(active),
            staged_project: Mutex::new(None),
            running: AtomicBool::new(true),
        }))
    }

    pub fn current(&self) -> Arc<ActiveRuntime> {
        Arc::clone(&self.runtime.read().unwrap())
    }

    pub fn backup_project_path(&self) -> PathBuf {
        self.data_dir.join("project.backup.json")
    }

    pub fn has_project_backup(&self) -> bool {
        self.backup_project_path().exists()
    }

    pub fn reload(&self, new_cfg: RuntimeConfig, project_override: Option<ProjectSchema>) -> Result<(), String> {
        let old = self.current();
        let new_rt = build_active_runtime(new_cfg, &self.data_dir, project_override)?;
        {
            let mut slot = self.runtime.write().unwrap();
            *slot = new_rt;
        }
        // Notify existing HMI browser tabs to reload seamlessly, then cleanly shut down old runtime
        old.poller.broadcast_raw(r#"{"type":"reload"}"#);
        old.shutdown();
        Ok(())
    }

    /// Persist an edited `ProjectSchema` to `project.json` (with rolling `project.backup.json`)
    /// and hot-swap `DemandPoller` + `MomentaryWatchdog` while keeping the live PLC driver connected.
    pub fn save_and_reload_project(
        &self,
        mut new_project: ProjectSchema,
        create_backup: bool,
    ) -> Result<(), String> {
        if new_project.pages.is_empty() {
            return Err("Project must contain at least one page.".to_string());
        }
        new_project.sync_extracted_tags()?;
        if !new_project
            .pages
            .iter()
            .any(|p| p.id == new_project.metadata.default_page_id)
        {
            new_project.metadata.default_page_id = new_project.pages[0].id.clone();
        }
        fs::create_dir_all(&self.data_dir)
            .map_err(|e| format!("Failed to create data dir {}: {}", self.data_dir.display(), e))?;

        let old = self.current();
        let project_path = self.data_dir.join("project.json");
        if create_backup {
            let old_proj_path = resolve_relative(&old.config.project_file, &self.data_dir);
            let bak_path = self.backup_project_path();
            if old_proj_path.exists() {
                let _ = fs::copy(&old_proj_path, &bak_path);
            } else if !old.setup_required && !old.project.pages.is_empty() {
                let _ = fs::write(&bak_path, old.project.to_json().to_pretty_string().as_bytes());
            }
        }

        let tmp = self.data_dir.join("project.json.tmp");
        let json_text = new_project.to_json().to_pretty_string();
        fs::write(&tmp, json_text.as_bytes())
            .map_err(|e| format!("Failed writing {}: {}", tmp.display(), e))?;
        #[cfg(target_os = "windows")]
        if project_path.exists() {
            let _ = fs::remove_file(&project_path);
        }
        fs::rename(&tmp, &project_path)
            .map_err(|e| format!("Failed saving {}: {}", project_path.display(), e))?;

        let mut new_cfg = old.config.clone();
        if new_cfg.project_file != "project.json" {
            new_cfg.project_file = "project.json".to_string();
            let _ = save_config(&new_cfg, &self.config_path);
        }

        if old.setup_required {
            return self.reload(new_cfg, Some(new_project));
        }

        // Zero-disconnect swap: keep existing live PlcDriver connection & cached RawTag handles open.
        let driver = Arc::clone(&old.driver);
        let logger = Arc::clone(&old.logger);
        let project = Arc::new(new_project);
        let poller = Arc::new(
            DemandPoller::new(
                Arc::clone(&project),
                Arc::clone(&driver),
                Arc::clone(&logger),
                new_cfg.polling.interval_ms,
                new_cfg.polling.reconnect_delay_ms,
            )
            .with_page_registers(
                new_cfg.page_change_to_plc.as_deref(),
                new_cfg.page_change_from_plc.as_deref(),
            ),
        );

        let poller_weak = Arc::downgrade(&poller);
        let on_force_release: ForceReleaseCallback = Arc::new(move |cid, addr, detail| {
            if let Some(p) = poller_weak.upgrade() {
                let msg = JsonValue::from_pairs([
                    ("type", JsonValue::from("watchdog_release")),
                    ("address", JsonValue::from(addr)),
                    ("detail", JsonValue::from(detail)),
                ])
                .to_json_string();
                p.send_to_client(cid, &msg);
            }
        });

        let watchdog = Arc::new(MomentaryWatchdog::new(
            Arc::clone(&driver),
            Arc::clone(&logger),
            new_cfg.watchdog.momentary_timeout_ms,
            new_cfg.watchdog.check_interval_ms,
            Some(on_force_release),
        ));

        poller.trigger_poll();
        poller.start();
        watchdog.start();

        {
            let mut slot = self.runtime.write().unwrap();
            *slot = Arc::new(ActiveRuntime {
                config: new_cfg,
                project,
                driver,
                logger,
                poller,
                watchdog,
                setup_required: false,
            });
        }

        // Broadcast before stopping old poller so clients reconnect seamlessly to the new runtime.
        old.poller.broadcast_raw(r#"{"type":"project_reload"}"#);
        old.watchdog.stop();
        old.poller.stop();
        Ok(())
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.current().shutdown();
    }
}

fn build_active_runtime(
    cfg: RuntimeConfig,
    data_dir: &PathBuf,
    project_override: Option<ProjectSchema>,
) -> Result<Arc<ActiveRuntime>, String> {
    let project_path = resolve_relative(&cfg.project_file, data_dir);
    let log_path = resolve_relative(&cfg.database_path, data_dir);

    let (project, setup_required) = if let Some(p) = project_override {
        (Arc::new(p), false)
    } else if project_path.exists() {
        let bytes = fs::read(&project_path)
            .map_err(|e| format!("Failed to read project {}: {}", project_path.display(), e))?;
        match convert_input_bytes(&bytes) {
            Ok(conv) if !conv.project.pages.is_empty() => (Arc::new(conv.project), false),
            _ => (Arc::new(ProjectSchema::default()), true),
        }
    } else {
        (Arc::new(ProjectSchema::default()), true)
    };

    let logger = Arc::new(HmiLogger::new(&log_path));
    logger.initialize();

    let driver: Arc<dyn PlcDriver> = if setup_required {
        Arc::new(crate::drivers::mock::MockDriver::new(false, true))
    } else {
        create_driver(&cfg.driver, cfg.read_only).unwrap_or_else(|err| {
            logger.log_comms_event(&cfg.driver.driver_type, "DRIVER_INIT_ERROR", &err);
            Arc::new(crate::drivers::mock::MockDriver::new(false, cfg.read_only))
        })
    };

    if let Err(err) = driver.connect() {
        logger.log_comms_event(driver.driver_name(), "CONNECT_FAILED", &err);
    }

    let poller = Arc::new(
        DemandPoller::new(
            Arc::clone(&project),
            Arc::clone(&driver),
            Arc::clone(&logger),
            cfg.polling.interval_ms,
            cfg.polling.reconnect_delay_ms,
        )
        .with_page_registers(
            cfg.page_change_to_plc.as_deref(),
            cfg.page_change_from_plc.as_deref(),
        ),
    );

    let poller_weak = Arc::downgrade(&poller);
    let on_force_release: ForceReleaseCallback = Arc::new(move |cid, addr, detail| {
        if let Some(p) = poller_weak.upgrade() {
            let msg = JsonValue::from_pairs([
                ("type", JsonValue::from("watchdog_release")),
                ("address", JsonValue::from(addr)),
                ("detail", JsonValue::from(detail)),
            ])
            .to_json_string();
            p.send_to_client(cid, &msg);
        }
    });

    let watchdog = Arc::new(MomentaryWatchdog::new(
        Arc::clone(&driver),
        Arc::clone(&logger),
        cfg.watchdog.momentary_timeout_ms,
        cfg.watchdog.check_interval_ms,
        Some(on_force_release),
    ));

    poller.poll_once();
    poller.start();
    watchdog.start();

    Ok(Arc::new(ActiveRuntime {
        config: cfg,
        project,
        driver,
        logger,
        poller,
        watchdog,
        setup_required,
    }))
}

#[allow(dead_code)]
pub struct RunningServer {
    pub bound_addr: String,
    pub port: u16,
    pub ctx: Arc<ServerContext>,
    accept_thread: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub fn start(ctx: Arc<ServerContext>, host: &str, preferred_port: u16) -> Result<Self, String> {
        let listener = bind_listener(host, preferred_port)?;
        let local = listener
            .local_addr()
            .map_err(|e| format!("local_addr failed: {}", e))?;
        let port = local.port();
        let bound_addr = format!("{}:{}", local.ip(), port);
        let _ = listener.set_nonblocking(true);

        let ctx_bg = Arc::clone(&ctx);
        let handle = thread::Builder::new()
            .name("hmi-http-accept".to_string())
            .spawn(move || {
                while ctx_bg.running.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            let _ = stream.set_nonblocking(false);
                            let ctx_conn = Arc::clone(&ctx_bg);
                            let _ = thread::Builder::new()
                                .name("hmi-conn".to_string())
                                .spawn(move || handle_connection(stream, ctx_conn));
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(15));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn accept thread: {}", e))?;

        Ok(Self {
            bound_addr,
            port,
            ctx,
            accept_thread: Some(handle),
        })
    }

    pub fn stop(mut self) {
        self.ctx.shutdown();
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
    }
}

fn bind_listener(host: &str, preferred_port: u16) -> Result<TcpListener, String> {
    if let Ok(l) = TcpListener::bind(format!("{}:{}", host, preferred_port)) {
        return Ok(l);
    }
    // Auto-select an available port if preferred port is busy
    TcpListener::bind(format!("{}:0", host))
        .map_err(|e| format!("Failed to bind HTTP server on {}: {}", host, e))
}

struct HttpRequest {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn parse_query(raw_query: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        } else {
            map.insert(pair.to_string(), String::new());
        }
    }
    map
}

fn read_http_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).ok()? == 0 {
        return None;
    }
    let parts: Vec<&str> = req_line.trim().split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_uppercase();
    let full_target = parts[1];
    let (path, query) = match full_target.split_once('?') {
        Some((p, q)) => (p.to_string(), parse_query(q)),
        None => (full_target.to_string(), BTreeMap::new()),
    };

    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > 32 * 1024 * 1024 {
        return None;
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        return None;
    }

    Some(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn write_http_response(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, status: &str, value: &JsonValue) {
    let s = value.to_json_string();
    write_http_response(stream, status, "application/json; charset=utf-8", s.as_bytes());
}

fn check_setup_pin(rt: &ActiveRuntime, req: &HttpRequest) -> Result<(), JsonValue> {
    if rt.config.setup_pin.is_empty() {
        return Ok(());
    }
    let provided = req
        .headers
        .get("x-setup-pin")
        .map(String::as_str)
        .unwrap_or("")
        .trim();
    if provided == rt.config.setup_pin {
        Ok(())
    } else {
        Err(JsonValue::from_pairs([
            ("ok", JsonValue::Bool(false)),
            ("error", JsonValue::from("Supervisor PIN required or invalid.")),
        ]))
    }
}

fn handle_connection(mut stream: TcpStream, ctx: Arc<ServerContext>) {
    let req = match read_http_request(&mut stream) {
        Some(r) => r,
        None => return,
    };

    // WebSocket upgrade on `/ws`
    if req.path == "/ws"
        && req
            .headers
            .get("upgrade")
            .map(|v| v.eq_ignore_ascii_case("websocket"))
            .unwrap_or(false)
    {
        if let Some(key) = req.headers.get("sec-websocket-key") {
            let accept = compute_accept_key(key);
            let handshake = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                accept
            );
            if stream.write_all(handshake.as_bytes()).is_ok() && stream.flush().is_ok() {
                handle_websocket(stream, ctx);
            }
        }
        return;
    }

    // Static assets (embedded in the executable)
    if req.method == "GET" {
        if let Some(asset) = lookup_static_asset(&req.path) {
            write_http_response(&mut stream, "200 OK", asset.content_type, asset.bytes);
            return;
        }
    }

    let rt = ctx.current();

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/health") => {
            let (comms_ok, comms_reason, polled_tags, active_alarms) = rt.poller.comms_snapshot();
            let (page_to_plc, page_from_plc) = rt.poller.page_registers();
            let payload = JsonValue::from_pairs([
                ("status", JsonValue::from(if comms_ok { "ok" } else { "degraded" })),
                ("engine", JsonValue::from("rust")),
                ("dhrio_backend", JsonValue::from(compiled_dhrio_backend())),
                ("setup_required", JsonValue::Bool(rt.setup_required)),
                ("driver", rt.driver.get_status()),
                ("read_only", JsonValue::Bool(rt.config.read_only)),
                ("comms_ok", JsonValue::Bool(comms_ok)),
                ("comms_reason", JsonValue::String(comms_reason)),
                ("poll_ms", JsonValue::Int(rt.poller.last_poll_ms() as i64)),
                ("page_change_to_plc", JsonValue::from(page_to_plc)),
                ("page_change_from_plc", JsonValue::from(page_from_plc)),
                ("connected_clients", JsonValue::Int(rt.poller.connected_client_count() as i64)),
                ("polled_tags", JsonValue::from(polled_tags)),
                ("active_alarms", JsonValue::Int(active_alarms as i64)),
                ("active_momentary_holds", JsonValue::Array(rt.watchdog.active_holds())),
                (
                    "watchdog_timeout_ms",
                    JsonValue::Int(rt.config.watchdog.momentary_timeout_ms as i64),
                ),
            ]);
            write_json(&mut stream, "200 OK", &payload);
        }

        ("GET", "/api/project") => {
            write_json(&mut stream, "200 OK", &rt.project.to_json());
        }

        ("POST", "/api/project") => {
            if let Err(err_json) = check_setup_pin(&rt, &req) {
                write_json(&mut stream, "403 Forbidden", &err_json);
                return;
            }
            let body_str = String::from_utf8_lossy(&req.body);
            let parsed = match JsonValue::parse(&body_str) {
                Ok(v) => v,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(e)),
                        ]),
                    );
                    return;
                }
            };
            let proj = match ProjectSchema::from_json(&parsed) {
                Ok(p) => p,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(e)),
                        ]),
                    );
                    return;
                }
            };
            if let Err(e) = ctx.save_and_reload_project(proj, true) {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &JsonValue::from_pairs([
                        ("ok", JsonValue::Bool(false)),
                        ("error", JsonValue::String(e)),
                    ]),
                );
                return;
            }
            let updated = ctx.current();
            updated.logger.log_operator_action(
                "web-editor",
                None,
                None,
                "PROJECT_EDIT_SAVE",
                None,
                None,
                true,
                "Updated project.json from web editor",
            );
            write_json(
                &mut stream,
                "200 OK",
                &JsonValue::from_pairs([
                    ("ok", JsonValue::Bool(true)),
                    ("has_project_backup", JsonValue::Bool(ctx.has_project_backup())),
                    ("pages", JsonValue::Int(updated.project.pages.len() as i64)),
                    (
                        "templates",
                        JsonValue::Int(updated.project.total_templates() as i64),
                    ),
                    ("alarms", JsonValue::Int(updated.project.alarms.len() as i64)),
                    (
                        "messages",
                        JsonValue::Int(updated.project.messages.len() as i64),
                    ),
                ]),
            );
        }

        ("POST", "/api/project/restore-backup") => {
            if let Err(err_json) = check_setup_pin(&rt, &req) {
                write_json(&mut stream, "403 Forbidden", &err_json);
                return;
            }
            let bak_path = ctx.backup_project_path();
            if !bak_path.exists() {
                write_json(
                    &mut stream,
                    "404 Not Found",
                    &JsonValue::from_pairs([
                        ("ok", JsonValue::Bool(false)),
                        ("error", JsonValue::from("No project backup found.")),
                    ]),
                );
                return;
            }
            let raw = match fs::read_to_string(&bak_path) {
                Ok(s) => s,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(format!("Failed reading backup: {}", e))),
                        ]),
                    );
                    return;
                }
            };
            let parsed = match JsonValue::parse(&raw) {
                Ok(v) => v,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(e)),
                        ]),
                    );
                    return;
                }
            };
            let proj = match ProjectSchema::from_json(&parsed) {
                Ok(p) => p,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(e)),
                        ]),
                    );
                    return;
                }
            };
            if let Err(e) = ctx.save_and_reload_project(proj, false) {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &JsonValue::from_pairs([
                        ("ok", JsonValue::Bool(false)),
                        ("error", JsonValue::String(e)),
                    ]),
                );
                return;
            }
            let updated = ctx.current();
            updated.logger.log_operator_action(
                "web-editor",
                None,
                None,
                "PROJECT_RESTORE_BACKUP",
                None,
                None,
                true,
                "Restored project.backup.json",
            );
            write_json(
                &mut stream,
                "200 OK",
                &JsonValue::from_pairs([
                    ("ok", JsonValue::Bool(true)),
                    ("has_project_backup", JsonValue::Bool(ctx.has_project_backup())),
                ]),
            );
        }

        ("GET", "/api/logs/alarms") => {
            let limit = req
                .query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50)
                .clamp(1, 500);
            write_json(&mut stream, "200 OK", &JsonValue::Array(rt.logger.get_alarm_history(limit)));
        }

        ("GET", "/api/logs/comms") => {
            let limit = req
                .query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50)
                .clamp(1, 500);
            write_json(&mut stream, "200 OK", &JsonValue::Array(rt.logger.get_comms_faults(limit)));
        }

        ("GET", "/api/logs/actions") => {
            let limit = req
                .query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(50)
                .clamp(1, 500);
            write_json(&mut stream, "200 OK", &JsonValue::Array(rt.logger.get_operator_actions(limit)));
        }

        ("POST", "/api/alarms/ack") => {
            let alarm_id = req.query.get("alarm_id").map(String::as_str);
            let operator = req
                .query
                .get("operator")
                .map(String::as_str)
                .unwrap_or("operator");
            let count = rt.poller.acknowledge_alarm(alarm_id, operator);
            rt.poller.poll_once();
            write_json(
                &mut stream,
                "200 OK",
                &JsonValue::from_pairs([("acknowledged", JsonValue::Int(count as i64))]),
            );
        }

        ("POST", "/api/mock/fault") => {
            let body_str = String::from_utf8_lossy(&req.body);
            let parsed = JsonValue::parse(&body_str).unwrap_or_else(|_| JsonValue::object());
            let disconnected = parsed.get_bool("disconnected").unwrap_or(false);
            let reason = parsed
                .get_str("reason")
                .unwrap_or("Simulated PLC link loss");
            match rt.driver.set_fault_mode(disconnected, reason) {
                Ok(_) => {
                    rt.poller.poll_once();
                    write_json(
                        &mut stream,
                        "200 OK",
                        &JsonValue::from_pairs([
                            ("disconnected", JsonValue::Bool(disconnected)),
                            ("reason", JsonValue::from(reason)),
                        ]),
                    );
                }
                Err(err) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([("detail", JsonValue::from(err.as_str()))]),
                    );
                }
            }
        }

        ("POST", "/api/mock/write") => {
            if rt.driver.driver_name() != "mock" {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &JsonValue::from_pairs([(
                        "detail",
                        JsonValue::from("Direct simulator write is only available in mock driver mode."),
                    )]),
                );
                return;
            }
            let body_str = String::from_utf8_lossy(&req.body);
            let parsed = JsonValue::parse(&body_str).unwrap_or_else(|_| JsonValue::object());
            let addr = parsed.get_str("address").unwrap_or("").trim().to_uppercase();
            let val = parsed.get("value").cloned().unwrap_or(JsonValue::Int(0));
            match rt.driver.write(&addr, &val) {
                Ok(ok) => {
                    rt.poller.poll_once();
                    write_json(
                        &mut stream,
                        "200 OK",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(ok)),
                            ("address", JsonValue::String(addr)),
                            ("value", val),
                        ]),
                    );
                }
                Err(err) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([("detail", JsonValue::from(err.as_str()))]),
                    );
                }
            }
        }

        // ---------------- Setup Wizard & Communication Settings API ----------------
        ("GET", "/api/setup/state") => {
            let proj_summary = JsonValue::from_pairs([
                ("name", JsonValue::from(rt.project.metadata.name.as_str())),
                ("pages", JsonValue::Int(rt.project.pages.len() as i64)),
                ("templates", JsonValue::Int(rt.project.total_templates() as i64)),
                ("messages", JsonValue::Int(rt.project.messages.len() as i64)),
                ("unique_tags", JsonValue::Int(rt.project.unique_tags().len() as i64)),
                (
                    "page_change_to_plc",
                    JsonValue::from(rt.project.metadata.page_change_to_plc.clone()),
                ),
                (
                    "page_change_from_plc",
                    JsonValue::from(rt.project.metadata.page_change_from_plc.clone()),
                ),
            ]);
            let resp = JsonValue::from_pairs([
                ("setup_required", JsonValue::Bool(rt.setup_required)),
                ("pin_required", JsonValue::Bool(!rt.config.setup_pin.is_empty())),
                ("has_project_backup", JsonValue::Bool(ctx.has_project_backup())),
                ("data_dir", JsonValue::from(ctx.data_dir.to_string_lossy().as_ref())),
                ("dhrio_backend", JsonValue::from(compiled_dhrio_backend())),
                ("config", rt.config.to_json(false)),
                ("project_summary", proj_summary),
            ]);
            write_json(&mut stream, "200 OK", &resp);
        }

        ("POST", "/api/setup/verify-pin") => {
            let body_str = String::from_utf8_lossy(&req.body);
            let parsed = JsonValue::parse(&body_str).unwrap_or_else(|_| JsonValue::object());
            let pin = parsed.get_str("pin").unwrap_or("").trim();
            let ok = rt.config.setup_pin.is_empty() || pin == rt.config.setup_pin;
            if ok {
                write_json(&mut stream, "200 OK", &JsonValue::from_pairs([("ok", JsonValue::Bool(true))]));
            } else {
                write_json(
                    &mut stream,
                    "403 Forbidden",
                    &JsonValue::from_pairs([
                        ("ok", JsonValue::Bool(false)),
                        ("error", JsonValue::from("Incorrect Supervisor PIN.")),
                    ]),
                );
            }
        }

        ("POST", "/api/setup/convert") => {
            if let Err(err_json) = check_setup_pin(&rt, &req) {
                write_json(&mut stream, "403 Forbidden", &err_json);
                return;
            }
            match convert_input_bytes(&req.body) {
                Ok(conv) => {
                    let summary = JsonValue::from_pairs([
                        ("name", JsonValue::from(conv.project.metadata.name.as_str())),
                        ("pages", JsonValue::Int(conv.project.pages.len() as i64)),
                        ("templates", JsonValue::Int(conv.project.total_templates() as i64)),
                        ("messages", JsonValue::Int(conv.project.messages.len() as i64)),
                        ("unique_tags", JsonValue::Int(conv.project.unique_tags().len() as i64)),
                        (
                            "page_change_to_plc",
                            JsonValue::from(conv.project.metadata.page_change_to_plc.clone()),
                        ),
                        (
                            "page_change_from_plc",
                            JsonValue::from(conv.project.metadata.page_change_from_plc.clone()),
                        ),
                    ]);
                    let hints_val = conv
                        .comm_hints
                        .as_ref()
                        .map(|h| h.to_json())
                        .unwrap_or(JsonValue::Null);
                    *ctx.staged_project.lock().unwrap() = Some(conv.project);
                    let resp = JsonValue::from_pairs([
                        ("ok", JsonValue::Bool(true)),
                        ("detected_format", JsonValue::String(conv.detected_format)),
                        ("summary", summary),
                        ("comm_hints", hints_val),
                    ]);
                    write_json(&mut stream, "200 OK", &resp);
                }
                Err(err) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(err)),
                        ]),
                    );
                }
            }
        }

        ("POST", "/api/setup/test-comms") => {
            if let Err(err_json) = check_setup_pin(&rt, &req) {
                write_json(&mut stream, "403 Forbidden", &err_json);
                return;
            }
            let body_str = String::from_utf8_lossy(&req.body);
            let parsed = match JsonValue::parse(&body_str) {
                Ok(v) => v,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([("ok", JsonValue::Bool(false)), ("error", JsonValue::String(e))]),
                    );
                    return;
                }
            };
            let temp_cfg = RuntimeConfig::from_json(&parsed);
            // Always force read_only=true when testing connections
            match create_driver(&temp_cfg.driver, true) {
                Ok(drv) => {
                    let routes: Vec<JsonValue> =
                        drv.test_routes().into_iter().map(|r| r.to_json()).collect();
                    let all_ok = routes.iter().all(|r| r.get_bool("ok").unwrap_or(false));
                    write_json(
                        &mut stream,
                        "200 OK",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(all_ok)),
                            ("routes", JsonValue::Array(routes)),
                        ]),
                    );
                }
                Err(err) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(err)),
                        ]),
                    );
                }
            }
        }

        ("POST", "/api/setup/apply") => {
            if let Err(err_json) = check_setup_pin(&rt, &req) {
                write_json(&mut stream, "403 Forbidden", &err_json);
                return;
            }
            let body_str = String::from_utf8_lossy(&req.body);
            let parsed = match JsonValue::parse(&body_str) {
                Ok(v) => v,
                Err(e) => {
                    write_json(
                        &mut stream,
                        "400 Bad Request",
                        &JsonValue::from_pairs([("ok", JsonValue::Bool(false)), ("error", JsonValue::String(e))]),
                    );
                    return;
                }
            };

            let mut new_cfg = RuntimeConfig::from_json(&parsed);
            // Preserve server host/port, project_file, database_path, and existing PIN unless explicitly provided
            new_cfg.server = rt.config.server.clone();
            new_cfg.project_file = "project.json".to_string();
            new_cfg.database_path = rt.config.database_path.clone();
            if parsed.get("setup_pin").is_none() {
                new_cfg.setup_pin = rt.config.setup_pin.clone();
            }

            // Persist staged project if a new report was converted in Step 1
            let staged = ctx.staged_project.lock().unwrap().take();
            let project_path = resolve_relative(&new_cfg.project_file, &ctx.data_dir);
            if let Some(ref proj) = staged {
                let _ = fs::create_dir_all(&ctx.data_dir);
                let tmp = project_path.with_extension("json.tmp");
                let json_text = proj.to_json().to_pretty_string();
                if let Err(e) = fs::write(&tmp, json_text.as_bytes()) {
                    write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(format!("Failed writing project.json: {}", e))),
                        ]),
                    );
                    return;
                }
                #[cfg(target_os = "windows")]
                if project_path.exists() {
                    let _ = fs::remove_file(&project_path);
                }
                if let Err(e) = fs::rename(&tmp, &project_path) {
                    write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &JsonValue::from_pairs([
                            ("ok", JsonValue::Bool(false)),
                            ("error", JsonValue::String(format!("Failed saving project.json: {}", e))),
                        ]),
                    );
                    return;
                }
            } else if !project_path.exists() {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &JsonValue::from_pairs([
                        ("ok", JsonValue::Bool(false)),
                        (
                            "error",
                            JsonValue::from("No project imported yet. Please upload a PanelMate .txt report or project.json in Step 1."),
                        ),
                    ]),
                );
                return;
            }

            if let Err(e) = save_config(&new_cfg, &ctx.config_path) {
                write_json(
                    &mut stream,
                    "500 Internal Server Error",
                    &JsonValue::from_pairs([("ok", JsonValue::Bool(false)), ("error", JsonValue::String(e))]),
                );
                return;
            }

            if let Err(e) = ctx.reload(new_cfg, staged) {
                write_json(
                    &mut stream,
                    "500 Internal Server Error",
                    &JsonValue::from_pairs([("ok", JsonValue::Bool(false)), ("error", JsonValue::String(e))]),
                );
                return;
            }

            write_json(&mut stream, "200 OK", &JsonValue::from_pairs([("ok", JsonValue::Bool(true))]));
        }

        _ => {
            write_http_response(&mut stream, "404 Not Found", "text/plain", b"Not Found");
        }
    }
}

fn handle_websocket(mut read_stream: TcpStream, ctx: Arc<ServerContext>) {
    let write_stream = match read_stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let _ = read_stream.set_read_timeout(None);
    let writer = WsWriter::new(write_stream);

    let rt = ctx.current();
    let cid_num = NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed);
    let client_id = format!("hmi-{:06x}", cid_num);
    let mut current_page = if !rt.project.metadata.default_page_id.is_empty() {
        rt.project.metadata.default_page_id.clone()
    } else {
        rt.project
            .pages
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_default()
    };

    let writer_cb = writer.clone();
    rt.poller.register_client(
        &client_id,
        &current_page,
        Arc::new(move |json_str: &str| writer_cb.send_text(json_str)),
    );

    // Send initial `welcome` message
    let welcome = JsonValue::from_pairs([
        ("type", JsonValue::from("welcome")),
        ("client_id", JsonValue::from(client_id.as_str())),
        ("driver_type", JsonValue::from(rt.driver.driver_name())),
        ("read_only", JsonValue::Bool(rt.config.read_only)),
        ("setup_required", JsonValue::Bool(rt.setup_required)),
        ("pin_required", JsonValue::Bool(!rt.config.setup_pin.is_empty())),
        ("has_project_backup", JsonValue::Bool(ctx.has_project_backup())),
        (
            "watchdog_timeout_ms",
            JsonValue::Int(rt.config.watchdog.momentary_timeout_ms as i64),
        ),
        ("project", rt.project.to_json()),
    ]);
    if !writer.send_text(&welcome.to_json_string()) {
        rt.poller.unregister_client(&client_id);
        return;
    }
    rt.poller.send_page_snapshot(&client_id, &current_page);
    rt.poller.trigger_poll();

    loop {
        match read_ws_message(&mut read_stream) {
            Ok(WsMessage::Ping(data)) => {
                if !writer.send_pong(&data) {
                    break;
                }
            }
            Ok(WsMessage::Close) | Err(_) => break,
            Ok(WsMessage::Text(text)) => {
                if let Some(synced_page) = rt.poller.client_page(&client_id) {
                    current_page = synced_page;
                }
                let msg = match JsonValue::parse(&text) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let msg_type = msg.get_str("type").unwrap_or("");
                match msg_type {
                    "subscribe_page" => {
                        let req_page = msg.get_str("page_id").unwrap_or("");
                        current_page = rt.poller.set_client_page(&client_id, req_page);
                        rt.poller.send_page_snapshot(&client_id, &current_page);
                        rt.poller.trigger_poll();
                    }
                    "action" => {
                        handle_discrete_action(&rt, &writer, &client_id, &mut current_page, &msg);
                    }
                    "momentary_press" => {
                        let (addr_opt, press_val, release_val, tpl_id) =
                            resolve_momentary_params(&rt, &current_page, &msg);
                        if rt.config.read_only {
                            let val_str = press_val.to_json_string();
                            rt.logger.log_operator_action(
                                &client_id,
                                Some(&current_page),
                                tpl_id.as_deref(),
                                "WRITE_BLOCKED_READ_ONLY",
                                addr_opt.as_deref(),
                                Some(&val_str),
                                false,
                                "Read-only shadow mode: PLC writes are disabled",
                            );
                            let ack = JsonValue::from_pairs([
                                ("type", JsonValue::from("action_ack")),
                                ("action", JsonValue::from("MOMENTARY_PRESS")),
                                ("address", JsonValue::from(addr_opt)),
                                ("ok", JsonValue::Bool(false)),
                                (
                                    "error",
                                    JsonValue::from("READ-ONLY SHADOW MODE: PLC writes are disabled"),
                                ),
                            ]);
                            let _ = writer.send_text(&ack.to_json_string());
                        } else if let Some(addr) = addr_opt {
                            let ok = rt.watchdog.press(
                                &client_id,
                                &addr,
                                press_val,
                                release_val,
                                Some(&current_page),
                                tpl_id.as_deref(),
                            );
                            let ack = JsonValue::from_pairs([
                                ("type", JsonValue::from("action_ack")),
                                ("action", JsonValue::from("MOMENTARY_PRESS")),
                                ("address", JsonValue::from(addr.as_str())),
                                ("ok", JsonValue::Bool(ok)),
                            ]);
                            let _ = writer.send_text(&ack.to_json_string());
                            rt.poller.trigger_poll();
                        }
                    }
                    "momentary_heartbeat" => {
                        let (addr_opt, _, _, _) = resolve_momentary_params(&rt, &current_page, &msg);
                        if let Some(addr) = addr_opt {
                            rt.watchdog.heartbeat(&client_id, &addr);
                        }
                    }
                    "momentary_release" => {
                        let (addr_opt, _, _, _) = resolve_momentary_params(&rt, &current_page, &msg);
                        if let Some(addr) = addr_opt {
                            let ok = rt.watchdog.release(&client_id, &addr, "operator_release");
                            let ack = JsonValue::from_pairs([
                                ("type", JsonValue::from("action_ack")),
                                ("action", JsonValue::from("MOMENTARY_RELEASE")),
                                ("address", JsonValue::from(addr.as_str())),
                                ("ok", JsonValue::Bool(ok)),
                            ]);
                            let _ = writer.send_text(&ack.to_json_string());
                            rt.poller.trigger_poll();
                        }
                    }
                    "ack_alarm" => {
                        let aid = msg.get_str("alarm_id");
                        let count = rt.poller.acknowledge_alarm(aid, &client_id);
                        let ack = JsonValue::from_pairs([
                            ("type", JsonValue::from("alarm_ack_result")),
                            ("acknowledged", JsonValue::Int(count as i64)),
                        ]);
                        let _ = writer.send_text(&ack.to_json_string());
                        rt.poller.send_page_snapshot(&client_id, &current_page);
                        rt.poller.trigger_poll();
                    }
                    "get_logs" => {
                        let limit = msg.get_i64("limit").unwrap_or(30).clamp(1, 200) as usize;
                        let resp = JsonValue::from_pairs([
                            ("type", JsonValue::from("logs_data")),
                            ("alarms", JsonValue::Array(rt.logger.get_alarm_history(limit))),
                            ("actions", JsonValue::Array(rt.logger.get_operator_actions(limit))),
                            ("comms", JsonValue::Array(rt.logger.get_comms_faults(limit))),
                        ]);
                        let _ = writer.send_text(&resp.to_json_string());
                    }
                    "mock_write" => {
                        if rt.driver.driver_name() == "mock" {
                            let addr = msg.get_str("address").unwrap_or("").trim().to_uppercase();
                            let val = msg.get("value").cloned().unwrap_or(JsonValue::Int(0));
                            let ok = rt.driver.write(&addr, &val).unwrap_or(false);
                            let vs = val.to_json_string();
                            rt.logger.log_operator_action(
                                &client_id,
                                Some(&current_page),
                                Some("mock_sim"),
                                "MOCK_WRITE",
                                Some(&addr),
                                Some(&vs),
                                ok,
                                "simulator",
                            );
                            rt.poller.trigger_poll();
                        }
                    }
                    "mock_fault" => {
                        if rt.driver.driver_name() == "mock" {
                            let disc = msg.get_bool("disconnected").unwrap_or(false);
                            let reason = msg.get_str("reason").unwrap_or("Simulated PLC link loss");
                            let _ = rt.driver.set_fault_mode(disc, reason);
                            rt.poller.trigger_poll();
                        }
                    }
                    "ping" => {
                        let (comms_ok, _, _, _) = rt.poller.comms_snapshot();
                        let pong = JsonValue::from_pairs([
                            ("type", JsonValue::from("pong")),
                            ("comms_ok", JsonValue::Bool(comms_ok)),
                        ]);
                        let _ = writer.send_text(&pong.to_json_string());
                    }
                    _ => {}
                }
            }
        }
    }

    // Critical fail-safe: immediately zero any held momentary bits on WS disconnect
    rt.watchdog.release_client(&client_id, "ws_disconnect");
    rt.poller.unregister_client(&client_id);
    writer.send_close();
}

fn resolve_momentary_params(
    rt: &ActiveRuntime,
    page_id: &str,
    msg: &JsonValue,
) -> (Option<String>, JsonValue, JsonValue, Option<String>) {
    let tpl_id = msg.get_str("template_id").map(str::to_string);
    if let Some(ref tid) = tpl_id {
        if let Some(tpl) = rt.find_template(page_id, tid) {
            if let Some(ref act) = tpl.action {
                if act.action_type == "MOMENTARY" {
                    if let Some(ref addr) = act.address {
                        return (
                            Some(addr.clone()),
                            act.press_value.clone(),
                            act.release_value.clone(),
                            Some(tpl.id.clone()),
                        );
                    }
                }
            }
        }
    }
    if let Some(addr) = msg.get_str("address") {
        let trimmed = addr.trim();
        if !trimmed.is_empty() {
            return (
                Some(trimmed.to_string()),
                msg.get("press_value").cloned().unwrap_or(JsonValue::Int(1)),
                msg.get("release_value").cloned().unwrap_or(JsonValue::Int(0)),
                tpl_id,
            );
        }
    }
    (None, JsonValue::Int(1), JsonValue::Int(0), tpl_id)
}

fn handle_discrete_action(
    rt: &ActiveRuntime,
    writer: &WsWriter,
    client_id: &str,
    current_page: &mut String,
    msg: &JsonValue,
) {
    let tpl_id = msg.get_str("template_id");
    let tpl = tpl_id.and_then(|tid| rt.find_template(current_page, tid));
    let action = tpl.and_then(|t| t.action.as_ref());

    let action_type = action
        .map(|a| a.action_type.clone())
        .unwrap_or_else(|| msg.get_str("action_type").unwrap_or("").to_uppercase());
    let address = action
        .and_then(|a| a.address.clone())
        .or_else(|| msg.get_str("address").map(str::to_string));

    if action_type == "GOTO_PAGE" {
        let target = action
            .and_then(|a| a.target_page.clone())
            .or_else(|| msg.get_str("target_page").map(str::to_string));
        if let Some(tgt) = target {
            let new_page = rt.poller.set_client_page(client_id, &tgt);
            rt.logger.log_operator_action(
                client_id,
                Some(current_page),
                tpl_id,
                "GOTO_PAGE",
                None,
                Some(&new_page),
                true,
                "page_nav",
            );
            *current_page = new_page.clone();
            let nav = JsonValue::from_pairs([
                ("type", JsonValue::from("navigate")),
                ("page_id", JsonValue::String(new_page.clone())),
            ]);
            let _ = writer.send_text(&nav.to_json_string());
            rt.poller.send_page_snapshot(client_id, &new_page);
            rt.poller.trigger_poll();
        }
        return;
    }

    let addr = match address {
        Some(a) if !a.trim().is_empty() => a.trim().to_uppercase(),
        _ => {
            let ack = JsonValue::from_pairs([
                ("type", JsonValue::from("action_ack")),
                ("action", JsonValue::String(action_type)),
                ("ok", JsonValue::Bool(false)),
                ("error", JsonValue::from("Missing address")),
            ]);
            let _ = writer.send_text(&ack.to_json_string());
            return;
        }
    };

    if rt.config.read_only {
        rt.logger.log_operator_action(
            client_id,
            Some(current_page),
            tpl_id,
            "WRITE_BLOCKED_READ_ONLY",
            Some(&addr),
            None,
            false,
            "Read-only shadow mode: PLC writes are disabled",
        );
        let ack = JsonValue::from_pairs([
            ("type", JsonValue::from("action_ack")),
            ("action", JsonValue::String(action_type)),
            ("template_id", JsonValue::from(tpl_id.map(str::to_string))),
            ("address", JsonValue::String(addr)),
            ("ok", JsonValue::Bool(false)),
            ("error", JsonValue::from("READ-ONLY SHADOW MODE: PLC writes are disabled")),
        ]);
        let _ = writer.send_text(&ack.to_json_string());
        return;
    }

    let write_val: JsonValue = match action_type.as_str() {
        "SET" => action
            .and_then(|a| a.value.clone())
            .or_else(|| msg.get("value").cloned())
            .unwrap_or(JsonValue::Int(1)),
        "RESET" => action
            .and_then(|a| a.value.clone())
            .or_else(|| msg.get("value").cloned())
            .unwrap_or(JsonValue::Int(0)),
        "TOGGLE" => {
            let cur = rt
                .poller
                .latest_value(&addr)
                .or_else(|| {
                    rt.driver
                        .read(&[addr.clone()])
                        .ok()
                        .and_then(|m| m.get(&addr).cloned())
                })
                .unwrap_or(JsonValue::Int(0));
            JsonValue::Int(if cur.is_truthy() { 0 } else { 1 })
        }
        _ => {
            let ack = JsonValue::from_pairs([
                ("type", JsonValue::from("action_ack")),
                ("action", JsonValue::String(action_type.clone())),
                ("ok", JsonValue::Bool(false)),
                ("error", JsonValue::String(format!("Unsupported action {}", action_type))),
            ]);
            let _ = writer.send_text(&ack.to_json_string());
            return;
        }
    };

    let (ok, detail) = match rt.driver.write(&addr, &write_val) {
        Ok(ok) => (ok, "ok".to_string()),
        Err(err) => (false, err),
    };
    let val_str = write_val.to_json_string();
    rt.logger.log_operator_action(
        client_id,
        Some(current_page),
        tpl_id,
        &action_type,
        Some(&addr),
        Some(&val_str),
        ok,
        &detail,
    );
    let ack = JsonValue::from_pairs([
        ("type", JsonValue::from("action_ack")),
        ("action", JsonValue::String(action_type)),
        ("template_id", JsonValue::from(tpl_id.map(str::to_string))),
        ("address", JsonValue::String(addr)),
        ("value", write_val),
        ("ok", JsonValue::Bool(ok)),
        (
            "error",
            if ok {
                JsonValue::Null
            } else {
                JsonValue::String(detail)
            },
        ),
    ]);
    let _ = writer.send_text(&ack.to_json_string());
    rt.poller.trigger_poll();
}
