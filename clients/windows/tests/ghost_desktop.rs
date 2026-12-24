#![cfg(windows)]
use freefall_windows::win::{self, ghost_worker as ghost, skills};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn fixture() -> Fixture {
    let mut p = Command::new(env!("CARGO_BIN_EXE_freefall-fixture"))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(p.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert!(line.starts_with("ready"));
    Fixture(p)
}
#[test]
#[ignore = "Requires an interactive Windows desktop"]
fn pinned_window_patterns() {
    win::init().unwrap();
    let mut target = fixture();
    let _foreground = fixture();
    let window = win::open::list_windows()
        .into_iter()
        .find(|w| w.pid == target.0.id())
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let fg = unsafe { GetForegroundWindow() };
    assert_ne!(fg.0 as isize, window.hwnd);
    let cursor = win::cursor_pos();
    println!("background target is distinct from foreground");
    let call = |op: &str, e: &Value| {
        let result = ghost::dispatch(
            &serde_json::to_vec(
                &json!({"generation":skills::generation(),"pid":window.pid,"hwnd":window.hwnd,
      "op":op,"name":e["name"],"id":e["id"],"automation_id":e["automation_id"],"text":"Airfall"}),
            )
            .unwrap(),
        );
        println!("{op} background result {}", result["ok"]);
        assert_eq!(unsafe { GetForegroundWindow() }, fg, "focus changed on {op}");
        result
    };
    let data = call("start", &Value::Null);
    let elements = data["manifest"]["elements"].as_array().unwrap();
    let field = elements.iter().find(|e| e["control_type"] == 50004).unwrap();
    assert_eq!(call("set_value", field)["ok"], true);
    assert_eq!(call("toggle", field)["requires_foreground"], true);
    let button = elements.iter().find(|e| e["name"] == "Press me").unwrap();
    assert_eq!(call("invoke", button)["ok"], true);
    let mut result = String::new();
    BufReader::new(target.0.stdout.as_mut().unwrap())
        .read_line(&mut result)
        .unwrap();
    assert_eq!(result.trim(), "pressed name=Airfall");
    let t = Instant::now();
    while ghost::preview_status() != (true, true) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20))
    }
    let preview = ghost::preview_status();
    let start = Instant::now();
    skills::cancel();
    ghost::stop();
    let stop = start.elapsed();
    println!("ValuePattern, InvokePattern, unsupported Toggle, preview={preview:?} stop={stop:?}");
    assert_eq!(preview, (true, true));
    assert_eq!(ghost::preview_status(), (false, false));
    assert_eq!(unsafe { GetForegroundWindow() }, fg);
    let end = win::cursor_pos();
    assert_eq!((cursor.x, cursor.y), (end.x, end.y));
}

#[test]
#[ignore = "Uses a real foreground fixture, WinRT OCR and Direct2D"]
fn checkpoint_xray_smoke() {
    win::init().unwrap();
    let app = fixture();
    let window = win::open::list_windows()
        .into_iter()
        .find(|w| w.pid == app.0.id())
        .unwrap();
    let hwnd = windows::Win32::Foundation::HWND(window.hwnd as _);
    win::open::bring_window_to_front(hwnd).unwrap();
    let overlay = win::overlay::start_overlay().unwrap();
    std::thread::sleep(Duration::from_millis(350));
    let generation = skills::generation();
    let checkpoint = |data: Value| win::checkpoint::dispatch(&serde_json::to_vec(&data).unwrap());
    let snapshot = || checkpoint(json!({"op":"snapshot","hwnd":window.hwnd}))["window"].clone();
    let before = snapshot();
    assert_eq!(before["hwnd"], window.hwnd);
    use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos};
    unsafe { SetWindowPos(hwnd, None, 80, 90, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap() };
    let after = snapshot();
    assert_ne!(before, after);
    assert_eq!(
        checkpoint(json!({"op":"window","before":before,"after":after,"generation":generation}))["ok"],
        true
    );
    assert_eq!(before, snapshot());
    println!("Restored original fixture placement");
    let xray = |data: Value| win::xray::dispatch(&serde_json::to_vec(&data).unwrap());
    let run = xray(json!({"op":"start","generation":generation}))["run"].clone();
    let scan = xray(json!({"op":"scan","generation":generation,"run":run,"hwnd":window.hwnd}));
    let lines = scan["lines"].as_array().expect("OCR lines");
    assert!(!lines.is_empty());
    let paint = |guide: bool| {
        xray(json!({"op":"paint","generation":generation,"run":run,"hwnd":window.hwnd,"marks":lines,"guide":guide}))
    };
    assert_eq!(paint(false)["ok"], true);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(paint(true)["index"], 0);
    let rect = &lines[0]["rect"];
    win::xray::click(rect[0].as_i64().unwrap() as i32, rect[1].as_i64().unwrap() as i32);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(paint(true)["index"], 1);
    win::xray::clear();
    assert_eq!(paint(true)["ok"], false);
    println!(
        "{} physical OCR boxes, translation layer, Guide click and clear ok",
        lines.len()
    );
    overlay.close();
}
