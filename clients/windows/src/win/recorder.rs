//! "Watch Me Do It" — Teach-by-Demonstration Recorder.
//!
//! Captures user mouse clicks (with off-hook UIA `ElementFromPoint` + window-relative
//! coordinates), double-clicks, typing bursts, and hotkeys while ignoring Airfall's
//! own floating window. Always aborts cleanly on `Esc x2` or `Stop` without ever
//! swallowing input or blocking the kill switch.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, WindowFromPoint};

use super::{ax, monitor, probe};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecordedStep {
    pub action: String, // "click" | "double_click" | "right_click" | "middle_click" | "type" | "hotkey"
    #[serde(default)]
    pub button: String,
    #[serde(default)]
    pub modifiers: Vec<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub process: String,
    #[serde(default)]
    pub window_title: String,
    #[serde(default)]
    pub window_class: String,
    #[serde(default)]
    pub window_rect: [i32; 4],
    #[serde(default)]
    pub automation_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub control_type: i32,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub class_name: String,
    #[serde(default)]
    pub parent_name: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub rel_x: f64,
    #[serde(default)]
    pub rel_y: f64,
    #[serde(default)]
    pub t_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecorderStatus {
    pub recording: bool,
    pub step_count: usize,
    pub steps: Vec<RecordedStep>,
}

struct RecorderState {
    recording: bool,
    steps: Vec<RecordedStep>,
    pending_text: String,
    pending_text_t_ms: u64,
}

static STATE: OnceLock<Mutex<RecorderState>> = OnceLock::new();
static RECORDING_FLAG: AtomicBool = AtomicBool::new(false);

fn state() -> &'static Mutex<RecorderState> {
    STATE.get_or_init(|| {
        Mutex::new(RecorderState {
            recording: false,
            steps: Vec::new(),
            pending_text: String::new(),
            pending_text_t_ms: 0,
        })
    })
}

pub fn is_recording() -> bool {
    RECORDING_FLAG.load(Ordering::Relaxed)
}

fn flush_pending_text(st: &mut RecorderState) {
    if !st.pending_text.is_empty() {
        let txt = std::mem::take(&mut st.pending_text);
        let t_ms = st.pending_text_t_ms;
        st.steps.push(RecordedStep {
            action: "type".into(),
            button: String::new(),
            modifiers: Vec::new(),
            text: txt,
            keys: Vec::new(),
            process: String::new(),
            window_title: String::new(),
            window_class: String::new(),
            window_rect: [0, 0, 0, 0],
            automation_id: String::new(),
            name: String::new(),
            control_type: 0,
            role: String::new(),
            class_name: String::new(),
            parent_name: String::new(),
            x: 0,
            y: 0,
            rel_x: 0.0,
            rel_y: 0.0,
            t_ms,
        });
    }
}

/// Pure helper: should a click within 420ms & 8px collapse into `double_click`?
pub fn should_coalesce_double_click(prev: &RecordedStep, button: &str, x: i32, y: i32, t_ms: u64) -> bool {
    prev.action == "click"
        && prev.button == "left"
        && button == "left"
        && t_ms.saturating_sub(prev.t_ms) <= 420
        && (x - prev.x).abs() <= 8
        && (y - prev.y).abs() <= 8
}

/// Pure helper: map virtual key + shift to printable ASCII char (when ctrl/alt not held).
pub fn vk_to_printable(vk: u32, shift: bool) -> Option<char> {
    if (0x41..=0x5A).contains(&vk) {
        let base = (vk as u8) as char;
        return Some(if shift { base } else { base.to_ascii_lowercase() });
    }
    if (0x30..=0x39).contains(&vk) {
        let idx = (vk - 0x30) as usize;
        let normal = b"0123456789";
        let shifted = b")!@#$%^&*(";
        return Some((if shift { shifted[idx] } else { normal[idx] }) as char);
    }
    let ch = match vk {
        0x20 => ' ',
        0xBA => if shift { ':' } else { ';' },
        0xBB => if shift { '+' } else { '=' },
        0xBC => if shift { '<' } else { ',' },
        0xBD => if shift { '_' } else { '-' },
        0xBE => if shift { '>' } else { '.' },
        0xBF => if shift { '?' } else { '/' },
        0xC0 => if shift { '~' } else { '`' },
        0xDB => if shift { '{' } else { '[' },
        0xDC => if shift { '|' } else { '\\' },
        0xDD => if shift { '}' } else { ']' },
        0xDE => if shift { '"' } else { '\'' },
        _ => return None,
    };
    Some(ch)
}

/// Pure helper: map special/hotkey VK codes to canonical Airfall key names.
pub fn vk_to_key_name(vk: u32) -> Option<String> {
    if (0x41..=0x5A).contains(&vk) {
        return Some(((vk as u8).to_ascii_lowercase() as char).to_string());
    }
    if (0x30..=0x39).contains(&vk) {
        return Some((vk as u8 as char).to_string());
    }
    if (0x70..=0x7B).contains(&vk) {
        return Some(format!("f{}", vk - 0x6F));
    }
    let name = match vk {
        0x08 => "backspace",
        0x09 => "tab",
        0x0D => "return",
        0x20 => "space",
        0x21 => "pageup",
        0x22 => "pagedown",
        0x23 => "end",
        0x24 => "home",
        0x25 => "left",
        0x26 => "up",
        0x27 => "right",
        0x28 => "down",
        0x2E => "delete",
        _ => return None,
    };
    Some(name.to_string())
}

/// Pure helper: format modifier flags + key VK into a normalized hotkey vector.
pub fn format_hotkey(vk: u32, ctrl: bool, alt: bool, shift: bool) -> Option<Vec<String>> {
    let key = vk_to_key_name(vk)?;
    let mut out = Vec::new();
    if ctrl {
        out.push("ctrl".into());
    }
    if alt {
        out.push("alt".into());
    }
    if shift {
        out.push("shift".into());
    }
    out.push(key);
    Some(out)
}

/// Pure helper: should a click targeting `target_pid` be ignored because it hit Airfall itself?
pub fn should_ignore_pid(target_pid: u32, own_pid: u32) -> bool {
    target_pid != 0 && target_pid == own_pid
}

fn is_self_window_at(x: i32, y: i32) -> bool {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return false;
        }
        should_ignore_pid(probe::pid_of(hwnd), std::process::id())
    }
}

fn run_recorder_loop(rx: Receiver<monitor::DemoRawEvent>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    // Resolve protection off the input hook. Never save a partial routine on a protected field.
    let automation: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
    while let Ok(ev) = rx.recv() {
        if !RECORDING_FLAG.load(Ordering::Relaxed) {
            break;
        }
        match ev {
            monitor::DemoRawEvent::MouseClick {
                x,
                y,
                button,
                modifiers,
                t_ms,
            } => {
                if is_self_window_at(x, y) {
                    continue;
                }
                let info = ax::element_at_point(x, y).ok();
                if info.is_none() {
                    abort_if_recording();
                    break;
                }
                if let Ok(mut st) = state().lock() {
                    if !st.recording {
                        break;
                    }
                    flush_pending_text(&mut st);
                    if let Some(prev) = st.steps.last_mut()
                        && should_coalesce_double_click(prev, &button, x, y, t_ms)
                    {
                        prev.action = "double_click".into();
                        prev.t_ms = t_ms;
                        continue;
                    }
                    let action = match button.as_str() {
                        "right" => "right_click",
                        "middle" => "middle_click",
                        _ => "click",
                    };
                    let mut step = RecordedStep {
                        action: action.into(),
                        button,
                        modifiers,
                        text: String::new(),
                        keys: Vec::new(),
                        process: String::new(),
                        window_title: String::new(),
                        window_class: String::new(),
                        window_rect: [0, 0, 0, 0],
                        automation_id: String::new(),
                        name: String::new(),
                        control_type: 0,
                        role: String::new(),
                        class_name: String::new(),
                        parent_name: String::new(),
                        x,
                        y,
                        rel_x: 0.0,
                        rel_y: 0.0,
                        t_ms,
                    };
                    if let Some(el) = info {
                        step.process = el.process;
                        step.window_title = el.window_title;
                        step.window_class = el.window_class;
                        step.window_rect = el.window_rect;
                        step.automation_id = el.automation_id;
                        step.name = el.name;
                        step.control_type = el.control_type;
                        step.role = el.role;
                        step.class_name = el.class_name;
                        step.parent_name = el.parent_name;
                        step.rel_x = el.rel_x;
                        step.rel_y = el.rel_y;
                    }
                    st.steps.push(step);
                }
            }
            monitor::DemoRawEvent::KeyDown {
                vk,
                ctrl,
                alt,
                shift,
                t_ms,
                ..
            } => {
                // The skill naming prompt belongs to Airfall and is never part of the demonstration.
                let foreground = unsafe { GetForegroundWindow() };
                if should_ignore_pid(probe::pid_of(foreground), std::process::id()) {
                    continue;
                }
                let safe = automation.as_ref().is_some_and(|uia| unsafe {
                    uia.GetFocusedElement().and_then(|el| el.CurrentIsPassword()).is_ok_and(|v| !v.as_bool())
                });
                if !safe {
                    abort_if_recording();
                    break;
                }
                // Skip standalone modifier presses and Escape (handled by kill-switch)
                if matches!(vk, 0x10 | 0x11 | 0x12 | 0x1B | 0x5B | 0x5C | 0xA0..=0xA5) {
                    continue;
                }
                if let Ok(mut st) = state().lock() {
                    if !st.recording {
                        break;
                    }
                    if !ctrl && !alt {
                        if vk == 0x08 && !st.pending_text.is_empty() {
                            st.pending_text.pop();
                            continue;
                        }
                        if let Some(ch) = vk_to_printable(vk, shift) {
                            if st.pending_text.is_empty() {
                                st.pending_text_t_ms = t_ms;
                            }
                            st.pending_text.push(ch);
                            continue;
                        }
                    }
                    flush_pending_text(&mut st);
                    if let Some(keys) = format_hotkey(vk, ctrl, alt, shift) {
                        st.steps.push(RecordedStep {
                            action: "hotkey".into(),
                            button: String::new(),
                            modifiers: Vec::new(),
                            text: String::new(),
                            keys,
                            process: String::new(),
                            window_title: String::new(),
                            window_class: String::new(),
                            window_rect: [0, 0, 0, 0],
                            automation_id: String::new(),
                            name: String::new(),
                            control_type: 0,
                            role: String::new(),
                            class_name: String::new(),
                            parent_name: String::new(),
                            x: 0,
                            y: 0,
                            rel_x: 0.0,
                            rel_y: 0.0,
                            t_ms,
                        });
                    }
                }
            }
        }
    }
    drop(automation);
    unsafe {
        CoUninitialize();
    }
}

pub fn start() -> Result<(), String> {
    let mut st = state().lock().map_err(|_| "recorder: poisoned")?;
    st.recording = true;
    st.steps.clear();
    st.pending_text.clear();
    st.pending_text_t_ms = 0;
    RECORDING_FLAG.store(true, Ordering::SeqCst);
    let (tx, rx): (Sender<monitor::DemoRawEvent>, Receiver<monitor::DemoRawEvent>) = mpsc::channel();
    monitor::set_demo_sink(Some(tx));
    drop(st);

    std::thread::Builder::new()
        .name("airfall-demo-recorder".into())
        .spawn(move || run_recorder_loop(rx))
        .map_err(|e| {
            RECORDING_FLAG.store(false, Ordering::SeqCst);
            monitor::set_demo_sink(None);
            format!("recorder thread: {e}")
        })?;
    Ok(())
}

pub fn stop() -> Vec<RecordedStep> {
    RECORDING_FLAG.store(false, Ordering::SeqCst);
    monitor::set_demo_sink(None);
    if let Ok(mut st) = state().lock() {
        st.recording = false;
        flush_pending_text(&mut st);
        return std::mem::take(&mut st.steps);
    }
    Vec::new()
}

/// Guardrail #3: cleanly exit demo recording on Esc x2 or Stop without swallowing input.
pub fn abort_if_recording() {
    if RECORDING_FLAG.swap(false, Ordering::SeqCst) {
        monitor::set_demo_sink(None);
        if let Ok(mut st) = state().lock() {
            st.recording = false;
            st.pending_text.clear();
            st.steps.clear();
        }
    }
}

pub fn status() -> RecorderStatus {
    if let Ok(st) = state().lock() {
        let extra = usize::from(!st.pending_text.is_empty());
        RecorderStatus {
            recording: st.recording,
            step_count: st.steps.len() + extra,
            steps: st.steps.clone(),
        }
    } else {
        RecorderStatus {
            recording: false,
            step_count: 0,
            steps: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_double_clicks_and_rejects_far_or_late_clicks() {
        let first = RecordedStep {
            action: "click".into(),
            button: "left".into(),
            modifiers: Vec::new(),
            text: String::new(),
            keys: Vec::new(),
            process: "powerpnt.exe".into(),
            window_title: "Deck".into(),
            window_class: "PPTFrameClass".into(),
            window_rect: [0, 0, 1000, 800],
            automation_id: "btn".into(),
            name: "OK".into(),
            control_type: 50000,
            role: "button".into(),
            class_name: "Button".into(),
            parent_name: "Ribbon".into(),
            x: 120,
            y: 200,
            rel_x: 0.12,
            rel_y: 0.25,
            t_ms: 1000,
        };
        assert!(should_coalesce_double_click(&first, "left", 123, 202, 1280));
        assert!(!should_coalesce_double_click(&first, "right", 120, 200, 1100));
        assert!(!should_coalesce_double_click(&first, "left", 145, 200, 1100));
        assert!(!should_coalesce_double_click(&first, "left", 120, 200, 1600));
    }

    #[test]
    fn maps_typing_and_hotkeys_cleanly() {
        assert_eq!(vk_to_printable(0x41, false), Some('a'));
        assert_eq!(vk_to_printable(0x41, true), Some('A'));
        assert_eq!(vk_to_printable(0x33, false), Some('3'));
        assert_eq!(vk_to_printable(0x20, false), Some(' '));
        assert_eq!(format_hotkey(0x47, true, false, false), Some(vec!["ctrl".into(), "g".into()]));
        assert_eq!(format_hotkey(0x0D, false, false, false), Some(vec!["return".into()]));
        assert_eq!(format_hotkey(0x4E, true, false, true), Some(vec!["ctrl".into(), "shift".into(), "n".into()]));
    }

    #[test]
    fn ignores_airfall_own_pid() {
        assert!(should_ignore_pid(4242, 4242));
        assert!(!should_ignore_pid(1000, 4242));
        assert!(!should_ignore_pid(0, 4242));
    }

    #[test]
    fn abort_clears_recording_cleanly() {
        {
            let mut st = state().lock().unwrap();
            st.recording = true;
            st.pending_text = "abc".into();
            RECORDING_FLAG.store(true, Ordering::SeqCst);
        }
        abort_if_recording();
        assert!(!is_recording());
        let st = status();
        assert!(!st.recording);
        assert_eq!(st.step_count, 0);
    }
}
