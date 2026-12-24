//! Native Win32 layered Direct2D + DirectWrite click-through overlay window.
//! Renders the floating Airfall HUD status indicators, voice rings,
//! answer/speech bubble, and `x-draw` annotations without capturing mouse/key input.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::plan::Mapping;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows_numerics::Vector2;

#[inline]
fn pt(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWriteCreateFactory,
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HDC, SelectObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOWNA, SetTimer,
    SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP, WM_DESTROY, WM_DPICHANGED, WM_LBUTTONDOWN, WM_QUIT, WM_TIMER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

const WM_OVERLAY_STOP: u32 = WM_APP + 3;
static ACTIVE_OVERLAY: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The hook never waits on a busy render thread.
pub fn interrupt() {
    let raw = ACTIVE_OVERLAY.load(std::sync::atomic::Ordering::Acquire);
    if raw != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(raw as _)), WM_OVERLAY_STOP, WPARAM(0), LPARAM(0)) };
    }
}
const WM_OVERLAY_REFRESH: u32 = WM_APP + 1;
const WM_OVERLAY_AFFINITY: u32 = WM_APP + 2;
const TIMER_ANIM_ID: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompanionMode {
    Hidden,
    Idle,
    Listening,
    Thinking,
    Working,
    Paused,
    Error,
    Done,
    Live,
}

#[derive(Debug, Clone)]
pub enum OverlayShape {
    Box {
        fill: f32,
        id: Option<String>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: Option<String>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Circle {
        fill: f32,
        id: Option<String>,
        cx: f32,
        cy: f32,
        r: f32,
        label: Option<String>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Ellipse {
        fill: f32,
        id: Option<String>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: Option<String>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Line {
        id: Option<String>,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Arrow {
        id: Option<String>,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        label: Option<String>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Stroke {
        id: Option<String>,
        points: Vec<(f32, f32)>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Step {
        id: Option<String>,
        k: u32,
        x: f32,
        y: f32,
        label: Option<String>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Label {
        id: Option<String>,
        x: f32,
        y: f32,
        text: String,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Card {
        id: Option<String>,
        x: f32,
        y: f32,
        text: String,
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    Callout {
        id: Option<String>,
        eyebrow: Option<String>,
        x: f32,
        y: f32,
        text: String,
        bg_color: [f32; 4],
        text_color: [f32; 4],
        border_color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
        updated_at: Instant,
    },
    ActionBeacon {
        id: Option<String>,
        x: f32,
        y: f32,
        state: String,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    ClickRipple {
        id: Option<String>,
        x: f32,
        y: f32,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    /// Precision 4-corner optical brackets (1.5px anti-aliased strokes) for live face/object tracking.
    Brackets {
        id: Option<String>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: Option<String>,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
    /// Minimal architectural target reticle.
    Reticle {
        id: Option<String>,
        cx: f32,
        cy: f32,
        r: f32,
        color: [f32; 4],
        expires_at: Option<Instant>,
        created_at: Instant,
    },
}

impl OverlayShape {
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Box { id, .. }
            | Self::Circle { id, .. }
            | Self::Ellipse { id, .. }
            | Self::Line { id, .. }
            | Self::Arrow { id, .. }
            | Self::Stroke { id, .. }
            | Self::Step { id, .. }
            | Self::Label { id, .. }
            | Self::Card { id, .. }
            | Self::Callout { id, .. }
            | Self::ActionBeacon { id, .. }
            | Self::ClickRipple { id, .. }
            | Self::Brackets { id, .. }
            | Self::Reticle { id, .. } => id.as_deref(),
        }
    }

    fn created_at(&self) -> Instant {
        match self {
            Self::Box { created_at, .. }
            | Self::Circle { created_at, .. }
            | Self::Ellipse { created_at, .. }
            | Self::Line { created_at, .. }
            | Self::Arrow { created_at, .. }
            | Self::Stroke { created_at, .. }
            | Self::Step { created_at, .. }
            | Self::Label { created_at, .. }
            | Self::Card { created_at, .. }
            | Self::Callout { created_at, .. }
            | Self::ActionBeacon { created_at, .. }
            | Self::ClickRipple { created_at, .. }
            | Self::Brackets { created_at, .. }
            | Self::Reticle { created_at, .. } => *created_at,
        }
    }

    fn expired(&self, now: Instant) -> bool {
        let exp = match self {
            Self::Box { expires_at, .. }
            | Self::Circle { expires_at, .. }
            | Self::Ellipse { expires_at, .. }
            | Self::Line { expires_at, .. }
            | Self::Arrow { expires_at, .. }
            | Self::Stroke { expires_at, .. }
            | Self::Step { expires_at, .. }
            | Self::Label { expires_at, .. }
            | Self::Card { expires_at, .. }
            | Self::Callout { expires_at, .. }
            | Self::ActionBeacon { expires_at, .. }
            | Self::ClickRipple { expires_at, .. }
            | Self::Brackets { expires_at, .. }
            | Self::Reticle { expires_at, .. } => *expires_at,
        };
        exp.is_some_and(|t| now >= t)
    }

    fn bounds(&self) -> [f32; 4] {
        match self {
            Self::Box { x, y, w, h, .. } | Self::Ellipse { x, y, w, h, .. } | Self::Brackets { x, y, w, h, .. } => {
                [*x, *y, *x + *w, *y + *h]
            }
            Self::Circle { cx, cy, r, .. } | Self::Reticle { cx, cy, r, .. } => {
                [*cx - *r, *cy - *r, *cx + *r, *cy + *r]
            }
            Self::Line { x1, y1, x2, y2, .. } | Self::Arrow { x1, y1, x2, y2, .. } => {
                [x1.min(*x2), y1.min(*y2), x1.max(*x2), y1.max(*y2)]
            }
            Self::Step { x, y, .. } | Self::ActionBeacon { x, y, .. } | Self::ClickRipple { x, y, .. } => {
                [*x - 24.0, *y - 24.0, *x + 24.0, *y + 24.0]
            }
            Self::Label { x, y, text, .. } => {
                let w = ((text.chars().count() as f32) * 7.8 + 18.0).clamp(48.0, 340.0);
                [*x, *y, *x + w, *y + 26.0]
            }
            Self::Card { x, y, .. } => [*x, *y, *x + 320.0, *y + 120.0],
            Self::Callout { x, y, text, .. } => {
                let lines = (text.chars().count() as f32 / 36.0).ceil().max(1.0);
                let h = (lines * 20.0 + 18.0).clamp(36.0, 240.0);
                [*x, *y, *x + 280.0, *y + h]
            }
            Self::Stroke { points, .. } => {
                let mut min_x = f32::MAX;
                let mut min_y = f32::MAX;
                let mut max_x = f32::MIN;
                let mut max_y = f32::MIN;
                for &(px, py) in points {
                    min_x = min_x.min(px);
                    min_y = min_y.min(py);
                    max_x = max_x.max(px);
                    max_y = max_y.max(py);
                }
                [min_x, min_y, max_x, max_y]
            }
        }
    }
}

/// Critically damped scalar spring (zero overshoot, 60fps smooth convergence).
#[derive(Debug, Clone, Copy)]
pub struct SpringScalar {
    pub cur: f32,
    pub vel: f32,
    pub target: f32,
}

impl SpringScalar {
    pub fn new(v: f32) -> Self {
        Self { cur: v, vel: 0.0, target: v }
    }

    pub fn step(&mut self, dt: f32, stiffness: f32) -> bool {
        let dt = dt.clamp(0.001, 0.05);
        let diff = self.cur - self.target;
        if diff.abs() < 0.15 && self.vel.abs() < 0.5 {
            self.cur = self.target;
            self.vel = 0.0;
            return false;
        }
        let damping = 2.0 * stiffness.sqrt();
        let acc = -stiffness * diff - damping * self.vel;
        self.vel += acc * dt;
        self.cur += self.vel * dt;
        true
    }
}

#[derive(Debug, Clone)]
struct ShapeSpring {
    x: SpringScalar,
    y: SpringScalar,
    w: SpringScalar,
    h: SpringScalar,
    last_seen: Instant,
}

struct OverlayData {
    mode: CompanionMode,
    target_x: f32,
    target_y: f32,
    cur_x: f32,
    cur_y: f32,
    mic_level: f32,
    bubble: Option<(String, Instant)>,
    shapes: Vec<OverlayShape>,
    springs: HashMap<String, ShapeSpring>,
    dismiss_targets: Vec<(String, [f32; 4])>,
    hover_dismiss_id: Option<String>,
    xray_hidden: bool,
    xray_revision: u64,
    ink: super::lasso::Ink,
    clickable_active: bool,
    dismissed_ids: Vec<String>,
    secure_rects: Vec<[f32; 4]>,
    draw_visible: bool,
    dirty: bool,
    was_empty: bool,
    last_tick: Instant,
    phase: f32,
}

impl Default for OverlayData {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            mode: CompanionMode::Hidden,
            target_x: 1760.0,
            target_y: 960.0,
            cur_x: 1760.0,
            cur_y: 960.0,
            mic_level: 0.0,
            bubble: None,
            shapes: Vec::new(),
            springs: HashMap::new(),
            dismiss_targets: Vec::new(),
            hover_dismiss_id: None,
            xray_hidden: false,
            xray_revision: 0,
            ink: Default::default(),
            clickable_active: false,
            dismissed_ids: Vec::new(),
            secure_rects: Vec::new(),
            draw_visible: false,
            dirty: false,
            was_empty: true,
            last_tick: now,
            phase: 0.0,
        }
    }
}

#[derive(Clone)]
pub struct OverlayHandle {
    hwnd_raw: isize,
    data: Arc<Mutex<OverlayData>>,
}

impl OverlayHandle {
    pub fn set_companion(&self, mode: CompanionMode, x: Option<f32>, y: Option<f32>, mic_level: f32) {
        let mut wake_needed = false;
        if let Ok(mut d) = self.data.lock() {
            d.mode = mode;
            if let (Some(nx), Some(ny)) = (x, y) {
                d.target_x = nx;
                d.target_y = ny;
                if mode == CompanionMode::Idle && (d.cur_x - nx).abs() > 800.0 {
                    d.cur_x = nx;
                    d.cur_y = ny;
                }
            }
            d.mic_level = mic_level.clamp(0.0, 1.0);
            if !d.shapes.is_empty() || d.bubble.is_some() {
                d.dirty = true;
                wake_needed = true;
            }
        }
        if wake_needed {
            self.wake();
        }
    }

    pub fn show_bubble(&self, text: impl Into<String>, ttl: Duration) {
        let t = text.into();
        if t.trim().is_empty() {
            return;
        }
        if let Ok(mut d) = self.data.lock() {
            d.bubble = Some((t, Instant::now() + ttl));
            d.dirty = true;
        }
        self.wake();
    }

    pub fn clear_bubble(&self) {
        if let Ok(mut d) = self.data.lock()
            && d.bubble.take().is_some()
        {
            d.dirty = true;
        }
        self.wake();
    }

    pub fn add_shape(&self, mut shape: OverlayShape) {
        if let Ok(mut d) = self.data.lock() {
            let b = shape.bounds();
            let hits_secure = d
                .secure_rects
                .iter()
                .any(|s| !(b[2] < s[0] || b[0] > s[2] || b[3] < s[1] || b[1] > s[3]));
            if !hits_secure {
                if let Some(new_id) = shape.id().map(|s| s.to_string()) {
                    let now = Instant::now();
                    let target_w = (b[2] - b[0]).max(1.0);
                    let target_h = (b[3] - b[1]).max(1.0);
                    let spring = d.springs.entry(new_id.clone()).or_insert_with(|| ShapeSpring {
                        x: SpringScalar::new(b[0]),
                        y: SpringScalar::new(b[1]),
                        w: SpringScalar::new(target_w),
                        h: SpringScalar::new(target_h),
                        last_seen: now,
                    });
                    spring.x.target = b[0];
                    spring.y.target = b[1];
                    spring.w.target = target_w;
                    spring.h.target = target_h;
                    spring.last_seen = now;

                    // Preserve created_at so live updates never flicker, while tracking updated_at cleanly.
                    if let OverlayShape::Callout {
                        text: new_text,
                        created_at,
                        updated_at,
                        ..
                    } = &mut shape
                        && let Some(OverlayShape::Callout {
                            text: prev_text,
                            created_at: prev_at,
                            updated_at: prev_upd,
                            ..
                        }) = d.shapes.iter().find(|s| s.id() == Some(new_id.as_str()))
                    {
                        *created_at = *prev_at;
                        if new_text == prev_text {
                            *updated_at = *prev_upd;
                        }
                    }
                    d.shapes.retain(|s| s.id() != Some(new_id.as_str()));
                }
                if d.shapes.len() >= 64 {
                    d.shapes.remove(0);
                }
                d.shapes.push(shape);
                d.dirty = true;
            }
        }
        self.wake();
    }

    pub fn clear_shape_by_id(&self, target_id: &str) -> bool {
        let removed = if let Ok(mut d) = self.data.lock() {
            let before = d.shapes.len();
            d.shapes.retain(|s| s.id() != Some(target_id));
            d.springs.remove(target_id);
            let changed = d.shapes.len() != before;
            if changed {
                d.dirty = true;
            }
            changed
        } else {
            false
        };
        if removed {
            self.wake();
        }
        removed
    }

    pub fn clear_shapes(&self) {
        let mut wake_needed = false;
        if let Ok(mut d) = self.data.lock()
            && (!d.shapes.is_empty() || d.bubble.is_some())
        {
            d.shapes.clear();
            d.springs.clear();
            d.dismiss_targets.clear();
            d.hover_dismiss_id = None;
            d.bubble = None;
            d.dirty = true;
            wake_needed = true;
        }
        if wake_needed {
            self.wake();
        }
    }

    pub fn drain_dismissed(&self) -> Vec<String> {
        if let Ok(mut d) = self.data.lock() {
            return std::mem::take(&mut d.dismissed_ids);
        }
        Vec::new()
    }

    pub fn set_secure_rects(&self, rects: Vec<[f32; 4]>) {
        if let Ok(mut d) = self.data.lock() {
            d.secure_rects = rects;
        }
    }

    pub fn set_draw_visible(&self, visible: bool) {
        if let Ok(mut d) = self.data.lock() {
            d.draw_visible = visible;
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd_raw as _)), WM_OVERLAY_AFFINITY, WPARAM(visible as usize), LPARAM(0));
        }
    }

    pub fn close(&self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd_raw as _)), WM_DESTROY, WPARAM(0), LPARAM(0));
        }
    }

    fn wake(&self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd_raw as _)), WM_OVERLAY_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn start_overlay() -> Result<OverlayHandle, String> {
    let data = Arc::new(Mutex::new(OverlayData::default()));
    let thread_data = data.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Result<isize, String>>();

    std::thread::Builder::new()
        .name("airfall-overlay".into())
        .spawn(move || unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_err() {
                let _ = tx.send(Err(format!("overlay COM: {}", windows::core::Error::from(hr))));
                return;
            }
            if let Err(e) = run_overlay_window(thread_data, tx.clone()) {
                let _ = tx.send(Err(e));
            }
            CoUninitialize();
        })
        .map_err(|e| format!("overlay thread: {e}"))?;

    let hwnd_raw = rx.recv().map_err(|_| "overlay init failed".to_string())??;
    Ok(OverlayHandle { hwnd_raw, data })
}

pub(super) struct Renderer {
    _d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    pub(super) rt: ID2D1DCRenderTarget,
    text_fmt: IDWriteTextFormat,
    badge_fmt: IDWriteTextFormat,
    live_badge_fmt: IDWriteTextFormat,
    hdc: HDC,
    hbmp: windows::Win32::Graphics::Gdi::HBITMAP,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
    dpi: f32,
}

/// Convert physical virtual-desktop pixel coordinates to Direct2D DIPs relative to `(origin_x, origin_y)`.
#[inline]
pub fn phys_to_dip(phys_x: f32, phys_y: f32, origin_x: i32, origin_y: i32, dpi: f32) -> (f32, f32) {
    let scale = 96.0 / dpi.max(96.0);
    ((phys_x - origin_x as f32) * scale, (phys_y - origin_y as f32) * scale)
}

/// Convert a physical pixel length to Direct2D DIPs at `dpi`.
#[inline]
pub fn phys_len_to_dip(len_phys: f32, dpi: f32) -> f32 {
    len_phys * (96.0 / dpi.max(96.0))
}

/// Convert a Direct2D DIP rect `[l, t, r, b]` back into global physical desktop coordinates.
#[inline]
pub fn dip_to_phys_rect(dip: [f32; 4], origin_x: i32, origin_y: i32, dpi: f32) -> [f32; 4] {
    let scale = dpi.max(96.0) / 96.0;
    [
        origin_x as f32 + dip[0] * scale,
        origin_y as f32 + dip[1] * scale,
        origin_x as f32 + dip[2] * scale,
        origin_y as f32 + dip[3] * scale,
    ]
}

/// Strip synthetic internal prompt descriptions (e.g. `"Solid Fill Head"`, `"face_head"`) unless
/// the text is an explicit concise user label or live numeric readout.
pub fn sanitize_overlay_label(label: Option<String>) -> Option<String> {
    let s = label?;
    let trimmed = " ".join_clean(&s);
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    const SYNTHETIC: &[&str] = &[
        "solid fill head",
        "solid fill",
        "face_head",
        "live_tracker",
        "finger_count",
        "semantic_watch",
        "head brackets",
        "face brackets",
        "brackets on",
        "overlay target",
    ];
    if SYNTHETIC.iter().any(|p| lower == *p || lower.starts_with("solid fill ")) {
        return None;
    }
    Some(trimmed)
}

trait StrJoinClean {
    fn join_clean(&self, s: &str) -> String;
}
impl StrJoinClean for &str {
    fn join_clean(&self, s: &str) -> String {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn value_pulse(elapsed_s: f32) -> f32 {
    if elapsed_s < 0.0 || elapsed_s >= 0.28 {
        0.0
    } else {
        let t = elapsed_s / 0.28;
        (1.0 - t) * (1.0 - t)
    }
}

unsafe fn create_text_format(
    dwrite: &IDWriteFactory,
    family: PCWSTR,
    weight: DWRITE_FONT_WEIGHT,
    size: f32,
    align_center: bool,
) -> Result<IDWriteTextFormat, String> {
    let fmt = unsafe {
        dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )
    }
    .map_err(|e| format!("text format: {e}"))?;
    let _ = unsafe {
        fmt.SetTextAlignment(if align_center {
            DWRITE_TEXT_ALIGNMENT_CENTER
        } else {
            DWRITE_TEXT_ALIGNMENT_LEADING
        })
    };
    if align_center {
        let _ = unsafe { fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER) };
    }
    Ok(fmt)
}

impl Renderer {
    unsafe fn new(hwnd: HWND, vx: i32, vy: i32, vw: i32, vh: i32) -> Result<Self, String> {
        let dpi = (unsafe { GetDpiForWindow(hwnd) }.max(96)) as f32;
        let d2d: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }
            .map_err(|e| format!("d2d factory: {e}"))?;
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| format!("dwrite factory: {e}"))?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = unsafe { d2d.CreateDCRenderTarget(&props) }.map_err(|e| format!("dc render target: {e}"))?;
        // Match monitor DPI cleanly while converting physical pixels -> Direct2D DIPs once.
        unsafe {
            rt.SetDpi(dpi, dpi);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        let text_fmt = unsafe {
            create_text_format(
                &dwrite,
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                14.0,
                false,
            )
        }?;
        let badge_fmt = unsafe {
            create_text_format(&dwrite, w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.5, true)
        }?;
        let live_badge_fmt = unsafe {
            create_text_format(&dwrite, w!("Segoe UI Variable Display"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 20.0, true)
        }?;

        let hdc = unsafe { CreateCompatibleDC(None) };
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: vw,
                biHeight: -vh, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let hbmp = unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
            .map_err(|e| format!("CreateDIBSection: {e}"))?;
        unsafe { SelectObject(hdc, hbmp.into()) };

        Ok(Self {
            _d2d: d2d,
            _dwrite: dwrite,
            rt,
            text_fmt,
            badge_fmt,
            live_badge_fmt,
            hdc,
            hbmp,
            vx,
            vy,
            vw,
            vh,
            dpi,
        })
    }

    fn set_dpi(&mut self, dpi: f32) {
        let next = dpi.clamp(96.0, 384.0);
        if (next - self.dpi).abs() > 0.5 {
            self.dpi = next;
            unsafe { self.rt.SetDpi(next, next) };
        }
    }

    #[inline]
    pub(super) fn to_dip(&self, phys_x: f32, phys_y: f32) -> (f32, f32) {
        phys_to_dip(phys_x, phys_y, self.vx, self.vy, self.dpi)
    }

    #[inline]
    pub(super) fn len_dip(&self, phys_len: f32) -> f32 {
        phys_len_to_dip(phys_len, self.dpi)
    }

    #[inline]
    fn dip_viewport(&self) -> (f32, f32) {
        (phys_len_to_dip(self.vw as f32, self.dpi), phys_len_to_dip(self.vh as f32, self.dpi))
    }

    unsafe fn measure_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> Option<(IDWriteTextLayout, DWRITE_TEXT_METRICS)> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe { self._dwrite.CreateTextLayout(&wide, fmt, max_w.max(40.0), max_h.max(24.0)) }.ok()?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut metrics) }.ok()?;
        Some((layout, metrics))
    }

    unsafe fn draw_frame(&self, hwnd: HWND, data: &mut OverlayData, force_redraw: bool) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(data.last_tick).as_secs_f32().clamp(0.004, 0.05);
        data.last_tick = now;

        let prev_len = data.shapes.len();
        data.shapes.retain(|s| !s.expired(now));
        if data.shapes.len() != prev_len {
            let live_ids: Vec<String> = data.shapes.iter().filter_map(|s| s.id().map(str::to_string)).collect();
            data.springs.retain(|k, _| live_ids.contains(k));
            data.dirty = true;
        }
        if let Some((_, exp)) = &data.bubble
            && now >= *exp
        {
            data.bubble = None;
            data.dirty = true;
        }

        // Advance critically damped 60fps springs on every active tracked shape.
        let mut spring_moving = false;
        for sp in data.springs.values_mut() {
            spring_moving |= sp.x.step(dt, 280.0);
            spring_moving |= sp.y.step(dt, 280.0);
            spring_moving |= sp.w.step(dt, 280.0);
            spring_moving |= sp.h.step(dt, 280.0);
        }

        // Hover check for the tiny top-right `x` dismiss pill on persistent shapes.
        let mut cursor = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let hovered = data
            .dismiss_targets
            .iter()
            .find(|(_, r)| {
                (cursor.x as f32) >= r[0]
                    && (cursor.x as f32) <= r[2]
                    && (cursor.y as f32) >= r[1]
                    && (cursor.y as f32) <= r[3]
            })
            .map(|(id, _)| id.clone());
        let hover_changed = hovered != data.hover_dismiss_id;
        data.hover_dismiss_id = hovered;
        data.dirty |= data.ink.tick();
        let want_clickable = data.ink.active || data.hover_dismiss_id.is_some();
        if want_clickable != data.clickable_active {
            data.clickable_active = want_clickable;
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                let trans = WS_EX_TRANSPARENT.0 as isize;
                let next_style = if want_clickable { style & !trans } else { style | trans };
                let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_style);
            }
        }

        let (changed, marks, step) = super::xray::frame(&mut data.xray_revision);
        data.dirty |= changed;
        if data.xray_hidden == marks.is_empty() {
            data.xray_hidden = !marks.is_empty();
            let affinity = if data.xray_hidden || !data.draw_visible {
                WDA_EXCLUDEFROMCAPTURE
            } else {
                WDA_NONE
            };
            let _ = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
        }
        let empty = marks.is_empty()
            && !data.ink.active
            && data.ink.badges.is_empty()
            && data.shapes.is_empty()
            && data.bubble.is_none();
        let has_active_anim = spring_moving
            || hover_changed
            || data.shapes.iter().any(|s| {
                now.saturating_duration_since(s.created_at()).as_secs_f32() < 0.22
                    || matches!(s, OverlayShape::ActionBeacon { .. } | OverlayShape::ClickRipple { .. })
                    || matches!(
                        s,
                        OverlayShape::Callout { updated_at, .. }
                        if now.saturating_duration_since(*updated_at).as_secs_f32() < 0.28
                    )
            });
        if !force_redraw && !data.dirty && !has_active_anim && (!empty || data.was_empty) {
            return;
        }
        if empty && data.was_empty && !force_redraw {
            data.dirty = false;
            return;
        }

        data.cur_x += (data.target_x - data.cur_x) * 0.35;
        data.cur_y += (data.target_y - data.cur_y) * 0.35;
        data.phase = (data.phase + 0.12) % (std::f32::consts::TAU);

        let rc = RECT {
            left: 0,
            top: 0,
            right: self.vw,
            bottom: self.vh,
        };
        if unsafe { self.rt.BindDC(self.hdc, &rc) }.is_err() {
            return;
        }
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                // Layered windows pass fully transparent pixels through even
                // without WS_EX_TRANSPARENT. Leave one alpha bit for ink input.
                a: if data.ink.active { 0.008 } else { 0.0 },
            }));
        }

        unsafe { self.draw_xray(&marks, step) };
        let mut next_dismiss: Vec<(String, [f32; 4])> = Vec::new();

        for shape in &data.shapes {
            let elapsed_s = now.saturating_duration_since(shape.created_at()).as_secs_f32();
            let anim = (elapsed_s / 0.14).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - anim).powi(3);
            let spring_box = shape
                .id()
                .and_then(|id| data.springs.get(id))
                .map(|sp| [sp.x.cur, sp.y.cur, sp.w.cur, sp.h.cur]);
            let hovered_this = shape.id().is_some_and(|id| data.hover_dismiss_id.as_deref() == Some(id));
            if let Some(drect) = unsafe { self.draw_shape(shape, ease, data.phase, spring_box, hovered_this) }
                && let Some(id) = shape.id()
            {
                next_dismiss.push((id.to_string(), drect));
            }
        }
        data.dismiss_targets = next_dismiss;
        unsafe { self.draw_ink(&data.ink, cursor) };

        if let Some((text, _)) = &data.bubble {
            let (dip_vw, _) = self.dip_viewport();
            unsafe { self.draw_card(dip_vw * 0.5, 84.0, text) };
        }

        let _ = unsafe { self.rt.EndDraw(None, None) };

        let dst_pt = POINT { x: self.vx, y: self.vy };
        let size = SIZE {
            cx: self.vw,
            cy: self.vh,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst_pt),
                Some(&size),
                Some(self.hdc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };
        data.dirty = false;
        data.was_empty = empty;
    }

    pub(super) unsafe fn brush(&self, rgba: [f32; 4]) -> Option<ID2D1SolidColorBrush> {
        unsafe {
            self.rt
                .CreateSolidColorBrush(
                    &D2D1_COLOR_F {
                        r: rgba[0],
                        g: rgba[1],
                        b: rgba[2],
                        a: rgba[3],
                    },
                    None,
                )
                .ok()
        }
    }

    pub(super) unsafe fn fit_text(&self, text: &str, rect: D2D_RECT_F, brush: &ID2D1SolidColorBrush) {
        use windows::Win32::Graphics::DirectWrite::{DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP};
        let wide: Vec<_> = text.encode_utf16().collect();
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        unsafe {
            if let Ok(layout) = self._dwrite.CreateTextLayout(&wide, &self.badge_fmt, w, h) {
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let mut metrics = DWRITE_TEXT_METRICS::default();
                let _ = layout.GetMetrics(&mut metrics);
                let size = (12.5 * (w / metrics.width.max(1.)).min(h / metrics.height.max(1.))).clamp(5., 44.);
                let _ = layout.SetFontSize(
                    size,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: wide.len() as u32,
                    },
                );
                self.rt.DrawTextLayout(
                    pt(rect.left, rect.top),
                    &layout,
                    brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }
        }
    }

    unsafe fn draw_ink(&self, ink: &super::lasso::Ink, cursor: POINT) {
        if !ink.active && ink.badges.is_empty() {
            return;
        }
        let at = |[x, y]: [i32; 2]| {
            let (x, y) = self.to_dip(x as f32, y as f32);
            pt(x, y)
        };
        unsafe {
            let Some(paper) = self.brush([0.969, 0.965, 0.949, 0.93]) else {
                return;
            };
            let Some(green) = self.brush([0.03, 0.39, 0.29, 0.98]) else {
                return;
            };
            let Some(halo) = self.brush([0.21, 0.88, 0.62, 0.22]) else {
                return;
            };
            for pair in ink.stroke.windows(2) {
                let (a, b) = (at(pair[0]), at(pair[1]));
                self.rt.DrawLine(a, b, &halo, 5., None);
                self.rt.DrawLine(a, b, &paper, 2., None);
            }
            let anchor = ink.stroke.first().copied().unwrap_or([cursor.x, cursor.y]);
            for (i, p) in ink
                .badges
                .iter()
                .copied()
                .chain(ink.active.then_some(anchor))
                .enumerate()
            {
                let v = at(p);
                let (vw, vh) = self.dip_viewport();
                let (x, y) = (
                    (v.X + 16.).clamp(16., (vw - 16.).max(16.)),
                    (v.Y + 16.).clamp(16., (vh - 16.).max(16.)),
                );
                for (r, b) in [(16., &halo), (12., &green)] {
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: pt(x, y),
                            radiusX: r,
                            radiusY: r,
                        },
                        b,
                    )
                }
                self.rt.DrawText(
                    &[65 + i as u16],
                    &self.badge_fmt,
                    &D2D_RECT_F {
                        left: x - 11.,
                        right: x + 11.,
                        top: y - 11.,
                        bottom: y + 11.,
                    },
                    &paper,
                    Default::default(),
                    Default::default(),
                );
            }
        }
    }

    unsafe fn draw_dismiss_pill(&self, rx: f32, ry: f32, hovered: bool) -> [f32; 4] {
        let size = 18.0_f32;
        let cx = rx + size * 0.5;
        let cy = ry + size * 0.5;
        let el = D2D1_ELLIPSE {
            point: pt(cx, cy),
            radiusX: size * 0.5,
            radiusY: size * 0.5,
        };
        let bg_a = if hovered { 0.94 } else { 0.65 };
        if let Some(bg) = unsafe { self.brush([0.08, 0.09, 0.11, bg_a]) } {
            unsafe { self.rt.FillEllipse(&el, &bg) };
        }
        if let Some(bd) = unsafe { self.brush([1.0, 1.0, 1.0, if hovered { 0.35 } else { 0.16 }]) } {
            unsafe { self.rt.DrawEllipse(&el, &bd, 1.0, None) };
        }
        if let Some(fg) = unsafe { self.brush([0.96, 0.97, 0.98, if hovered { 1.0 } else { 0.72 }]) } {
            let d = 3.5_f32;
            unsafe {
                self.rt.DrawLine(pt(cx - d, cy - d), pt(cx + d, cy + d), &fg, 1.3, None);
                self.rt.DrawLine(pt(cx + d, cy - d), pt(cx - d, cy + d), &fg, 1.3, None);
            }
        }
        dip_to_phys_rect([rx, ry, rx + size, ry + size], self.vx, self.vy, self.dpi)
    }

    unsafe fn draw_card(&self, center_x: f32, top_y: f32, text: &str) {
        let pad_x = 14.0_f32;
        let pad_y = 9.0_f32;
        let measured = unsafe { self.measure_text(text, &self.text_fmt, 344.0, 200.0) };
        let (box_w, box_h) = if let Some((_, m)) = &measured {
            (
                (m.widthIncludingTrailingWhitespace.ceil() + pad_x * 2.0).clamp(120.0, 384.0),
                (m.height.ceil() + pad_y * 2.0).clamp(36.0, 224.0),
            )
        } else {
            (280.0, 44.0)
        };
        let (dip_vw, dip_vh) = self.dip_viewport();
        let (x, y) = clamp_overlay_box(center_x - box_w * 0.5, top_y, box_w, box_h, dip_vw, dip_vh);
        let rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: x,
                top: y,
                right: x + box_w,
                bottom: y + box_h,
            },
            radiusX: 8.0,
            radiusY: 8.0,
        };
        if let Some(shadow) = unsafe { self.brush([0., 0., 0., 0.18]) } {
            unsafe { self.rt.DrawRoundedRectangle(&rr, &shadow, 4., None) };
        }
        if let Some(bg) = unsafe { self.brush([0.045, 0.055, 0.066, 0.98]) } {
            unsafe { self.rt.FillRoundedRectangle(&rr, &bg) };
        }
        if let Some(border) = unsafe { self.brush([1.0, 1.0, 1.0, 0.14]) } {
            unsafe { self.rt.DrawRoundedRectangle(&rr, &border, 1.0, None) };
        }
        if let Some(fg) = unsafe { self.brush([0.97, 0.98, 0.99, 0.98]) } {
            if let Some((layout, _)) = measured {
                unsafe { self.rt.DrawTextLayout(pt(x + pad_x, y + pad_y), &layout, &fg, Default::default()) };
            } else {
                let text_rc = D2D_RECT_F {
                    left: x + pad_x,
                    top: y + pad_y,
                    right: x + box_w - pad_x,
                    bottom: y + box_h - pad_y,
                };
                let w: Vec<u16> = text.encode_utf16().collect();
                unsafe {
                    self.rt
                        .DrawText(&w, &self.text_fmt, &text_rc, &fg, Default::default(), Default::default());
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_callout(
        &self,
        x: f32,
        y: f32,
        text: &str,
        bg_color: [f32; 4],
        text_color: [f32; 4],
        _border_color: [f32; 4],
        alpha_mul: f32,
        has_id: bool,
        hovered: bool,
    ) -> Option<[f32; 4]> {
        let count = text.chars().count();
        let numeric_pill = count <= 4 && !text.contains('\n');
        let compact = count <= 28 && !text.contains('\n');
        let fmt = if numeric_pill { &self.live_badge_fmt } else { &self.text_fmt };
        let pad_x = if numeric_pill { 14.0_f32 } else { 14.0_f32 };
        let pad_y = if numeric_pill { 6.0_f32 } else { 8.0_f32 };
        let max_inner_w = if compact { 280.0_f32 } else { 320.0_f32 };
        let measured = unsafe { self.measure_text(text, fmt, max_inner_w, 200.0) };
        let (box_w, box_h) = if numeric_pill {
            let mw = measured
                .as_ref()
                .map(|(_, m)| m.widthIncludingTrailingWhitespace.ceil())
                .unwrap_or(14.0);
            ((mw + pad_x * 2.0).clamp(44.0, 120.0), 38.0)
        } else if let Some((_, m)) = &measured {
            (
                (m.widthIncludingTrailingWhitespace.ceil() + pad_x * 2.0).clamp(80.0, max_inner_w + pad_x * 2.0),
                (m.height.ceil() + pad_y * 2.0).clamp(34.0, 220.0),
            )
        } else {
            (180.0, 38.0)
        };
        let raw_left = if compact { x - box_w * 0.5 } else { x };
        let (dip_vw, dip_vh) = self.dip_viewport();
        let (clamped_x, clamped_y) = clamp_overlay_box(raw_left, y, box_w, box_h, dip_vw, dip_vh);

        let rect = D2D_RECT_F {
            left: clamped_x,
            top: clamped_y,
            right: clamped_x + box_w,
            bottom: clamped_y + box_h,
        };
        let radius = if numeric_pill { box_h * 0.5 } else { 8.0 };
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        let bg_rgba = [
            if bg_color[0] > 0.25 { bg_color[0] } else { 0.059 },
            if bg_color[1] > 0.25 { bg_color[1] } else { 0.063 },
            if bg_color[2] > 0.25 { bg_color[2] } else { 0.078 },
            0.86 * alpha_mul,
        ];
        if let Some(bg) = unsafe { self.brush(bg_rgba) } {
            unsafe { self.rt.FillRoundedRectangle(&rr, &bg) };
        }
        if let Some(bd) = unsafe { self.brush([1.0, 1.0, 1.0, 0.14 * alpha_mul]) } {
            unsafe { self.rt.DrawRoundedRectangle(&rr, &bd, 1.0, None) };
        }
        if let Some(fg) = unsafe {
            self.brush([text_color[0], text_color[1], text_color[2], text_color[3].max(0.96) * alpha_mul])
        } {
            if numeric_pill {
                let w: Vec<u16> = text.encode_utf16().collect();
                unsafe {
                    self.rt
                        .DrawText(&w, fmt, &rect, &fg, Default::default(), Default::default());
                }
            } else if let Some((layout, _)) = measured {
                unsafe {
                    self.rt
                        .DrawTextLayout(pt(clamped_x + pad_x, clamped_y + pad_y), &layout, &fg, Default::default());
                }
            } else {
                let trc = D2D_RECT_F {
                    left: clamped_x + pad_x,
                    top: clamped_y + pad_y,
                    right: clamped_x + box_w - pad_x,
                    bottom: clamped_y + box_h - pad_y,
                };
                let w: Vec<u16> = text.encode_utf16().collect();
                unsafe {
                    self.rt
                        .DrawText(&w, fmt, &trc, &fg, Default::default(), Default::default());
                }
            }
        }
        if has_id {
            Some(unsafe { self.draw_dismiss_pill(clamped_x + box_w - 10.0, clamped_y - 8.0, hovered) })
        } else {
            None
        }
    }

    pub(super) unsafe fn draw_brackets(&self, x: f32, y: f32, w: f32, h: f32, color: [f32; 4], anim: f32) {
        let len = (w.min(h) * 0.22).clamp(10.0, 26.0);
        if let Some(halo) = unsafe { self.brush([0.0, 0.0, 0.0, 0.35 * anim]) } {
            unsafe {
                self.rt.DrawLine(pt(x, y + len), pt(x, y), &halo, 2.5, None);
                self.rt.DrawLine(pt(x, y), pt(x + len, y), &halo, 2.5, None);
                self.rt.DrawLine(pt(x + w - len, y), pt(x + w, y), &halo, 2.5, None);
                self.rt.DrawLine(pt(x + w, y), pt(x + w, y + len), &halo, 2.5, None);
                self.rt.DrawLine(pt(x + w, y + h - len), pt(x + w, y + h), &halo, 2.5, None);
                self.rt.DrawLine(pt(x + w - len, y + h), pt(x + w, y + h), &halo, 2.5, None);
                self.rt.DrawLine(pt(x, y + h - len), pt(x, y + h), &halo, 2.5, None);
                self.rt.DrawLine(pt(x, y + h), pt(x + len, y + h), &halo, 2.5, None);
            }
        }
        if let Some(stroke) = unsafe { self.brush(color) } {
            unsafe {
                self.rt.DrawLine(pt(x, y + len), pt(x, y), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x, y), pt(x + len, y), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x + w - len, y), pt(x + w, y), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x + w, y), pt(x + w, y + len), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x + w, y + h - len), pt(x + w, y + h), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x + w - len, y + h), pt(x + w, y + h), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x, y + h - len), pt(x, y + h), &stroke, 1.5, None);
                self.rt.DrawLine(pt(x, y + h), pt(x + len, y + h), &stroke, 1.5, None);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_shape(
        &self,
        shape: &OverlayShape,
        anim: f32,
        _phase: f32,
        spring: Option<[f32; 4]>,
        hovered: bool,
    ) -> Option<[f32; 4]> {
        let fade_col = |c: [f32; 4]| [c[0], c[1], c[2], c[3] * anim];
        let mut dismiss_rect = None;
        match shape {
            OverlayShape::Box {
                id,
                x,
                y,
                w,
                h,
                label,
                color,
                fill,
                ..
            } => {
                let (bx_p, by_p, bw_p, bh_p) = spring.map_or((*x, *y, *w, *h), |s| (s[0], s[1], s[2], s[3]));
                let (bx, by) = self.to_dip(bx_p, by_p);
                let (bw, bh) = (self.len_dip(bw_p), self.len_dip(bh_p));
                let col = fade_col(*color);
                if *fill > 0.
                    && let Some(brush) = unsafe { self.brush([col[0], col[1], col[2], anim * fill]) }
                {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: bx,
                            top: by,
                            right: bx + bw,
                            bottom: by + bh,
                        },
                        radiusX: 5.,
                        radiusY: 5.,
                    };
                    unsafe { self.rt.FillRoundedRectangle(&rr, &brush) }
                }
                unsafe { self.draw_brackets(bx, by, bw, bh, col, anim) };
                if let Some(lbl) = sanitize_overlay_label(label.clone()) {
                    unsafe { self.draw_pill_label(bx, (by - 28.0).max(4.0), &lbl, col) };
                }
                if id.is_some() {
                    dismiss_rect = Some(unsafe { self.draw_dismiss_pill(bx + bw - 8.0, by - 8.0, hovered) });
                }
            }
            OverlayShape::Brackets {
                id,
                x,
                y,
                w,
                h,
                label,
                color,
                ..
            } => {
                let (bx_p, by_p, bw_p, bh_p) = spring.map_or((*x, *y, *w, *h), |s| (s[0], s[1], s[2], s[3]));
                let (bx, by) = self.to_dip(bx_p, by_p);
                let (bw, bh) = (self.len_dip(bw_p), self.len_dip(bh_p));
                let col = fade_col(*color);
                unsafe { self.draw_brackets(bx, by, bw, bh, col, anim) };
                if let Some(lbl) = sanitize_overlay_label(label.clone()) {
                    unsafe { self.draw_pill_label(bx, (by - 28.0).max(4.0), &lbl, col) };
                }
                if id.is_some() {
                    dismiss_rect = Some(unsafe { self.draw_dismiss_pill(bx + bw - 8.0, by - 8.0, hovered) });
                }
            }
            OverlayShape::Reticle {
                id, cx, cy, r, color, ..
            } => {
                let (rcx_p, rcy_p, rr_p) =
                    spring.map_or((*cx, *cy, *r), |s| (s[0] + s[2] * 0.5, s[1] + s[3] * 0.5, s[2] * 0.5));
                let (px, py) = self.to_dip(rcx_p, rcy_p);
                let rr = self.len_dip(rr_p).max(6.0);
                let col = fade_col(*color);
                let el = D2D1_ELLIPSE {
                    point: pt(px, py),
                    radiusX: rr,
                    radiusY: rr,
                };
                if let Some(halo) = unsafe { self.brush([0.0, 0.0, 0.0, 0.32 * anim]) } {
                    unsafe { self.rt.DrawEllipse(&el, &halo, 2.6, None) };
                }
                if let Some(stroke) = unsafe { self.brush(col) } {
                    let g = (rr * 0.45).max(5.0);
                    unsafe {
                        self.rt.DrawEllipse(&el, &stroke, 1.5, None);
                        self.rt.DrawLine(pt(px - rr - 4.0, py), pt(px - g, py), &stroke, 1.5, None);
                        self.rt.DrawLine(pt(px + g, py), pt(px + rr + 4.0, py), &stroke, 1.5, None);
                        self.rt.DrawLine(pt(px, py - rr - 4.0), pt(px, py - g), &stroke, 1.5, None);
                        self.rt.DrawLine(pt(px, py + g), pt(px, py + rr + 4.0), &stroke, 1.5, None);
                    }
                }
                if id.is_some() {
                    dismiss_rect = Some(unsafe { self.draw_dismiss_pill(px + rr - 4.0, py - rr - 8.0, hovered) });
                }
            }
            OverlayShape::Circle {
                id,
                cx,
                cy,
                r,
                label,
                color,
                fill,
                ..
            } => {
                let (rcx_p, rcy_p, rr_p) = spring.map_or((*cx, *cy, *r), |s| (s[0] + s[2] * 0.5, s[1] + s[3] * 0.5, s[2] * 0.5));
                let (px, py) = self.to_dip(rcx_p, rcy_p);
                let rad = self.len_dip(rr_p).max(6.0);
                let col = fade_col(*color);
                let el = D2D1_ELLIPSE {
                    point: pt(px, py),
                    radiusX: rad,
                    radiusY: rad,
                };
                if let Some(halo) = unsafe { self.brush([0.0, 0.0, 0.0, 0.34 * anim]) } {
                    unsafe { self.rt.DrawEllipse(&el, &halo, 2.5, None) };
                }
                if *fill > 0.
                    && let Some(brush) = unsafe { self.brush([col[0], col[1], col[2], anim * fill]) }
                {
                    unsafe { self.rt.FillEllipse(&el, &brush) }
                }
                if let Some(stroke) = unsafe { self.brush(col) } {
                    unsafe { self.rt.DrawEllipse(&el, &stroke, 1.5, None) };
                }
                if let Some(lbl) = sanitize_overlay_label(label.clone()) {
                    unsafe { self.draw_pill_label(px - rad, (py - rad - 28.0).max(4.0), &lbl, col) };
                }
                if id.is_some() {
                    dismiss_rect = Some(unsafe { self.draw_dismiss_pill(px + rad - 4.0, py - rad - 8.0, hovered) });
                }
            }
            OverlayShape::Ellipse {
                id,
                x,
                y,
                w,
                h,
                label,
                color,
                fill,
                ..
            } => {
                let (bx_p, by_p, bw_p, bh_p) = spring.map_or((*x, *y, *w, *h), |s| (s[0], s[1], s[2], s[3]));
                let (bx, by) = self.to_dip(bx_p, by_p);
                let (bw, bh) = (self.len_dip(bw_p), self.len_dip(bh_p));
                let col = fade_col(*color);
                let el = D2D1_ELLIPSE {
                    point: pt(bx + bw * 0.5, by + bh * 0.5),
                    radiusX: (bw * 0.5).max(4.0),
                    radiusY: (bh * 0.5).max(4.0),
                };
                if *fill > 0.
                    && let Some(brush) = unsafe { self.brush([col[0], col[1], col[2], anim * fill]) }
                {
                    unsafe { self.rt.FillEllipse(&el, &brush) }
                }
                if let Some(stroke) = unsafe { self.brush(col) } {
                    unsafe { self.rt.DrawEllipse(&el, &stroke, 1.5, None) };
                }
                if let Some(lbl) = sanitize_overlay_label(label.clone()) {
                    unsafe { self.draw_pill_label(bx, (by - 28.0).max(4.0), &lbl, col) };
                }
                if id.is_some() {
                    dismiss_rect = Some(unsafe { self.draw_dismiss_pill(bx + bw - 8.0, by - 8.0, hovered) });
                }
            }
            OverlayShape::Line { x1, y1, x2, y2, color, .. } => {
                let (p1x, p1y) = self.to_dip(*x1, *y1);
                let (p2x, p2y) = self.to_dip(*x2, *y2);
                if let Some(stroke) = unsafe { self.brush(fade_col(*color)) } {
                    unsafe {
                        self.rt.DrawLine(pt(p1x, p1y), pt(p2x, p2y), &stroke, 2.5, None);
                    }
                }
            }
            OverlayShape::Arrow {
                x1, y1, x2, y2, label, color, ..
            } => {
                let col = fade_col(*color);
                let (s1x, s1y) = self.to_dip(*x1, *y1);
                let (s2x, s2y) = self.to_dip(*x2, *y2);
                let p1 = pt(s1x, s1y);
                let tip_x = s1x + (s2x - s1x) * anim;
                let tip_y = s1y + (s2y - s1y) * anim;
                let p2 = pt(tip_x, tip_y);
                let dx = p2.X - p1.X;
                let dy = p2.Y - p1.Y;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let ux = dx / len;
                let uy = dy / len;
                let head = 12.0;
                let wing = 6.0;
                let left = pt(p2.X - ux * head - uy * wing, p2.Y - uy * head + ux * wing);
                let right = pt(p2.X - ux * head + uy * wing, p2.Y - uy * head - ux * wing);
                if let Some(halo) = unsafe { self.brush([0.02, 0.03, 0.05, 0.65 * anim]) } {
                    unsafe {
                        self.rt.DrawLine(p1, p2, &halo, 5.2, None);
                        self.rt.DrawLine(p2, left, &halo, 5.0, None);
                        self.rt.DrawLine(p2, right, &halo, 5.0, None);
                    }
                }
                if let Some(stroke) = unsafe { self.brush(col) } {
                    unsafe {
                        self.rt.DrawLine(p1, p2, &stroke, 2.8, None);
                        self.rt.DrawLine(p2, left, &stroke, 2.8, None);
                        self.rt.DrawLine(p2, right, &stroke, 2.8, None);
                    }
                }
                if let Some(lbl) = sanitize_overlay_label(label.clone()) {
                    unsafe { self.draw_pill_label((p1.X + p2.X) * 0.5, (p1.Y + p2.Y) * 0.5 - 26.0, &lbl, col) };
                }
            }
            OverlayShape::Stroke { points, color, .. } => {
                if points.len() >= 2
                    && let Some(stroke) = unsafe { self.brush(fade_col(*color)) }
                {
                    if let Ok(path) = unsafe { self._d2d.CreatePathGeometry() }
                        && let Ok(sink) = unsafe { path.Open() }
                    {
                        let (x0, y0) = self.to_dip(points[0].0, points[0].1);
                        let p0 = pt(x0, y0);
                        unsafe { sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW) };
                        for i in 1..points.len() {
                            let (px, py) = self.to_dip(points[i - 1].0, points[i - 1].1);
                            let (cx, cy) = self.to_dip(points[i].0, points[i].1);
                            let prev = pt(px, py);
                            let cur = pt(cx, cy);
                            let mid = pt((prev.X + cur.X) * 0.5, (prev.Y + cur.Y) * 0.5);
                            unsafe {
                                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                                    point1: prev,
                                    point2: prev,
                                    point3: mid,
                                });
                            }
                        }
                        unsafe {
                            let _ = sink.EndFigure(D2D1_FIGURE_END_OPEN);
                            let _ = sink.Close();
                            self.rt.DrawGeometry(&path, &stroke, 3.0, None);
                        }
                    }
                }
            }
            OverlayShape::Step {
                k, x, y, label, color, ..
            } => {
                let col = fade_col(*color);
                let (cx, cy) = self.to_dip(*x, *y);
                let el = D2D1_ELLIPSE {
                    point: pt(cx, cy),
                    radiusX: 13.0,
                    radiusY: 13.0,
                };
                if let Some(bg) = unsafe { self.brush(col) } {
                    unsafe { self.rt.FillEllipse(&el, &bg) };
                }
                if let Some(fg) = unsafe { self.brush([0.05, 0.06, 0.08, anim]) } {
                    let rc = D2D_RECT_F {
                        left: cx - 13.0,
                        top: cy - 13.0,
                        right: cx + 13.0,
                        bottom: cy + 13.0,
                    };
                    let w: Vec<u16> = k.to_string().encode_utf16().collect();
                    unsafe {
                        self.rt
                            .DrawText(&w, &self.badge_fmt, &rc, &fg, Default::default(), Default::default());
                    }
                }
                if let Some(lbl) = sanitize_overlay_label(label.clone()) {
                    unsafe { self.draw_pill_label(cx + 18.0, cy - 12.0, &lbl, col) };
                }
            }
            OverlayShape::Label { x, y, text, color, .. } => {
                let (lx, ly) = self.to_dip(*x, *y);
                unsafe { self.draw_pill_label(lx, ly, text, fade_col(*color)) };
            }
            OverlayShape::Card { x, y, text, .. } => {
                let (cx, cy) = self.to_dip(*x, *y);
                unsafe { self.draw_card(cx, cy, text) };
            }
            OverlayShape::Callout {
                id,
                x,
                y,
                text,
                bg_color,
                text_color,
                border_color,
                ..
            } => {
                let (cx_p, cy_p) = spring.map_or((*x, *y), |s| (s[0], s[1]));
                let (cx, cy) = self.to_dip(cx_p, cy_p);
                dismiss_rect = unsafe {
                    self.draw_callout(
                        cx,
                        cy,
                        text,
                        *bg_color,
                        *text_color,
                        *border_color,
                        anim,
                        id.is_some(),
                        hovered,
                    )
                };
            }
            OverlayShape::ActionBeacon { x, y, state, color, .. } => {
                let (cx, cy) = self.to_dip(*x, *y);
                let col = match state.as_str() {
                    "acting" | "active" => [0.97, 0.98, 0.99, 0.95 * anim],
                    "done" => [0.13, 0.77, 0.37, 0.95 * anim],
                    "error" => [0.94, 0.27, 0.27, 0.95 * anim],
                    "confirm" => [0.98, 0.80, 0.08, 0.95 * anim],
                    _ => fade_col(*color),
                };
                unsafe { self.draw_brackets(cx - 12.0, cy - 12.0, 24.0, 24.0, col, anim) };
            }
            OverlayShape::ClickRipple { x, y, color, created_at, .. } => {
                let t = (Instant::now().saturating_duration_since(*created_at).as_secs_f32() / 0.28).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - t).powi(3);
                let alpha = (1.0 - t) * color[3];
                if alpha > 0.01 {
                    let (cx, cy) = self.to_dip(*x, *y);
                    let ring_r = 5.0 + 18.0 * ease;
                    if let Some(stroke) = unsafe { self.brush([0.97, 0.98, 0.99, alpha]) } {
                        unsafe {
                            self.rt.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: pt(cx, cy),
                                    radiusX: ring_r,
                                    radiusY: ring_r,
                                },
                                &stroke,
                                1.5,
                                None,
                            );
                        }
                    }
                }
            }
        }
        dismiss_rect
    }

    pub(super) unsafe fn draw_pill_label(&self, x: f32, y: f32, text: &str, color: [f32; 4]) {
        let pad_x = 15.0_f32;
        let pad_y = 5.0_f32;
        let measured = unsafe { self.measure_text(text, &self.text_fmt, 330.0, 80.0) };
        let (box_w, box_h) = if let Some((_, m)) = &measured {
            (
                (m.widthIncludingTrailingWhitespace.ceil() + pad_x * 2.0).clamp(42.0, 360.0),
                (m.height.ceil() + pad_y * 2.0).clamp(24.0, 96.0),
            )
        } else {
            (((text.chars().count() as f32) * 8.0 + 22.0).clamp(42.0, 340.0), 26.0)
        };
        let (dip_vw, dip_vh) = self.dip_viewport();
        let (cx, cy) = clamp_overlay_box(x, y, box_w, box_h, dip_vw, dip_vh);
        let rect = D2D_RECT_F {
            left: cx,
            top: cy,
            right: cx + box_w,
            bottom: cy + box_h,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        if let Some(bg) = unsafe { self.brush([0.055, 0.064, 0.074, 0.955]) } {
            unsafe { self.rt.FillRoundedRectangle(&rr, &bg) };
        }
        if let Some(border) = unsafe { self.brush([1.0, 1.0, 1.0, 0.14]) } {
            unsafe { self.rt.DrawRoundedRectangle(&rr, &border, 1.0, None) };
        }
        if let Some(fg) = unsafe { self.brush([0.97, 0.98, 0.99, 0.98]) } {
            if let Some((layout, _)) = measured {
                if let Some(accent) = unsafe { self.brush(color) } {
                    unsafe {
                        self.rt
                            .DrawLine(pt(cx + 7., cy + 7.), pt(cx + 7., cy + box_h - 7.), &accent, 2., None)
                    }
                }
                unsafe {
                    self.rt
                        .DrawTextLayout(pt(cx + pad_x, cy + pad_y), &layout, &fg, Default::default())
                };
            } else {
                let trc = D2D_RECT_F {
                    left: cx + pad_x,
                    top: cy + pad_y,
                    right: cx + box_w - pad_x,
                    bottom: cy + box_h - pad_y,
                };
                let w: Vec<u16> = text.encode_utf16().collect();
                unsafe {
                    self.rt
                        .DrawText(&w, &self.text_fmt, &trc, &fg, Default::default(), Default::default());
                }
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.hdc);
            let _ = DeleteObject(self.hbmp.into());
        }
    }
}

struct WindowCtx {
    data: Arc<Mutex<OverlayData>>,
    renderer: Renderer,
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        let _ = unsafe { KillTimer(Some(hwnd), TIMER_ANIM_ID) };
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut WindowCtx;
    if !ptr.is_null() {
        let ctx = unsafe { &mut *ptr };
        use windows::Win32::UI::WindowsAndMessaging::{WM_HOTKEY, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN};
        match msg {
            WM_HOTKEY if wparam.0 == 82 => {
                super::lasso::hotkey();
                return LRESULT(0);
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN
                if ctx.data.try_lock().is_ok_and(|d| d.ink.active) =>
            {
                if let Ok(mut d) = ctx.data.lock() {
                    let p = [
                        ctx.renderer.vx + lparam.0 as i16 as i32,
                        ctx.renderer.vy + (lparam.0 >> 16) as i16 as i32,
                    ];
                    if msg == WM_RBUTTONDOWN {
                        super::lasso::abort()
                    } else if msg == WM_LBUTTONDOWN || !d.ink.stroke.is_empty() {
                        d.ink.push(p)
                    }
                    d.dirty = true;
                    if msg == WM_LBUTTONUP || msg == WM_RBUTTONDOWN {
                        unsafe {
                            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_TRANSPARENT.0 as isize);
                        }
                        d.clickable_active = false;
                        if msg == WM_LBUTTONUP {
                            d.ink.release()
                        }
                        unsafe { ctx.renderer.draw_frame(hwnd, &mut d, true) }
                    }
                }
                return LRESULT(0);
            }
            WM_TIMER => {
                if let Ok(mut d) = ctx.data.lock() {
                    unsafe { ctx.renderer.draw_frame(hwnd, &mut d, false) };
                }
                return LRESULT(0);
            }
            WM_OVERLAY_STOP => {
                if let Ok(mut d) = ctx.data.lock() {
                    d.shapes.clear();
                    d.springs.clear();
                    d.dismiss_targets.clear();
                    d.hover_dismiss_id = None;
                    d.bubble = None;
                    unsafe { ctx.renderer.draw_frame(hwnd, &mut d, true) };
                }
                return LRESULT(0);
            }
            WM_OVERLAY_REFRESH => {
                if let Ok(mut d) = ctx.data.lock() {
                    unsafe { ctx.renderer.draw_frame(hwnd, &mut d, true) };
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                if let Ok(mut d) = ctx.data.lock() {
                    if let Some(target_id) = d.hover_dismiss_id.take() {
                        d.shapes.retain(|s| s.id() != Some(target_id.as_str()));
                        d.springs.remove(&target_id);
                        d.dismissed_ids.push(target_id);
                        d.dirty = true;
                    }
                    d.clickable_active = false;
                    unsafe {
                        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | (WS_EX_TRANSPARENT.0 as isize));
                        ctx.renderer.draw_frame(hwnd, &mut d, true);
                    }
                }
                return LRESULT(0);
            }
            WM_OVERLAY_AFFINITY => {
                let visible = wparam.0 != 0 && ctx.data.lock().is_ok_and(|d| !d.xray_hidden);
                let aff = if visible { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
                let _ = unsafe { SetWindowDisplayAffinity(hwnd, aff) };
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_DISPLAYCHANGE => {
                // The next layered update moves and resizes the surface to the new desktop.
                unsafe {
                    let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
                    let (w, h) = (
                        GetSystemMetrics(SM_CXVIRTUALSCREEN),
                        GetSystemMetrics(SM_CYVIRTUALSCREEN),
                    );
                    if let Ok(renderer) = Renderer::new(hwnd, x, y, w.max(1), h.max(1)) {
                        ctx.renderer = renderer;
                        super::lasso::abort();
                        if let Ok(mut d) = ctx.data.lock() {
                            ctx.renderer.draw_frame(hwnd, &mut d, true)
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as f32;
                ctx.renderer.set_dpi(dpi);
                if let Ok(mut d) = ctx.data.lock() {
                    unsafe { ctx.renderer.draw_frame(hwnd, &mut d, true) };
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// ---------------------------------------------------------------------------
// High-Frequency Localhost Binary UDP Tracker Receiver (`ATRK`, 60fps zero-JSON)
// ---------------------------------------------------------------------------

pub struct UdpReceiverHandle {
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Drop for UdpReceiverHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(sock) = UdpSocket::bind("127.0.0.1:0") {
            let _ = sock.send_to(b"ATRK", SocketAddr::from(([127, 0, 0, 1], self.port)));
        }
    }
}

pub fn udp_token_tag(token: &str) -> [u8; 8] {
    if token.is_empty() {
        return [0u8; 8];
    }
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in token.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h.to_le_bytes()
}

pub enum TrackerPacketAction {
    ClearAll,
    ClearId(String),
    Upsert(OverlayShape),
}

pub fn parse_udp_tracker_packet(buf: &[u8], expected_tag: [u8; 8], now: Instant) -> Option<TrackerPacketAction> {
    if buf.len() < 37 || &buf[0..4] != b"ATRK" {
        return None;
    }
    if expected_tag != [0u8; 8] && buf[4..12] != expected_tag {
        return None;
    }
    let kind = buf[12];
    let _flags = buf[13];
    let x = f32::from_le_bytes([buf[14], buf[15], buf[16], buf[17]]);
    let y = f32::from_le_bytes([buf[18], buf[19], buf[20], buf[21]]);
    let w = f32::from_le_bytes([buf[22], buf[23], buf[24], buf[25]]);
    let h = f32::from_le_bytes([buf[26], buf[27], buf[28], buf[29]]);
    let rgba = [
        buf[30] as f32 / 255.0,
        buf[31] as f32 / 255.0,
        buf[32] as f32 / 255.0,
        buf[33] as f32 / 255.0,
    ];
    let id_len = buf[34] as usize;
    let text_len = u16::from_le_bytes([buf[35], buf[36]]) as usize;
    if buf.len() < 37 + id_len + text_len {
        return None;
    }
    let id = std::str::from_utf8(&buf[37..37 + id_len]).ok()?.trim().to_string();
    let text = std::str::from_utf8(&buf[37 + id_len..37 + id_len + text_len])
        .ok()?
        .to_string();
    let exp = Some(now + Duration::from_millis(2500));

    match kind {
        5 => Some(TrackerPacketAction::ClearAll),
        0 => (!id.is_empty()).then_some(TrackerPacketAction::ClearId(id)),
        1 => Some(TrackerPacketAction::Upsert(OverlayShape::Brackets {
            id: (!id.is_empty()).then_some(id),
            x,
            y,
            w: w.max(16.0),
            h: h.max(16.0),
            label: sanitize_overlay_label((!text.is_empty()).then_some(text)),
            color: rgba,
            expires_at: exp,
            created_at: now,
        })),
        2 => Some(TrackerPacketAction::Upsert(OverlayShape::Callout {
            id: (!id.is_empty()).then_some(id),
            eyebrow: None,
            x,
            y,
            text,
            bg_color: [0.055, 0.064, 0.074, 0.955],
            text_color: [0.97, 0.98, 0.99, 0.98],
            border_color: [1.0, 1.0, 1.0, 0.14],
            expires_at: exp,
            created_at: now,
            updated_at: now,
        })),
        3 => Some(TrackerPacketAction::Upsert(OverlayShape::Circle {
            fill: 0.0,
            id: (!id.is_empty()).then_some(id),
            cx: x + w * 0.5,
            cy: y + h * 0.5,
            r: (w.max(h) * 0.5).max(10.0),
            label: sanitize_overlay_label((!text.is_empty()).then_some(text)),
            color: rgba,
            expires_at: exp,
            created_at: now,
        })),
        4 => Some(TrackerPacketAction::Upsert(OverlayShape::Reticle {
            id: (!id.is_empty()).then_some(id),
            cx: x + w * 0.5,
            cy: y + h * 0.5,
            r: (w.min(h) * 0.5).max(12.0),
            color: rgba,
            expires_at: exp,
            created_at: now,
        })),
        _ => None,
    }
}

pub fn start_udp_receiver(handle: OverlayHandle, token: String) -> Result<UdpReceiverHandle, String> {
    let sock = UdpSocket::bind("127.0.0.1:0").map_err(|e| format!("overlay udp bind: {e}"))?;
    let port = sock
        .local_addr()
        .map_err(|e| format!("overlay udp addr: {e}"))?
        .port();
    let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let tag = udp_token_tag(&token);

    std::thread::Builder::new()
        .name("airfall-overlay-udp".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            while !stop_bg.load(Ordering::SeqCst) {
                let Ok((n, _)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                if let Some(action) = parse_udp_tracker_packet(&buf[..n], tag, Instant::now()) {
                    match action {
                        TrackerPacketAction::ClearAll => handle.clear_shapes(),
                        TrackerPacketAction::ClearId(id) => {
                            let _ = handle.clear_shape_by_id(&id);
                        }
                        TrackerPacketAction::Upsert(shape) => handle.add_shape(shape),
                    }
                }
            }
        })
        .map_err(|e| format!("overlay udp thread: {e}"))?;

    Ok(UdpReceiverHandle { port, stop })
}

unsafe fn run_overlay_window(
    data: Arc<Mutex<OverlayData>>,
    ready: std::sync::mpsc::Sender<Result<isize, String>>,
) -> Result<(), String> {
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let hinst = unsafe { GetModuleHandleW(None) }.map_err(|e| format!("hinstance: {e}"))?;
    let cls_name = HSTRING::from("AirfallOverlayWnd");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls_name.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);

    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            PCWSTR(cls_name.as_ptr()),
            w!("Airfall Overlay"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW: {e}"))?;

    let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    let renderer = unsafe { Renderer::new(hwnd, vx, vy, vw, vh) }?;
    let mut ctx = Box::new(WindowCtx { data, renderer });
    let ctx_ptr = &mut *ctx as *mut WindowCtx as isize;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ctx_ptr,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        let _ = SetTimer(Some(hwnd), TIMER_ANIM_ID, 16, None);
    }

    ACTIVE_OVERLAY.store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);
    super::lasso::register(hwnd);
    let _ = ready.send(Ok(hwnd.0 as isize));

    let mut msg = Default::default();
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
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            0,
        );
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(Some(hwnd), 82);
        let _ = DestroyWindow(hwnd);
    }
    let _ = ACTIVE_OVERLAY.compare_exchange(
        hwnd.0 as isize,
        0,
        std::sync::atomic::Ordering::AcqRel,
        std::sync::atomic::Ordering::Acquire,
    );
    drop(ctx);
    Ok(())
}

/// Parse a CSS hex or named color into `[r, g, b, a]` in `0.0..=1.0`.
pub fn parse_color(spec: &str, default: [f32; 4]) -> [f32; 4] {
    let s = spec.trim().to_ascii_lowercase();
    if s.is_empty() {
        return default;
    }
    let named = match s.as_str() {
        "red" => Some([0.94, 0.27, 0.27, 0.96]),
        "orange" => Some([0.98, 0.45, 0.09, 0.96]),
        "amber" | "gold" => Some([0.96, 0.62, 0.04, 0.96]),
        "yellow" => Some([0.98, 0.80, 0.08, 0.96]),
        "green" | "emerald" => Some([0.13, 0.77, 0.37, 0.96]),
        "mint" | "teal" => Some([0.08, 0.72, 0.65, 0.96]),
        "cyan" => Some([0.02, 0.71, 0.83, 0.96]),
        "blue" => Some([0.23, 0.51, 0.96, 0.96]),
        "indigo" | "purple" => Some([0.49, 0.35, 0.96, 0.96]),
        "pink" => Some([0.93, 0.28, 0.60, 0.96]),
        "white" => Some([0.96, 0.97, 0.98, 0.98]),
        "black" | "dark" => Some([0.05, 0.06, 0.07, 0.94]),
        "gray" | "grey" => Some([0.55, 0.57, 0.61, 0.96]),
        _ => None,
    };
    if let Some(c) = named {
        return c;
    }
    let hex = s.strip_prefix('#').unwrap_or(&s);
    if hex.len() == 6 || hex.len() == 8 {
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        if let (Some(r), Some(g), Some(b)) = (byte(0), byte(2), byte(4)) {
            let a = if hex.len() == 8 {
                byte(6).unwrap_or(245) as f32 / 255.0
            } else {
                0.96
            };
            return [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a];
        }
    }
    default
}

/// Clamp an overlay box `[x, y, w, h]` cleanly inside `[16 .. vw - 16]` x `[16 .. vh - 16]`.
pub fn clamp_overlay_box(x: f32, y: f32, w: f32, h: f32, vw: f32, vh: f32) -> (f32, f32) {
    let margin = 16.0_f32;
    let max_x = (vw - w - margin).max(margin);
    let max_y = (vh - h - margin).max(margin);
    (x.clamp(margin, max_x), y.clamp(margin, max_y))
}

/// Convert a coordinate pair `(x, y)` in `physical`, `pixels` (frame), or `norm1000` to virtual screen pixels.
pub fn map_coord(x: f64, y: f64, grid: Option<&str>, mapping: Option<&Mapping>) -> (f32, f32) {
    if grid == Some("physical") {
        return (x as f32, y as f32);
    }
    if grid == Some("norm1000")
        && let Some(m) = mapping
        && m.frame[0] > 0
        && m.frame[1] > 0
    {
        let fx = x.clamp(0.0, 999.0) / 1000.0 * m.frame[0] as f64;
        let fy = y.clamp(0.0, 999.0) / 1000.0 * m.frame[1] as f64;
        return map_point(fx, fy, Some(m));
    }
    map_point(x, y, mapping)
}

/// Convert a frame pixel coordinate `(fx, fy)` to global virtual screen pixels.
pub fn map_point(fx: f64, fy: f64, mapping: Option<&Mapping>) -> (f32, f32) {
    match mapping {
        Some(m) if m.frame[0] > 0 && m.frame[1] > 0 => {
            let sx = m.region[0] + fx * (m.region[2] / m.frame[0] as f64);
            let sy = m.region[1] + fy * (m.region[3] / m.frame[1] as f64);
            (sx as f32, sy as f32)
        }
        _ => (fx as f32, fy as f32),
    }
}

struct DrawOpts {
    fill: f32,
    duration: u64,
    id: Option<String>,
    color: [f32; 4],
    bg_color: Option<[f32; 4]>,
    text_color: Option<[f32; 4]>,
    keep: bool,
}

fn parse_draw_opts(tokens: &[&str], default_color: [f32; 4]) -> (Vec<f64>, DrawOpts) {
    let mut nums = Vec::new();
    let mut opts = DrawOpts {
        fill: 0.,
        duration: 18,
        id: None,
        color: default_color,
        bg_color: None,
        text_color: None,
        keep: false,
    };
    for &t in tokens {
        if let Some(id) = t.strip_prefix('@').or_else(|| t.strip_prefix("id=")) {
            if !id.is_empty() {
                opts.id = Some(id.to_string());
            }
        } else if t == "fill" || t == "solid" {
            opts.fill = if t == "solid" { 1. } else { 0.24 };
        } else if t == "hollow" {
            opts.fill = 0.;
        } else if let Some(Ok(seconds)) = t.strip_prefix("duration=").map(str::parse::<u64>) {
            opts.duration = seconds.clamp(1, 86400);
        } else if t.eq_ignore_ascii_case("keep") {
            opts.keep = true;
        } else if let Some(c) = t.strip_prefix("color=") {
            opts.color = parse_color(c, opts.color);
        } else if let Some(c) = t.strip_prefix("bg=") {
            opts.bg_color = Some(parse_color(c, [0.05, 0.06, 0.07, 0.94]));
        } else if let Some(c) = t.strip_prefix("fg=").or_else(|| t.strip_prefix("text_color=")) {
            opts.text_color = Some(parse_color(c, [0.96, 0.97, 0.98, 0.98]));
        } else if let Ok(v) = t.parse::<f64>() {
            nums.push(v);
        } else if t.starts_with('#') && t.len() >= 7 && t[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
            opts.color = parse_color(t, opts.color);
        } else if !t.starts_with('#') {
            let maybe = parse_color(t, [0.0, 0.0, 0.0, -1.0]);
            if maybe[3] > 0.0 {
                opts.color = maybe;
            }
        }
    }
    (nums, opts)
}

pub fn parse_draw_command(
    verb: &str,
    rest: &str,
    element_rect: Option<[i64; 4]>,
    mapping: Option<&Mapping>,
) -> Option<OverlayShape> {
    let default_color = [0.13, 0.77, 0.37, 0.96];
    let highlight_color = [0.96, 0.62, 0.04, 0.96];
    let now = Instant::now();
    let (head_tokens, trailing_tokens, quoted) = split_parts(rest);
    let base_col = if verb == "highlight" { highlight_color } else { default_color };
    let mut all_tokens = head_tokens;
    all_tokens.extend(trailing_tokens);
    let (nums, opts) = parse_draw_opts(&all_tokens, base_col);
    let ttl = if opts.keep {
        None
    } else {
        Some(now + Duration::from_secs(opts.duration))
    };
    let scale_x = mapping
        .filter(|m| m.frame[0] > 0)
        .map(|m| (m.region[2] / m.frame[0] as f64) as f32)
        .unwrap_or(1.0);
    let scale_y = mapping
        .filter(|m| m.frame[1] > 0)
        .map(|m| (m.region[3] / m.frame[1] as f64) as f32)
        .unwrap_or(1.0);

    match verb {
        "box" | "highlight" => {
            if let Some(el) = element_rect {
                let (x, y) = map_point(el[0] as f64, el[1] as f64, mapping);
                return Some(OverlayShape::Box {
                    fill: opts.fill,
                    id: opts.id,
                    x,
                    y,
                    w: (el[2] as f32 * scale_x).max(8.0),
                    h: (el[3] as f32 * scale_y).max(8.0),
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            if nums.len() >= 4 {
                let (x, y) = map_point(nums[0], nums[1], mapping);
                return Some(OverlayShape::Box {
                    fill: opts.fill,
                    id: opts.id,
                    x,
                    y,
                    w: (nums[2] as f32 * scale_x).max(8.0),
                    h: (nums[3] as f32 * scale_y).max(8.0),
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            None
        }
        "circle" => {
            if let Some(el) = element_rect {
                let (x, y) = map_point(el[0] as f64 + el[2] as f64 * 0.5, el[1] as f64 + el[3] as f64 * 0.5, mapping);
                let r = ((el[2].max(el[3]) as f32 * 0.5) * scale_x).max(16.0);
                return Some(OverlayShape::Circle {
                    fill: opts.fill,
                    id: opts.id,
                    cx: x,
                    cy: y,
                    r,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            if nums.len() >= 3 {
                let (cx, cy) = map_point(nums[0], nums[1], mapping);
                return Some(OverlayShape::Circle {
                    fill: opts.fill,
                    id: opts.id,
                    cx,
                    cy,
                    r: (nums[2] as f32 * scale_x).max(8.0),
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            None
        }
        "ellipse" => {
            if let Some(el) = element_rect {
                let (x, y) = map_point(el[0] as f64, el[1] as f64, mapping);
                return Some(OverlayShape::Ellipse {
                    fill: opts.fill,
                    id: opts.id,
                    x,
                    y,
                    w: el[2] as f32 * scale_x,
                    h: el[3] as f32 * scale_y,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            if nums.len() >= 4 {
                let (x, y) = map_point(nums[0], nums[1], mapping);
                return Some(OverlayShape::Ellipse {
                    fill: opts.fill,
                    id: opts.id,
                    x,
                    y,
                    w: nums[2] as f32 * scale_x,
                    h: nums[3] as f32 * scale_y,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            None
        }
        "line" if nums.len() >= 4 => {
            let (x1, y1) = map_point(nums[0], nums[1], mapping);
            let (x2, y2) = map_point(nums[2], nums[3], mapping);
            Some(OverlayShape::Line {
                id: opts.id,
                x1,
                y1,
                x2,
                y2,
                color: opts.color,
                expires_at: ttl,
                created_at: now,
            })
        }
        "arrow" => {
            if let Some(el) = element_rect {
                let (x2, y2) = map_point(el[0] as f64 + el[2] as f64 * 0.5, el[1] as f64 + el[3] as f64 * 0.5, mapping);
                return Some(OverlayShape::Arrow {
                    id: opts.id,
                    x1: x2 - 60.0,
                    y1: y2 - 60.0,
                    x2,
                    y2,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            if nums.len() >= 4 {
                let (x1, y1) = map_point(nums[0], nums[1], mapping);
                let (x2, y2) = map_point(nums[2], nums[3], mapping);
                return Some(OverlayShape::Arrow {
                    id: opts.id,
                    x1,
                    y1,
                    x2,
                    y2,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            None
        }
        "stroke" if nums.len() >= 4 => {
            let points = nums
                .chunks_exact(2)
                .map(|c| map_point(c[0], c[1], mapping))
                .collect();
            Some(OverlayShape::Stroke {
                id: opts.id,
                points,
                color: opts.color,
                expires_at: ttl,
                created_at: now,
            })
        }
        "step" => {
            let k = nums.first().copied().unwrap_or(1.0).max(1.0) as u32;
            if let Some(el) = element_rect {
                let (x, y) = map_point(el[0] as f64, el[1] as f64, mapping);
                return Some(OverlayShape::Step {
                    id: opts.id,
                    k,
                    x,
                    y,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            if nums.len() >= 3 {
                let (x, y) = map_point(nums[1], nums[2], mapping);
                return Some(OverlayShape::Step {
                    id: opts.id,
                    k,
                    x,
                    y,
                    label: quoted,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            None
        }
        "label" | "text" => {
            let text = quoted?;
            if let Some(el) = element_rect {
                let (x, y) = map_point(el[0] as f64, el[1] as f64, mapping);
                return Some(OverlayShape::Label {
                    id: opts.id,
                    x,
                    y: (y - 26.0).max(4.0),
                    text,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            if nums.len() >= 2 {
                let (x, y) = map_point(nums[0], nums[1], mapping);
                return Some(OverlayShape::Label {
                    id: opts.id,
                    x,
                    y,
                    text,
                    color: opts.color,
                    expires_at: ttl,
                    created_at: now,
                });
            }
            None
        }
        "card" | "answer" => {
            let text = quoted?;
            let (x, y) = if let Some(el) = element_rect {
                let (ex, ey) = map_point(el[0] as f64, el[1] as f64, mapping);
                (ex, ey + 10.0)
            } else if nums.len() >= 2 {
                map_point(nums[0], nums[1], mapping)
            } else {
                (1480.0, 760.0)
            };
            if opts.bg_color.is_some() || opts.text_color.is_some() {
                return Some(OverlayShape::Callout {
                    id: opts.id,
                    eyebrow: None,
                    x,
                    y,
                    text,
                    bg_color: opts.bg_color.unwrap_or([0.05, 0.06, 0.09, 0.96]),
                    text_color: opts.text_color.unwrap_or([0.96, 0.97, 0.98, 0.98]),
                    border_color: opts.color,
                    expires_at: ttl.or_else(|| Some(now + Duration::from_secs(20))),
                    created_at: now,
                    updated_at: now,
                });
            }
            Some(OverlayShape::Card {
                id: opts.id,
                x,
                y,
                text,
                expires_at: ttl.or_else(|| Some(now + Duration::from_secs(20))),
                created_at: now,
            })
        }
        _ => None,
    }
}

fn split_parts(rest: &str) -> (Vec<&str>, Vec<&str>, Option<String>) {
    let mut quoted = None;
    let mut head = rest;
    let mut tail = "";
    if let Some(idx) = rest.find('"') {
        head = &rest[..idx];
        let after = &rest[idx + 1..];
        let mut escaped = false;
        let mut end_rel = after.len();
        for (i, ch) in after.char_indices() {
            if !escaped && ch == '"' {
                end_rel = i;
                tail = &after[i + 1..];
                break;
            }
            escaped = !escaped && ch == '\\';
        }
        quoted = Some(after[..end_rel].replace("\\n", "\n").replace("\\\"", "\""));
    }
    fn split_toks(s: &str) -> Vec<&str> {
        s.split(|c: char| c.is_whitespace() || c == ',')
            .filter(|t| !t.is_empty())
            .collect()
    }
    (split_toks(head), split_toks(tail), quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "interactive Windows desktop"]
    fn lasso_window_smoke() {
        use crate::win::lasso;
        let handle = start_overlay().unwrap();
        let hwnd = HWND(handle.hwnd_raw as _);
        let transparent = || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TRANSPARENT.0 as isize != 0 };
        let wait = |expected| {
            let t = Instant::now();
            while transparent() != expected && t.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(transparent(), expected);
            t.elapsed()
        };
        assert!(transparent());
        lasso::toggle();
        wait(false);
        std::thread::sleep(Duration::from_millis(120));
        lasso::abort();
        let elapsed = wait(true);
        println!("Native lasso click-through restored in {elapsed:?}");
        handle.close();
        assert!(elapsed < Duration::from_millis(50));
    }
    #[test]
    fn ink_style_and_custom_lifetime() {
        let filled = parse_draw_command("box", "1 2 32 20 solid keep", None, None);
        assert!(matches!(
            filled,
            Some(OverlayShape::Box {
                fill: 1.0,
                expires_at: None,
                ..
            })
        ));
        let hollow = parse_draw_command("circle", "1 2 32 hollow duration=42", None, None);
        assert!(
            matches!(hollow,Some(OverlayShape::Circle{fill:0.0,expires_at:Some(end),created_at:start,..}) if end-start==Duration::from_secs(42))
        );
    }
    #[test]
    fn clamp_overlay_box_stays_within_viewport_margins() {
        assert_eq!(clamp_overlay_box(-20.0, 4.0, 200.0, 46.0, 1920.0, 1080.0), (16.0, 16.0));
        assert_eq!(clamp_overlay_box(1880.0, 1060.0, 200.0, 46.0, 1920.0, 1080.0), (1704.0, 1018.0));
        assert_eq!(clamp_overlay_box(500.0, 100.0, 140.0, 46.0, 1920.0, 1080.0), (500.0, 100.0));
    }

    #[test]
    fn map_coord_handles_norm1000_and_pixels_uniformly() {
        let map = Mapping {
            region: [0.0, 0.0, 1920.0, 1080.0],
            frame: [1920, 1080],
        };
        let (x, y) = map_coord(500.0, 500.0, Some("norm1000"), Some(&map));
        assert!((x - 960.0).abs() < 0.01 && (y - 540.0).abs() < 0.01);
        let (px, py) = map_coord(320.0, 240.0, None, Some(&map));
        assert!((px - 320.0).abs() < 0.01 && (py - 240.0).abs() < 0.01);
    }

    #[test]
    fn value_pulse_decays_cleanly_to_zero() {
        assert!((value_pulse(0.0) - 1.0).abs() < 0.001);
        assert!(value_pulse(0.14) > 0.2 && value_pulse(0.14) < 0.3);
        assert_eq!(value_pulse(0.28), 0.0);
        assert_eq!(value_pulse(-0.1), 0.0);
    }

    #[test]
    fn critically_damped_spring_converges_without_overshoot() {
        let mut sp = SpringScalar::new(0.0);
        sp.target = 200.0;
        let mut max_seen = 0.0f32;
        for _ in 0..80 {
            sp.step(0.016, 280.0);
            max_seen = max_seen.max(sp.cur);
        }
        assert!((sp.cur - 200.0).abs() < 0.5, "spring did not converge: {}", sp.cur);
        assert!(max_seen <= 200.5, "critically damped spring overshot: {max_seen}");
    }

    #[test]
    fn udp_tracker_packet_roundtrips_and_checks_token_tag() {
        let token = "test_secret_token_123";
        let tag = udp_token_tag(token);
        let id = b"face_head";
        let text = b"";
        let mut pkt = Vec::new();
        pkt.extend_from_slice(b"ATRK");
        pkt.extend_from_slice(&tag);
        pkt.push(1); // brackets
        pkt.push(0); // flags
        pkt.extend_from_slice(&120.5f32.to_le_bytes());
        pkt.extend_from_slice(&240.0f32.to_le_bytes());
        pkt.extend_from_slice(&180.0f32.to_le_bytes());
        pkt.extend_from_slice(&210.0f32.to_le_bytes());
        pkt.extend_from_slice(&[248, 250, 252, 250]);
        pkt.push(id.len() as u8);
        pkt.extend_from_slice(&(text.len() as u16).to_le_bytes());
        pkt.extend_from_slice(id);
        pkt.extend_from_slice(text);

        let now = Instant::now();
        let bad = parse_udp_tracker_packet(&pkt, udp_token_tag("wrong_token"), now);
        assert!(bad.is_none());
        let ok = parse_udp_tracker_packet(&pkt, tag, now);
        match ok {
            Some(TrackerPacketAction::Upsert(OverlayShape::Brackets {
                id: Some(s),
                x,
                y,
                w,
                h,
                ..
            })) => {
                assert_eq!(s, "face_head");
                assert!((x - 120.5).abs() < 0.01 && (y - 240.0).abs() < 0.01);
                assert!((w - 180.0).abs() < 0.01 && (h - 210.0).abs() < 0.01);
            }
            _ => panic!("unexpected parsed UDP packet"),
        }
    }

    #[test]
    fn dpi_coordinate_alignment_across_100_125_150_200_scaling() {
        let origin_x = -1920;
        let origin_y = 0;
        let virt_w = 4480;
        let virt_h = 1600;
        let targets = [(0.0f32, 0.0f32), (-640.0, 420.0), (960.0, 540.0), (1850.0, 1180.0)];
        for dpi in [96.0f32, 120.0, 144.0, 192.0] {
            for &(phys_x, phys_y) in &targets {
                let (dip_x, dip_y) = phys_to_dip(phys_x, phys_y, origin_x, origin_y, dpi);
                // Direct2D rasterizes DIP * (dpi / 96) onto the DIB bitmap placed at (origin_x, origin_y).
                let raster_phys_x = origin_x as f32 + dip_x * (dpi / 96.0);
                let raster_phys_y = origin_y as f32 + dip_y * (dpi / 96.0);
                assert!(
                    (raster_phys_x - phys_x).abs() < 0.01 && (raster_phys_y - phys_y).abs() < 0.01,
                    "dpi={dpi}: overlay landed ({raster_phys_x}, {raster_phys_y}) != ({phys_x}, {phys_y})"
                );
                // Verify SendInput absolute space maps back to the same physical pixel.
                let abs_x = crate::keys::absolute(phys_x as f64, origin_x, virt_w).unwrap();
                let abs_y = crate::keys::absolute(phys_y as f64, origin_y, virt_h).unwrap();
                let landed_x = origin_x + ((abs_x as f64 * virt_w as f64) / 65536.0).floor() as i32;
                let landed_y = origin_y + ((abs_y as f64 * virt_h as f64) / 65536.0).floor() as i32;
                assert!(
                    (landed_x - phys_x as i32).abs() <= 1 && (landed_y - phys_y as i32).abs() <= 1,
                    "dpi={dpi}: SendInput landed ({landed_x}, {landed_y}) vs ({phys_x}, {phys_y})"
                );
            }
        }
    }

    #[test]
    fn sanitize_overlay_label_strips_synthetic_prompt_text() {
        assert_eq!(sanitize_overlay_label(Some("Solid Fill Head".into())), None);
        assert_eq!(sanitize_overlay_label(Some("  face_head ".into())), None);
        assert_eq!(sanitize_overlay_label(Some(" 3 ".into())), Some("3".into()));
        assert_eq!(sanitize_overlay_label(Some("Voice call".into())), Some("Voice call".into()));
    }
}
