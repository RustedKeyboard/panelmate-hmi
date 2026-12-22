//! Embedded frontend static assets compiled directly into the standalone executable.
//!
//! Uses Rust's built-in `include_bytes!()` macro so `PanelMateHMI.exe` requires zero
//! external asset folders and performs zero temporary-directory extraction at startup.

pub struct EmbeddedAsset {
    pub content_type: &'static str,
    pub bytes: &'static [u8],
}

pub fn lookup_static_asset(path: &str) -> Option<EmbeddedAsset> {
    match path {
        "/" | "/index.html" | "/static/index.html" => Some(EmbeddedAsset {
            content_type: "text/html; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/index.html"),
        }),
        "/setup" | "/setup.html" | "/static/setup.html" => Some(EmbeddedAsset {
            content_type: "text/html; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/setup.html"),
        }),
        "/static/css/hmi.css" => Some(EmbeddedAsset {
            content_type: "text/css; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/css/hmi.css"),
        }),
        "/static/css/setup.css" => Some(EmbeddedAsset {
            content_type: "text/css; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/css/setup.css"),
        }),
        "/static/js/main.js" => Some(EmbeddedAsset {
            content_type: "application/javascript; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/js/main.js"),
        }),
        "/static/js/renderer.js" => Some(EmbeddedAsset {
            content_type: "application/javascript; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/js/renderer.js"),
        }),
        "/static/js/ws-client.js" => Some(EmbeddedAsset {
            content_type: "application/javascript; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/js/ws-client.js"),
        }),
        "/static/js/setup.js" => Some(EmbeddedAsset {
            content_type: "application/javascript; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/js/setup.js"),
        }),
        "/static/js/editor.js" => Some(EmbeddedAsset {
            content_type: "application/javascript; charset=utf-8",
            bytes: include_bytes!("../../runtime/static/js/editor.js"),
        }),
        _ => None,
    }
}
