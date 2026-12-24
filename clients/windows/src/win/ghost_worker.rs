//! A background job has no foreground input fallback. All controls are re-resolved
//! inside the pinned window on the request's COM thread.
mod pip;
use super::{ax, capture, open, probe, skills};
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering::SeqCst},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{Accessibility::*, WindowsAndMessaging::*},
};
use windows::core::BSTR;

pub use pip::{accept_files, drop_file, enqueue_drop, preview_status, take_drop};
pub static ENABLED: AtomicBool = AtomicBool::new(false);
static TARGET: Mutex<Option<(isize, u32, u64)>> = Mutex::new(None);
pub fn stop() {
    *TARGET.lock().unwrap() = None;
    let _ = take_drop();
    pip::close()
}
pub fn is_background(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    let word = t.split(|c: char| !c.is_alphanumeric() && c != '_').next();
    ENABLED.load(SeqCst)
        || word == Some("ghost")
        || t.starts_with("do this in the background")
        || t.starts_with("in the background")
}
fn permitted(w: &open::WindowSummary) -> bool {
    !capture::excluded_apps_snapshot()
        .iter()
        .any(|v| w.process.to_lowercase().contains(v) || w.title.to_lowercase().contains(v))
}
fn valid(hwnd: isize, pid: u32) -> bool {
    let current = *TARGET.lock().unwrap();
    current.is_some_and(|(h, p, t)| {
        h == hwnd && p == pid && probe::owner_of(probe::hwnd(h)).0 == p && probe::start_time(p) == Some(t)
    })
}
fn perform(el: &IUIAutomationElement, op: &str, req: &Value, root: HWND) -> Option<()> {
    unsafe {
        if el.CurrentIsPassword().ok()?.as_bool() || !el.CurrentIsEnabled().ok()?.as_bool() {
            return None;
        }
        let text = req["text"].as_str().unwrap_or("");
        if text.len() > 4000 || text.chars().any(char::is_control) {
            return None;
        }
        match op {
            "invoke" => el
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                .ok()?
                .Invoke()
                .ok(),
            "select" => el
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .ok()?
                .Select()
                .ok(),
            "toggle" => el
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .ok()?
                .Toggle()
                .ok(),
            "scroll" => el
                .GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
                .ok()?
                .SetScrollPercent(-1., req["percent"].as_f64()?.clamp(0., 100.))
                .ok(),
            "set_value" => {
                let pattern = el
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok()?;
                if pattern.CurrentIsReadOnly().ok()?.as_bool() {
                    return None;
                }
                pattern.SetValue(&BSTR::from(text)).ok()?;
                (pattern.CurrentValue().ok()?.to_string() == text).then_some(())
            }
            "append" => {
                let child = el.CurrentNativeWindowHandle().ok()?;
                if !IsChild(root, child).as_bool()
                    || !el.CurrentClassName().ok()?.to_string().eq_ignore_ascii_case("edit")
                    || GetWindowLongW(child, GWL_STYLE) as u32 & (ES_PASSWORD as u32 | ES_READONLY as u32) != 0
                {
                    return None;
                }
                for c in text.encode_utf16() {
                    if req["generation"] != skills::generation() {
                        return None;
                    }
                    PostMessageW(Some(child), WM_CHAR, WPARAM(c as usize), LPARAM(1)).ok()?;
                }
                Some(())
            }
            _ => None,
        }
    }
}
fn handle(req: &Value) -> Option<Value> {
    let op = req["op"].as_str()?;
    if req["generation"] != skills::generation() {
        return None;
    }
    if op == "list" {
        let last = super::last_external_hwnd().map(|h| h.0 as isize);
        let windows:Vec<_>=open::list_windows().iter().filter(|w|permitted(w) && !w.title.is_empty()).map(|w|
            json!({"hwnd":w.hwnd,"pid":w.pid,"process":w.process,"title":w.title,"recent":last==Some(w.hwnd),"active":w.active})).collect();
        return Some(json!({"ok":true,"windows":windows}));
    }
    let h = req["hwnd"].as_i64()? as isize;
    let pid = req["pid"].as_u64()? as u32;
    if op == "close" {
        if TARGET
            .lock()
            .unwrap()
            .is_some_and(|(hwnd, owner, _)| hwnd == h && owner == pid)
        {
            stop()
        }
        return Some(json!({"ok":true}));
    }
    let win = open::list_windows()
        .into_iter()
        .find(|w| w.hwnd == h && w.pid == pid && permitted(w))?;
    if op == "start" {
        let started = probe::start_time(pid)?;
        if req["generation"] != skills::generation() {
            return None;
        }
        stop();
        *TARGET.lock().unwrap() = Some((h, pid, started));
        let generation = req["generation"].as_u64()?;
        if generation != skills::generation() {
            stop();
            return None;
        }
        pip::start(h, pid, generation);
    }
    if !valid(h, pid) {
        return None;
    }
    if let Some(text) = req["ticker"].as_str() {
        pip::ticker(text, op == "pause")
    }
    match op {
        "start" | "manifest" => Some(json!({"ok":true,"manifest":ax::window_manifest(win.hwnd).ok()?})),
        "release" => {
            ENABLED.store(false, SeqCst);
            Some(json!({"ok":true}))
        }
        "pause" => Some(json!({"ok":true})),
        "poll" => Some(json!({"ok":true,"allow":pip::allowed()})),
        _ => {
            let el = ax::background_element(
                h,
                req["id"].as_u64()? as u32,
                req["name"].as_str()?,
                req["automation_id"].as_str().unwrap_or(""),
                op == "scroll",
            )?;
            if req["generation"] != skills::generation() || !valid(h, pid) {
                return None;
            }
            let fg = unsafe { GetForegroundWindow() };
            perform(&el, op, req, probe::hwnd(h))?;
            // Some custom providers activate their own top-level window. Pause
            // before any subsequent action if the app changed the foreground.
            if fg != probe::hwnd(h) && unsafe { GetForegroundWindow() } == probe::hwnd(h) {
                return None;
            }
            Some(json!({"ok":true}))
        }
    }
}
pub fn dispatch(body: &[u8]) -> Value {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|r| handle(&r))
        .unwrap_or_else(|| json!({"ok":false,"requires_foreground":true}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unsupported_does_not_move_or_focus() {
        let fg = unsafe { GetForegroundWindow() };
        let before = super::super::cursor_pos();
        assert_eq!(dispatch(b"{}")["requires_foreground"], true);
        assert_eq!(fg, unsafe { GetForegroundWindow() });
        let after = super::super::cursor_pos();
        assert_eq!((before.x, before.y), (after.x, after.y));
    }
}
