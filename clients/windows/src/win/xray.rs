//! Physical OCR and click-through Guide playback on the existing overlay timer.
use super::{capture, ocr, open, overlay::Renderer, skills};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering::SeqCst},
};
use windows::Win32::Graphics::Direct2D::{Common::D2D_RECT_F, D2D1_ROUNDED_RECT};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows_numerics::Vector2;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Mark {
    rect: [i32; 4],
    text: String,
    #[serde(default)]
    bg: [u8; 3],
}
impl Mark {
    fn contains(&self, x: i32, y: i32) -> bool {
        let [l, t, w, h] = self.rect;
        x >= l && y >= t && x < l + w && y < t + h
    }
}
#[derive(Default)]
struct Scene {
    revision: u64,
    hwnd: isize,
    marks: Arc<Vec<Mark>>,
    guide: bool,
    index: usize,
    run: u64,
}
static SCENE: std::sync::LazyLock<Mutex<Scene>> = std::sync::LazyLock::new(|| Mutex::new(Scene::default()));
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn active() -> bool {
    ACTIVE.load(SeqCst)
}
static CLICK: AtomicU64 = AtomicU64::new(0);
static RUN: AtomicU64 = AtomicU64::new(0);

/// The low-level hook only publishes the physical position.
pub fn click(x: i32, y: i32) {
    CLICK.store(((x as u32 as u64) << 32 | y as u32 as u64).wrapping_add(1), SeqCst)
}
pub fn clear() {
    ACTIVE.store(false, SeqCst);
    RUN.fetch_add(1, SeqCst);
    if let Ok(mut s) = SCENE.lock() {
        s.marks = Arc::default();
        s.revision += 1;
        s.guide = false;
        s.index = 0;
    }
    CLICK.store(0, SeqCst);
}
impl Scene {
    fn advance(&mut self, x: i32, y: i32) {
        if self.guide && self.marks.get(self.index).is_some_and(|m| m.contains(x, y)) {
            self.index += 1;
            self.revision += 1;
        }
    }
}
pub(super) fn frame(last: &mut u64) -> (bool, Arc<Vec<Mark>>, Option<usize>) {
    let mut s = SCENE.lock().unwrap();
    let raw = CLICK.swap(0, SeqCst);
    let fg = unsafe { GetForegroundWindow() }.0 as isize;
    if !s.marks.is_empty() && s.hwnd != fg {
        s.marks = Arc::default();
        s.revision += 1;
    } else if raw != 0 {
        s.advance(((raw - 1) >> 32) as i32, (raw - 1) as i32);
    }
    let dirty = *last != s.revision;
    *last = s.revision;
    (dirty, s.marks.clone(), s.guide.then_some(s.index))
}
fn scan(hwnd: isize, prev: Option<u64>) -> Result<Value, String> {
    let window = open::list_windows()
        .into_iter()
        .find(|w| w.hwnd == hwnd && !w.minimized && w.active)
        .ok_or("Window changed")?;
    let [x, y, w, h] = window.rect.map(|v| v as i32);
    let img = capture::screen_region([x, y, w, h])?;
    let mut hash = 14695981039346656037u64;
    for b in img.data.iter().step_by(20) {
        hash = (hash ^ *b as u64).wrapping_mul(1099511628211)
    }
    hash ^= ((x as u32 as u64) << 32) ^ y as u32 as u64 ^ (w as u64).rotate_left(16) ^ h as u64;
    if prev == Some(hash) {
        return Ok(json!({"ok":true,"unchanged":true}));
    }
    let out = ocr::recognize_bgra(&img, None)?;
    let lines: Vec<Value> = out
        .lines
        .iter()
        .filter(|r| r.w > 0 && r.h > 0)
        .take(150)
        .map(|r| {
            let idx = 4 * ((r.y as i32 - 1).clamp(0, h - 1) * w + (r.x as i32).clamp(0, w - 1)) as usize;
            let p = &img.data[idx..idx + 3];
            json!({"text":r.text,"rect":[i64::from(x)+r.x,i64::from(y)+r.y,r.w,r.h],"bg":[p[2],p[1],p[0]]})
        })
        .collect();
    Ok(json!({"ok":true,"lines":lines,"hash":hash}))
}
pub fn dispatch(body: &[u8]) -> Value {
    let Ok(req) = serde_json::from_slice::<Value>(body) else {
        return json!({"ok":false});
    };
    let op = req["op"].as_str().unwrap_or_default();
    if req["generation"].as_u64() != Some(skills::generation()) {
        return json!({"ok":false});
    }
    if op == "start" {
        clear();
        let run = RUN.load(SeqCst);
        ACTIVE.store(true, SeqCst);
        if req["generation"] != skills::generation() || RUN.load(SeqCst) != run {
            ACTIVE.store(false, SeqCst);
            return json!({"ok":false});
        }
        return json!({"ok":true,"run":run});
    }
    let run = RUN.load(SeqCst);
    if req["run"] != run {
        return json!({"ok":false});
    }
    if op == "clear" {
        clear();
        return json!({"ok":true});
    }
    let hwnd = req["hwnd"].as_i64().unwrap_or(0) as isize;
    if hwnd == 0 || unsafe { GetForegroundWindow() }.0 as isize != hwnd {
        return json!({"ok":false});
    }
    if op == "scan" {
        return scan(hwnd, req["previous"].as_u64()).unwrap_or_else(|_| json!({"ok":false}));
    }
    if run != RUN.load(SeqCst) || req["generation"] != skills::generation() {
        return json!({"ok":false});
    }
    if op == "paint" {
        let Ok(marks) = serde_json::from_value::<Vec<Mark>>(req["marks"].clone()) else {
            return json!({"ok":false});
        };
        if marks.len() > 150
            || marks
                .iter()
                .any(|m| m.text.len() > 1024 || m.rect.iter().any(|v| v.unsigned_abs() > 200000))
        {
            return json!({"ok":false});
        }
        let mut s = SCENE.lock().unwrap();
        if run != RUN.load(SeqCst) || req["generation"] != skills::generation() {
            return json!({"ok":false});
        }
        if s.run != run {
            s.run = run;
            s.index = 0;
            CLICK.store(0, SeqCst)
        }
        s.hwnd = hwnd;
        s.guide = req["guide"] == true;
        if *s.marks != marks {
            s.marks = Arc::new(marks);
            s.revision += 1
        }
        return json!({"ok":true,"index":s.index});
    }
    json!({"ok":false})
}
impl Renderer {
    pub(super) unsafe fn draw_xray(&self, marks: &[Mark], step: Option<usize>) {
        let pt = |x, y| Vector2 { X: x, Y: y };
        for (i, m) in marks.iter().enumerate() {
            if step.is_some_and(|s| s != i) {
                continue;
            }
            let [a, b, c, d] = m.rect;
            if c <= 0 || d <= 0 {
                continue;
            }
            let (x, y) = self.to_dip(a as f32, b as f32);
            let (w, h) = (self.len_dip(c as f32), self.len_dip(d as f32));
            unsafe {
                if step.is_some() {
                    let accent = [0.41, 0.93, 0.76, 1.];
                    self.draw_brackets(x - 4., y - 4., w + 8., h + 8., accent, 1.);
                    self.draw_pill_label(x, if y > 48. { y - 42. } else { y + h + 10. }, &m.text, accent);
                    if let Some(brush) = self.brush(accent) {
                        let mid = y + h / 2.;
                        let side = if x > 45. { -1. } else { 1. };
                        let tip = if side < 0. { x - 6. } else { x + w + 6. };
                        for (dx, dy) in [(24., 0.), (6., -5.), (6., 5.)] {
                            self.rt
                                .DrawLine(pt(tip + side * dx, mid + dy), pt(tip, mid), &brush, 2., None);
                        }
                    }
                    continue;
                }
                let [r, g, b] = m.bg.map(|n| n as f32 / 255.);
                let fg = if 0.21 * r + 0.72 * g + 0.07 * b > 0.53 {
                    0.06
                } else {
                    0.98
                };
                let rect = D2D_RECT_F {
                    left: x - 2.,
                    top: y - 2.,
                    right: x + w + 2.,
                    bottom: y + h + 2.,
                };
                if let Some(brush) = self.brush([r, g, b, 1.]) {
                    self.rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 3.,
                            radiusY: 3.,
                        },
                        &brush,
                    )
                }
                if let Some(brush) = self.brush([fg, fg, fg, 1.]) {
                    self.fit_text(&m.text, rect, &brush);
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_to_dip_with_negative_monitor_origin() {
        assert_eq!(
            super::super::overlay::phys_to_dip(-1620., 150., -1920, 0, 144.),
            (200., 100.)
        );
    }
    #[test]
    fn real_click_advances_once() {
        let mut s = Scene {
            guide: true,
            marks: Arc::new(vec![
                Mark {
                    rect: [-100, 8, 20, 20],
                    text: "1/2".into(),
                    bg: [0; 3],
                },
                Mark {
                    rect: [100, 0, 20, 10],
                    text: "2/2".into(),
                    bg: [0; 3],
                },
            ]),
            ..Default::default()
        };
        s.advance(-80, 10);
        assert_eq!(s.index, 0);
        s.advance(-81, 10);
        s.advance(-81, 11);
        assert_eq!(s.index, 1);
        s.advance(110, 5);
        assert_eq!(s.index, 2);
    }
    #[test]
    fn escape_clears_and_rejects_old_frames() {
        let run = RUN.load(SeqCst);
        clear();
        assert_ne!(RUN.load(SeqCst), run);
        assert!(frame(&mut 0).1.is_empty())
    }
}
