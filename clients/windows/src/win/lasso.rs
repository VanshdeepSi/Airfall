//! Each activation accepts exactly one physical gesture. The renderer owns
//! the stroke. Slow OCR and UIA never hold a render or input lock.
use super::{ax, capture, jpeg::Jpeg, ocr, open};
use serde_json::{Value, json};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::*};

static HOLDING: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);
static EPOCH: AtomicU64 = AtomicU64::new(0);
static TAKEN: AtomicBool = AtomicBool::new(false);
type Pending = (Instant, mpsc::Receiver<Result<Value, String>>);
static REGIONS: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

pub fn epoch() -> u64 {
    EPOCH.load(SeqCst)
}
pub fn abort() {
    HOLDING.store(false, SeqCst);
    ARMED.store(false, SeqCst);
    EPOCH.fetch_add(1, SeqCst);
    if let Ok(mut r) = REGIONS.lock() {
        r.clear()
    }
}
pub fn toggle() {
    if ARMED.fetch_xor(true, SeqCst) {
        abort()
    }
}
pub fn hotkey() {
    toggle();
    if std::env::var("AIRFALL_LASSO_MODE").is_ok_and(|mode| mode.eq_ignore_ascii_case("hold")) {
        HOLDING.store(ARMED.load(SeqCst), SeqCst);
    }
}
pub fn register(hwnd: HWND) {
    let mods = match std::env::var("AIRFALL_LASSO_HOTKEY")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "off" => return,
        "alt+shift+space" => MOD_ALT | MOD_SHIFT,
        _ => MOD_ALT,
    };
    unsafe {
        let _ = RegisterHotKey(Some(hwnd), 82, mods | MOD_NOREPEAT, VK_SPACE.0.into());
    }
}
type Point = [i32; 2];
fn bounds(points: &[Point]) -> [i32; 4] {
    let [mut l, mut t] = points[0];
    let (mut r, mut b) = (l, t);
    for &[x, y] in points {
        l = l.min(x);
        t = t.min(y);
        r = r.max(x);
        b = b.max(y)
    }
    [l, t, r - l + 1, b - t + 1]
}

#[derive(Default)]
pub(super) struct Ink {
    pub active: bool,
    pub stroke: Vec<Point>,
    pub badges: Vec<Point>,
    seen: u64,
    changed: Option<Instant>,
}
impl Ink {
    pub fn tick(&mut self) -> bool {
        let was_active = self.active;
        if HOLDING.load(SeqCst) && unsafe { GetAsyncKeyState(VK_SPACE.0.into()) } >= 0 {
            HOLDING.store(false, SeqCst);
            if self.stroke.is_empty() {
                ARMED.store(false, SeqCst);
            } else {
                self.release();
            }
        }
        let expired = self.changed.is_some_and(|t| t.elapsed() > Duration::from_secs(30));
        if expired {
            abort()
        }
        let clear = self.seen != epoch() || TAKEN.swap(false, SeqCst);
        let active = ARMED.load(SeqCst);
        let dirty = clear || active != was_active || active;
        if clear {
            self.stroke.clear();
            self.badges.clear();
            self.changed = None;
            self.seen = epoch()
        }
        if active && !self.active {
            self.changed = Some(Instant::now());
            if self.badges.len() == 2 {
                self.badges.clear();
                REGIONS.lock().unwrap().clear()
            }
        }
        self.active = active;
        dirty
    }
    pub fn push(&mut self, p: Point) {
        if self.stroke.last() != Some(&p) && self.stroke.len() < 8192 {
            self.stroke.push(p)
        }
    }
    pub fn release(&mut self) {
        HOLDING.store(false, SeqCst);
        self.active = false;
        if !ARMED.swap(false, SeqCst) || self.stroke.is_empty() {
            return;
        }
        let rect = bounds(&self.stroke);
        self.stroke.clear();
        self.badges.push([rect[0], rect[1]]);
        let now = Instant::now();
        self.changed = Some(now);
        let (tx, rx) = mpsc::channel();
        let mut regions = REGIONS.lock().unwrap();
        if self.seen != epoch() {
            return;
        }
        regions.push((now, rx));
        drop(regions);
        std::thread::spawn(move || {
            let _ = super::init();
            let _ = tx.send(ground(rect));
        });
    }
}
fn ground(rect: [i32; 4]) -> Result<Value, String> {
    let [x, y, w, h] = rect;
    let img = capture::screen_region(rect)?;
    let jpeg = Jpeg::new()?.encode_with_quality(&img, 0.96)?;
    let text = ocr::recognize_bgra(&img, None).map(|o| o.text).unwrap_or_default();
    let windows: Vec<_> = open::list_windows()
        .into_iter()
        .filter(|win| {
            let [a, b, c, d] = win.rect;
            !win.minimized
                && a < i64::from(x + w)
                && b < i64::from(y + h)
                && a + c > i64::from(x)
                && b + d > i64::from(y)
        })
        .take(4)
        .map(|win| {
            let mut elements = Vec::new();
            if let Ok(m) = ax::window_manifest(win.hwnd) {
                for e in m
                    .elements
                    .into_iter()
                    .filter(|e| e.x < x + w && e.y < y + h && e.x + e.w > x && e.y + e.h > y)
                    .take(32)
                {
                    elements.push(json!({"role":e.role,"name":e.name,"id":e.automation_id,"bbox":e.bbox_phys}));
                }
            }
            json!({"process":win.process,"title":win.title,"elements":elements})
        })
        .collect();
    Ok(json!({"rect":rect,"jpeg":capture::base64_encode(&jpeg),"ocr":text,"windows":windows}))
}
pub fn take() -> Value {
    let generation = epoch();
    let pending = std::mem::take(&mut *REGIONS.lock().unwrap());
    if !pending.is_empty() {
        TAKEN.store(true, SeqCst)
    }
    let cursor = super::cursor_pos();
    let mut regions = Vec::new();
    for (time, rx) in pending {
        if time.elapsed() > Duration::from_secs(30) {
            continue;
        }
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(data)) => regions.push(data),
            _ => return json!({"ok":false,"error":"Selection unavailable or excluded"}),
        }
    }
    if generation != epoch() {
        return json!({"ok":false});
    }
    json!({"ok":true,"regions":regions,"cursor_point":[cursor.x,cursor.y]})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_bounds() {
        assert_eq!(bounds(&[[-200, -40], [2, 3], [-50, 8]]), [-200, -40, 203, 49]);
        assert_eq!(bounds(&[[4, 5]]), [4, 5, 1, 1]);
    }
    #[test]
    fn double_escape_restores_click_through() {
        let mut ink = Ink::default();
        toggle();
        ink.tick();
        assert!(ink.active);
        ink.push([1, 2]);
        abort();
        assert!(ink.tick());
        assert!(!ink.active && ink.stroke.is_empty() && ink.badges.is_empty());
    }
}
