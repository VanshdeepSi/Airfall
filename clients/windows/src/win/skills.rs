//! Foreground identity and cancellation fence for native jobs.
use super::probe;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
static GENERATION: AtomicU64 = AtomicU64::new(1);
pub fn cancel() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}
pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}
pub fn status() -> Value {
    let hwnd = unsafe { GetForegroundWindow() };
    let pid = probe::owner_of(hwnd).0;
    let process = probe::image_path(pid).and_then(|s| {
        std::path::Path::new(&s)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    });
    json!({"ok":true,"ghost":super::ghost_worker::ENABLED.load(Ordering::SeqCst),"generation":generation(),"hwnd":hwnd.0 as isize,"pid":pid,"process":process})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_invalidates_dispatch() {
        let g = generation();
        cancel();
        assert_ne!(generation(), g);
    }
}
