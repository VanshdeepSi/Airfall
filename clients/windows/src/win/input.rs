//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use freefall_client_core::backend::Input;
use freefall_client_core::lines::Button;
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_SHIFT, VkKeyScanExW,
};

static CURSOR_SPEED: AtomicU8 = AtomicU8::new(1); // 0=instant, 1=fast, 2=smooth

pub fn set_cursor_speed(mode: &str) {
    let val = match mode.trim().to_ascii_lowercase().as_str() {
        "instant" => 0,
        "smooth" => 2,
        _ => 1,
    };
    CURSOR_SPEED.store(val, Ordering::Relaxed);
}

fn is_terminal_foreground() -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return false;
    }
    let pid = super::probe::pid_of(fg);
    let Some(path) = super::probe::image_path(pid) else {
        return false;
    };
    let exe = std::path::Path::new(&path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        exe.as_str(),
        "windowsterminal.exe" | "wt.exe" | "cmd.exe" | "powershell.exe" | "pwsh.exe" | "mintty.exe" | "conhost.exe"
    )
}

fn try_paste(text: &str, check: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
    let Some(lease) = super::clipboard::Lease::borrow(text)? else {
        // A physical Return or Tab may send a message or switch fields.
        if text.contains(['\n','\r','\t']) {
            return Err("Clipboard busy or contains rich data. Use a writable text field or copy plain text first.".into());
        }
        return Ok(false);
    };
    let result = check().and_then(|_| {
        if !lease.unchanged() {
            return Err("Clipboard changed before paste. Nothing pasted.".into());
        }
        send_paste()
    });
    lease.restore()?;
    result.map(|_| true)
}

fn send_paste() -> Result<(), String> {
    let scan_ctrl = unsafe { MapVirtualKeyW(VK_CONTROL.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let scan_shift = unsafe { MapVirtualKeyW(VK_SHIFT.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let scan_v = unsafe { MapVirtualKeyW(b'V' as u32, MAPVK_VK_TO_VSC) } as u16;
    let terminal = is_terminal_foreground();
    let sent = if terminal {
        let recs = [
            Record::Key { vk: VK_CONTROL.0, scan: scan_ctrl, flags: 0 },
            Record::Key { vk: VK_SHIFT.0, scan: scan_shift, flags: 0 },
            Record::Key { vk: b'V' as u16, scan: scan_v, flags: 0 },
            Record::Key { vk: b'V' as u16, scan: scan_v, flags: KEYEVENTF_KEYUP.0 },
            Record::Key { vk: VK_SHIFT.0, scan: scan_shift, flags: KEYEVENTF_KEYUP.0 },
            Record::Key { vk: VK_CONTROL.0, scan: scan_ctrl, flags: KEYEVENTF_KEYUP.0 },
        ];
        send(&recs) == recs.len()
    } else {
        let recs = [
            Record::Key { vk: VK_CONTROL.0, scan: scan_ctrl, flags: 0 },
            Record::Key { vk: b'V' as u16, scan: scan_v, flags: 0 },
            Record::Key { vk: b'V' as u16, scan: scan_v, flags: KEYEVENTF_KEYUP.0 },
            Record::Key { vk: VK_CONTROL.0, scan: scan_ctrl, flags: KEYEVENTF_KEYUP.0 },
        ];
        send(&recs) == recs.len()
    };
    // Give Chrome, Electron, Antigravity, and VS Code time to consume WM_PASTE before restoring clipboard.
    std::thread::sleep(Duration::from_millis(140));
    if !sent {
        return Err("input: Ctrl+V paste was blocked by UIPI".into());
    }
    Ok(())
}

pub fn needs_clipboard_fallback(text: &str) -> bool {
    !text.is_ascii() || text.contains(['\n', '\r', '\t']) || text.chars().count() > 14
}
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    WindowFromPoint,
};

use super::{monitor, probe, skills};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => {
            let resolved_scan = if scan == 0 && vk != 0 && (flags & keys::KEYEVENTF_UNICODE) == 0 {
                unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 }
            } else {
                scan
            };
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: resolved_scan,
                        dwFlags: KEYBD_EVENT_FLAGS(flags),
                        time: 0,
                        dwExtraInfo: EXTRA_INFO,
                    },
                },
            }
        }
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // Grace window (up to 350ms) for a user's finger lifting off Ctrl/Alt/Shift after Push-to-Talk.
        let mut guard_ok = keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        );
        if guard_ok.is_err() {
            for _ in 0..14 {
                std::thread::sleep(Duration::from_millis(25));
                guard_ok = keys::modifier_guard(
                    &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
                    &keys::held_vks(&self.held),
                );
                if guard_ok.is_ok() {
                    break;
                }
            }
        }
        guard_ok?;

        // Focus protection: if keyboard input is about to fire while Airfall's own HUD has focus
        // (and there is no mouse click earlier in the same batch), restore the last external window first.
        if target.is_none() {
            let has_mouse_click = events.iter().any(|e| matches!(e, PlannedEvent::MouseDown { .. }));
            let has_keys = events
                .iter()
                .any(|e| matches!(e, PlannedEvent::Unicode { .. } | PlannedEvent::KeyDown { .. }));
            if has_keys && !has_mouse_click {
                let fg = unsafe { GetForegroundWindow() };
                if !fg.0.is_null()
                    && super::probe::pid_of(fg) == std::process::id()
                    && let Some(ext) = super::last_external_hwnd()
                {
                    let _ = super::open::bring_window_to_front(ext);
                    std::thread::sleep(Duration::from_millis(45));
                }
            }
        }
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, layout) = screen_and_layout();
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let generation = skills::generation();
        let user_input = || {
            if skills::generation() == generation { monitor::user_input_count() } else { u64::MAX }
        };
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| owned_by(HWND(w as *mut _), t));
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let speed = CURSOR_SPEED.load(Ordering::Relaxed);
        // Smooth cursor interpolation, rhythmic wheel pulses, and Unicode atomic clipboard paste.
        let needs_custom_dispatch = events.iter().any(|e| {
            matches!(
                e,
                PlannedEvent::MouseMove { .. } | PlannedEvent::Scroll { .. }
            ) || matches!(e, PlannedEvent::Unicode { text } if needs_clipboard_fallback(text))
        });
        if speed == 0 && !needs_custom_dispatch {
            keys::drive(
                events,
                screen,
                &layout_fn(layout),
                &mut self.held,
                &mut send,
                &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
                &mut |ms, held| {
                    std::thread::sleep(Duration::from_millis(ms));
                    watch.check(held)
                },
            )?;
        } else {
            let mut landing: Option<Landing> = None;
            for (idx, ev) in events.iter().enumerate() {
                if let PlannedEvent::Unicode { text } = ev {
                    watch.check(&self.held)?;
                    if text.contains('\0') {
                        return Err("input: text contains an embedded NUL".into());
                    }
                    if needs_clipboard_fallback(text) && try_paste(text, || watch.check(&self.held))? {
                        continue;
                    }
                }
                if matches!(ev, PlannedEvent::MouseDown { .. })
                    && let Some(goal) = &landing
                {
                    goal.verify()?;
                    if let Some(target) = target
                        && !owned_by(unsafe { WindowFromPoint(goal.point) }, target)
                    {
                        return Err("off_target_window: target changed during hover".into());
                    }
                }
                if let PlannedEvent::Scroll { dx, dy } = ev {
                    let rem_x = *dx;
                    let rem_y = *dy;
                    if rem_x == 0 && rem_y == 0 {
                        continue;
                    }
                    let max_mag = rem_x.abs().max(rem_y.abs());
                    let steps = if max_mag <= 3 {
                        1
                    } else if max_mag <= 12 {
                        4
                    } else {
                        8
                    };
                    let mut acc_x = 0i64;
                    let mut acc_y = 0i64;
                    for s in 1..=steps {
                        watch.check(&self.held)?;
                        let target_x = (rem_x * s) / steps;
                        let target_y = (rem_y * s) / steps;
                        let px = target_x - acc_x;
                        let py = target_y - acc_y;
                        acc_x = target_x;
                        acc_y = target_y;
                        if px == 0 && py == 0 {
                            continue;
                        }
                        let pulse = [PlannedEvent::Scroll { dx: px, dy: py }];
                        keys::drive(
                            &pulse,
                            screen,
                            &layout_fn(layout),
                            &mut self.held,
                            &mut send,
                            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
                            &mut |ms, held| {
                                std::thread::sleep(Duration::from_millis(ms));
                                watch.check(held)
                            },
                        )?;
                        if s < steps {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    }
                    continue;
                }
                if let PlannedEvent::MouseMove { x, y } = ev {
                    let goal = Landing::new(*x, *y, screen)?;
                    let mut cur = POINT::default();
                    let _ = unsafe { GetCursorPos(&mut cur) };
                    let (sx, sy) = (cur.x as f64, cur.y as f64);
                    let dist = ((x - sx).powi(2) + (y - sy).powi(2)).sqrt();
                    let steps = if speed == 0 || dist < 6.0 {
                        1
                    } else if speed == 1 {
                        7
                    } else {
                        16
                    };
                    let step_ms = if speed == 1 { 4 } else { 6 };
                    for s in 1..=steps {
                        let (mx, my) = if s == steps {
                            (*x, *y)
                        } else {
                            let t = s as f64 / steps as f64;
                            let ease = 1.0 - (1.0 - t).powi(3);
                            (sx + (x - sx) * ease, sy + (y - sy) * ease)
                        };
                        let single = [PlannedEvent::MouseMove { x: mx, y: my }];
                        keys::drive(
                            &single,
                            screen,
                            &layout_fn(layout),
                            &mut self.held,
                            &mut send,
                            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
                            &mut |ms, held| {
                                std::thread::sleep(Duration::from_millis(ms));
                                watch.check(held)
                            },
                        )?;
                        if s < steps {
                            std::thread::sleep(Duration::from_millis(step_ms));
                            watch.check(&self.held)?;
                        }
                    }
                    goal.verify()?;
                    landing = Some(goal);
                    // Give WinUI 3 / Electron / Chrome hover hitboxes 28ms to settle before MouseDown.
                    if matches!(events.get(idx + 1), Some(PlannedEvent::MouseDown { .. })) {
                        std::thread::sleep(Duration::from_millis(28));
                    }
                    continue;
                }
                keys::drive(
                    std::slice::from_ref(ev),
                    screen,
                    &layout_fn(layout),
                    &mut self.held,
                    &mut send,
                    &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
                    &mut |ms, held| {
                        std::thread::sleep(Duration::from_millis(ms));
                        watch.check(held)
                    },
                )?;
            }
        }
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }

    fn open(&mut self, target: &str, mode: Mode) -> Result<&'static str, String> {
        super::open::open_target(target, mode)
    }

    fn focus_window(&mut self, query: &str, mode: Mode) -> Result<&'static str, String> {
        super::open::focus_window(query, mode)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, layout) = screen_and_layout();
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        if let Some(names) = self.held.names().first().map(|_| ()) {
            let _ = names;
        }
        Ok(names)
    }
}

/// Execute planned Drive-mode physical events directly (used by UIA Manifest fallback actions).
pub fn drive_physical_events(events: &[PlannedEvent]) -> Result<&'static str, String> {
    let mut inp = WinInput::default();
    inp.drive(events, None)
}

/// Normalize modifier names (`"ctrl"`, `"shift"`, `"alt"`) into Windows virtual key codes.
pub fn normalize_modifier_vks(modifiers: &[String]) -> Vec<u16> {
    let mut vks = Vec::new();
    for m in modifiers {
        let vk = match m.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(0x11u16), // VK_CONTROL
            "shift" => Some(0x10u16),          // VK_SHIFT
            "alt" | "option" => Some(0x12u16), // VK_MENU
            _ => None,
        };
        if let Some(code) = vk
            && !vks.contains(&code)
        {
            vks.push(code);
        }
    }
    vks
}

fn modifier_key_record(vk: u16, key_up: bool) -> Record {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    Record::Key {
        vk,
        scan,
        flags: if key_up { KEYEVENTF_KEYUP.0 } else { 0 },
    }
}

pub(super) fn undo_focused(target: HWND) -> bool {
    let z = b'Z' as u16;
    let ctrl = VK_CONTROL.0;
    let records = [
        modifier_key_record(ctrl, false),
        modifier_key_record(z, false),
        modifier_key_record(z, true),
        modifier_key_record(ctrl, true),
    ];
    if unsafe { GetForegroundWindow() } != target {
        return false;
    }
    if send(&records) == records.len() {
        true
    } else {
        force_release_modifiers();
        false
    }
}

/// RAII guard that guarantees all pressed modifier keys (`Ctrl`, `Shift`, `Alt`)
/// receive `KEYEVENTF_KEYUP` in reverse order even if an intermediate step fails.
struct ModifierGuard(Vec<u16>);

impl Drop for ModifierGuard {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        let recs: Vec<Record> = self
            .0
            .iter()
            .rev()
            .map(|&vk| modifier_key_record(vk, true))
            .collect();
        let _ = send(&recs);
    }
}

// Frame coordinates denote pixel centers. Use the same containing pixel as
// keys::absolute, private-mode hit testing and the tagged SendInput event.
fn pixel(x: f64, y: f64, screen: keys::VirtualScreen) -> Result<POINT, String> {
    if !x.is_finite() || !y.is_finite() {
        return Err("input: non-finite pointer target".into());
    }
    keys::absolute(x, screen[0], screen[2])?;
    keys::absolute(y, screen[1], screen[3])?;
    Ok(POINT { x: x.floor() as i32, y: y.floor() as i32 })
}

struct Landing {
    point: POINT,
    window: HWND,
    generation: u64,
    input: u64,
}

impl Landing {
    fn new(x: f64, y: f64, screen: keys::VirtualScreen) -> Result<Self, String> {
        let point = pixel(x, y, screen)?;
        let window = unsafe { WindowFromPoint(point) };
        if window.0.is_null() {
            return Err("input: no window at target".into());
        }
        Ok(Self { point, window, generation: skills::generation(), input: monitor::user_input_count() })
    }

    fn active(&self) -> Result<(), String> {
        if self.generation != skills::generation() || self.input == u64::MAX || self.input != monitor::user_input_count() {
            return Err("interrupted: pointer action cancelled".into());
        }
        Ok(())
    }

    fn verify(&self) -> Result<(), String> {
        self.active()?;
        let mut cur = POINT::default();
        unsafe { GetCursorPos(&mut cur) }.map_err(err("read cursor"))?;
        if cur.x != self.point.x || cur.y != self.point.y || unsafe { WindowFromPoint(cur) } != self.window {
            return Err("off_target_window: pointer or control moved before click".into());
        }
        Ok(())
    }
}

fn smooth_move_physical(goal: &Landing) -> Result<(), String> {
    let (x, y) = (goal.point.x as f64, goal.point.y as f64);
    let (screen, _) = screen_and_layout();
    let mut cur = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cur) };
    let (sx, sy) = (cur.x as f64, cur.y as f64);
    let dist = ((x - sx).powi(2) + (y - sy).powi(2)).sqrt();
    let speed = CURSOR_SPEED.load(Ordering::Relaxed);
    let steps = if speed == 0 || dist < 6.0 {
        1
    } else if speed == 1 {
        7
    } else {
        16
    };
    let step_ms = if speed == 1 { 4 } else { 6 };
    for s in 1..=steps {
        let (mx, my) = if s == steps {
            (x, y)
        } else {
            let t = s as f64 / steps as f64;
            let ease = 1.0 - (1.0 - t).powi(3);
            (sx + (x - sx) * ease, sy + (y - sy) * ease)
        };
        goal.active()?;
        let recs = keys::records(&[PlannedEvent::MouseMove { x: mx, y: my }], screen)?;
        if send(&recs) != recs.len() {
            return Err("input: Windows blocked pointer movement".into());
        }
        if s < steps {
            std::thread::sleep(Duration::from_millis(step_ms));
        }
    }
    goal.verify()
}

fn mouse_button_flags(button: Button) -> (u32, u32) {
    match button {
        Button::Left => (0x0002, 0x0004),
        Button::Right => (0x0008, 0x0010),
        Button::Middle => (0x0020, 0x0040),
    }
}

/// Atomically move to and click one or more physical `(x, y)` coordinates with optional
/// held modifiers (`ctrl`, `shift`, `alt`), 25ms modifier hold settle, 40ms mousedown->up,
/// and guaranteed RAII modifier release (`KEYEVENTF_KEYUP`).
pub fn click_points_atomic(
    points: &[(f64, f64)],
    button: Button,
    count: u32,
    hover_ms: u64,
    modifiers: &[String],
    first_unmodified: bool,
) -> Result<&'static str, String> {
    if points.is_empty() {
        return Err("input: no target points supplied".into());
    }
    let screen = screen_and_layout().0;
    let goals = points.iter().map(|&(x, y)| Landing::new(x, y, screen)).collect::<Result<Vec<_>, _>>()?;
    let mod_vks = normalize_modifier_vks(modifiers);
    let mut guard = ModifierGuard(Vec::new());
    let clicks = count.clamp(1, 3);
    let (dn_flag, up_flag) = mouse_button_flags(button);

    if !first_unmodified && !mod_vks.is_empty() {
        for &vk in &mod_vks {
            let rec = [modifier_key_record(vk, false)];
            if send(&rec) < 1 {
                return Err("input: Windows blocked pressing modifier key".into());
            }
            guard.0.push(vk);
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    for (idx, goal) in goals.iter().enumerate() {
        if idx == 1 && first_unmodified && !mod_vks.is_empty() {
            for &vk in &mod_vks {
                let rec = [modifier_key_record(vk, false)];
                if send(&rec) < 1 {
                    return Err("input: Windows blocked pressing modifier key".into());
                }
                guard.0.push(vk);
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        smooth_move_physical(goal)?;
        if hover_ms > 0 {
            std::thread::sleep(Duration::from_millis(hover_ms.min(800)));
        } else {
            std::thread::sleep(Duration::from_millis(24));
        }
        for c in 0..clicks {
            goal.verify()?;
            let dn = [Record::Mouse { dx: 0, dy: 0, data: 0, flags: dn_flag }];
            let up = [Record::Mouse { dx: 0, dy: 0, data: 0, flags: up_flag }];
            if send(&dn) < 1 {
                return Err("input: Windows blocked mouse down".into());
            }
            std::thread::sleep(Duration::from_millis(40));
            if send(&up) < 1 {
                return Err("input: Windows blocked mouse up".into());
            }
            if c + 1 < clicks {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        if idx + 1 < points.len() {
            std::thread::sleep(Duration::from_millis(45));
        }
    }

    if !guard.0.is_empty() {
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(guard);
    Ok(if points.len() > 1 { "multi-select" } else { "hid-events" })
}

struct MouseUpGuard(bool);
impl Drop for MouseUpGuard {
    fn drop(&mut self) {
        if self.0 {
            let up = [Record::Mouse { dx: 0, dy: 0, data: 0, flags: 0x0004 }];
            let _ = send(&up);
            self.0 = false;
        }
    }
}

/// Interpolate dense points between consecutive stroke vertices (~4px spacing).
pub fn interpolate_stroke(stroke: &[(f64, f64)], max_step_px: f64) -> Vec<(f64, f64)> {
    if stroke.len() <= 1 {
        return stroke.to_vec();
    }
    let step = max_step_px.max(1.0);
    let mut out = Vec::with_capacity(stroke.len() * 4);
    out.push(stroke[0]);
    for pair in stroke.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        let dist = (x1 - x0).hypot(y1 - y0);
        let segs = (dist / step).ceil().clamp(1.0, 200.0) as usize;
        for i in 1..=segs {
            let t = i as f64 / segs as f64;
            out.push((x0 + (x1 - x0) * t, y0 + (y1 - y0) * t));
        }
    }
    out
}

/// Continuous multi-stroke pointer drawing (`mouseDown -> interpolated move -> mouseUp`)
/// for MS Paint and canvas apps. Checks `skills::generation()` before every single point
/// and guarantees `mouseUp` via RAII guard even on abort or error.
pub fn draw_paths(
    strokes: &[Vec<(f64, f64)>],
    step_ms: u64,
    canvas_rect: Option<[f64; 4]>,
) -> Result<(usize, usize), String> {
    if strokes.is_empty() {
        return Err("draw_paths: no strokes supplied".into());
    }
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::ClipCursor(None) };
    let (screen, _) = screen_and_layout();
    let generation = skills::generation();
    let delay = Duration::from_millis(step_ms.clamp(1, 30));
    let mut strokes_done = 0usize;
    let mut points_done = 0usize;

    let clamp_to_canvas = |x: f64, y: f64| -> Result<(f64, f64), String> {
        if !x.is_finite() || !y.is_finite() {
            return Err("draw_paths: non-finite coordinate".into());
        }
        let (cx, cy) = if let Some([rx, ry, rw, rh]) = canvas_rect {
            if rw <= 2.0 || rh <= 2.0 {
                return Err("draw_paths: invalid canvas_rect".into());
            }
            (
                x.clamp(rx + 2.0, (rx + rw - 3.0).max(rx + 2.0)),
                y.clamp(ry + 2.0, (ry + rh - 3.0).max(ry + 2.0)),
            )
        } else {
            (x, y)
        };
        let _ = pixel(cx, cy, screen)?;
        Ok((cx, cy))
    };

    for raw_stroke in strokes {
        if raw_stroke.is_empty() {
            continue;
        }
        if skills::generation() != generation {
            return Err("draw_paths: aborted".into());
        }
        let validated = raw_stroke
            .iter()
            .map(|&(x, y)| clamp_to_canvas(x, y))
            .collect::<Result<Vec<_>, _>>()?;
        let dense = interpolate_stroke(&validated, 4.0);
        let (sx, sy) = dense[0];
        let move_start = keys::records(&[PlannedEvent::MouseMove { x: sx, y: sy }], screen)?;
        if send(&move_start) != move_start.len() {
            return Err("draw_paths: Windows blocked initial move".into());
        }
        std::thread::sleep(Duration::from_millis(12));
        if skills::generation() != generation {
            return Err("draw_paths: aborted".into());
        }
        let mut guard = MouseUpGuard(false);
        let dn = [Record::Mouse { dx: 0, dy: 0, data: 0, flags: 0x0002 }];
        if send(&dn) < 1 {
            return Err("draw_paths: Windows blocked mouseDown".into());
        }
        guard.0 = true;
        points_done += 1;
        std::thread::sleep(delay);
        for &(px, py) in dense.iter().skip(1) {
            if skills::generation() != generation {
                drop(guard);
                return Err("draw_paths: aborted mid-stroke".into());
            }
            let recs = keys::records(&[PlannedEvent::MouseMove { x: px, y: py }], screen)?;
            if send(&recs) != recs.len() {
                drop(guard);
                return Err("draw_paths: pointer move blocked".into());
            }
            points_done += 1;
            std::thread::sleep(delay);
        }
        drop(guard);
        std::thread::sleep(Duration::from_millis(16));
        strokes_done += 1;
    }
    Ok((strokes_done, points_done))
}

/// Out-of-band release of any held modifier keys (`Ctrl`, `Shift`, `Alt`, `Win`)
/// invoked by emergency Stop / `Esc x 2` so Windows never gets stuck with a held modifier.
pub fn force_release_modifiers() {
    // Do not synthesize key-up events for idle keys on the low-level hook thread.
    // Always release any software ClipCursor trap and any stuck mouse buttons/modifiers.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::ClipCursor(None) };
    let mut mouse_ups: Vec<Record> = Vec::with_capacity(3);
    for (vk, up_flag) in [(0x01i32, 0x0004u32), (0x02i32, 0x0010u32), (0x04i32, 0x0040u32)] {
        if unsafe { GetAsyncKeyState(vk) } < 0 {
            mouse_ups.push(Record::Mouse { dx: 0, dy: 0, data: 0, flags: up_flag });
        }
    }
    if !mouse_ups.is_empty() {
        let _ = send(&mouse_ups);
    }
    let mut recs: Vec<Record> = Vec::with_capacity(keys::MODIFIER_VKS.len() + 3);
    for &vk in keys::MODIFIER_VKS.iter().chain([0x10u16, 0x11u16, 0x12u16].iter()) {
        if unsafe { GetAsyncKeyState(vk as i32) } >= 0 {
            continue;
        }
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let ext = if matches!(vk, 0xA3 | 0xA5 | 0x5B | 0x5C) {
            keys::KEYEVENTF_EXTENDEDKEY
        } else {
            0
        };
        recs.push(Record::Key {
            vk,
            scan,
            flags: KEYEVENTF_KEYUP.0 | ext,
        });
    }
    let _ = send(&recs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_centers_and_dispatch_agree_on_every_pixel() {
        use freefall_client_core::plan::Mapping;
        for left in [-1920, 0, 1920] {
            let map = Mapping { region: [left as f64, 0.0, 1920.0, 1080.0], frame: [1920, 1080] };
            for i in 0..1920 {
                let (x, y) = map.to_global(i, i % 1080).unwrap();
                let pt = pixel(x, y, [left, 0, 1920, 1080]).unwrap();
                assert_eq!((pt.x, pt.y), (left + i as i32, i as i32 % 1080));
            }
        }
        for bad in [f64::NAN, f64::INFINITY, -0.1, 1920.0] {
            assert!(pixel(bad, 4.0, [0,0,1920,1080]).is_err());
        }
    }

    #[test]
    fn clipboard_fallback_handles_multiline_unicode_and_prompts() {
        assert!(!needs_clipboard_fallback("hello world"));
        assert!(needs_clipboard_fallback("line 1\nline 2"));
        assert!(needs_clipboard_fallback("नमस्ते दुनिया"));
        assert!(needs_clipboard_fallback(
            "Build a sleek React dashboard with live charts and responsive layout"
        ));
    }

    #[test]
    fn modifier_normalization_and_balanced_records() {
        let vks = normalize_modifier_vks(&[
            "CTRL".into(),
            "shift".into(),
            "Option".into(),
            "ctrl".into(),
            "unknown".into(),
        ]);
        assert_eq!(vks, vec![0x11, 0x10, 0x12]);
        let dn = modifier_key_record(0x11, false);
        let up = modifier_key_record(0x11, true);
        match (dn, up) {
            (Record::Key { vk: vd, flags: fd, .. }, Record::Key { vk: vu, flags: fu, .. }) => {
                assert_eq!(vd, 0x11);
                assert_eq!(vu, 0x11);
                assert_eq!(fd, 0);
                assert_ne!(fu & KEYEVENTF_KEYUP.0, 0);
            }
            _ => panic!("expected key records"),
        }
    }
}
