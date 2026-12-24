//! The real Windows backends. Compiled on Windows only; every decision they
//! make lives in the OS-neutral modules next to this one, tested on any OS.

pub mod audio;
pub mod ax;
pub mod capture;
pub mod checkpoint;
mod clipboard;
pub mod dialog;
pub mod input;
pub mod ghost_worker;
pub mod jpeg;
pub mod lasso;
pub mod monitor;
pub mod ocr;
pub mod open;
pub mod overlay;
pub mod probe;
pub mod recorder;
pub mod sidecar;
pub mod skills;
pub mod speech_stt;
pub mod system_audio;
pub mod tts;
pub mod xray;

use std::sync::atomic::{AtomicIsize, Ordering};

use freefall_client_core::backend::Backends;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Point;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow, IsWindow};

static LAST_EXTERNAL_HWND: AtomicIsize = AtomicIsize::new(0);

/// Record the active foreground window whenever it belongs to another process (not Airfall).
pub fn remember_external_foreground() {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return;
    }
    let pid = probe::pid_of(hwnd);
    if pid != 0 && pid != std::process::id() {
        LAST_EXTERNAL_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    }
}

/// Return the most recent non-Airfall foreground window if it is still valid.
pub fn last_external_hwnd() -> Option<HWND> {
    let raw = LAST_EXTERNAL_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return None;
    }
    let hwnd = HWND(raw as _);
    if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        let pid = probe::pid_of(hwnd);
        if pid != 0 && pid != std::process::id() {
            return Some(hwnd);
        }
    }
    None
}

use crate::winlist;

/// Once per process, on the thread that runs the session: per-monitor DPI
/// awareness (every coordinate is a physical pixel) and a COM apartment.
pub fn init() -> Result<(), String> {
    // SAFETY: process-wide settings, called before any window or COM object.
    unsafe {
        // Fails when already set (by a manifest): fine either way.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            return Err(format!("COM: {}", windows::core::Error::from(hr)));
        }
    }
    Ok(())
}

/// The app instance for `--private NAME`: the process of the topmost visible
/// window whose executable is NAME.exe.
pub fn find_target(name: &str) -> Result<TargetBinding, String> {
    winlist::find_target(&probe::windows(), name, &probe::image_path)
}

/// Current physical cursor position.
pub fn cursor_pos() -> Point {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    Point {
        x: pt.x as f64,
        y: pt.y as f64,
    }
}

/// Process binding of the current foreground window, if live.
pub fn frontmost_binding() -> Option<TargetBinding> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let pid = probe::pid_of(hwnd);
    let start_time = probe::start_time(pid)?;
    Some(TargetBinding { pid, start_time })
}

/// List visible running app names (deduplicated) for the Private-mode picker.
pub fn running_apps() -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    for (_, info) in probe::windows() {
        if let Some(path) = probe::image_path(info.owner.pid)
            && let Some(stem) = std::path::Path::new(&path).file_stem().and_then(|s| s.to_str())
        {
            let lower = stem.to_ascii_lowercase();
            if !matches!(lower.as_str(), "applicationframehost" | "shellexperiencehost" | "searchhost" | "freefall" | "airfall") {
                seen.insert(stem.to_string());
            }
        }
    }
    seen.into_iter().collect()
}

/// Set Drive-mode pointer speed (`"instant"`, `"fast"`, `"smooth"`).
pub fn set_cursor_speed(mode: &str) {
    input::set_cursor_speed(mode);
}

/// Set app process/title names whose windows are masked black in FullScreen capture.
pub fn set_excluded_apps(names: &[String]) {
    capture::set_excluded_apps(names);
}

/// Capture, UI Automation, input and the process probe. `target` is the
/// bound instance in Private mode; None for full screen.
pub fn backends(target: Option<TargetBinding>, background: bool) -> Result<Backends, String> {
    Ok(Backends {
        capture: Box::new(capture::WinCapture::new(target)?),
        ax: Box::new(ax::WinAx::new(background)?),
        input: Box::new(input::WinInput::default()),
        probe: Box::new(probe::WinProbe),
    })
}
