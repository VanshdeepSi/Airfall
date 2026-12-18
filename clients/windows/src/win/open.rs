//! Safe application, window, known-folder, and URL launcher for Windows.
//! Resolves existing windows first (`EnumWindows` + taskbar/process match),
//! then App Paths registry, `PATH` (`SearchPathW`), `shell:AppsFolder` AUMIDs,
//! and `ShellExecuteW`.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::protocol::Mode;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::SearchPathW;
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_MENU,
};
use windows::Win32::UI::Shell::{
    AO_NONE, ApplicationActivationManager, BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop,
    FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos,
    IApplicationActivationManager, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem,
    SHGetKnownFolderPath, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GA_ROOTOWNER, GetAncestor, GetForegroundWindow,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW,
    SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, GUID, HSTRING, PCWSTR};

use super::probe;

#[derive(Debug, Clone)]
pub struct WindowSummary {
    pub hwnd: isize,
    pub pid: u32,
    pub process: String,
    pub title: String,
    pub minimized: bool,
    pub active: bool,
    pub rect: [i64; 4],
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn window_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got as usize]).trim().to_string()
    }
}

unsafe extern "system" fn enum_cb(h: HWND, lparam: LPARAM) -> BOOL {
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    out.push(h);
    BOOL(1)
}

/// Enumerate user-visible desktop top-level windows in z-order (skipping Airfall's own process).
pub fn list_windows() -> Vec<WindowSummary> {
    let mut hwnds = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut hwnds as *mut Vec<HWND> as isize));
    }
    let me = std::process::id();
    let fg = unsafe { GetForegroundWindow() }.0 as isize;
    let mut out = Vec::new();
    for h in hwnds {
        unsafe {
            if !IsWindowVisible(h).as_bool() {
                continue;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut c_void, 4).is_ok()
                && cloaked != 0
            {
                continue;
            }
            let (pid, _) = probe::owner_of(h);
            if pid == 0 || pid == me {
                continue;
            }
            let title = window_text(h);
            let proc_name = probe::image_path(pid)
                .and_then(|p| {
                    std::path::Path::new(&p)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_default();
            if title.is_empty() && proc_name.is_empty() {
                continue;
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut r as *mut RECT as *mut c_void,
                size_of::<RECT>() as u32,
            )
            .is_err()
            {
                continue;
            }
            let w = (r.right - r.left) as i64;
            let hh = (r.bottom - r.top) as i64;
            if w <= 2 || hh <= 2 {
                continue;
            }
            out.push(WindowSummary {
                hwnd: h.0 as isize,
                pid,
                process: proc_name,
                title,
                minimized: IsIconic(h).as_bool(),
                active: (h.0 as isize) == fg,
                rect: [r.left as i64, r.top as i64, w, hh],
            });
        }
    }
    out
}

fn app_alias(lower: &str) -> &str {
    match lower {
        "google chrome" | "chrome" => "chrome.exe",
        "microsoft edge" | "edge" => "msedge.exe",
        "firefox" | "mozilla firefox" => "firefox.exe",
        "notepad" => "notepad.exe",
        "calculator" | "calc" => "calc.exe",
        "file explorer" | "explorer" | "files" => "explorer.exe",
        "windows terminal" | "terminal" => "wt.exe",
        "command prompt" | "cmd" => "cmd.exe",
        "powershell" => "powershell.exe",
        "visual studio code" | "vs code" | "vscode" => "Code.exe",
        "antigravity" | "anti gravity" | "antigravity ide" => "Antigravity.exe",
        "cursor" | "cursor ide" => "Cursor.exe",
        "whatsapp" | "whatsapp desktop" => "WhatsApp.exe",
        "chatgpt" => "ChatGPT.exe",
        "spotify" => "Spotify.exe",
        "discord" => "Discord.exe",
        "slack" => "slack.exe",
        _ => lower,
    }
}

/// Strip spoken filler phrases like "from taskbar", "on the taskbar", "app" so
/// `"antigravity from taskbar"` resolves cleanly to `"antigravity"`.
pub fn clean_app_query(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    for suffix in [
        " from the taskbar",
        " from taskbar",
        " on the taskbar",
        " on taskbar",
        " in the taskbar",
        " in taskbar",
        " from start menu",
        " on desktop",
        " application",
        " app",
    ] {
        if let Some(prefix) = s.strip_suffix(suffix) {
            s = prefix.trim().to_string();
        }
    }
    for prefix in ["open ", "launch ", "start ", "switch to ", "focus "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }
    s
}

fn norm_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn match_window(query: &str) -> Option<WindowSummary> {
    let cleaned = clean_app_query(query);
    let q = if cleaned.is_empty() {
        query.trim().to_ascii_lowercase()
    } else {
        cleaned
    };
    if q.is_empty() {
        return None;
    }
    let q_exe = app_alias(&q).to_ascii_lowercase();
    let q_stem = q_exe.trim_end_matches(".exe");
    let q_norm = norm_key(q_stem);
    let windows = list_windows();
    // 1. Exact process or stem match
    if let Some(w) = windows.iter().find(|w| {
        let p = w.process.to_ascii_lowercase();
        let s = p.trim_end_matches(".exe");
        p == q_exe || s == q_stem || s == q || (!q_norm.is_empty() && norm_key(s) == q_norm)
    }) {
        return Some(w.clone());
    }
    // 2. Title or process substring match (skipping minimized only if a visible match exists)
    if let Some(w) = windows.iter().find(|w| {
        !w.minimized
            && (w.title.to_ascii_lowercase().contains(&q)
                || w.process.to_ascii_lowercase().contains(q_stem)
                || (!q_norm.is_empty() && norm_key(&w.title).contains(&q_norm)))
    }) {
        return Some(w.clone());
    }
    windows.into_iter().find(|w| {
        w.title.to_ascii_lowercase().contains(&q)
            || w.process.to_ascii_lowercase().contains(q_stem)
            || (!q_norm.is_empty() && norm_key(&w.title).contains(&q_norm))
    })
}

pub fn bring_window_to_front(hwnd: HWND) -> Result<(), String> {
    bring_to_front(hwnd)
}

fn is_window_foreground(hwnd: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg == hwnd {
            return true;
        }
        if !fg.0.is_null() {
            let root = GetAncestor(fg, GA_ROOTOWNER);
            if root == hwnd {
                return true;
            }
            let (fg_pid, _) = probe::owner_of(fg);
            let (tgt_pid, _) = probe::owner_of(hwnd);
            if fg_pid != 0 && fg_pid == tgt_pid {
                return true;
            }
        }
        false
    }
}

fn bring_to_front(hwnd: HWND) -> Result<(), String> {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(hwnd, None);
        let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let attached_tgt =
            target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid && AttachThreadInput(cur_tid, target_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if attached_tgt {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }

    std::thread::sleep(Duration::from_millis(100));
    if is_window_foreground(hwnd) {
        return Ok(());
    }

    // Fallback unlock: Alt key tap + Minimize/Restore nudge if Windows background lock held focus back.
    unsafe {
        let alt_tap = [
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        ..Default::default()
                    },
                },
            },
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            },
        ];
        let _ = SendInput(&alt_tap, size_of::<INPUT>() as i32);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let fg2 = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid2 = if !fg2.0.is_null() {
            GetWindowThreadProcessId(fg2, None)
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(hwnd, None);
        let a1 = fg_tid2 != 0 && fg_tid2 != cur_tid && AttachThreadInput(cur_tid, fg_tid2, true).as_bool();
        let a2 = target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid2 && AttachThreadInput(cur_tid, target_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if a2 {
            let _ = AttachThreadInput(cur_tid, target_tid, false);
        }
        if a1 {
            let _ = AttachThreadInput(cur_tid, fg_tid2, false);
        }
    }
    std::thread::sleep(Duration::from_millis(80));
    if is_window_foreground(hwnd) {
        return Ok(());
    }
    Err(format!("focus_blocked: Windows kept focus away from target window (hwnd={})", hwnd.0 as isize))
}

/// Focus an already-running window without spawning a new process.
pub fn focus_window(query: &str, mode: Mode) -> Result<&'static str, String> {
    if mode == Mode::Guide {
        return Err("guide_mode: Guide never switches windows".into());
    }
    let Some(win) = match_window(query) else {
        return Err(format!("open_not_found: no running window matching {query:?}"));
    };
    if mode == Mode::Background {
        return Ok("pid-events");
    }
    bring_to_front(probe::hwnd(win.hwnd))?;
    Ok("hid-events")
}

fn known_folder(name: &str) -> Option<PathBuf> {
    let id: &GUID = match name.trim().to_ascii_lowercase().as_str() {
        "downloads" | "downloads folder" | "the downloads folder" => &FOLDERID_Downloads,
        "desktop" | "desktop folder" => &FOLDERID_Desktop,
        "documents" | "documents folder" | "my documents" => &FOLDERID_Documents,
        "pictures" | "pictures folder" => &FOLDERID_Pictures,
        "music" | "music folder" => &FOLDERID_Music,
        "videos" | "videos folder" => &FOLDERID_Videos,
        _ => return None,
    };
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let mut len = 0;
        while *ptr.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len));
        CoTaskMemFree(Some(ptr.0 as _));
        Some(PathBuf::from(s))
    }
}

fn query_app_path(exe: &str) -> Option<String> {
    let sub = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}");
    let sub_w = wide_z(&sub);
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hkey = HKEY::default();
        let rc = unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hkey) };
        if rc.is_err() {
            continue;
        }
        let mut typ = 0u32;
        let mut buf = [0u16; 512];
        let mut bytes = (buf.len() * 2) as u32;
        let q = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut typ as *mut u32 as _),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut bytes),
            )
        };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if q.is_ok() && typ == REG_SZ.0 && bytes >= 2 {
            let chars = (bytes as usize / 2).saturating_sub(1);
            let val = String::from_utf16_lossy(&buf[..chars]).trim_matches('"').to_string();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn search_on_path(exe: &str) -> Option<String> {
    let file_w = wide_z(exe);
    let mut buf = vec![0u16; 1024];
    let len = unsafe { SearchPathW(PCWSTR::null(), PCWSTR(file_w.as_ptr()), PCWSTR::null(), Some(&mut buf), None) };
    if len == 0 || len as usize >= buf.len() {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Look up an installed Start Menu / Microsoft Store AUMID via `FOLDERID_AppsFolder`.
fn find_apps_folder_aumid(query: &str) -> Option<String> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None).ok()?;
        let enum_items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).ok()?;
        let mut partial: Option<String> = None;
        loop {
            let mut items: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if enum_items.Next(&mut items, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = items[0].take() else {
                break;
            };
            let name = item
                .GetDisplayName(SIGDN_NORMALDISPLAY)
                .ok()
                .map(|pw| {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as _));
                    s
                })
                .unwrap_or_default();
            let nl = name.trim().to_ascii_lowercase();
            if nl.is_empty() {
                continue;
            }
            let is_exact = nl == q;
            let is_match = is_exact || nl.contains(&q);
            if !is_match {
                continue;
            }
            let aumid = item
                .GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                .ok()
                .map(|pw| {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as _));
                    s
                })
                .unwrap_or_default();
            if !aumid.is_empty() {
                if is_exact {
                    return Some(aumid);
                }
                if partial.is_none() {
                    partial = Some(aumid);
                }
            }
        }
        partial
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppEntry {
    pub name: String,
    pub name_norm: String,
    pub target: String,
    /// `"aumid"` | `"lnk"` | `"exe"`
    pub kind: String,
    pub priority: u8, // 0=Taskbar Pinned, 1=AppsFolder/Start Menu, 2=Desktop, 3=Uninstall/Registry
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenAppResult {
    pub ok: bool,
    pub via: String,
    pub target: String,
    pub resolved: String,
    pub hwnd: Option<isize>,
    pub process: Option<String>,
    pub title: Option<String>,
    pub waited_ms: u64,
}

static APP_CACHE: OnceLock<Mutex<(Instant, Vec<AppEntry>)>> = OnceLock::new();

pub fn app_index_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Airfall");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("app_index.json")
}

fn load_app_index_disk() -> Vec<AppEntry> {
    let path = app_index_path();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_app_index_disk(entries: &[AppEntry]) {
    let path = app_index_path();
    if let Ok(json) = serde_json::to_string_pretty(entries) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn collect_apps_folder(out: &mut Vec<AppEntry>) {
    unsafe {
        let Ok(folder): Result<IShellItem, _> = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else {
            return;
        };
        let Ok(enum_items): Result<IEnumShellItems, _> = folder.BindToHandler(None, &BHID_EnumItems) else {
            return;
        };
        loop {
            let mut items: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if enum_items.Next(&mut items, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = items[0].take() else {
                break;
            };
            let name = item
                .GetDisplayName(SIGDN_NORMALDISPLAY)
                .ok()
                .map(|pw| {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as _));
                    s
                })
                .unwrap_or_default();
            let aumid = item
                .GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                .ok()
                .map(|pw| {
                    let s = pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pw.0 as _));
                    s
                })
                .unwrap_or_default();
            let n = norm_key(&name);
            if !n.is_empty() && !aumid.is_empty() {
                out.push(AppEntry {
                    name: name.trim().to_string(),
                    name_norm: n,
                    target: aumid,
                    kind: "aumid".into(),
                    priority: 1,
                });
            }
        }
    }
}

fn collect_lnk_dir(dir: &Path, depth: u8, priority: u8, out: &mut Vec<AppEntry>) {
    if depth == 0 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_lnk_dir(&p, depth - 1, priority, out);
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str())
            && ext.eq_ignore_ascii_case("lnk")
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
        {
            let n = norm_key(stem);
            if !n.is_empty() {
                out.push(AppEntry {
                    name: stem.trim().to_string(),
                    name_norm: n,
                    target: p.to_string_lossy().into_owned(),
                    kind: "lnk".into(),
                    priority,
                });
            }
        }
    }
}

fn read_reg_sz(hkey: HKEY, val_name: PCWSTR) -> Option<String> {
    let mut typ = 0u32;
    let mut buf = [0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            val_name,
            None,
            Some(&mut typ as *mut u32 as _),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut bytes),
        )
    };
    if q.is_ok() && typ == REG_SZ.0 && bytes >= 2 {
        let chars = (bytes as usize / 2).saturating_sub(1);
        let s = String::from_utf16_lossy(&buf[..chars]).trim_matches('"').trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

fn collect_uninstall_apps(out: &mut Vec<AppEntry>) {
    let paths = [
        (HKEY_CURRENT_USER, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
    ];
    let dn_w = wide_z("DisplayName");
    let di_w = wide_z("DisplayIcon");
    for (root, sub) in paths {
        let sub_w = wide_z(sub);
        let mut hparent = HKEY::default();
        if unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), Some(0), KEY_READ, &mut hparent) }.is_err() {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    hparent,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            idx += 1;
            if rc.is_err() {
                break;
            }
            let sub_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let full_sub = wide_z(&format!("{sub}\\{sub_name}"));
            let mut hsub = HKEY::default();
            if unsafe { RegOpenKeyExW(root, PCWSTR(full_sub.as_ptr()), Some(0), KEY_READ, &mut hsub) }.is_ok() {
                if let Some(display_name) = read_reg_sz(hsub, PCWSTR(dn_w.as_ptr()))
                    && let Some(icon_raw) = read_reg_sz(hsub, PCWSTR(di_w.as_ptr()))
                {
                    let exe_path = icon_raw.split(',').next().unwrap_or("").trim().trim_matches('"');
                    if exe_path.to_ascii_lowercase().ends_with(".exe") && Path::new(exe_path).is_file() {
                        let n = norm_key(&display_name);
                        if !n.is_empty() {
                            out.push(AppEntry {
                                name: display_name.trim().to_string(),
                                name_norm: n,
                                target: exe_path.to_string(),
                                kind: "exe".into(),
                                priority: 3,
                            });
                        }
                    }
                }
                unsafe {
                    let _ = RegCloseKey(hsub);
                }
            }
        }
        unsafe {
            let _ = RegCloseKey(hparent);
        }
    }
}

fn known_folder_path(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let mut len = 0;
        while *ptr.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len));
        CoTaskMemFree(Some(ptr.0 as _));
        Some(PathBuf::from(s))
    }
}

pub fn refresh_app_index() -> Vec<AppEntry> {
    let mut entries = Vec::new();
    collect_apps_folder(&mut entries);
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        collect_lnk_dir(
            &appdata.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"),
            1,
            0,
            &mut entries,
        );
        collect_lnk_dir(&appdata.join(r"Microsoft\Windows\Start Menu\Programs"), 3, 1, &mut entries);
    }
    if let Some(progdata) = std::env::var_os("PROGRAMDATA").map(PathBuf::from) {
        collect_lnk_dir(&progdata.join(r"Microsoft\Windows\Start Menu\Programs"), 3, 1, &mut entries);
    }
    if let Some(desktop) = known_folder_path(&FOLDERID_Desktop) {
        collect_lnk_dir(&desktop, 1, 2, &mut entries);
    }
    collect_uninstall_apps(&mut entries);
    entries.sort_by(|a, b| {
        a.name_norm
            .cmp(&b.name_norm)
            .then(a.priority.cmp(&b.priority))
            .then(a.kind.cmp(&b.kind))
    });
    entries.dedup_by(|a, b| a.name_norm == b.name_norm && a.target.eq_ignore_ascii_case(&b.target));
    save_app_index_disk(&entries);
    let cache = APP_CACHE.get_or_init(|| Mutex::new((Instant::now(), Vec::new())));
    if let Ok(mut guard) = cache.lock() {
        guard.0 = Instant::now();
        guard.1 = entries.clone();
    }
    entries
}

/// Start background app index warmup on Airfall startup so `open_app` has instant AUMID/exe lookup.
pub fn warm_app_index_async() {
    let _ = std::thread::Builder::new()
        .name("airfall-app-indexer".into())
        .spawn(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = refresh_app_index();
            CoUninitialize();
        });
}

pub fn get_app_index() -> Vec<AppEntry> {
    cached_app_entries()
}

fn cached_app_entries() -> Vec<AppEntry> {
    let cache = APP_CACHE.get_or_init(|| {
        let disk = load_app_index_disk();
        let ts = if disk.is_empty() {
            Instant::now() - Duration::from_secs(600)
        } else {
            Instant::now()
        };
        Mutex::new((ts, disk))
    });
    if let Ok(guard) = cache.lock()
        && guard.0.elapsed() < Duration::from_secs(300)
        && !guard.1.is_empty()
    {
        return guard.1.clone();
    }
    refresh_app_index()
}

fn find_indexed_app(query: &str) -> Option<AppEntry> {
    let q_norm = norm_key(query);
    if q_norm.is_empty() {
        return None;
    }
    let entries = cached_app_entries();
    let mut best: Option<(u8, usize, AppEntry)> = None;
    for e in entries {
        let rank = if e.name_norm == q_norm {
            0
        } else if e.name_norm.starts_with(&q_norm) || q_norm.starts_with(&e.name_norm) {
            1
        } else if e.name_norm.contains(&q_norm) {
            2
        } else {
            continue;
        };
        let aumid_bonus = if e.kind == "aumid" { 0 } else { 1 };
        let key = (rank * 8 + e.priority * 2 + aumid_bonus, e.name_norm.len());
        if best.as_ref().is_none_or(|(br, bl, _)| key < (*br, *bl)) {
            best = Some((key.0, key.1, e));
        }
    }
    best.map(|(_, _, e)| e)
}

enum LaunchTarget {
    Shell(String),
    AppsFolder(String),
}

fn resolve_launch_target(raw: &str) -> Result<LaunchTarget, String> {
    let t = raw.trim();
    if t.is_empty() || t.chars().any(char::is_control) {
        return Err("bad_command: invalid open target".into());
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:") {
        return Ok(LaunchTarget::Shell(t.to_string()));
    }
    if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("file:") {
        return Err("bad_command: unsupported URL scheme in open".into());
    }
    let cleaned = clean_app_query(t);
    let q_clean = if cleaned.is_empty() { lower.clone() } else { cleaned };
    if let Some(folder) = known_folder(&q_clean) {
        return Ok(LaunchTarget::Shell(folder.to_string_lossy().into_owned()));
    }
    // Bare domain like "example.com" or "weather.com"
    if !t.contains(' ') && !t.contains('\\') && !lower.ends_with(".exe") && t.contains('.') {
        let host = t.split('/').next().unwrap_or("");
        if host.split('.').count() >= 2 && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
            return Ok(LaunchTarget::Shell(format!("https://{t}")));
        }
    }
    if matches!(q_clean.as_str(), "settings" | "windows settings") {
        return Ok(LaunchTarget::Shell("ms-settings:".to_string()));
    }
    if let Some(entry) = find_indexed_app(&q_clean) {
        if entry.kind == "aumid" {
            return Ok(LaunchTarget::AppsFolder(entry.target));
        }
        return Ok(LaunchTarget::Shell(entry.target));
    }
    let mapped = app_alias(&q_clean);
    let exe = if mapped.to_ascii_lowercase().ends_with(".exe") {
        mapped.to_string()
    } else {
        format!("{mapped}.exe")
    };
    if let Some(path) = query_app_path(&exe) {
        return Ok(LaunchTarget::Shell(path));
    }
    if let Some(path) = search_on_path(&exe) {
        return Ok(LaunchTarget::Shell(path));
    }
    if let Some(aumid) = find_apps_folder_aumid(&q_clean) {
        return Ok(LaunchTarget::AppsFolder(aumid));
    }
    Ok(LaunchTarget::Shell(mapped.to_string()))
}

fn activate_aumid(aumid: &str) -> Result<u32, String> {
    unsafe {
        let mgr: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                .map_err(|e| format!("IApplicationActivationManager: {e}"))?;
        let app_id = HSTRING::from(aumid);
        mgr.ActivateApplication(&app_id, PCWSTR::null(), AO_NONE)
            .map_err(|e| format!("ActivateApplication({aumid}): {e}"))
    }
}

fn wait_for_app_window(target: &str, timeout: Duration) -> Option<WindowSummary> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(win) = match_window(target)
            && !win.minimized
        {
            return Some(win);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    match_window(target)
}

pub fn open_app_detailed(target: &str, mode: Mode) -> Result<OpenAppResult, String> {
    if mode == Mode::Guide {
        return Err("guide_mode: Guide never opens or focuses apps".into());
    }
    let t0 = Instant::now();
    let lower = target.trim().to_ascii_lowercase();
    let is_url = lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:");
    let is_folder = known_folder(&clean_app_query(target)).is_some();

    if !is_url && !is_folder && let Some(win) = match_window(target) {
        if mode != Mode::Background {
            bring_to_front(probe::hwnd(win.hwnd))?;
        }
        return Ok(OpenAppResult {
            ok: true,
            via: if mode == Mode::Background { "pid-events" } else { "focus-existing" }.into(),
            target: target.to_string(),
            resolved: win.process.clone(),
            hwnd: Some(win.hwnd),
            process: Some(win.process),
            title: Some(win.title),
            waited_ms: t0.elapsed().as_millis() as u64,
        });
    }

    let show = if mode == Mode::Background {
        SW_SHOWNOACTIVATE
    } else {
        SW_SHOWNORMAL
    };
    let verb = HSTRING::from("open");
    let (resolved_str, launch_via) = match resolve_launch_target(target)? {
        LaunchTarget::AppsFolder(aumid) => {
            if activate_aumid(&aumid).is_ok() {
                (aumid, "aumid-com")
            } else {
                let explorer = HSTRING::from("explorer.exe");
                let arg = HSTRING::from(format!("shell:AppsFolder\\{aumid}"));
                let inst = unsafe { ShellExecuteW(Some(HWND::default()), &verb, &explorer, &arg, PCWSTR::null(), show) };
                if (inst.0 as isize) <= 32 {
                    return Err(format!("open_not_found: could not launch {target:?} (code {})", inst.0 as isize));
                }
                (aumid, "aumid-shell")
            }
        }
        LaunchTarget::Shell(resolved) => {
            let file = HSTRING::from(&resolved);
            let inst = unsafe { ShellExecuteW(Some(HWND::default()), &verb, &file, PCWSTR::null(), PCWSTR::null(), show) };
            if (inst.0 as isize) <= 32 {
                return Err(format!("open_not_found: could not open {target:?} (code {})", inst.0 as isize));
            }
            (resolved, "shell-execute")
        }
    };

    let appeared = if !is_url && mode != Mode::Background {
        let win = wait_for_app_window(target, Duration::from_secs(8));
        if let Some(ref w) = win {
            let _ = bring_to_front(probe::hwnd(w.hwnd));
        }
        win
    } else {
        None
    };

    Ok(OpenAppResult {
        ok: true,
        via: if mode == Mode::Background { "pid-events" } else { launch_via }.into(),
        target: target.to_string(),
        resolved: resolved_str,
        hwnd: appeared.as_ref().map(|w| w.hwnd),
        process: appeared.as_ref().map(|w| w.process.clone()),
        title: appeared.as_ref().map(|w| w.title.clone()),
        waited_ms: t0.elapsed().as_millis() as u64,
    })
}

pub fn open_target(target: &str, mode: Mode) -> Result<&'static str, String> {
    let _ = open_app_detailed(target, mode)?;
    Ok(if mode == Mode::Background { "pid-events" } else { "hid-events" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_spoken_taskbar_and_launch_phrases() {
        assert_eq!(clean_app_query("antigravity from taskbar"), "antigravity");
        assert_eq!(clean_app_query("open Antigravity from the taskbar"), "antigravity");
        assert_eq!(clean_app_query("launch WhatsApp app"), "whatsapp");
        assert_eq!(app_alias("anti gravity"), "Antigravity.exe");
    }
}
