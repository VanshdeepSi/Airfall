//! Windows.Graphics.Capture. Full screen (the default): one capture item for
//! the chosen monitor. Private mode (opt-in): one item per top-level window of
//! the bound app instance, composited on black; no window means no frame,
//! and a failed window capture means no frame (never a fallback to the
//! monitor). D3D11 staging readback, then JPEG through WIC.
//!
//! Capture sessions stay open between frames, so Windows keeps its yellow
//! capture border around what is being shared for the whole run: the
//! system's own live indicator, next to the client's disclosure line.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

static EXCLUDED_APPS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static RAW_CAPTURE_CACHE: OnceLock<Mutex<Option<RawCaptureSnapshot>>> = OnceLock::new();

#[derive(Clone)]
struct RawCaptureSnapshot {
    bgra: Bgra,
    origin: [i32; 2],
    dpi_scale: f64,
    captured_at: Instant,
}

#[derive(Debug, Clone, Serialize)]
pub struct PhysicalCrop {
    pub jpeg_base64: String,
    pub crop_phys_x: i32,
    pub crop_phys_y: i32,
    pub crop_w: u32,
    pub crop_h: u32,
    pub monitor_origin_x: i32,
    pub monitor_origin_y: i32,
    pub monitor_w: u32,
    pub monitor_h: u32,
    pub virtual_origin_x: i32,
    pub virtual_origin_y: i32,
    pub dpi_scale: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackerRawFrame {
    pub rgb_base64: String,
    pub width: u32,
    pub height: u32,
    pub src_origin_x: i32,
    pub src_origin_y: i32,
    pub src_w: u32,
    pub src_h: u32,
    pub window_title: Option<String>,
}

pub fn set_excluded_apps(names: &[String]) {
    let clean: Vec<String> = names
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if let Ok(mut guard) = EXCLUDED_APPS.get_or_init(|| Mutex::new(Vec::new())).lock() {
        *guard = clean;
    }
}

pub(super) fn excluded_apps_snapshot() -> Vec<String> {
    EXCLUDED_APPS
        .get()
        .and_then(|m| m.lock().ok().map(|g| g.clone()))
        .unwrap_or_default()
}

use freefall_client_core::backend::{Capture, Frame};
use freefall_client_core::privacy::{CapturePlan, TargetBinding, WindowInfo};
use freefall_client_core::protocol::DisplayInfo;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MONITORINFOF_PRIMARY, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::{BOOL, Interface};

use super::jpeg::Jpeg;
use super::probe;
use crate::frame::{self, Bgra, Layer};
use crate::winlist;

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("capture: {what}: {e}")
}

struct D3d {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

impl D3d {
    fn new() -> Result<D3d, String> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: out pointers are valid for the call.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(err("D3D11 device"))?;
        let device = device.ok_or("capture: no D3D11 device")?;
        let context = context.ok_or("capture: no D3D11 context")?;
        // The frame pools are free-threaded: Windows uses this device from its
        // capture thread while ours copies and maps on the immediate context.
        // The immediate context is not thread-safe on its own.
        let guard: ID3D11Multithread = context.cast().map_err(err("D3D11 multithread"))?;
        // SAFETY: a valid context; the call only sets a flag.
        let _ = unsafe { guard.SetMultithreadProtected(true) };
        let dxgi: IDXGIDevice = device.cast().map_err(err("DXGI device"))?;
        // SAFETY: a valid DXGI device.
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|i| i.cast())
            .map_err(err("WinRT device"))?;
        Ok(D3d { device, context, winrt })
    }

    fn read(&self, texture: &ID3D11Texture2D, size: SizeInt32) -> Result<Bgra, String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: valid out pointer; the staging texture is created, copied,
        // mapped and unmapped on this thread, and read only while mapped.
        unsafe {
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(err("staging texture"))?;
            let staging = staging.ok_or("capture: no staging texture")?;
            self.context.CopyResource(&staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(err("map"))?;
            let w = (size.Width.max(1) as u32).min(desc.Width);
            let h = (size.Height.max(1) as u32).min(desc.Height);
            let pitch = mapped.RowPitch as usize;
            let row = w as usize * 4;
            // D3D11 guarantees `pitch` bytes per row except the last, which
            // may end right after its pixels: never claim more than that.
            let img = if mapped.pData.is_null() || h == 0 || row == 0 || pitch < row {
                Err("capture: short texture readback".into())
            } else {
                let len = pitch * (h as usize - 1) + row;
                let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, len);
                Bgra::from_rows(w, h, pitch, bytes)
            };
            self.context.Unmap(&staging, 0);
            img
        }
    }
}

/// One open capture: an item (monitor or window), its frame pool and session,
/// and the last frame (Windows only sends a frame when something changed).
struct Stream {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    last: Option<Bgra>,
}

impl Stream {
    fn open(d3d: &D3d, item: GraphicsCaptureItem) -> Result<Stream, String> {
        let size = item.Size().map_err(err("item size"))?;
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d.winrt, FORMAT, 2, size).map_err(err("frame pool"))?;
        let session = pool.CreateCaptureSession(&item).map_err(err("session"))?;
        // Suppress the distracting yellow/pink capture border on Windows 11 21H2+ (safe no-op on older builds).
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture().map_err(err("start"))?;
        Ok(Stream {
            pool,
            session,
            size,
            last: None,
        })
    }

    /// The newest frame: drain what Windows queued, keep the last, read it
    /// back. Waits for the first frame; later, an unchanged screen reuses the
    /// previous one.
    fn latest(&mut self, d3d: &D3d) -> Result<&Bgra, String> {
        let deadline = Instant::now()
            + if self.last.is_none() {
                FIRST_FRAME_WAIT
            } else {
                Duration::ZERO
            };
        loop {
            let mut newest = None;
            while let Ok(f) = self.pool.TryGetNextFrame() {
                if let Some(old) = newest.replace(f) {
                    let _ = old.Close();
                }
            }
            if let Some(f) = newest {
                let content = f.ContentSize().map_err(err("content size"))?;
                if !frame::has_pixels(content.Width, content.Height) {
                    // A minimized or mid-resize window sends an empty frame:
                    // skip it (Recreate would fail with E_INVALIDARG) and keep
                    // the last frame, as for an unchanged screen.
                    let _ = f.Close();
                } else {
                    let surface = f.Surface().map_err(err("surface"))?;
                    let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(err("surface access"))?;
                    // SAFETY: the surface wraps a D3D11 texture on our device.
                    let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(err("texture"))?;
                    let img = d3d.read(&texture, content);
                    let _ = f.Close();
                    if content.Width != self.size.Width || content.Height != self.size.Height {
                        // The window or monitor changed size: new buffers for the next frames.
                        self.pool
                            .Recreate(&d3d.winrt, FORMAT, 2, content)
                            .map_err(err("recreate"))?;
                        self.size = content;
                    }
                    self.last = Some(img?);
                }
            }
            if self.last.is_some() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.last
            .as_ref()
            .ok_or_else(|| "capture: Windows.Graphics.Capture sent no frame".into())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Monitor {
    handle: HMONITOR,
    /// `[left, top, right, bottom]`, physical pixels.
    rect: [i32; 4],
}

unsafe extern "system" fn collect_monitor(m: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Vec<(HMONITOR, bool, RECT)> passed below.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<(HMONITOR, bool, RECT)>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: valid monitor handle from the enumeration and a sized struct.
    if unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() {
        out.push((m, info.dwFlags & MONITORINFOF_PRIMARY != 0, info.rcMonitor));
    }
    BOOL(1)
}

/// Monitors, the primary first: display 1 is the primary monitor.
fn monitors() -> Vec<Monitor> {
    let mut found: Vec<(HMONITOR, bool, RECT)> = Vec::new();
    // SAFETY: the callback only pushes into `found`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut found as *mut _ as isize)) };
    found.sort_by_key(|(_, primary, r)| (!primary, r.left, r.top));
    found
        .into_iter()
        .map(|(handle, _, r)| Monitor {
            handle,
            rect: [r.left, r.top, r.right, r.bottom],
        })
        .collect()
}

pub struct WinCapture {
    d3d: D3d,
    jpeg: Jpeg,
    monitors: Vec<Monitor>,
    /// Open streams: monitors keyed by -(display id), windows by HWND.
    streams: HashMap<isize, Stream>,
    /// Private mode: the bound app instance. None: full screen only.
    target: Option<TargetBinding>,
}

impl WinCapture {
    pub fn new(target: Option<TargetBinding>) -> Result<WinCapture, String> {
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err("capture: Windows.Graphics.Capture is not supported here (Windows 10 1903 or later)".into());
        }
        let monitors = monitors();
        if monitors.is_empty() {
            return Err("capture: no monitor".into());
        }
        Ok(WinCapture {
            d3d: D3d::new()?,
            jpeg: Jpeg::new()?,
            monitors,
            streams: HashMap::new(),
            target,
        })
    }

    fn interop() -> Result<IGraphicsCaptureItemInterop, String> {
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(err("interop"))
    }

    /// Re-enumerate monitors and drop streams whose layout moved (#748).
    /// The session calls this at the top of every capture cycle, so
    /// bounds, the display list and the frame crop can never disagree
    /// with live window/input coordinates. Cheap (EnumDisplayMonitors
    /// only); a failed enumeration keeps the last known layout.
    fn refresh_layout(&mut self) {
        let fresh = monitors();
        if fresh.is_empty() {
            return;
        }
        let old_pairs: Vec<(isize, [i32; 4])> = self.monitors.iter().map(|m| (m.handle.0 as isize, m.rect)).collect();
        let new_pairs: Vec<(isize, [i32; 4])> = fresh.iter().map(|m| (m.handle.0 as isize, m.rect)).collect();
        for key in winlist::stale_monitor_keys(&old_pairs, &new_pairs) {
            self.streams.remove(&key);
        }
        self.monitors = fresh;
    }

    fn monitor_stream(&mut self, display: u32) -> Result<(&Bgra, [i32; 4]), String> {
        self.refresh_layout();
        let m = *self
            .monitors
            .get(display.wrapping_sub(1) as usize)
            .ok_or("capture: unknown display")?;
        let key = -(display as isize);
        if !self.streams.contains_key(&key) {
            // SAFETY: a monitor handle from EnumDisplayMonitors.
            let item: GraphicsCaptureItem =
                unsafe { Self::interop()?.CreateForMonitor(m.handle) }.map_err(err("monitor item"))?;
            self.streams.insert(key, Stream::open(&self.d3d, item)?);
        }
        let d3d = &self.d3d;
        let img = self.streams.get_mut(&key).unwrap().latest(d3d)?;
        if key == -1 {
            let mut dx = 96u32;
            let mut dy = 96u32;
            let _ = unsafe { GetDpiForMonitor(m.handle, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            let dpi_scale = (dx.max(96) as f64) / 96.0;
            if let Ok(mut guard) = RAW_CAPTURE_CACHE.get_or_init(|| Mutex::new(None)).lock() {
                *guard = Some(RawCaptureSnapshot {
                    bgra: img.clone(),
                    origin: [m.rect[0], m.rect[1]],
                    dpi_scale,
                    captured_at: Instant::now(),
                });
            }
        }
        Ok((img, m.rect))
    }

    pub(super) fn window_image(&mut self, hwnd: isize) -> Result<&Bgra, String> {
        if !self.streams.contains_key(&hwnd) {
            // SAFETY: a top-level window handle of the bound target, checked by the caller.
            let item: GraphicsCaptureItem =
                unsafe { Self::interop()?.CreateForWindow(probe::hwnd(hwnd)) }.map_err(err("window item"))?;
            self.streams.insert(hwnd, Stream::open(&self.d3d, item)?);
        }
        let d3d = &self.d3d;
        self.streams.get_mut(&hwnd).unwrap().latest(d3d)
    }

    fn encode(&self, img: Bgra, owner: Option<TargetBinding>) -> Result<Frame, String> {
        let img = frame::downscale(img, frame::MAX_WIDTH);
        Ok(Frame {
            jpeg: self.jpeg.encode(&img)?,
            width: img.width,
            height: img.height,
            owner,
        })
    }
}

fn intersect(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = (a[0] + a[2]).min(b[0] + b[2]);
    let y2 = (a[1] + a[3]).min(b[1] + b[3]);
    (x2 > x1 && y2 > y1).then_some([x1, y1, x2 - x1, y2 - y1])
}

impl Capture for WinCapture {
    fn refresh(&mut self) {
        self.refresh_layout();
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        // Per-monitor DPI aware: points are physical pixels on Windows.
        self.monitors
            .iter()
            .enumerate()
            .map(|(i, m)| DisplayInfo {
                id: i as u32 + 1,
                width_pt: (m.rect[2] - m.rect[0]) as f64,
                height_pt: (m.rect[3] - m.rect[1]) as f64,
                scale: 1.0,
                origin: [m.rect[0] as f64, m.rect[1] as f64],
            })
            .collect()
    }

    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        // Layout is refreshed by the session (refresh()) before this read
        // each capture cycle; never the startup layout (#748).
        let m = self.monitors.get(display.checked_sub(1)? as usize)?;
        Some([
            m.rect[0] as f64,
            m.rect[1] as f64,
            (m.rect[2] - m.rect[0]) as f64,
            (m.rect[3] - m.rect[1]) as f64,
        ])
    }

    fn windows(&self) -> Vec<WindowInfo> {
        probe::windows().into_iter().map(|(_, w)| w).collect()
    }

    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let Some(keep) = &plan.keep else {
            // Full screen: the monitor, cropped to the plan's region, masking excluded privacy apps.
            let excluded = excluded_apps_snapshot();
            let (img, rect) = self.monitor_stream(display)?;
            let mut img = frame::crop(img, [rect[0] as f64, rect[1] as f64], plan.region)?;
            if !excluded.is_empty() {
                for w in super::open::list_windows() {
                    let proc_l = w.process.to_ascii_lowercase();
                    let stem_l = proc_l.trim_end_matches(".exe");
                    let title_l = w.title.to_ascii_lowercase();
                    if excluded
                        .iter()
                        .any(|ex| proc_l.contains(ex) || stem_l == ex || (!ex.is_empty() && title_l.contains(ex)))
                    {
                        frame::mask_rect(
                            &mut img,
                            [plan.region[0], plan.region[1]],
                            [w.rect[0] as f64, w.rect[1] as f64, w.rect[2] as f64, w.rect[3] as f64],
                        );
                    }
                }
            }
            return self.encode(img, None);
        };
        // Private mode: only the bound instance's own windows, each from its
        // own capture item. Anything missing fails closed.
        let target = self.target.ok_or("capture: Private mode without a bound target")?;
        let windows = probe::windows();
        let order = winlist::paint_order(&windows, target);
        let mut wanted: Vec<(isize, [f64; 4], [f64; 4])> = Vec::new();
        for (hwnd, rect) in order {
            // The app the window belongs to (a Store app frame: the app, not the frame host).
            let (pid, _) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid || probe::start_time(pid) != Some(target.start_time) {
                return Err("capture: a window changed owner".into());
            }
            for k in keep {
                if let Some(part) = intersect(rect, *k) {
                    wanted.push((hwnd, rect, part));
                }
            }
        }
        if wanted.is_empty() {
            return Err("capture: no window of the target app on screen".into());
        }
        // Close streams of windows that are gone; the monitor streams stay.
        let live: Vec<isize> = wanted.iter().map(|(h, _, _)| *h).collect();
        self.streams.retain(|k, _| *k < 0 || live.contains(k));
        let mut images: Vec<(Bgra, [f64; 4], [f64; 4])> = Vec::new();
        for (hwnd, rect, part) in wanted {
            let img = self.window_image(hwnd)?.clone();
            // Checked again after the read: a Store frame can be handed to
            // another app between the check above and the capture. Its pixels
            // are dropped, never composited.
            let (pid, _) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid || probe::start_time(pid) != Some(target.start_time) {
                self.streams.remove(&hwnd);
                continue;
            }
            images.push((img, rect, part));
        }
        if images.is_empty() {
            return Err("capture: no window of the target app on screen".into());
        }
        let layers: Vec<Layer> = images
            .iter()
            .map(|(image, rect, part)| Layer {
                image,
                origin: [rect[0], rect[1]],
                keep: *part,
            })
            .collect();
        let img = frame::composite(plan.region, &layers);
        self.encode(img, Some(target))
    }
}

pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) & 63] as char);
        out.push(TABLE[(n >> 12) & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n & 63] as char } else { '=' });
    }
    out
}

fn monitor_dpi_scale(handle: HMONITOR) -> f64 {
    let mut dx = 96u32;
    let mut dy = 96u32;
    let _ = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    (dx.max(96) as f64) / 96.0
}

fn grab_primary_gdi_bgra() -> Result<RawCaptureSnapshot, String> {
    let list = monitors();
    let m = list.first().ok_or("capture: no monitor")?;
    let w = (m.rect[2] - m.rect[0]).max(1) as i32;
    let h = (m.rect[3] - m.rect[1]).max(1) as i32;
    grab_rect([m.rect[0], m.rect[1], w, h], monitor_dpi_scale(m.handle))
}

pub(super) fn screen_region(rect: [i32; 4]) -> Result<Bgra, String> {
    let [x, y, w, h] = rect;
    if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 32_000_000 {
        return Err("Invalid selection".into());
    }
    let excluded = excluded_apps_snapshot();
    if !excluded.is_empty()
        && super::open::list_windows().iter().any(|win| {
            let [a, b, c, d] = win.rect;
            !win.minimized
                && a < i64::from(x + w)
                && b < i64::from(y + h)
                && a + c > i64::from(x)
                && b + d > i64::from(y)
                && excluded
                    .iter()
                    .any(|ex| win.process.to_lowercase().contains(ex) || win.title.to_lowercase().contains(ex))
        })
    {
        return Err("Selection overlaps an excluded app".into());
    }
    Ok(grab_rect(rect, 1.0)?.bgra)
}

fn grab_rect([x, y, w, h]: [i32; 4], dpi_scale: f64) -> Result<RawCaptureSnapshot, String> {
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("capture: GetDC failed".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            let _ = ReleaseDC(None, screen_dc);
            return Err("capture: CreateCompatibleDC failed".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return Err("capture: CreateDIBSection failed".into());
        };
        let old = SelectObject(mem_dc, hbm.into());
        let ok = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), x, y, SRCCOPY | CAPTUREBLT).is_ok();
        let len = (w as usize) * (h as usize) * 4;
        let mut data = vec![0u8; len];
        if ok && !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, data.as_mut_ptr(), len);
            for px in data.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        if !ok {
            return Err("capture: BitBlt failed".into());
        }
        Ok(RawCaptureSnapshot {
            bgra: Bgra {
                width: w as u32,
                height: h as u32,
                data,
            },
            origin: [x, y],
            dpi_scale,
            captured_at: Instant::now(),
        })
    }
}

fn latest_or_fresh_raw(max_age_ms: u64) -> Result<RawCaptureSnapshot, String> {
    let cache = RAW_CAPTURE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some(snap) = guard.as_ref()
        && snap.captured_at.elapsed() <= Duration::from_millis(max_age_ms)
    {
        return Ok(snap.clone());
    }
    let fresh = grab_primary_gdi_bgra()?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some(fresh.clone());
    }
    Ok(fresh)
}

/// Crop a 1:1 physical-resolution region (e.g. 420x420) directly from the unscaled DXGI/raw desktop buffer.
pub fn capture_physical_crop(
    x: f64,
    y: f64,
    coord_space: &str,
    size: u32,
    frame_w: Option<u32>,
    frame_h: Option<u32>,
) -> Result<PhysicalCrop, String> {
    let snap = latest_or_fresh_raw(120)?;
    let mw = snap.bgra.width.max(1) as f64;
    let mh = snap.bgra.height.max(1) as f64;
    let [mx, my] = snap.origin;

    let (phys_x, phys_y) = match coord_space.trim().to_ascii_lowercase().as_str() {
        "physical" | "screen" | "global" => (x, y),
        "frame" | "pixels" => {
            let fw = frame_w.unwrap_or(snap.bgra.width).max(1) as f64;
            let fh = frame_h.unwrap_or(snap.bgra.height).max(1) as f64;
            (mx as f64 + (x * mw / fw), my as f64 + (y * mh / fh))
        }
        _ => (mx as f64 + (x / 1000.0) * mw, my as f64 + (y / 1000.0) * mh),
    };

    let crop_s = size.clamp(64, snap.bgra.width.min(snap.bgra.height).max(64));
    let half = (crop_s / 2) as f64;
    let local_cx = (phys_x - mx as f64).clamp(0.0, (snap.bgra.width - 1) as f64);
    let local_cy = (phys_y - my as f64).clamp(0.0, (snap.bgra.height - 1) as f64);
    let x0 = (local_cx - half)
        .round()
        .clamp(0.0, snap.bgra.width.saturating_sub(crop_s) as f64) as i32;
    let y0 = (local_cy - half)
        .round()
        .clamp(0.0, snap.bgra.height.saturating_sub(crop_s) as f64) as i32;
    let crop = frame::crop(
        &snap.bgra,
        [0.0, 0.0],
        [x0 as f64, y0 as f64, crop_s as f64, crop_s as f64],
    )?;
    let jpeg = Jpeg::new()?.encode_with_quality(&crop, 0.92)?;
    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    Ok(PhysicalCrop {
        jpeg_base64: base64_encode(&jpeg),
        crop_phys_x: mx + x0,
        crop_phys_y: my + y0,
        crop_w: crop.width,
        crop_h: crop.height,
        monitor_origin_x: mx,
        monitor_origin_y: my,
        monitor_w: snap.bgra.width,
        monitor_h: snap.bgra.height,
        virtual_origin_x: vx,
        virtual_origin_y: vy,
        dpi_scale: snap.dpi_scale,
    })
}

/// Run local WinRT OCR on the raw unscaled desktop (or a `[x, y, w, h]` region).
pub fn capture_ocr(
    rect: Option<[f64; 4]>,
    coord_space: &str,
    frame_w: Option<u32>,
    frame_h: Option<u32>,
) -> Result<super::ocr::OcrOutput, String> {
    let snap = latest_or_fresh_raw(80)?;
    let mw = snap.bgra.width.max(1) as f64;
    let mh = snap.bgra.height.max(1) as f64;
    let mapped_rect = rect.map(|[rx, ry, rw, rh]| {
        let (lx, ly, lw, lh) = match coord_space.trim().to_ascii_lowercase().as_str() {
            "physical" | "screen" => (rx - snap.origin[0] as f64, ry - snap.origin[1] as f64, rw, rh),
            "frame" | "pixels" => {
                let fw = frame_w.unwrap_or(snap.bgra.width).max(1) as f64;
                let fh = frame_h.unwrap_or(snap.bgra.height).max(1) as f64;
                (rx * mw / fw, ry * mh / fh, rw * mw / fw, rh * mh / fh)
            }
            _ => (rx / 1000.0 * mw, ry / 1000.0 * mh, rw / 1000.0 * mw, rh / 1000.0 * mh),
        };
        let x0 = lx.floor().max(0.0) as u32;
        let y0 = ly.floor().max(0.0) as u32;
        let cw = (lw.round() as u32).clamp(16, snap.bgra.width.saturating_sub(x0).max(1));
        let ch = (lh.round() as u32).clamp(16, snap.bgra.height.saturating_sub(y0).max(1));
        [x0, y0, cw, ch]
    });
    let mut out = super::ocr::recognize_bgra(&snap.bgra, mapped_rect)?;
    out.origin_x += snap.origin[0];
    out.origin_y += snap.origin[1];
    Ok(out)
}

/// Capture a compact downscaled RGB24 frame (cropped to any matching camera/video window if hinted) for 60fps local trackers.
pub fn capture_raw_rgb_for_tracker(max_w: u32, window_hint: Option<&str>) -> Result<TrackerRawFrame, String> {
    let snap = grab_primary_gdi_bgra()?;
    let mut region = [
        snap.origin[0] as f64,
        snap.origin[1] as f64,
        snap.bgra.width as f64,
        snap.bgra.height as f64,
    ];
    let mut matched_title: Option<String> = None;

    if let Some(hint) = window_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = hint.to_ascii_lowercase();
        let auto = lower == "auto";
        let wins = super::open::list_windows();
        let found = wins.into_iter().find(|w| {
            if w.minimized || w.rect[2] < 160 || w.rect[3] < 120 {
                return false;
            }
            let pl = w.process.to_ascii_lowercase();
            let tl = w.title.to_ascii_lowercase();
            if auto {
                pl.contains("windowscamera")
                    || tl == "camera"
                    || tl.contains("webcam")
                    || tl.contains("obs")
                    || tl.contains("meet")
                    || tl.contains("zoom")
            } else {
                pl.contains(&lower) || tl.contains(&lower)
            }
        });
        if let Some(w) = found {
            if let Some(clipped) = intersect(
                region,
                [w.rect[0] as f64, w.rect[1] as f64, w.rect[2] as f64, w.rect[3] as f64],
            ) && clipped[2] >= 64.0
                && clipped[3] >= 64.0
            {
                region = clipped;
                matched_title = Some(if w.title.is_empty() { w.process } else { w.title });
            }
        }
    }

    let cropped = frame::crop(&snap.bgra, [snap.origin[0] as f64, snap.origin[1] as f64], region)?;
    let src_w = cropped.width;
    let src_h = cropped.height;
    let scaled = frame::downscale(cropped, max_w.clamp(160, 1280));
    let mut rgb = Vec::with_capacity((scaled.width * scaled.height * 3) as usize);
    for px in scaled.data.chunks_exact(4) {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }
    Ok(TrackerRawFrame {
        rgb_base64: base64_encode(&rgb),
        width: scaled.width,
        height: scaled.height,
        src_origin_x: region[0].round() as i32,
        src_origin_y: region[1].round() as i32,
        src_w,
        src_h,
        window_title: matched_title,
    })
}
