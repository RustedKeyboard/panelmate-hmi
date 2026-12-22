//! Portable data-directory resolution for standalone single-EXE deployments.
//!
//! Priority order for writable user data (`config.json`, `project.json`, audit logs):
//! 1. `HMI_DATA_DIR` environment variable (if set).
//! 2. Portable `<exe_dir>/data` right next to `PanelMateHMI.exe` (when writable).
//!    Ideal for copying a configured station folder onto a USB drive or panel PC.
//! 3. OS user data fallback (`%LOCALAPPDATA%\PanelMateHMI` on Windows,
//!    `$XDG_DATA_HOME/panelmate-hmi` or `~/.local/share/panelmate-hmi` on Unix)
//!    when the executable directory is read-only (e.g., `C:\Program Files\...`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Return the directory containing the currently running executable.
pub fn exe_dir() -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// Test whether a directory can be created and written to.
fn ensure_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".pm_write_probe");
    match fs::write(&probe, b"ok") {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Return the OS-specific fallback data directory when the portable folder is read-only.
pub fn os_user_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = env::var("LOCALAPPDATA") {
            if !local.trim().is_empty() {
                return PathBuf::from(local).join("PanelMateHMI");
            }
        }
    }
    if let Ok(xdg) = env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("panelmate-hmi");
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".local").join("share").join("panelmate-hmi");
        }
    }
    env::temp_dir().join("PanelMateHMI")
}

/// Resolve the active writable data directory for `config.json`, `project.json`, and logs.
pub fn resolve_data_dir(explicit_override: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit_override {
        let _ = fs::create_dir_all(p);
        return p.to_path_buf();
    }
    if let Ok(env_dir) = env::var("HMI_DATA_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let _ = fs::create_dir_all(&p);
            return p;
        }
    }

    // Default: portable `data/` folder right next to the executable
    let portable = exe_dir().join("data");
    if ensure_writable_dir(&portable) {
        return portable;
    }

    // Fallback when installed in a read-only location (e.g. Program Files)
    let fallback = os_user_data_dir();
    let _ = fs::create_dir_all(&fallback);
    fallback
}

/// Resolve a potentially relative path against `base_dir`.
pub fn resolve_relative(raw: &str, base_dir: &Path) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        base_dir.join(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_override_creates_and_returns_dir() {
        let dir = env::temp_dir().join("panelmate_hmi_paths_test");
        let _ = fs::remove_dir_all(&dir);
        let resolved = resolve_data_dir(Some(&dir));
        assert_eq!(resolved, dir);
        assert!(resolved.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_relative_handles_both_forms() {
        let base = PathBuf::from("/tmp/pm_base");
        assert_eq!(resolve_relative("project.json", &base), PathBuf::from("/tmp/pm_base/project.json"));
        assert_eq!(resolve_relative("/var/hmi/p.json", &base), PathBuf::from("/var/hmi/p.json"));
    }
}
