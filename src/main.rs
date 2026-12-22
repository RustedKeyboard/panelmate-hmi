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
}
