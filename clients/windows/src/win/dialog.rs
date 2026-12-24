//! Deterministic Win32 window control and Open/Save common file dialog (`#32770`) automation.
//! Eliminates visual File Explorer hunting when uploading or saving files from any app.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, EnumChildWindows, EnumWindows, FindWindowExW, GetClassNameW, GetDlgItem, GetForegroundWindow,
    GetWindowTextLengthW, GetWindowTextW, IsWindow, IsWindowVisible, PostMessageW, SW_MAXIMIZE, SW_MINIMIZE,
    SW_RESTORE, SendMessageW, ShowWindow, WM_CLOSE, WM_SETTEXT,
};
use windows::core::{BOOL, w};

use super::{open, probe};

const EN_CHANGE: usize = 0x0300;
const WM_COMMAND: u32 = 0x0111;

fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn win_text(h: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(h) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let got = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..got.max(0) as usize]).trim().to_string()
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Deterministic Win32 window control: `list_windows | focus | minimize | maximize | restore | close`.
pub fn window_control(action: &str, title: &str, hwnd_opt: Option<isize>) -> Result<Value, String> {
    let act = action.trim().to_ascii_lowercase();
    let wins = open::list_windows();
    if act == "list" || act == "list_windows" {
        let items: Vec<Value> = wins
            .iter()
            .map(|w| {
                json!({
                    "hwnd": w.hwnd,
                    "pid": w.pid,
                    "process": w.process,
                    "title": w.title,
                    "minimized": w.minimized,
                    "active": w.active,
                    "rect": w.rect,
                })
            })
            .collect();
        return Ok(json!({ "ok": true, "windows": items, "count": items.len() }));
    }

    let target = if let Some(raw) = hwnd_opt {
        let h = HWND(raw as _);
        if !unsafe { IsWindow(Some(h)) }.as_bool() {
            return Err(format!("window hwnd {raw} no longer exists"));
        }
        if probe::pid_of(h) == std::process::id() {
            return Err("refused to close/control Airfall's own window via window_control".into());
        }
        (h, win_text(h))
    } else {
        let q = title.trim().to_ascii_lowercase();
        if q.is_empty() {
            let fg = unsafe { GetForegroundWindow() };
            if fg.0.is_null() || probe::pid_of(fg) == std::process::id() {
                return Err("specify a window title or process name".into());
            }
            (fg, win_text(fg))
        } else {
            let found = wins
                .iter()
                .find(|w| w.title.to_ascii_lowercase() == q || w.process.to_ascii_lowercase() == q)
                .or_else(|| {
                    wins.iter().find(|w| {
                        w.title.to_ascii_lowercase().contains(&q)
                            || w.process.to_ascii_lowercase().contains(&q)
                    })
                })
                .ok_or_else(|| format!("no open window matched '{title}'"))?;
            (HWND(found.hwnd as _), found.title.clone())
        }
    };

    let (hwnd, resolved_title) = target;
    let ok = match act.as_str() {
        "focus" | "activate" => open::bring_window_to_front(hwnd).is_ok(),
        "minimize" => unsafe { ShowWindow(hwnd, SW_MINIMIZE) }.as_bool() || true,
        "maximize" => unsafe { ShowWindow(hwnd, SW_MAXIMIZE) }.as_bool() || true,
        "restore" => unsafe { ShowWindow(hwnd, SW_RESTORE) }.as_bool() || true,
        "close" => unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok(),
        _ => return Err(format!("unsupported window_control action '{action}'")),
    };
    Ok(json!({
        "ok": ok,
        "action": act,
        "hwnd": hwnd.0 as isize,
        "title": resolved_title,
    }))
}

unsafe extern "system" fn enum_dialogs_cb(h: HWND, lparam: LPARAM) -> BOOL {
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    if unsafe { IsWindowVisible(h) }.as_bool() && class_name(h) == "#32770" {
        out.push(h);
    }
    BOOL(1)
}

unsafe extern "system" fn enum_children_cb(h: HWND, lparam: LPARAM) -> BOOL {
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    out.push(h);
    BOOL(1)
}

fn find_file_dialog(wait_ms: u64) -> Option<HWND> {
    let deadline = Instant::now() + Duration::from_millis(wait_ms.min(5000));
    loop {
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() && unsafe { IsWindowVisible(fg) }.as_bool() && class_name(fg) == "#32770" {
            return Some(fg);
        }
        let mut dialogs = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(enum_dialogs_cb), LPARAM(&mut dialogs as *mut Vec<HWND> as isize));
        }
        for d in dialogs {
            let title = win_text(d).to_ascii_lowercase();
            let has_file_edit = unsafe { GetDlgItem(Some(d), 1148) }.is_ok()
                || find_filename_edit(d).is_some();
            if has_file_edit
                && (title.contains("open")
                    || title.contains("save")
                    || title.contains("select")
                    || title.contains("upload")
                    || title.contains("choose")
                    || title.contains("browse")
                    || title.contains("attach")
                    || !title.is_empty())
            {
                return Some(d);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

fn find_filename_edit(dialog: HWND) -> Option<HWND> {
    unsafe {
        if let Ok(combo_ex) = FindWindowExW(Some(dialog), None, w!("ComboBoxEx32"), None)
            && !combo_ex.0.is_null()
            && let Ok(combo) = FindWindowExW(Some(combo_ex), None, w!("ComboBox"), None)
            && !combo.0.is_null()
            && let Ok(edit) = FindWindowExW(Some(combo), None, w!("Edit"), None)
            && !edit.0.is_null()
        {
            return Some(edit);
        }
        if let Ok(ctrl) = GetDlgItem(Some(dialog), 1148)
            && !ctrl.0.is_null()
        {
            if class_name(ctrl) == "Edit" {
                return Some(ctrl);
            }
            if let Ok(edit) = FindWindowExW(Some(ctrl), None, w!("Edit"), None)
                && !edit.0.is_null()
            {
                return Some(edit);
            }
        }
        let mut children = Vec::new();
        let _ = EnumChildWindows(Some(dialog), Some(enum_children_cb), LPARAM(&mut children as *mut Vec<HWND> as isize));
        children
            .into_iter()
            .find(|&c| class_name(c) == "Edit" && IsWindowVisible(c).as_bool())
    }
}

fn send_enter() {
    let scan = unsafe { MapVirtualKeyW(VK_RETURN.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let recs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_RETURN,
                    wScan: scan,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: crate::keys::EXTRA_INFO,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_RETURN,
                    wScan: scan,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: crate::keys::EXTRA_INFO,
                },
            },
        },
    ];
    unsafe {
        let _ = SendInput(&recs, size_of::<INPUT>() as i32);
    }
}

/// Inject an absolute file path directly into an active Windows Open/Save dialog (`#32770`)
/// and confirm via the `Open`/`Save` button (or `Enter`), verifying the dialog closes.
pub fn handle_file_dialog(file_path: &str, timeout_ms: u64, require_exists: bool) -> Result<Value, String> {
    let clean = file_path.trim().trim_matches('"');
    if clean.is_empty() {
        return Err("file_path cannot be empty".into());
    }
    let path = Path::new(clean);
    if !path.is_absolute() {
        return Err(format!("file_path must be absolute: {clean}"));
    }
    if require_exists && !path.exists() {
        return Err(format!("file not found: {clean}"));
    }

    let dialog = find_file_dialog(timeout_ms.max(400))
        .ok_or_else(|| "no active Windows Open/Save file dialog (#32770) found".to_string())?;
    let dlg_title = win_text(dialog);
    let _ = open::bring_window_to_front(dialog);
    let edit = find_filename_edit(dialog)
        .ok_or_else(|| format!("could not find filename Edit control inside dialog '{dlg_title}'"))?;

    let wide = wide_z(clean);
    unsafe {
        let _ = SendMessageW(edit, WM_SETTEXT, Some(WPARAM(0)), Some(LPARAM(wide.as_ptr() as isize)));
        if let Ok(parent) = windows::Win32::UI::WindowsAndMessaging::GetParent(edit)
            && !parent.0.is_null()
        {
            let ctrl_id = windows::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(edit) as usize;
            let wp = (EN_CHANGE << 16) | (ctrl_id & 0xFFFF);
            let _ = SendMessageW(parent, WM_COMMAND, Some(WPARAM(wp)), Some(LPARAM(edit.0 as isize)));
        }
    }
    std::thread::sleep(Duration::from_millis(80));

    let accepted = unsafe { GetDlgItem(Some(dialog), 1) }
        .ok()
        .filter(|b| !b.0.is_null() && unsafe { IsWindowVisible(*b) }.as_bool());
    if let Some(btn) = accepted {
        unsafe {
            let _ = SendMessageW(btn, BM_CLICK, Some(WPARAM(0)), Some(LPARAM(0)));
        }
    } else {
        send_enter();
    }

    let close_deadline = Instant::now() + Duration::from_millis(1600);
    let mut closed = false;
    while Instant::now() < close_deadline {
        if !unsafe { IsWindow(Some(dialog)) }.as_bool() || !unsafe { IsWindowVisible(dialog) }.as_bool() {
            closed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !closed {
        send_enter();
        std::thread::sleep(Duration::from_millis(250));
        closed = !unsafe { IsWindow(Some(dialog)) }.as_bool() || !unsafe { IsWindowVisible(dialog) }.as_bool();
    }

    Ok(json!({
        "ok": closed,
        "verified": closed,
        "outcome": if closed { "OK" } else { "NO_CHANGE" },
        "dialog_title": dlg_title,
        "file_path": clean,
        "closed": closed,
    }))
}
