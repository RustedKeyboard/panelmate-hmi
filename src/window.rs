//! Native desktop / kiosk window launcher.
//!
//! - On Windows compiled with `--features webview2`: opens a native Edge WebView2 desktop window
//!   (via `wry` + `tao`) with optional borderless fullscreen kiosk mode, automatically falling back
//!   to Microsoft Edge / Chrome `--app` mode if WebView2 Runtime is unavailable.
//! - On other builds / OSes: launches Microsoft Edge / Chrome / Chromium in `--app` mode
//!   (or default browser) and waits cleanly.

use std::process::Command;
use std::sync::Arc;

/// Open the HMI desktop window pointing to `url`. Calls `on_close` when the window closes.
pub fn open_hmi_window(url: &str, kiosk: bool, on_close: Arc<dyn Fn() + Send + Sync>) {
    #[cfg(all(target_os = "windows", feature = "webview2"))]
    {
        if launch_webview2_window(url, kiosk, Arc::clone(&on_close)).is_ok() {
            return;
        }
        eprintln!("[PanelMateHMI] WebView2 unavailable; falling back to Edge/Chrome --app mode...");
    }

    launch_browser_app_fallback(url, kiosk);
    on_close();
}

#[cfg(all(target_os = "windows", feature = "webview2"))]
fn launch_webview2_window(
    url: &str,
    kiosk: bool,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::{Fullscreen, WindowBuilder};
    use wry::WebViewBuilder;

    let event_loop = EventLoop::new();
    let mut wb = WindowBuilder::new()
        .with_title("PanelMate Open HMI")
        .with_inner_size(LogicalSize::new(1120.0, 760.0));
    if kiosk {
        wb = wb.with_fullscreen(Some(Fullscreen::Borderless(None)));
    }
    let window = wb
        .build(&event_loop)
        .map_err(|e| format!("Window build failed: {}", e))?;

    let _webview = WebViewBuilder::new()
        .with_url(url)
        .build(&window)
        .map_err(|e| format!("WebView2 build failed: {}", e))?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            on_close();
            *control_flow = ControlFlow::Exit;
        }
    });
}

fn launch_browser_app_fallback(url: &str, kiosk: bool) {
    let app_arg = format!("--app={}", url);

    #[cfg(target_os = "windows")]
    {
        let candidates = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            "msedge",
            "chrome",
        ];
        for bin in candidates {
            let mut cmd = Command::new(bin);
            cmd.arg(&app_arg);
            if kiosk {
                cmd.arg("--kiosk");
            }
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
                return;
            }
        }
        // Last resort: default OS browser
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
        wait_forever();
    }

    #[cfg(not(target_os = "windows"))]
    {
        let candidates = ["microsoft-edge", "google-chrome", "chromium", "chromium-browser"];
        for bin in candidates {
            let mut cmd = Command::new(bin);
            cmd.arg(&app_arg);
            if kiosk {
                cmd.arg("--kiosk");
            }
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
                return;
            }
        }
        let _ = Command::new("xdg-open").arg(url).spawn();
        wait_forever();
    }
}

fn wait_forever() {
    println!("[PanelMateHMI] Server running. Press Ctrl+C to exit.");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}
