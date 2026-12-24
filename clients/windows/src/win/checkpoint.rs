//! Native inverses for the transaction journal. Never focus another app to deliver Ctrl+Z.
use super::{input, probe, skills};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::*,
};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Placement {
    hwnd: isize,
    pid: u32,
    started: u64,
    process: String,
    rect: [i32; 4],
    show: u32,
}
fn placement(h: HWND) -> Option<Placement> {
    let pid = probe::pid_of(h);
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let mut p = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(h, &mut p) }.ok()?;
    let r = p.rcNormalPosition;
    Some(Placement {
        hwnd: h.0 as isize,
        pid,
        started: probe::start_time(pid)?,
        process: probe::image_path(pid)?,
        rect: [r.left, r.top, r.right, r.bottom],
        show: p.showCmd,
    })
}
fn restore(old: &Placement, expected: &Placement) -> bool {
    let h = probe::hwnd(old.hwnd);
    if old.hwnd != expected.hwnd
        || old.pid != expected.pid
        || old.started != expected.started
        || placement(h).as_ref() != Some(expected)
    {
        return false;
    }
    let [left, top, right, bottom] = old.rect;
    let mut p = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetWindowPlacement(h, &mut p).is_err() {
            return false;
        }
        p.rcNormalPosition = RECT {
            left,
            top,
            right,
            bottom,
        };
        p.showCmd = old.show;
        SetWindowPlacement(h, &p).is_ok()
    }
}
pub fn dispatch(body: &[u8]) -> Value {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return json!({"ok":false});
    };
    let fg = unsafe { GetForegroundWindow() };
    if req["op"] == "snapshot" {
        let target = req["hwnd"].as_i64().map(|i| probe::hwnd(i as isize)).unwrap_or(fg);
        let clip = if req["clipboard"] == true {
            input::read_clipboard_text()
        } else {
            None
        };
        return json!({"ok":true,"generation":skills::generation(),"window":placement(target),"clipboard":clip,"foreground":fg.0 as isize});
    }
    if req["generation"].as_u64() != Some(skills::generation()) {
        return json!({"ok":false});
    }
    let ok = match req["op"].as_str() {
        Some("clipboard") => req["before"].as_str().is_some_and(|old| {
            input::read_clipboard_text().as_deref() == req["after"].as_str() && input::write_clipboard_text(Some(old))
        }),
        Some("window") => match (
            serde_json::from_value(req["before"].clone()),
            serde_json::from_value(req["after"].clone()),
        ) {
            (Ok(old), Ok(expected)) => restore(&old, &expected),
            _ => false,
        },
        Some("edit") => placement(fg).is_some_and(|p| {
            req["before"]["hwnd"] == p.hwnd
                && req["before"]["pid"] == p.pid
                && req["before"]["started"] == p.started
                && input::undo_focused(fg)
        }),
        _ => false,
    };
    json!({"ok":ok})
}
