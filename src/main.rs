//! PanelMate Open HMI — Standalone Single-Executable Shop-Floor HMI Runtime & Setup Wizard.

mod config;
mod converter;
mod drivers;
mod engine;
mod json;
mod paths;
mod server;
mod window;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;

use converter::convert_input_bytes;
use drivers::compiled_dhrio_backend;
use paths::resolve_data_dir;
use server::{RunningServer, ServerContext};

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct CliOptions {
    host: Option<String>,
    port: Option<u16>,
    data_dir: Option<PathBuf>,
    open_setup: bool,
    kiosk: bool,
    read_only: Option<bool>,
    no_browser: bool,
    convert_args: Option<(PathBuf, PathBuf)>,
    show_help: bool,
    show_version: bool,
}

fn parse_cli_args() -> Result<CliOptions, String> {
    let mut opts = CliOptions {
        host: None,
        port: None,
        data_dir: None,
        open_setup: false,
        kiosk: false,
        read_only: None,
        no_browser: false,
        convert_args: None,
        show_help: false,
        show_version: false,
    };

    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => opts.show_help = true,
            "-V" | "--version" => opts.show_version = true,
            "--setup" => opts.open_setup = true,
            "--kiosk" => opts.kiosk = true,
            "--read-only" => opts.read_only = Some(true),
            "--no-browser" => opts.no_browser = true,
            "--host" => {
                i += 1;
                opts.host = Some(
                    args.get(i)
                        .ok_or_else(|| "--host requires a value".to_string())?
                        .clone(),
                );
            }
            "--port" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--port requires a port number".to_string())?;
                opts.port = Some(
                    raw.parse::<u16>()
                        .map_err(|_| format!("Invalid port '{}'", raw))?,
                );
            }
            "--data-dir" => {
                i += 1;
                opts.data_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| "--data-dir requires a path".to_string())?,
                ));
            }
            "--convert" => {
                let inp = args
                    .get(i + 1)
                    .ok_or_else(|| "--convert requires <input_report.txt> <output_project.json>".to_string())?;
                let out = args
                    .get(i + 2)
                    .ok_or_else(|| "--convert requires <input_report.txt> <output_project.json>".to_string())?;
                opts.convert_args = Some((PathBuf::from(inp), PathBuf::from(out)));
                i += 2;
            }
            other => {
                return Err(format!("Unknown argument '{}'. Run with --help for usage.", other));
            }
        }
        i += 1;
    }
    Ok(opts)
}

fn print_help() {
    println!(
        "PanelMate Open HMI v{} (Rust Engine, DHRIO backend: {})\n\n\
USAGE:\n  PanelMateHMI [OPTIONS]\n\n\
OPTIONS:\n  \
  --port <PORT>                HTTP/WebSocket port (default: 8000, auto-picks free port if busy)\n  \
  --host <ADDR>                Bind address (default: 127.0.0.1; use 0.0.0.0 for LAN access)\n  \
  --data-dir <PATH>            Override portable data directory (default: <exe_dir>/data)\n  \
  --setup                      Launch directly into the Setup Wizard & Communication screen\n  \
  --kiosk                      Open desktop window in borderless fullscreen kiosk mode\n  \
  --read-only                  Force Read-Only Shadow Mode (blocks all PLC writes)\n  \
  --no-browser                 Run embedded HMI server headlessly without opening a window\n  \
  --convert <IN> <OUT>         Convert a PanelMate .txt report to project.json and exit\n  \
  -V, --version                Print version info\n  \
  -h, --help                   Show this help message",
        VERSION,
        compiled_dhrio_backend()
    );
}

fn main() {
    let opts = match parse_cli_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Error: {}", e);
            process::exit(2);
        }
    };

    if opts.show_help {
        print_help();
        return;
    }
    if opts.show_version {
        println!("PanelMateHMI {} (dhrio={})", VERSION, compiled_dhrio_backend());
        return;
    }

    // Standalone CLI report conversion mode
    if let Some((inp, out)) = opts.convert_args {
        let bytes = match fs::read(&inp) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("Failed to read {}: {}", inp.display(), e);
                process::exit(1);
            }
        };
        let conv = match convert_input_bytes(&bytes) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Conversion failed: {}", e);
                process::exit(1);
            }
        };
        if let Some(parent) = out.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let json_out = conv.project.to_json().to_pretty_string();
        if let Err(e) = fs::write(&out, json_out.as_bytes()) {
            eprintln!("Failed to write {}: {}", out.display(), e);
            process::exit(1);
        }
        println!(
            "Converted '{}' -> '{}' ({} pages, {} templates, {} messages, {} tags)",
            inp.display(),
            out.display(),
            conv.project.pages.len(),
            conv.project.total_templates(),
            conv.project.messages.len(),
            conv.project.unique_tags().len()
        );
        return;
    }

    let data_dir = resolve_data_dir(opts.data_dir.as_deref());
    let config_path = env::var("HMI_CONFIG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| data_dir.join("config.json"));

    let ctx = match ServerContext::initialize(data_dir.clone(), config_path.clone(), opts.read_only) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[PanelMateHMI] Startup failed: {}", e);
            process::exit(1);
        }
    };

    let rt_init = ctx.current();
    let host = opts
        .host
        .unwrap_or_else(|| rt_init.config.server.host.clone());
    let port = opts.port.unwrap_or(rt_init.config.server.port);
    let kiosk = opts.kiosk || rt_init.config.kiosk_fullscreen;
    let start_setup = opts.open_setup || rt_init.setup_required;

    let server = match RunningServer::start(ctx, &host, port) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[PanelMateHMI] Failed to bind server: {}", e);
            process::exit(1);
        }
    };

    let connect_host = if host == "0.0.0.0" { "127.0.0.1" } else { host.as_str() };
    let base_url = format!("http://{}:{}", connect_host, server.port);
    let target_url = if start_setup {
        format!("{}/setup", base_url)
    } else {
        base_url.clone()
    };

    println!("[PanelMateHMI] v{} running at {}", VERSION, base_url);
    println!("[PanelMateHMI] Portable data dir: {}", data_dir.display());
    println!(
        "[PanelMateHMI] DHRIO backend: {} | Read-Only Shadow Mode: {}",
        compiled_dhrio_backend(),
        if rt_init.config.read_only { "ON" } else { "OFF" }
    );

    if opts.no_browser {
        println!("[PanelMateHMI] Headless mode (--no-browser). Open {} in a browser.", target_url);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    } else {
        let ctx_close = std::sync::Arc::clone(&server.ctx);
        let on_close = std::sync::Arc::new(move || {
            println!("[PanelMateHMI] Window closed; releasing holds and shutting down cleanly...");
            ctx_close.shutdown();
        });
        window::open_hmi_window(&target_url, kiosk, on_close);
        server.stop();
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::json::JsonValue;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn http_request(
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, String) {
        let mut s = TcpStream::connect(format!("127.0.0.1:{}", port)).unwrap();
        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: {}\r\nConnection: close\r\n",
            method,
            path,
            port,
            body.len()
        );
        for (k, v) in headers {
            req.push_str(&format!("{}: {}\r\n", k, v));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).unwrap();
        if !body.is_empty() {
            s.write_all(body).unwrap();
        }
        s.flush().unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).unwrap();
        let text = String::from_utf8_lossy(&raw).to_string();
        let status: u16 = text
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        let body_out = text
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_string())
            .unwrap_or_default();
        (status, body_out)
    }

    #[test]
    fn end_to_end_setup_wizard_pin_convert_and_hot_reload() {
        let dir = env::temp_dir().join(format!("panelmate_hmi_e2e_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");

        let ctx = ServerContext::initialize(dir.clone(), cfg_path.clone(), None).unwrap();
        let srv = RunningServer::start(ctx, "127.0.0.1", 0).unwrap();
        let port = srv.port;

        // 1. First run enters setup_required = true without crashing
        let (st, body) = http_request(port, "GET", "/api/setup/state", &[], &[]);
        assert_eq!(st, 200);
        let state_json = JsonValue::parse(&body).unwrap();
        assert_eq!(state_json.get_bool("setup_required"), Some(true));
        assert_eq!(state_json.get_bool("pin_required"), Some(false));

        // 2. Embedded /setup HTML is served directly from binary
        let (st_html, html_body) = http_request(port, "GET", "/setup", &[], &[]);
        assert_eq!(st_html, 200);
        assert!(html_body.contains("Configuration Wizard"));

        // 3. Upload a synthetic PanelMate .txt report to /api/setup/convert
        let report = "\
                                                                                  Configuration Information
   Configuration Name: DEMO_STATION.PPS
   Startup Page: 0

   PLC Name and Port Table
             Device: Allen-Bradley Data Highway Plus Local Id: 11
   PLC Name:      Name          Model      Remote Id  Port
             PLC1           PLC5/60        2      I/O     N/A
             PLC2           SLC5/04        21     I/O     N/A

   Default PLC Name: PLC1

   Directory of Selected Configuration Pages
       0 None                Main Screen                            No       No        None

   Message Library
      10 Screen  Normal        7       4 FAULT ACTIVE

                                          0 - Main Screen
   Template Data
   Variable-Sized Control Button Template(s)
   Visual Order: 1          X Origin: 10     Y Origin: 410    X Size: 120    Y Size: 48
   Lens Color: 2
   Control Type: Normally Open, Momentary     Reference: [PLC1,B3:0/1]
   Static Graphic Data
   Rectangle Element(s)
       0    0    0  640  464    1    1  112
   Text Element(s)
       5   20  424  No  No  Normal  0  255  START
";
        let (st_conv, conv_body) =
            http_request(port, "POST", "/api/setup/convert", &[], report.as_bytes());
        assert_eq!(st_conv, 200);
        let conv_json = JsonValue::parse(&conv_body).unwrap();
        assert_eq!(conv_json.get_bool("ok"), Some(true));
        assert_eq!(conv_json.get("summary").unwrap().get_i64("pages"), Some(1));
        assert_eq!(
            conv_json.get("comm_hints").unwrap().get_str("default_plc"),
            Some("PLC1")
        );

        // 4. Test mock comms in read-only mode
        let mock_cfg = r#"{"read_only":true,"driver":{"type":"mock","mock":{"simulate_process":true}}}"#;
        let (st_test, test_body) =
            http_request(port, "POST", "/api/setup/test-comms", &[], mock_cfg.as_bytes());
        assert_eq!(st_test, 200);
        assert_eq!(JsonValue::parse(&test_body).unwrap().get_bool("ok"), Some(true));

        // 5. Apply config with Supervisor PIN = "9876" and hot-reload runtime
        let apply_cfg = r#"{"read_only":true,"setup_pin":"9876","driver":{"type":"mock","mock":{"simulate_process":true}}}"#;
        let (st_apply, apply_body) =
            http_request(port, "POST", "/api/setup/apply", &[], apply_cfg.as_bytes());
        assert_eq!(st_apply, 200);
        assert_eq!(JsonValue::parse(&apply_body).unwrap().get_bool("ok"), Some(true));

        // 6. Verify hot-reloaded runtime flipped setup_required -> false and serves project
        let (st_h, health_body) = http_request(port, "GET", "/api/health", &[], &[]);
        assert_eq!(st_h, 200);
        let h_json = JsonValue::parse(&health_body).unwrap();
        assert_eq!(h_json.get_bool("setup_required"), Some(false));
        assert_eq!(h_json.get_bool("read_only"), Some(true));
        assert_eq!(h_json.get_bool("comms_ok"), Some(true));

        // 7. Verify Supervisor PIN blocks unauthorized changes and accepts valid PIN
        let (st_unauth, _) =
            http_request(port, "POST", "/api/setup/apply", &[], apply_cfg.as_bytes());
        assert_eq!(st_unauth, 403);
        let (st_auth, _) = http_request(
            port,
            "POST",
            "/api/setup/apply",
            &[("X-Setup-Pin", "9876")],
            apply_cfg.as_bytes(),
        );
        assert_eq!(st_auth, 200);

        srv.stop();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_to_end_web_editor_save_pin_and_backup_restore() {
        let dir = env::temp_dir().join(format!("panelmate_hmi_edit_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let cfg_json = r#"{"project_file":"project.json","read_only":true,"setup_pin":"4321","driver":{"type":"mock","mock":{"simulate_process":true}}}"#;
        fs::write(&cfg_path, cfg_json).unwrap();
        let sample_bytes = include_bytes!("../sample_project.json");
        fs::write(dir.join("project.json"), sample_bytes).unwrap();

        let ctx = ServerContext::initialize(dir.clone(), cfg_path, None).unwrap();
        let srv = RunningServer::start(ctx, "127.0.0.1", 0).unwrap();
        let port = srv.port;

        // 1. Embedded editor.js is served directly from binary
        let (st_js, js_body) = http_request(port, "GET", "/static/js/editor.js", &[], &[]);
        assert_eq!(st_js, 200);
        assert!(js_body.contains("export class HMIEditor"));

        // 2. Fetch project and mutate button label/color/tag + add expression alarm + message entry
        let (st_get, orig_body) = http_request(port, "GET", "/api/project", &[], &[]);
        assert_eq!(st_get, 200);
        let mut proj = JsonValue::parse(&orig_body).unwrap();
        let orig_name = proj
            .get("pages")
            .and_then(|p| p.as_array())
            .and_then(|a| a.first())
            .and_then(|p| p.get_str("title"))
            .unwrap()
            .to_string();
        if let JsonValue::Object(ref mut root) = proj {
            if let Some(JsonValue::Array(ref mut pages)) = root.get_mut("pages") {
                if let Some(JsonValue::Object(ref mut p0)) = pages.first_mut() {
                    p0.insert("title".to_string(), JsonValue::from("Edited Screen"));
                    p0.insert("background_color".to_string(), JsonValue::from("#123456"));
                    if let Some(JsonValue::Array(ref mut tpls)) = p0.get_mut("templates") {
                        tpls.push(JsonValue::from_pairs([
                            ("id", JsonValue::from("custom_btn_1")),
                            ("type", JsonValue::from("control_button")),
                            ("name", JsonValue::from("CUSTOM START")),
                            ("x", JsonValue::Int(0)),
                            ("y", JsonValue::Int(0)),
                            ("w", JsonValue::Int(3)),
                            ("h", JsonValue::Int(1)),
                            ("z_index", JsonValue::Int(50)),
                            ("tags", JsonValue::Array(vec![])),
                            ("value_expression", JsonValue::Null),
                            (
                                "states",
                                JsonValue::Array(vec![JsonValue::from_pairs([
                                    ("expression", JsonValue::from("true")),
                                    ("label", JsonValue::from("CUSTOM START")),
                                    ("message_id", JsonValue::Null),
                                    ("fg", JsonValue::from("#ffffff")),
                                    ("bg", JsonValue::from("#dc2626")),
                                    ("blink", JsonValue::Bool(false)),
                                ])]),
                            ),
                            (
                                "action",
                                JsonValue::from_pairs([
                                    ("type", JsonValue::from("TOGGLE")),
                                    ("address", JsonValue::from("N7:55/0")),
                                    ("value", JsonValue::Int(1)),
                                    ("press_value", JsonValue::Int(1)),
                                    ("release_value", JsonValue::Int(0)),
                                    ("target_page", JsonValue::Null),
                                    ("confirm", JsonValue::Bool(false)),
                                ]),
                            ),
                            ("options", JsonValue::object()),
                        ]));
                    }
                }
            }
            if let Some(JsonValue::Array(ref mut alarms)) = root.get_mut("alarms") {
                alarms.push(JsonValue::from_pairs([
                    ("id", JsonValue::from("ALM_EDIT_1")),
                    ("code", JsonValue::Int(999)),
                    ("priority", JsonValue::from("critical")),
                    ("expression", JsonValue::from("N7:77 == 1")),
                    ("message_id", JsonValue::Null),
                    ("text", JsonValue::from("EDITED ALARM")),
                    ("tags", JsonValue::Array(vec![])),
                ]));
            }
            if let Some(JsonValue::Object(ref mut msgs)) = root.get_mut("messages") {
                msgs.insert("999".to_string(), JsonValue::from("EDITED MSG TEXT"));
            }
            if let Some(JsonValue::Object(ref mut styles)) = root.get_mut("message_styles") {
                styles.insert(
                    "999".to_string(),
                    JsonValue::from_pairs([
                        ("bg", JsonValue::from("#dc2626")),
                        ("fg", JsonValue::from("#facc15")),
                    ]),
                );
            }
            if let Some(JsonValue::Object(ref mut addrs)) = root.get_mut("message_addresses") {
                addrs.insert("999".to_string(), JsonValue::from("b353/223"));
            }
        }
        let edited_json = proj.to_json_string();

        // 3. Unauthorized POST /api/project returns 403
        let (st_unauth, _) = http_request(
            port,
            "POST",
            "/api/project",
            &[("Content-Type", "application/json")],
            edited_json.as_bytes(),
        );
        assert_eq!(st_unauth, 403);

        // 4. Authorized POST /api/project succeeds, backs up project.backup.json, and hot-reloads
        let (st_save, save_body) = http_request(
            port,
            "POST",
            "/api/project",
            &[("Content-Type", "application/json"), ("X-Setup-Pin", "4321")],
            edited_json.as_bytes(),
        );
        assert_eq!(st_save, 200);
        let save_json = JsonValue::parse(&save_body).unwrap();
        assert_eq!(save_json.get_bool("ok"), Some(true));
        assert_eq!(save_json.get_bool("has_project_backup"), Some(true));
        assert!(dir.join("project.backup.json").exists());

        // 5. Confirm persisted changes & newly extracted alarm tag in polled_tags
        let (st_get2, body2) = http_request(port, "GET", "/api/project", &[], &[]);
        assert_eq!(st_get2, 200);
        let saved_proj = JsonValue::parse(&body2).unwrap();
        let saved_p0 = saved_proj.get("pages").unwrap().as_array().unwrap()[0].clone();
        assert_eq!(saved_p0.get_str("title"), Some("Edited Screen"));
        assert_eq!(saved_p0.get_str("background_color"), Some("#123456"));
        assert_eq!(
            saved_proj.get("messages").unwrap().get_str("999"),
            Some("EDITED MSG TEXT")
        );
        assert_eq!(
            saved_proj.get("message_addresses").unwrap().get_str("999"),
            Some("B353/223")
        );

        std::thread::sleep(std::time::Duration::from_millis(80));
        let (st_h, h_body) = http_request(port, "GET", "/api/health", &[], &[]);
        assert_eq!(st_h, 200);
        let h_json = JsonValue::parse(&h_body).unwrap();
        let polled = h_json.get("polled_tags").unwrap().as_array().unwrap();
        assert!(
            polled.iter().any(|v| v.as_str() == Some("N7:77")),
            "expected newly added alarm tag N7:77 to be polled after live hot-reload"
        );

        // 6. Restore backup returns original project cleanly
        let (st_rst, rst_body) = http_request(
            port,
            "POST",
            "/api/project/restore-backup",
            &[("X-Setup-Pin", "4321")],
            &[],
        );
        assert_eq!(st_rst, 200);
        assert_eq!(JsonValue::parse(&rst_body).unwrap().get_bool("ok"), Some(true));
        let (_, body3) = http_request(port, "GET", "/api/project", &[], &[]);
        let restored = JsonValue::parse(&body3).unwrap();
        let restored_title = restored
            .get("pages")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .get_str("title")
            .unwrap();
        assert_eq!(restored_title, orig_name);

        srv.stop();
        let _ = fs::remove_dir_all(&dir);
    }
}
