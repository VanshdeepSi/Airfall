//! Authenticated loopback HTTP/1.1 native shell sidecar (`127.0.0.1:<ephemeral>`).
//! Exposes <50ms UIA Set-of-Marks manifests, direct physical 1:1 DXGI/GDI crops,
//! local WinRT OCR (`Windows.Media.Ocr`), 60fps raw tracker frames, and AUMID app launching.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use freefall_client_core::lines::Button;
use freefall_client_core::protocol::Mode;
use serde::Deserialize;
use serde_json::{Value, json};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use super::{ax, capture, dialog, input, open, recorder, speech_stt, system_audio};

static SHUTDOWN_CB: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();
static PASSTHROUGH_CB: OnceLock<Mutex<Option<Arc<dyn Fn(bool) + Send + Sync>>>> = OnceLock::new();

pub fn set_shutdown_callback(cb: Arc<dyn Fn() + Send + Sync>) {
    let slot = SHUTDOWN_CB.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        *g = Some(cb);
    }
}

pub fn set_passthrough_callback(cb: Arc<dyn Fn(bool) + Send + Sync>) {
    let slot = PASSTHROUGH_CB.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = slot.lock() {
        *g = Some(cb);
    }
}

fn set_passthrough(on: bool) {
    if let Some(slot) = PASSTHROUGH_CB.get()
        && let Ok(g) = slot.lock()
        && let Some(cb) = g.as_ref()
    {
        cb(on);
    }
}

struct PassthroughGuard;
impl PassthroughGuard {
    fn enter() -> Self {
        set_passthrough(true);
        Self
    }
}
impl Drop for PassthroughGuard {
    fn drop(&mut self) {
        set_passthrough(false);
    }
}

pub struct SidecarHandle {
    pub url: String,
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Drop for SidecarHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], self.port)),
            Duration::from_millis(40),
        );
    }
}

pub fn start(token: String) -> Result<SidecarHandle, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("sidecar bind: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("sidecar addr: {e}"))?
        .port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let token_arc = Arc::new(token);

    std::thread::Builder::new()
        .name("airfall-shell-sidecar".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                let tok = Arc::clone(&token_arc);
                let _ = std::thread::Builder::new()
                    .name("airfall-sidecar-req".into())
                    .spawn(move || unsafe {
                        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                        handle_conn(stream, &tok);
                        CoUninitialize();
                    });
            }
        })
        .map_err(|e| format!("sidecar thread: {e}"))?;

    Ok(SidecarHandle {
        url: format!("http://127.0.0.1:{port}"),
        port,
        stop,
    })
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn write_json(stream: &mut TcpStream, status: &str, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&bytes);
    let _ = stream.flush();
}

#[derive(Deserialize)]
struct ClickReq {
    manifest_id: Option<u64>,
    id: u32,
    #[serde(default = "default_left")]
    button: String,
    #[serde(default = "default_one")]
    count: u32,
    #[serde(default)]
    invoke_first: bool,
    #[serde(default)]
    hover_ms: u64,
    #[serde(default)]
    modifiers: Vec<String>,
}

#[derive(Deserialize)]
struct PhysicalClickReq {
    x: f64,
    y: f64,
    #[serde(default = "default_left")]
    button: String,
    #[serde(default = "default_one")]
    count: u32,
    #[serde(default)]
    hover_ms: u64,
    #[serde(default)]
    modifiers: Vec<String>,
}

#[derive(Deserialize)]
struct MultiSelectReq {
    points: Vec<[f64; 2]>,
    #[serde(default = "default_left")]
    button: String,
    #[serde(default = "default_ctrl")]
    modifier: String,
    #[serde(default = "default_true")]
    first_unmodified: bool,
}

fn default_ctrl() -> String {
    "ctrl".into()
}
fn default_true() -> bool {
    true
}

fn default_left() -> String {
    "left".into()
}
fn default_one() -> u32 {
    1
}
fn default_norm() -> String {
    "norm1000".into()
}
fn default_crop_size() -> u32 {
    420
}

#[derive(Deserialize)]
struct TypeReq {
    manifest_id: Option<u64>,
    id: u32,
    text: String,
    #[serde(default)]
    clear_first: bool,
    #[serde(default)]
    press_enter: bool,
}

#[derive(Deserialize)]
struct CropReq {
    x: f64,
    y: f64,
    #[serde(default = "default_norm")]
    coord_space: String,
    #[serde(default = "default_crop_size")]
    size: u32,
    frame_w: Option<u32>,
    frame_h: Option<u32>,
}

#[derive(Deserialize)]
struct OcrReq {
    rect: Option<[f64; 4]>,
    #[serde(default = "default_norm")]
    coord_space: String,
    frame_w: Option<u32>,
    frame_h: Option<u32>,
}

#[derive(Deserialize)]
struct OpenAppReq {
    target: String,
}

#[derive(Deserialize)]
struct ScrollPaneReq {
    manifest_id: Option<u64>,
    pane_id: Option<u32>,
    percent: Option<f64>,
    direction: Option<String>,
    #[serde(default = "default_true")]
    large: bool,
}

#[derive(Deserialize)]
struct SelectItemReq {
    manifest_id: Option<u64>,
    id: u32,
}

#[derive(Deserialize)]
struct AudioTranscribeReq {
    wav_b64: String,
}

#[derive(Deserialize)]
struct VolumeReq {
    #[serde(default)]
    action: String,
    level: Option<f64>,
    delta: Option<f64>,
    mute: Option<bool>,
}

#[derive(Deserialize)]
struct DuckReq {
    active: bool,
    #[serde(default = "default_duck_ratio")]
    ratio: f32,
}

fn default_duck_ratio() -> f32 {
    0.12
}

#[derive(Deserialize)]
struct WindowControlReq {
    action: String,
    #[serde(default)]
    title: String,
    hwnd: Option<isize>,
}

#[derive(Deserialize)]
struct FileDialogReq {
    file_path: String,
    #[serde(default = "default_dlg_timeout")]
    timeout_ms: u64,
    #[serde(default = "default_true")]
    require_exists: bool,
}

fn default_dlg_timeout() -> u64 {
    2500
}

#[derive(Deserialize)]
struct DrawPathsReq {
    strokes: Vec<Vec<[f64; 2]>>,
    #[serde(default = "default_step_ms")]
    step_ms: u64,
    canvas_rect: Option<[f64; 4]>,
}

fn default_step_ms() -> u64 {
    6
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=')
            && k == key
        {
            return Some(v);
        }
    }
    None
}

fn handle_conn(mut stream: TcpStream, expected_token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = raw_target.split_once('?').unwrap_or((raw_target, ""));

    let mut content_len: usize = 0;
    let mut presented_token = String::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap_or(0);
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "content-length" {
                content_len = val.parse().unwrap_or(0).min(4 * 1024 * 1024);
            } else if kl == "x-airfall-token" {
                presented_token = val.to_string();
            }
        }
    }

    if !expected_token.is_empty() && !ct_eq(&presented_token, expected_token) {
        write_json(&mut stream, "401 Unauthorized", &json!({ "ok": false, "error": "unauthorized" }));
        return;
    }

    let mut body = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": "truncated body" }));
        return;
    }

    match (method, path) {
        ("POST", "/v1/checkpoint") => write_json(&mut stream, "200 OK", &super::checkpoint::dispatch(&body)),
        ("POST", "/v1/xray") => write_json(&mut stream, "200 OK", &super::xray::dispatch(&body)),
        ("POST", "/v1/ghost") => write_json(&mut stream, "200 OK", &super::ghost_worker::dispatch(&body)),
        ("POST", "/v1/status") => write_json(&mut stream, "200 OK", &super::skills::status()),
        ("POST", "/v1/lasso/take") => write_json(&mut stream, "200 OK", &super::lasso::take()),
        ("GET", "/v1/health") => {
            write_json(&mut stream, "200 OK", &json!({ "ok": true }));
        }
        ("GET", "/v1/uia/manifest") => match ax::active_window_manifest() {
            Ok(m) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "manifest": m })),
            Err(e) => write_json(&mut stream, "500 Internal Server Error", &json!({ "ok": false, "error": e })),
        },
        ("POST", "/v1/uia/click") => match serde_json::from_slice::<ClickReq>(&body) {
            Ok(req) => {
                let _pt = PassthroughGuard::enter();
                match ax::click_manifest_element(
                    req.manifest_id,
                    req.id,
                    &req.button,
                    req.count,
                    req.invoke_first,
                    req.hover_ms,
                    req.modifiers,
                ) {
                    Ok(res) => write_json(&mut stream, "200 OK", &serde_json::to_value(res).unwrap_or_else(|_| json!({"ok":true}))),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/input/click") => match serde_json::from_slice::<PhysicalClickReq>(&body) {
            Ok(req) => {
                let _pt = PassthroughGuard::enter();
                let btn = match req.button.trim().to_ascii_lowercase().as_str() {
                    "right" => Button::Right,
                    "middle" => Button::Middle,
                    _ => Button::Left,
                };
                match input::click_points_atomic(
                    &[(req.x, req.y)],
                    btn,
                    req.count,
                    req.hover_ms,
                    &req.modifiers,
                    false,
                ) {
                    Ok(via) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "via": via, "x": req.x, "y": req.y })),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/input/multi_select") => match serde_json::from_slice::<MultiSelectReq>(&body) {
            Ok(req) => {
                let _pt = PassthroughGuard::enter();
                let pts: Vec<(f64, f64)> = req.points.iter().map(|p| (p[0], p[1])).collect();
                let btn = match req.button.trim().to_ascii_lowercase().as_str() {
                    "right" => Button::Right,
                    "middle" => Button::Middle,
                    _ => Button::Left,
                };
                let mods = if req.modifier.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![req.modifier.clone()]
                };
                match input::click_points_atomic(&pts, btn, 1, 40, &mods, req.first_unmodified) {
                    Ok(via) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "via": via, "count": pts.len() })),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/input/draw_paths") => match serde_json::from_slice::<DrawPathsReq>(&body) {
            Ok(req) => {
                let _pt = PassthroughGuard::enter();
                let strokes: Vec<Vec<(f64, f64)>> = req
                    .strokes
                    .iter()
                    .map(|s| s.iter().map(|p| (p[0], p[1])).collect())
                    .collect();
                match input::draw_paths(&strokes, req.step_ms, req.canvas_rect) {
                    Ok((sc, pc)) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "strokes": sc, "points": pc })),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/system/volume") => match serde_json::from_slice::<VolumeReq>(&body) {
            Ok(req) => {
                let res = if req.action.eq_ignore_ascii_case("get") && req.level.is_none() && req.delta.is_none() && req.mute.is_none() {
                    system_audio::get_volume()
                } else {
                    system_audio::set_volume(req.level, req.delta, req.mute)
                };
                match res {
                    Ok(v) => write_json(&mut stream, "200 OK", &v),
                    Err(e) => write_json(&mut stream, "500 Internal Server Error", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/system/duck") => match serde_json::from_slice::<DuckReq>(&body) {
            Ok(req) => {
                let res = if req.active {
                    system_audio::duck_other_sessions(req.ratio)
                } else {
                    system_audio::restore_ducked_sessions()
                };
                match res {
                    Ok(v) => write_json(&mut stream, "200 OK", &v),
                    Err(e) => write_json(&mut stream, "500 Internal Server Error", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/window/control") => match serde_json::from_slice::<WindowControlReq>(&body) {
            Ok(req) => match dialog::window_control(&req.action, &req.title, req.hwnd) {
                Ok(v) => write_json(&mut stream, "200 OK", &v),
                Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/dialog/file") => match serde_json::from_slice::<FileDialogReq>(&body) {
            Ok(req) => {
                let _pt = PassthroughGuard::enter();
                match dialog::handle_file_dialog(&req.file_path, req.timeout_ms, req.require_exists) {
                    Ok(v) => write_json(&mut stream, "200 OK", &v),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/app/shutdown") => {
            let _ = system_audio::restore_ducked_sessions();
            input::force_release_modifiers();
            write_json(&mut stream, "200 OK", &json!({ "ok": true, "shutting_down": true }));
            if let Some(slot) = SHUTDOWN_CB.get()
                && let Ok(g) = slot.lock()
                && let Some(cb) = g.as_ref()
            {
                let cb = Arc::clone(cb);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(40));
                    cb();
                });
            }
        }
        ("POST", "/v1/uia/type") => match serde_json::from_slice::<TypeReq>(&body) {
            Ok(req) => {
                match ax::type_manifest_element(req.manifest_id, req.id, &req.text, req.clear_first, req.press_enter) {
                    Ok(res) => write_json(
                        &mut stream,
                        "200 OK",
                        &serde_json::to_value(res).unwrap_or_else(|_| json!({"ok":true})),
                    ),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(
                &mut stream,
                "400 Bad Request",
                &json!({ "ok": false, "error": format!("bad json: {e}") }),
            ),
        },
        ("POST", "/v1/uia/scroll") => match serde_json::from_slice::<ScrollPaneReq>(&body) {
            Ok(req) => {
                match ax::scroll_manifest_pane(req.manifest_id, req.pane_id, req.percent, req.direction, req.large) {
                    Ok(res) => write_json(
                        &mut stream,
                        "200 OK",
                        &serde_json::to_value(res).unwrap_or_else(|_| json!({"ok":true})),
                    ),
                    Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
                }
            }
            Err(e) => write_json(
                &mut stream,
                "400 Bad Request",
                &json!({ "ok": false, "error": format!("bad json: {e}") }),
            ),
        },
        ("POST", "/v1/uia/select_item") => match serde_json::from_slice::<SelectItemReq>(&body) {
            Ok(req) => match ax::select_manifest_item(req.manifest_id, req.id) {
                Ok(res) => write_json(&mut stream, "200 OK", &serde_json::to_value(res).unwrap_or_else(|_| json!({"ok":true}))),
                Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("GET", "/v1/uia/element_at") => {
            let x = query_param(query, "x").and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let y = query_param(query, "y").and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            match ax::element_at_point(x, y) {
                Ok(info) => write_json(&mut stream, "200 OK", &serde_json::to_value(info).unwrap_or_else(|_| json!({"ok":true}))),
                Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
            }
        }
        ("POST", "/v1/demo/start") => match recorder::start() {
            Ok(()) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "recording": true, "step_count": 0 })),
            Err(e) => write_json(&mut stream, "500 Internal Server Error", &json!({ "ok": false, "error": e })),
        },
        ("POST", "/v1/demo/stop") => {
            let steps = recorder::stop();
            write_json(&mut stream, "200 OK", &json!({ "ok": true, "recording": false, "step_count": steps.len(), "steps": steps }));
        }
        ("GET", "/v1/demo/status") => {
            let st = recorder::status();
            write_json(&mut stream, "200 OK", &serde_json::to_value(st).unwrap_or_else(|_| json!({"recording": false, "step_count": 0, "steps": []})));
        }
        ("POST", "/v1/capture/crop") => match serde_json::from_slice::<CropReq>(&body) {
            Ok(req) => {
                match capture::capture_physical_crop(req.x, req.y, &req.coord_space, req.size, req.frame_w, req.frame_h)
                {
                    Ok(crop) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "crop": crop })),
                    Err(e) => write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &json!({ "ok": false, "error": e }),
                    ),
                }
            }
            Err(e) => write_json(
                &mut stream,
                "400 Bad Request",
                &json!({ "ok": false, "error": format!("bad json: {e}") }),
            ),
        },
        ("POST", "/v1/capture/ocr") => {
            let req = if body.is_empty() {
                Ok(OcrReq {
                    rect: None,
                    coord_space: default_norm(),
                    frame_w: None,
                    frame_h: None,
                })
            } else {
                serde_json::from_slice::<OcrReq>(&body)
            };
            match req {
                Ok(r) => match capture::capture_ocr(r.rect, &r.coord_space, r.frame_w, r.frame_h) {
                    Ok(ocr) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "ocr": ocr })),
                    Err(e) => write_json(&mut stream, "500 Internal Server Error", &json!({ "ok": false, "error": e })),
                },
                Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
            }
        }
        ("GET", "/v1/capture/raw") => {
            let max_w = query_param(query, "w")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(480);
            let window = query_param(query, "window");
            match capture::capture_raw_rgb_for_tracker(max_w, window) {
                Ok(frame) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "frame": frame })),
                Err(e) => write_json(&mut stream, "500 Internal Server Error", &json!({ "ok": false, "error": e })),
            }
        }
        ("POST", "/v1/open_app") => match serde_json::from_slice::<OpenAppReq>(&body) {
            Ok(req) => match open::open_app_detailed(&req.target, Mode::Drive) {
                Ok(res) => write_json(&mut stream, "200 OK", &serde_json::to_value(res).unwrap_or_else(|_| json!({"ok":true}))),
                Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/audio/transcribe") => match serde_json::from_slice::<AudioTranscribeReq>(&body) {
            Ok(req) => match speech_stt::transcribe_wav_b64(&req.wav_b64) {
                Ok(text) => write_json(&mut stream, "200 OK", &json!({ "ok": true, "text": text })),
                Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": e })),
            },
            Err(e) => write_json(&mut stream, "400 Bad Request", &json!({ "ok": false, "error": format!("bad json: {e}") })),
        },
        ("POST", "/v1/audio/abort") => {
            speech_stt::abort();
            write_json(&mut stream, "200 OK", &json!({ "ok": true }));
        }
        ("GET", "/v1/apps/index") => {
            let apps = open::get_app_index();
            write_json(&mut stream, "200 OK", &json!({ "ok": true, "count": apps.len(), "apps": apps }));
        }
        _ => {
            write_json(&mut stream, "404 Not Found", &json!({ "ok": false, "error": "not found" }));
        }
    }
}
