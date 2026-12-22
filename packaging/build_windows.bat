@echo off
setlocal
echo ============================================================
echo   PanelMate Open HMI - Single-EXE Windows Builder (Rust)
echo ============================================================
echo.

where cargo >nul 2>nul
if errorlevel 1 (
    echo [ERROR] Rust toolchain not found. Install from https://rustup.rs
    exit /b 1
)

where cmake >nul 2>nul
if errorlevel 1 (
    echo [WARN] CMake not found; building with pure-Rust native PCCC driver + WebView2.
    cargo build --manifest-path packaging\windows-release\Cargo.toml --release --features "webview2"
) else (
    echo [INFO] Building with statically linked libplctag + native Edge WebView2...
    set PLCTAG_STATIC=1
    set CMAKE_POLICY_VERSION_MINIMUM=3.5
    cargo build --manifest-path packaging\windows-release\Cargo.toml --release --features "libplctag,webview2"
)

if errorlevel 1 (
    echo [ERROR] Build failed.
    exit /b 1
)

if not exist dist mkdir dist
copy /Y packaging\windows-release\target\release\PanelMateHMI.exe dist\PanelMateHMI.exe >nul
echo.
echo [OK] Standalone executable ready at: dist\PanelMateHMI.exe
echo      Double-click dist\PanelMateHMI.exe to launch the Setup Wizard and HMI!
endlocal
