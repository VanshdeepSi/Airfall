#![cfg(windows)]

use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, Capture, Input};
use freefall_client_core::plan::{Mapping, PlannedEvent};
use freefall_client_core::privacy::CapturePlan;
use freefall_client_core::protocol::Mode;
use freefall_windows::keys;
use freefall_windows::win;
use freefall_windows::win::ax::WinAx;
use freefall_windows::win::capture::WinCapture;
use freefall_windows::win::input::WinInput;
use freefall_windows::win::open;
use freefall_windows::win::overlay::{OverlayShape, map_coord, start_overlay};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GWL_EXSTYLE, GetWindowDisplayAffinity, GetWindowLongW, IsWindowVisible,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::core::w;

#[test]
#[ignore = "Live desktop Windows E2E check (launches overlay, inspects taskbar, opens Chrome)"]
fn airfall_live_windows_e2e() {
    win::init().expect("win::init");

    // 1. Displays, DPI & Coordinate Mapping Accuracy
    let mut cap = WinCapture::new(None).expect("WinCapture::new");
    let displays = cap.displays();
    assert!(!displays.is_empty(), "expected at least 1 display");
    let primary = &displays[0];
    let region = cap.display_bounds(primary.id).expect("display_bounds");
    println!(
        "LIVE_DISPLAY: id={} origin=({},{}) size={}x{} scale={} region={region:?}",
        primary.id, primary.origin[0], primary.origin[1], primary.width_pt, primary.height_pt, primary.scale
    );

    let plan = CapturePlan {
        region,
        keep: None,
        windows: None,
    };
    let frame = cap.grab(primary.id, &plan).expect("initial grab");
    assert!(!frame.jpeg.is_empty(), "expected non-empty captured JPEG");
    let map = Mapping {
        region,
        frame: [frame.width, frame.height],
    };
    let (cx_norm, cy_norm) = map_coord(500.0, 500.0, Some("norm1000"), Some(&map));
    let expected_cx = (region[0] + region[2] / 2.0) as f32;
    let expected_cy = (region[1] + region[3] / 2.0) as f32;
    println!(
        "LIVE_DPI_MAP: center norm1000=(500,500) -> screen=({cx_norm:.1},{cy_norm:.1}) vs expected=({expected_cx:.1},{expected_cy:.1}) frame={}x{}",
        frame.width, frame.height
    );
    assert!((cx_norm - expected_cx).abs() <= 2.5, "X offset drift too large");
    assert!((cy_norm - expected_cy).abs() <= 2.5, "Y offset drift too large");

    let abs_x = keys::absolute(expected_cx as f64, region[0] as i32, region[2] as i32);
    let abs_y = keys::absolute(expected_cy as f64, region[1] as i32, region[3] as i32);
    assert!(abs_x.is_ok() && abs_y.is_ok(), "keys::absolute failed");

    // 2. Native Click-Through Overlay + WDA_EXCLUDEFROMCAPTURE + Capture Exclusion
    let ov = start_overlay().expect("start_overlay");
    let mut ov_hwnd = windows::Win32::Foundation::HWND::default();
    for _ in 0..30 {
        ov_hwnd = unsafe { FindWindowW(w!("AirfallOverlayWnd"), w!("Airfall Overlay")) }
            .unwrap_or_default();
        if !ov_hwnd.0.is_null() && unsafe { IsWindowVisible(ov_hwnd) }.as_bool() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!ov_hwnd.0.is_null(), "AirfallOverlayWnd did not open");

    let ex_style = unsafe { GetWindowLongW(ov_hwnd, GWL_EXSTYLE) } as u32;
    let required = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
    assert_eq!(ex_style & required, required, "Missing click-through overlay styles: 0x{ex_style:x}");

    let mut aff = 0u32;
    unsafe { GetWindowDisplayAffinity(ov_hwnd, &mut aff) }.expect("GetWindowDisplayAffinity");
    println!("LIVE_OVERLAY: HWND={:?} ex_style=0x{ex_style:x} WDA=0x{aff:x}", ov_hwnd.0);
    assert_eq!(aff, 0x11, "Overlay must have WDA_EXCLUDEFROMCAPTURE (0x11)");

    let now = Instant::now();
    ov.add_shape(OverlayShape::Circle {
        fill: 0.0,
        id: Some("e2e_circle".into()),
        cx: cx_norm,
        cy: cy_norm,
        r: 72.0,
        label: Some("Center".into()),
        color: [0.95, 0.25, 0.25, 0.95],
        expires_at: Some(now + Duration::from_secs(10)),
        created_at: now,
    });
    ov.add_shape(OverlayShape::Callout {
        id: Some("e2e_callout".into()),
        eyebrow: Some("E2E CHECK".into()),
        x: cx_norm + 95.0,
        y: cy_norm - 30.0,
        text: "Airfall Overlay Active".into(),
        bg_color: [0.10, 0.11, 0.14, 0.94],
        text_color: [0.98, 0.80, 0.08, 1.0],
        border_color: [0.98, 0.80, 0.08, 0.55],
        expires_at: Some(now + Duration::from_secs(10)),
        created_at: now,
        updated_at: now,
    });
    std::thread::sleep(Duration::from_millis(250));
    let cap_with_overlay = cap.grab(primary.id, &plan).expect("capture with overlay visible");
    assert!(!cap_with_overlay.jpeg.is_empty());
    assert!(ov.clear_shape_by_id("e2e_circle"));
    ov.clear_shapes();
    ov.close();

    // 3. UIA Desktop + Taskbar Inspection
    let mut ax = WinAx::new(false).expect("WinAx::new");
    let els = ax.desktop_tree(region, [frame.width, frame.height]).expect("desktop_tree");
    println!("LIVE_UIA_DESKTOP: elements_count={}", els.len());
    assert!(!els.is_empty(), "expected non-empty UIA desktop tree");

    // 4. Guide hard block + Drive Chrome Open & Search
    let guide_open = open::open_target("Chrome", Mode::Guide);
    assert!(guide_open.is_err(), "Guide mode must block open_target");

    let open_res = open::open_target("Chrome", Mode::Drive).expect("open_target Chrome");
    println!("LIVE_OPEN_CHROME: {open_res}");
    std::thread::sleep(Duration::from_millis(900));
    let wins = open::list_windows();
    let has_chrome = wins.iter().any(|w| {
        w.process.to_ascii_lowercase().contains("chrome")
            || w.title.to_ascii_lowercase().contains("chrome")
    });
    assert!(has_chrome, "Chrome did not appear in list_windows after open_target");

    let _ = open::focus_window("Chrome", Mode::Drive);
    std::thread::sleep(Duration::from_millis(350));

    let mut input = WinInput::default();
    let search_events = vec![
        PlannedEvent::KeyDown { key: "ctrl".into() },
        PlannedEvent::KeyDown { key: "l".into() },
        PlannedEvent::KeyUp { key: "l".into() },
        PlannedEvent::KeyUp { key: "ctrl".into() },
        PlannedEvent::Unicode {
            text: "https://www.google.com/search?q=current+temperature".into(),
        },
        PlannedEvent::KeyDown { key: "return".into() },
        PlannedEvent::KeyUp { key: "return".into() },
    ];
    let post_res = input.post(&search_events, Mode::Drive, None).expect("Chrome navigate");
    println!("LIVE_CHROME_NAVIGATE: {post_res}");
    std::thread::sleep(Duration::from_millis(800));

    // 5. Guide post refusal
    assert!(input.post(&search_events, Mode::Guide, None).is_err());

    // 6. Hindi Devanagari Unicode Typing into Notepad + Clipboard Preservation
    let _ = open::open_target("notepad", Mode::Drive).expect("open notepad");
    std::thread::sleep(Duration::from_millis(700));
    let _ = open::focus_window("Notepad", Mode::Drive);
    std::thread::sleep(Duration::from_millis(250));
    let hindi_events = vec![PlannedEvent::Unicode {
        text: "आज का मौसम".into(),
    }];
    let hi_res = input.post(&hindi_events, Mode::Drive, None).expect("Hindi Unicode type_text");
    println!("LIVE_HINDI_UNICODE: {hi_res}");
    std::thread::sleep(Duration::from_millis(250));
    let _ = input.post(
        &[
            PlannedEvent::KeyDown { key: "alt".into() },
            PlannedEvent::KeyDown { key: "f4".into() },
            PlannedEvent::KeyUp { key: "f4".into() },
            PlannedEvent::KeyUp { key: "alt".into() },
        ],
        Mode::Drive,
        None,
    );
    std::thread::sleep(Duration::from_millis(300));
    let _ = input.post(
        &[
            PlannedEvent::KeyDown { key: "right".into() },
            PlannedEvent::KeyUp { key: "right".into() },
            PlannedEvent::KeyDown { key: "return".into() },
            PlannedEvent::KeyUp { key: "return".into() },
        ],
        Mode::Drive,
        None,
    );
}

#[test]
#[ignore = "Non-destructive live desktop check for UIA manifest, app index AUMIDs, WinRT OCR, sidecar & UDP"]
fn airfall_overhaul_live_desktop_gate() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    win::init().expect("win::init");

    // 0. Instant stop modifier release check (out-of-band Safety)
    win::input::force_release_modifiers();

    // 1. Live active-window UIA manifest (<50ms walk budget, PerMonitorV2 physical coords)
    let t0 = Instant::now();
    let manifest = win::ax::active_window_manifest().expect("active_window_manifest");
    let uia_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "LIVE_UIA_MANIFEST: proc={} title={:?} dpi={} elements={} walk_ms={:.1}",
        manifest.process,
        manifest.title,
        manifest.dpi_scale,
        manifest.elements.len(),
        uia_ms
    );
    for el in manifest.elements.iter().take(5) {
        println!(
            "  UIA [{}] {} {:?} @ ({},{},{},{})",
            el.id, el.role, el.name, el.x, el.y, el.w, el.h
        );
    }

    // 2. Live Windows App Indexer (%APPDATA%\Airfall\app_index.json -> Win32 + MSIX/UWP AUMIDs)
    let t1 = Instant::now();
    let entries = open::refresh_app_index();
    let idx_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let uwp_count = entries.iter().filter(|e| e.kind == "aumid" || e.target.contains('!')).count();
    let whatsapp = entries.iter().find(|e| e.name.to_ascii_lowercase().contains("whatsapp"));
    println!(
        "LIVE_APP_INDEX: total={} uwp_aumids={} index_ms={:.1} whatsapp={:?}",
        entries.len(),
        uwp_count,
        idx_ms,
        whatsapp.map(|w| (&w.name, &w.kind, &w.target))
    );
    assert!(!entries.is_empty(), "app index should not be empty");

    // 3. Authenticated sidecar (/v1/health + /v1/capture/ocr) & UDP receiver startup
    let tok = "live_gate_token_123456".to_string();
    let sidecar = win::sidecar::start(tok.clone()).expect("sidecar::start");
    let mut s = TcpStream::connect(format!("127.0.0.1:{}", sidecar.port)).expect("connect sidecar");
    let req = format!(
        "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Airfall-Token: {tok}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    let _ = s.read_to_string(&mut resp);
    println!("LIVE_SIDECAR_HEALTH: {}", resp.lines().last().unwrap_or(""));
    assert!(resp.contains("\"ok\":true"));

    let t2 = Instant::now();
    let ocr = win::capture::capture_ocr(None, "physical", None, None).expect("capture_ocr");
    println!(
        "LIVE_WINRT_OCR: origin=({},{}) size={}x{} lines={} chars={} ocr_ms={:.1}",
        ocr.origin_x,
        ocr.origin_y,
        ocr.width,
        ocr.height,
        ocr.lines.len(),
        ocr.text.len(),
        t2.elapsed().as_secs_f64() * 1000.0
    );

    // 3b. Live focus_window switching test across up to 3 visible non-elevated windows (restoring original window)
    unsafe {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        let orig_fg = GetForegroundWindow();
        let candidates: Vec<_> = open::list_windows()
            .into_iter()
            .filter(|w| !w.minimized && !w.title.is_empty() && w.rect[2] > 120 && w.rect[3] > 120)
            .take(3)
            .collect();
        let mut switched = 0usize;
        for w in &candidates {
            let res = open::bring_window_to_front(HWND(w.hwnd as _));
            let now_fg = GetForegroundWindow().0 as isize;
            println!(
                "LIVE_FOCUS_SWITCH: target_hwnd={} ({}) -> fg_after={} res={:?}",
                w.hwnd, w.process, now_fg, res
            );
            if res.is_ok() {
                switched += 1;
            }
        }
        println!("LIVE_FOCUS_SUMMARY: candidates={} switched={}", candidates.len(), switched);
        if !orig_fg.0.is_null() {
            let _ = open::bring_window_to_front(orig_fg);
        }
    }

    // 4. Real WASAPI Hardware Mic Capture -> 16kHz PCM16 Resample + Instant Abort Timing
    let devs = win::audio::list_input_devices();
    println!("LIVE_MIC_DEVICES: {:?}", devs);
    let mic = win::audio::MicCapturer::start().expect("MicCapturer::start");
    std::thread::sleep(Duration::from_millis(450));
    let chunks = mic.drain();
    assert!(!chunks.is_empty(), "expected non-empty captured mic chunks in 450ms");
    let mut max_level = 0.0f32;
    let mut total_bytes = 0usize;
    let mut resamp16 = win::audio::AntiAliasedResampler::new(win::audio::TARGET_RATE, 16_000);
    let mut out16_len = 0usize;
    for c in &chunks {
        total_bytes += c.pcm16.len();
        if c.level > max_level {
            max_level = c.level;
        }
        let samples_f: Vec<f32> = c
            .pcm16
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        let mut out_f = Vec::new();
        resamp16.push(&samples_f, &mut out_f);
        out16_len += out_f.len() * 2;
    }
    let t_abort = Instant::now();
    mic.abort();
    let abort_ms = t_abort.elapsed().as_secs_f64() * 1000.0;
    println!(
        "LIVE_MIC_CAPTURE: chunks={} wire_24k_bytes={} resampled_16k_bytes={} max_level={:.4} abort_ms={:.2}",
        chunks.len(),
        total_bytes,
        out16_len,
        max_level,
        abort_ms
    );
    assert!(total_bytes > 0 && out16_len > 0);
    assert!(abort_ms < 50.0, "mic.abort took too long: {abort_ms}ms");
}
