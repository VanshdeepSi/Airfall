//! A WS_EX_NOACTIVATE preview. WGC waits and PrintWindow run off the UI thread.
use super::{probe, skills, valid};
use crate::{
    frame::Bgra,
    win::{capture::WinCapture, monitor},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::SeqCst},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

static CARD: AtomicIsize = AtomicIsize::new(0);
static RUN: AtomicU64 = AtomicU64::new(0);
static IMAGE: Mutex<Option<Arc<Bgra>>> = Mutex::new(None);
static LABEL: Mutex<String> = Mutex::new(String::new());
static DROP: Mutex<Option<String>> = Mutex::new(None);
static PAUSED: AtomicBool = AtomicBool::new(false);
static ALLOW: AtomicBool = AtomicBool::new(false);
pub fn accept_files(hwnd: HWND) {
    unsafe { DragAcceptFiles(hwnd, true) }
}
pub fn drop_file(w: WPARAM) {
    unsafe {
        let h = HDROP(w.0 as _);
        let len = DragQueryFileW(h, 0, None);
        if len > 0 && len < 32768 {
            let mut path = vec![0u16; len as usize + 1];
            DragQueryFileW(h, 0, Some(&mut path));
            if let Ok(name) = String::from_utf16(&path[..len as usize]) {
                enqueue_drop(name);
            }
        }
        DragFinish(h)
    }
}
pub fn enqueue_drop(name: String) {
    let path = std::path::Path::new(&name);
    if path.is_absolute() && !name.starts_with(r"\\") && !name.chars().any(char::is_control) {
        *DROP.lock().unwrap() = Some(name);
    }
}
pub fn take_drop() -> Option<String> {
    DROP.lock().unwrap().take()
}
pub fn ticker(label: &str, paused: bool) {
    *LABEL.lock().unwrap() = label.chars().take(160).collect();
    PAUSED.store(paused, SeqCst)
}
pub fn allowed() -> bool {
    ALLOW.swap(false, SeqCst)
}
pub fn preview_status() -> (bool, bool) {
    (CARD.load(SeqCst) != 0, IMAGE.lock().unwrap().is_some())
}
pub fn close() {
    RUN.fetch_add(1, SeqCst);
    let old = CARD.swap(0, SeqCst);
    if old != 0 {
        unsafe {
            let _ = PostMessageW(Some(probe::hwnd(old)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    *IMAGE.lock().unwrap() = None;
    ALLOW.store(false, SeqCst);
}
fn fallback(h: HWND) -> Option<Bgra> {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let (w, hgt) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || hgt <= 0 || w as i64 * hgt as i64 > 20_000_000 || IsHungAppWindow(h).as_bool() {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &info(w, hgt), DIB_RGB_COLORS, &mut bits, None, 0);
        let Ok(bmp) = bmp else {
            let _ = DeleteDC(dc);
            return None;
        };
        let old = SelectObject(dc, bmp.into());
        let image = if PrintWindow(h, dc, PRINT_WINDOW_FLAGS(2)).as_bool() && !bits.is_null() {
            Some(Bgra {
                width: w as u32,
                height: hgt as u32,
                data: std::slice::from_raw_parts(bits as *const u8, (w * hgt * 4) as usize).to_vec(),
            })
        } else {
            None
        };
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        image
    }
}
fn info(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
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
    }
}
fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let dark = CreateSolidBrush(COLORREF(0x181512));
        FillRect(
            dc,
            &RECT {
                left: 0,
                top: 0,
                right: 280,
                bottom: 175,
            },
            dark,
        );
        let _ = DeleteObject(dark.into());
        let paused = PAUSED.load(SeqCst);
        let image = IMAGE.lock().unwrap().clone();
        if let Some(img) = image {
            let (w, h) = (img.width as i32, img.height as i32);
            let limit = if paused { 104 } else { 136 };
            let scale = (270. / w as f32).min(limit as f32 / h as f32);
            let (sw, sh) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
            SetStretchBltMode(dc, HALFTONE);
            StretchDIBits(
                dc,
                (280 - sw) / 2,
                5 + (limit - sh) / 2,
                sw,
                sh,
                0,
                0,
                w,
                h,
                Some(img.data.as_ptr() as _),
                &info(w, h),
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
        let font = CreateFontW(
            -13,
            0,
            0,
            0,
            500,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        let label = |text: &str, left, top, right, bottom, color| {
            SetTextColor(dc, COLORREF(color));
            let mut wide: Vec<_> = text.encode_utf16().collect();
            DrawTextW(
                dc,
                &mut wide,
                &mut RECT {
                    left,
                    top,
                    right,
                    bottom,
                },
                DT_NOPREFIX | DT_WORDBREAK | DT_END_ELLIPSIS,
            );
        };
        if paused {
            label(
                "App requires foreground click — click Allow or Switch to Drive",
                10,
                109,
                275,
                143,
                0xf2f6f7,
            );
            label("Allow", 10, 148, 120, 174, 0xb7e8a6);
        } else {
            label(
                &format!("Ghost · {}", LABEL.lock().unwrap()),
                10,
                148,
                225,
                168,
                0xf2f6f7,
            );
        }
        label("Stop", 236, 148, 277, 169, 0xa5a5ff);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        let _ = EndPaint(hwnd, &ps);
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => paint(h),
            WM_TIMER => {
                let _ = InvalidateRect(Some(h), None, false);
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                let (x, y) = (l.0 as i16, (l.0 >> 16) as i16);
                if y >= 140 && x >= 220 {
                    monitor::stop_requested();
                    close()
                } else if y >= 140 && x < 90 && PAUSED.load(SeqCst) {
                    ALLOW.store(true, SeqCst)
                } else {
                    DefWindowProcW(h, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), l);
                }
            }
            WM_DROPFILES => drop_file(w),
            WM_DESTROY => {
                let _ = KillTimer(Some(h), 1);
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(h, msg, w, l),
        }
        LRESULT(0)
    }
}
pub fn start(target: isize, pid: u32, generation: u64) {
    let job = RUN.load(SeqCst);
    ticker("Connecting", false);
    std::thread::spawn(move || unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("AirfallGhostPreview");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            Default::default(),
        );
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class,
            w!("Airfall Ghost"),
            WS_POPUP,
            area.right - 300,
            area.bottom - 195,
            280,
            175,
            None,
            None,
            Some(module.into()),
            None,
        ) else {
            return;
        };
        if job != RUN.load(SeqCst) || generation != skills::generation() {
            let _ = DestroyWindow(hwnd);
            return;
        }
        CARD.store(hwnd.0 as isize, SeqCst);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        SetWindowRgn(hwnd, Some(CreateRoundRectRgn(0, 0, 281, 176, 22, 22)), false);
        accept_files(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        SetTimer(Some(hwnd), 1, 83, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if job != RUN.load(SeqCst) || generation != skills::generation() {
                break;
            }
            DispatchMessageW(&m);
        }
        let _ = CARD.compare_exchange(hwnd.0 as isize, 0, SeqCst, SeqCst);
        let _ = DestroyWindow(hwnd);
    });
    std::thread::spawn(move || {
        let _ = crate::win::init();
        let mut cap = WinCapture::new(None).ok();
        while job == RUN.load(SeqCst) && generation == skills::generation() && valid(target, pid) {
            let image = cap
                .as_mut()
                .and_then(|c| c.window_image(target).ok().cloned())
                .or_else(|| fallback(probe::hwnd(target)));
            let mut frame = IMAGE.lock().unwrap();
            if RUN.load(SeqCst) != job {
                break;
            }
            *frame = image.map(Arc::new);
            drop(frame);
            std::thread::sleep(Duration::from_millis(83));
        }
        if job == RUN.load(SeqCst) {
            close()
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_and_stop_discard_preview() {
        let job = RUN.load(SeqCst);
        close();
        close();
        assert_ne!(RUN.load(SeqCst), job);
        assert!(IMAGE.lock().unwrap().is_none());
        assert_eq!(CARD.load(SeqCst), 0);
    }
}
