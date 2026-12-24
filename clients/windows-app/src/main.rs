#![windows_subsystem = "windows"]

mod brain;
mod crypto;
mod secrets;
mod session_worker;
mod state;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};

use serde::Deserialize;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_COLOR, COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2,
    ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs2,
};
use webview2_com::{
    CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    PermissionRequestedEventHandler, WebMessageReceivedEventHandler, wait_with_pump,
};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBRUSH,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_SHIFT, RegisterHotKey, ReleaseCapture, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, SetCurrentProcessExplicitAppUserModelID,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GWL_EXSTYLE, GWLP_USERDATA, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, GetWindowRect, HICON, HTCAPTION, ICON_BIG, ICON_SMALL, ICONINFO, IDC_ARROW,
    IMAGE_ICON, IsIconic, IsWindowVisible, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, MF_STRING, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, SIZE_MINIMIZED, SPI_GETWORKAREA, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
    SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TPM_BOTTOMALIGN, TPM_RIGHTALIGN, TrackPopupMenu, TranslateMessage,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_EXITSIZEMOVE, WM_HOTKEY, WM_LBUTTONUP,
    WM_NCLBUTTONDOWN, WM_QUIT, WM_RBUTTONUP, WM_SETICON, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::session_worker::{UiAction, UiSnapshot, WorkerHandle, spawn_worker};
use crate::state::AppSettings;

const WM_TRAY: u32 = WM_APP + 10;
const WM_SNAPSHOT: u32 = WM_APP + 11;
const WM_PASSTHROUGH: u32 = WM_APP + 12;

const HOTKEY_CYCLE_MODE: i32 = 101;
const HOTKEY_SUMMON: i32 = 102;
const HOTKEY_TOGGLE_LIVE: i32 = 103;
const HOTKEY_EMERGENCY_STOP: i32 = 104;

const IDM_OPEN: usize = 1001;
const IDM_LIVE: usize = 1002;
const IDM_CLEAR: usize = 1003;
const IDM_STOP: usize = 1004;
const IDM_QUIT: usize = 1005;

const PILL_WIDTH_DIP: i32 = 680;
const PILL_MIN_HEIGHT_DIP: i32 = 46;
const PILL_MAX_HEIGHT_DIP: i32 = 600;

const UI_HTML: &str = include_str!("ui.html");

fn default_true_bool() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum JsMsg {
    Ready,
    SendText { text: String },
    SetPtt { down: bool },
    ToggleMic { active: bool },
    ToggleLive,
    SetMode {
        mode: String,
    },
    Ghost {
        enabled: bool,
    },
    Lasso,
    FileDrop,
    StopAll,
    StopTask,
    StopWatch,
    ClearOverlay,
    SwitchMode { mode: String },
    CycleMode,
    FallbackHydrogen,
    ApproveDryRun,
    DiscardDryRun,
    DismissNote,
    ResizeWindow { height: i32 },
    StartDrag,
    MinimizeWindow,
    HideWindow,
    ReplyConfirm { confirm_id: String, approved: bool },
    SaveSettings { settings: AppSettings },
    SaveKey { account: String, value: String },
    VerifyAndConfigureKey {
        vendor: String,
        value: String,
        #[serde(default)]
        base_url: Option<String>,
    },
    SwitchVendor {
        vendor: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        base_url: Option<String>,
    },
    RefreshModels {
        vendor: String,
        #[serde(default)]
        base_url: Option<String>,
    },
    OpenExternalUrl { url: String },
    SetVoice { voice: String },
    PreviewVoice { voice: String },
    TestMic { start: bool },
    MemoryRefresh,
    MemoryPin { kind: String, id: i64, pinned: bool },
    MemoryUpdate { kind: String, id: i64, text: String },
    MemoryDelete { kind: String, id: i64 },
    MemoryClear,
    DemoStart,
    DemoStop {
        name: String,
        #[serde(default = "default_true_bool")]
        save: bool,
    },
    DemoCancel,
    SkillRun { id: i64 },
    SkillExport { id: i64 },
    SkillImport { json: String },
    SkillDelete { id: i64 },
    MistakeRuleUpdate { id: i64, text: String },
    MistakeRuleDelete { id: i64 },
    SetConfirmBeforeSend { enabled: bool },
    SetSpokenReplies { enabled: bool },
    RefreshApps,
    Ping,
    Reconnect,
}

struct AppCtx {
    worker: WorkerHandle,
    latest: Arc<Mutex<Option<UiSnapshot>>>,
    webview: Rc<RefCell<Option<ICoreWebView2>>>,
    controller: Rc<RefCell<Option<ICoreWebView2Controller>>>,
    tray_icon: HICON,
}

fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://aistudio.google.com/") && !trimmed.starts_with("https://openrouter.ai/") {
        return;
    }
    let verb = HSTRING::from("open");
    let target = HSTRING::from(trimmed);
    unsafe {
        let _ = ShellExecuteW(None, &verb, &target, None, None, SW_SHOW);
    }
}

fn self_test() -> i32 {
    if UI_HTML.is_empty() {
        eprintln!("self-test: UI_HTML missing");
        return 1;
    }
    let test_token = match crypto::random_hex(32) {
        Ok(t) if t.len() == 64 => t,
        other => {
            eprintln!("self-test: random_hex failed: {other:?}");
            return 1;
        }
    };
    let nonce = crypto::random_hex(16).unwrap();
    let p1 = crypto::owner_proof(&test_token, crypto::OWNER_APP_ROLE, &nonce);
    let p2 = crypto::owner_proof(&test_token, crypto::OWNER_APP_ROLE, &nonce);
    if !crypto::constant_time_eq(&p1, &p2) {
        eprintln!("self-test: owner_proof mismatch");
        return 1;
    }
    let _ = state::load_state();
    let _ = secrets::key_presence();
    let Some(py) = brain::BrainSupervisor::find_python() else {
        eprintln!("self-test: bundled python not found");
        return 1;
    };
    println!("self-test ok (python={})", py.display());
    0
}

fn load_embedded_icon(size: i32) -> Option<HICON> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let res_id = PCWSTR(1usize as *const u16);
        let h = LoadImageW(Some(hinst.into()), res_id, IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()?;
        (!h.0.is_null()).then_some(HICON(h.0))
    }
}

fn create_tray_icon() -> HICON {
    if let Some(icon) = load_embedded_icon(32) {
        return icon;
    }
    let size = 32i32;
    let mut pixels = vec![0u32; (size * size) as usize];
    let c = (size as f32 - 1.0) * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - c).abs();
            let dy = (y as f32 - c).abs();
            let edge = dx.max(dy);
            let dist = (dx * dx + dy * dy).sqrt();
            let col = if dist <= 3.6 {
                0xFF22C55Eu32
            } else if edge <= 13.0 && edge >= 11.5 {
                0xFF3E4452u32
            } else if edge <= 13.0 {
                0xFF0D0E11u32
            } else {
                0x00000000u32
            };
            pixels[(y * size + x) as usize] = col;
        }
    }
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
        }
        let hbm_mask = CreateBitmap(size, size, 1, 1, None);
        let ii = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(hbm_color.into());
        let _ = DeleteObject(hbm_mask.into());
        icon
    }
}

fn tray_nid(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut tip = [0u16; 128];
    let text: Vec<u16> = "Airfall".encode_utf16().collect();
    tip[..text.len()].copy_from_slice(&text);
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: icon,
        szTip: tip,
        ..Default::default()
    }
}

fn push_snapshot(ctx: &AppCtx) {
    if let Some(wv) = ctx.webview.borrow().as_ref()
        && let Ok(guard) = ctx.latest.lock()
        && let Some(snap) = guard.as_ref()
        && let Ok(json) = serde_json::to_string(snap)
    {
        let w = HSTRING::from(json);
        let _ = unsafe { wv.PostWebMessageAsJson(&w) };
    }
}

fn show_and_focus(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn resize_pill(hwnd: HWND, w_px: i32, dip_h: i32) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
    let clamped_dip = dip_h.clamp(PILL_MIN_HEIGHT_DIP, PILL_MAX_HEIGHT_DIP);
    let h_px = (clamped_dip * dpi) / 96;
    let mut cur = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut cur) }.is_ok()
        && (cur.bottom - cur.top) == h_px
        && (cur.right - cur.left) == w_px
    {
        return;
    }
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            w_px,
            h_px,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

fn snap_to_top_edge(hwnd: HWND) {
    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
        return;
    }
    let mut work = RECT::default();
    let _ = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as _), Default::default()) };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
    let pad = (12 * dpi) / 96;
    let snap_thresh = (56 * dpi) / 96;
    let w = wr.right - wr.left;
    let work_w = work.right - work.left;
    let center_x = work.left + (work_w - w) / 2;
    let left_x = work.left + pad;
    let right_x = work.right - w - pad;

    let mut target_x = wr.left.clamp(work.left + 8, (work.right - w - 8).max(work.left + 8));
    let mut target_y = wr.top.clamp(work.top + 8, (work.bottom - 54).max(work.top + 8));
    if (wr.top - work.top).abs() <= snap_thresh {
        target_y = work.top + pad;
        if (wr.left - center_x).abs() <= snap_thresh {
            target_x = center_x;
        } else if (wr.left - left_x).abs() <= snap_thresh {
            target_x = left_x;
        } else if (wr.left - right_x).abs() <= snap_thresh {
            target_x = right_x;
        }
    }
    if target_x != wr.left || target_y != wr.top {
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                target_x,
                target_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppCtx;
    if !ptr.is_null() {
        let ctx = unsafe { &mut *ptr };
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_DROPFILES => {
                freefall_windows::win::ghost_worker::drop_file(wparam);
                return LRESULT(0);
            }
            WM_SNAPSHOT => {
                push_snapshot(ctx);
                return LRESULT(0);
            }
            WM_PASSTHROUGH => {
                let enable = wparam.0 != 0;
                unsafe {
                    let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                    let mask = (WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as isize;
                    let next = if enable { cur | mask } else { cur & !mask };
                    if next != cur {
                        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                        );
                    }
                }
                return LRESULT(0);
            }
            WM_SIZE => {
                if wparam.0 != SIZE_MINIMIZED as usize
                    && let Some(ctrl) = ctx.controller.borrow().as_ref()
                {
                    let mut rc = RECT::default();
                    let _ = unsafe { GetClientRect(hwnd, &mut rc) };
                    let _ = unsafe { ctrl.SetBounds(rc) };
                }
                return LRESULT(0);
            }
            WM_EXITSIZEMOVE => {
                snap_to_top_edge(hwnd);
                return LRESULT(0);
            }
            WM_HOTKEY => match wparam.0 as i32 {
                HOTKEY_CYCLE_MODE => {
                    ctx.worker.send(UiAction::CycleMode);
                    return LRESULT(0);
                }
                HOTKEY_SUMMON => {
                    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool() && !unsafe { IsIconic(hwnd) }.as_bool();
                    if visible {
                        let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
                    } else {
                        show_and_focus(hwnd);
                        if let Some(wv) = ctx.webview.borrow().as_ref() {
                            let _ = unsafe { wv.PostWebMessageAsJson(&HSTRING::from(r#"{"_focus_input":true}"#)) };
                        }
                    }
                    return LRESULT(0);
                }
                HOTKEY_TOGGLE_LIVE => {
                    ctx.worker.send(UiAction::ToggleLive);
                    return LRESULT(0);
                }
                HOTKEY_EMERGENCY_STOP => {
                    session_worker::trigger_emergency_stop();
                    return LRESULT(0);
                }
                _ => {}
            },
            WM_CLOSE => {
                // Closing from taskbar/Alt+F4 minimizes cleanly so Airfall keeps running;
                // exit only via right-click "Close Airfall" in the taskbar tray.
                let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
                return LRESULT(0);
            }
            WM_TRAY => {
                let ev = lparam.0 as u32;
                if ev == WM_LBUTTONUP {
                    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool() && !unsafe { IsIconic(hwnd) }.as_bool();
                    if visible {
                        let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
                    } else {
                        show_and_focus(hwnd);
                    }
                    return LRESULT(0);
                } else if ev == WM_RBUTTONUP {
                    let mut pt = POINT::default();
                    let _ = unsafe { GetCursorPos(&mut pt) };
                    if let Ok(menu) = unsafe { CreatePopupMenu() } {
                        let _ = unsafe { AppendMenuW(menu, MF_STRING, IDM_OPEN, w!("Open Airfall")) };
                        let _ = unsafe { AppendMenuW(menu, MF_STRING, IDM_LIVE, w!("Toggle Live Voice")) };
                        let _ = unsafe { AppendMenuW(menu, MF_STRING, IDM_CLEAR, w!("Clear Screen Annotations")) };
                        let _ = unsafe { AppendMenuW(menu, MF_STRING, IDM_STOP, w!("Stop Task")) };
                        let _ = unsafe { AppendMenuW(menu, MF_STRING, IDM_QUIT, w!("Close Airfall")) };
                        let _ = unsafe { SetForegroundWindow(hwnd) };
                        let _ = unsafe { TrackPopupMenu(menu, TPM_RIGHTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None) };
                        let _ = unsafe { DestroyMenu(menu) };
                    }
                    return LRESULT(0);
                }
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xFFFF;
                match id {
                    IDM_OPEN => show_and_focus(hwnd),
                    IDM_LIVE => ctx.worker.send(UiAction::ToggleLive),
                    IDM_CLEAR => ctx.worker.send(UiAction::ClearOverlay),
                    IDM_STOP => {
                        session_worker::trigger_emergency_stop();
                    }
                    IDM_QUIT => {
                        let _ = freefall_windows::win::system_audio::restore_ducked_sessions();
                        let nid = tray_nid(hwnd, ctx.tray_icon);
                        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
                        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_CYCLE_MODE) };
                        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_SUMMON) };
                        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_TOGGLE_LIVE) };
                        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_EMERGENCY_STOP) };
                        ctx.worker.send(UiAction::Shutdown);
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = freefall_windows::win::system_audio::restore_ducked_sessions();
                let nid = tray_nid(hwnd, ctx.tray_icon);
                let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
                let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_CYCLE_MODE) };
                let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_SUMMON) };
                let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_TOGGLE_LIVE) };
                let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_EMERGENCY_STOP) };
                if !ctx.tray_icon.is_invalid() {
                    let _ = unsafe { DestroyIcon(ctx.tray_icon) };
                }
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
    } else if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn init_webview(
    hwnd: HWND,
    w_px: i32,
    worker: mpsc::Sender<UiAction>,
    latest: Arc<Mutex<Option<UiSnapshot>>>,
    webview_slot: Rc<RefCell<Option<ICoreWebView2>>>,
    ctrl_slot: Rc<RefCell<Option<ICoreWebView2Controller>>>,
) -> Result<(), String> {
    let data_dir = state::data_dir().join("WebView2");
    let _ = std::fs::create_dir_all(&data_dir);
    let data_dir_w = HSTRING::from(data_dir.to_string_lossy().as_ref());

    let (env_tx, env_rx) = mpsc::channel();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(data_dir_w.as_ptr()),
            None,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |res, env| {
                let _ = env_tx.send(res.and_then(|_| env.ok_or(windows_core::Error::empty())));
                Ok(())
            })),
        )
    }
    .map_err(|e| format!("WebView2 env: {e}"))?;

    let env = wait_with_pump(env_rx)
        .map_err(|e| format!("WebView2 wait: {e:?}"))?
        .map_err(|e| format!("WebView2 init: {e}"))?;

    let (ctrl_tx, ctrl_rx) = mpsc::channel();
    unsafe {
        env.CreateCoreWebView2Controller(
            hwnd,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, ctrl| {
                let _ = ctrl_tx.send(res.and_then(|_| ctrl.ok_or(windows_core::Error::empty())));
                Ok(())
            })),
        )
    }
    .map_err(|e| format!("WebView2 controller: {e}"))?;

    let controller = wait_with_pump(ctrl_rx)
        .map_err(|e| format!("WebView2 ctrl wait: {e:?}"))?
        .map_err(|e| format!("WebView2 ctrl create: {e}"))?;

    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
        let _ = controller.SetBounds(rc);
        let _ = controller.SetIsVisible(true);
        if let Ok(ctrl2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = ctrl2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 0,
                R: 12,
                G: 13,
                B: 16,
            });
        }
    }
    let webview = unsafe { controller.CoreWebView2() }.map_err(|e| format!("CoreWebView2: {e}"))?;
    if let Ok(settings) = unsafe { webview.Settings() } {
        let _ = unsafe { settings.SetAreDefaultContextMenusEnabled(false) };
        let _ = unsafe { settings.SetAreDevToolsEnabled(false) };
    }
    let mut perm_token = 0i64;
    let _ = unsafe {
        webview.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_sender, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
                    if args.PermissionKind(&mut kind).is_ok() && kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW);
                    }
                }
                Ok(())
            })),
            &mut perm_token,
        )
    };

    let wv_clone = webview.clone();
    let latest_clone = latest.clone();
    let mut token = 0i64;
    unsafe {
        webview.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    let mut raw = PWSTR(std::ptr::null_mut());
                    if args.TryGetWebMessageAsString(&mut raw).is_ok() {
                        let msg_s = CoTaskMemPWSTR::from(raw).to_string();
                        if let Ok(parsed) = serde_json::from_str::<JsMsg>(&msg_s) {
                            match parsed {
                                JsMsg::Ready => {
                                    if let Ok(g) = latest_clone.lock()
                                        && let Some(snap) = g.as_ref()
                                        && let Ok(j) = serde_json::to_string(snap)
                                    {
                                        let w = HSTRING::from(j);
                                        let _ = wv_clone.PostWebMessageAsJson(&w);
                                    }
                                }
                                JsMsg::SendText { text } => {
                                    let _ = worker.send(UiAction::SendText(text));
                                }
                                JsMsg::SetPtt { down } => {
                                    let _ = worker.send(UiAction::SetPtt(down));
                                }
                                JsMsg::ToggleMic { active } => {
                                    let _ = worker.send(UiAction::ToggleMic(active));
                                }
                                JsMsg::ToggleLive => {
                                    let _ = worker.send(UiAction::ToggleLive);
                                }
                                JsMsg::SetMode { mode } => {
                                    let _ = worker.send(UiAction::SetMode(mode));
                                }
                                JsMsg::Ghost { enabled } => {
                                    freefall_windows::win::ghost_worker::ENABLED
                                        .store(enabled, std::sync::atomic::Ordering::SeqCst);
                                    if !enabled {
                                        freefall_windows::win::ghost_worker::stop()
                                    }
                                    let _ = worker.send(UiAction::MemoryRefresh);
                                }
                                JsMsg::FileDrop => {
                                    if let Ok(ext) = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>()
                                        && let Ok(objects) = ext.AdditionalObjects()
                                        && let Ok(item) = objects.GetValueAtIndex(0)
                                        && let Ok(file) = item.cast::<ICoreWebView2File>()
                                    {
                                        let mut path = PWSTR::null();
                                        if file.Path(&mut path).is_ok() {
                                            freefall_windows::win::ghost_worker::enqueue_drop(
                                                CoTaskMemPWSTR::from(path).to_string(),
                                            );
                                        }
                                    }
                                }
                                JsMsg::Lasso => freefall_windows::win::lasso::toggle(),
                                JsMsg::StopAll | JsMsg::StopTask => {
                                    session_worker::trigger_emergency_stop();
                                }
                                JsMsg::StopWatch => {
                                    let _ = worker.send(UiAction::StopWatch);
                                }
                                JsMsg::ClearOverlay => {
                                    let _ = worker.send(UiAction::ClearOverlay);
                                }
                                JsMsg::SwitchMode { mode } => {
                                    let _ = worker.send(UiAction::SetMode(mode));
                                }
                                JsMsg::CycleMode => {
                                    let _ = worker.send(UiAction::CycleMode);
                                }
                                JsMsg::FallbackHydrogen => {
                                    let _ = worker.send(UiAction::FallbackHydrogen);
                                }
                                JsMsg::ApproveDryRun => {
                                    let _ = worker.send(UiAction::ApproveDryRun);
                                }
                                JsMsg::DiscardDryRun => {
                                    let _ = worker.send(UiAction::DiscardDryRun);
                                }
                                JsMsg::DismissNote => {
                                    let _ = worker.send(UiAction::DismissNote);
                                }
                                JsMsg::ResizeWindow { height } => {
                                    resize_pill(hwnd, w_px, height);
                                }
                                JsMsg::StartDrag => {
                                    let _ = ReleaseCapture();
                                    let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
                                }
                                JsMsg::MinimizeWindow => {
                                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                                }
                                JsMsg::HideWindow => {
                                    let _ = ShowWindow(hwnd, SW_HIDE);
                                }
                                JsMsg::ReplyConfirm { confirm_id, approved } => {
                                    let _ = worker.send(UiAction::ReplyConfirm { confirm_id, approved });
                                }
                                JsMsg::SaveSettings { settings } => {
                                    let _ = worker.send(UiAction::SaveSettings(settings));
                                }
                                JsMsg::SaveKey { account, value } => {
                                    let _ = worker.send(UiAction::SaveKey { account, value });
                                }
                                JsMsg::VerifyAndConfigureKey { vendor, value, base_url } => {
                                    let _ = worker.send(UiAction::VerifyAndConfigureKey { vendor, value, base_url });
                                }
                                JsMsg::SwitchVendor { vendor, model, base_url } => {
                                    let _ = worker.send(UiAction::SwitchVendor { vendor, model, base_url });
                                }
                                JsMsg::RefreshModels { vendor, base_url } => {
                                    let _ = worker.send(UiAction::RefreshModels { vendor, base_url });
                                }
                                JsMsg::OpenExternalUrl { url } => {
                                    open_external_url(&url);
                                }
                                JsMsg::SetVoice { voice } => {
                                    let _ = worker.send(UiAction::SetVoice(voice));
                                }
                                JsMsg::PreviewVoice { voice } => {
                                    let _ = worker.send(UiAction::PreviewVoice(voice));
                                }
                                JsMsg::TestMic { start } => {
                                    let _ = worker.send(UiAction::TestMic(start));
                                }
                                JsMsg::MemoryRefresh => {
                                    let _ = worker.send(UiAction::MemoryRefresh);
                                }
                                JsMsg::MemoryPin { kind, id, pinned } => {
                                    let _ = worker.send(UiAction::MemoryPin { kind, id, pinned });
                                }
                                JsMsg::MemoryUpdate { kind, id, text } => {
                                    let _ = worker.send(UiAction::MemoryUpdate { kind, id, text });
                                }
                                JsMsg::MemoryDelete { kind, id } => {
                                    let _ = worker.send(UiAction::MemoryDelete { kind, id });
                                }
                                JsMsg::MemoryClear => {
                                    let _ = worker.send(UiAction::MemoryClear);
                                }
                                JsMsg::DemoStart => {
                                    let _ = worker.send(UiAction::DemoStart);
                                }
                                JsMsg::DemoStop { name, save } => {
                                    let _ = worker.send(UiAction::DemoStop { name, save });
                                }
                                JsMsg::DemoCancel => {
                                    let _ = worker.send(UiAction::DemoCancel);
                                }
                                JsMsg::SkillRun { id } => {
                                    let _ = worker.send(UiAction::SkillRun { id });
                                }
                                JsMsg::SkillExport { id } => {
                                    let _ = worker.send(UiAction::SkillExport { id });
                                }
                                JsMsg::SkillImport { json } => {
                                    let _ = worker.send(UiAction::SkillImport { json });
                                }
                                JsMsg::SkillDelete { id } => {
                                    let _ = worker.send(UiAction::SkillDelete { id });
                                }
                                JsMsg::MistakeRuleUpdate { id, text } => {
                                    let _ = worker.send(UiAction::MistakeRuleUpdate { id, text });
                                }
                                JsMsg::MistakeRuleDelete { id } => {
                                    let _ = worker.send(UiAction::MistakeRuleDelete { id });
                                }
                                JsMsg::SetConfirmBeforeSend { enabled } => {
                                    let _ = worker.send(UiAction::SetConfirmBeforeSend(enabled));
                                }
                                JsMsg::SetSpokenReplies { enabled } => {
                                    let _ = worker.send(UiAction::SetSpokenReplies(enabled));
                                }
                                JsMsg::RefreshApps => {
                                    let _ = worker.send(UiAction::RefreshApps);
                                }
                                JsMsg::Ping => {
                                    let _ = worker.send(UiAction::PingProvider);
                                }
                                JsMsg::Reconnect => {
                                    let _ = worker.send(UiAction::Reconnect);
                                }
                            }
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )
    }
    .map_err(|e| format!("WebMessageReceived: {e}"))?;

    let html_w = HSTRING::from(UI_HTML.replace("{{APP_VERSION}}", env!("CARGO_PKG_VERSION")));
    unsafe { webview.NavigateToString(&html_w) }.map_err(|e| format!("NavigateToString: {e}"))?;

    *webview_slot.borrow_mut() = Some(webview);
    *ctrl_slot.borrow_mut() = Some(controller);
    Ok(())
}

fn run_app() -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("Airfall.Desktop.App"));
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr.is_err() {
            return Err(format!("COM init: {}", windows_core::Error::from(hr)));
        }
    }

    let cls_name = w!("AirfallFloatingPillWnd");
    let _mutex = unsafe { CreateMutexW(None, false, w!("Local\\AirfallDesktopApp")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if let Ok(existing) = unsafe { FindWindowW(cls_name, PCWSTR::null()) }
            && !existing.0.is_null()
        {
            show_and_focus(existing);
        }
        unsafe { CoUninitialize() };
        return Ok(());
    }

    let hinst = unsafe { GetModuleHandleW(None) }.map_err(|e| format!("hinst: {e}"))?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: cls_name,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        hbrBackground: HBRUSH::default(),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    let mut work = RECT::default();
    let _ = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as _), Default::default()) };
    let dpi = unsafe { GetDpiForSystem() }.max(96) as i32;
    let work_w = (work.right - work.left).max(400);
    let w_win = ((PILL_WIDTH_DIP * dpi) / 96).min(work_w - 32);
    let h_win = (PILL_MIN_HEIGHT_DIP * dpi) / 96;
    let x = work.left + (work_w - w_win) / 2;
    let y = work.top + (12 * dpi) / 96;

    let style = WS_POPUP | WS_CLIPCHILDREN | WS_MINIMIZEBOX | WS_SYSMENU;
    let ex_style = WS_EX_TOPMOST | WS_EX_APPWINDOW;
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            cls_name,
            w!("Airfall"),
            style,
            x,
            y,
            w_win,
            h_win,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW: {e}"))?;

    unsafe {
        freefall_windows::win::ghost_worker::accept_files(hwnd);
        // Hide Airfall's own floating bar from screen captures sent to Gemini.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as _,
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as _,
            std::mem::size_of::<u32>() as u32,
        );
        let backdrop = DWM_SYSTEMBACKDROP_TYPE(3); // DWMSBT_TRANSIENTWINDOW (Acrylic)
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as _,
            std::mem::size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );
        let border_col: u32 = 0x0024201E;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const _ as _,
            std::mem::size_of::<u32>() as u32,
        );
        let _ = RegisterHotKey(Some(hwnd), HOTKEY_CYCLE_MODE, HOT_KEY_MODIFIERS(MOD_CONTROL.0), b'D' as u32);
        let _ = RegisterHotKey(Some(hwnd), HOTKEY_SUMMON, HOT_KEY_MODIFIERS(MOD_ALT.0), b'K' as u32);
        let _ = RegisterHotKey(
            Some(hwnd),
            HOTKEY_TOGGLE_LIVE,
            HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0),
            b'K' as u32,
        );
        let _ = RegisterHotKey(
            Some(hwnd),
            HOTKEY_EMERGENCY_STOP,
            HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_SHIFT.0),
            b'X' as u32,
        );
        let hwnd_raw_cb = hwnd.0 as isize;
        freefall_windows::win::sidecar::set_shutdown_callback(Arc::new(move || {
            let _ = PostMessageW(Some(HWND(hwnd_raw_cb as _)), WM_COMMAND, WPARAM(IDM_QUIT), LPARAM(0));
        }));
        freefall_windows::win::sidecar::set_passthrough_callback(Arc::new(move |enable| {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw_cb as _)),
                WM_PASSTHROUGH,
                WPARAM(usize::from(enable)),
                LPARAM(0),
            );
        }));
        if let Some(big) = load_embedded_icon(32) {
            let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big.0 as isize)));
        }
        if let Some(small) = load_embedded_icon(16) {
            let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small.0 as isize)));
        }
    }

    let tray_icon = create_tray_icon();
    let nid = tray_nid(hwnd, tray_icon);
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };

    let latest = Arc::new(Mutex::new(None));
    let latest_cb = latest.clone();
    let hwnd_raw = hwnd.0 as isize;
    let worker = spawn_worker(Box::new(move |snap| {
        if let Ok(mut g) = latest_cb.lock() {
            *g = Some(snap);
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_raw as _)), WM_SNAPSHOT, WPARAM(0), LPARAM(0));
        }
    }));

    let webview_slot = Rc::new(RefCell::new(None));
    let ctrl_slot = Rc::new(RefCell::new(None));
    let worker_tx = worker.tx.clone();

    let mut ctx = Box::new(AppCtx {
        worker,
        latest: latest.clone(),
        webview: webview_slot.clone(),
        controller: ctrl_slot.clone(),
        tray_icon,
    });
    let ctx_ptr = &mut *ctx as *mut AppCtx as isize;
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr) };

    if let Err(e) = init_webview(hwnd, w_win, worker_tx, latest, webview_slot, ctrl_slot) {
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_CYCLE_MODE) };
        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_SUMMON) };
        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_TOGGLE_LIVE) };
        let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_EMERGENCY_STOP) };
        unsafe { CoUninitialize() };
        return Err(e);
    }

    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNA) };

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_QUIT {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        CoUninitialize();
    }
    drop(ctx);
    Ok(())
}

fn main() {
    if std::env::args().any(|a| a == "--self-test") {
        std::process::exit(self_test());
    }
    if let Err(e) = run_app() {
        eprintln!("Airfall desktop error: {e}");
        std::process::exit(1);
    }
}
