//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction};
use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use serde::Serialize;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope, TreeScope_Children, TreeScope_Element,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId,
    UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId,
    UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowTextLengthW, GetWindowTextW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::{BSTR, PCWSTR};

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 4500;
const MAX_DEPTH: usize = 45;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
}

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            Ok(WinAx {
                background,
                uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn desktop_tree(&mut self, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        let mut out = Vec::new();
        let start = probe::memo_start_time();
        let me = std::process::id();

        // 1. Inspect the active external window (resolving UWP/WinUI CoreWindow for Store apps
        //    such as WhatsApp, plus the outer frame window), native Taskbar (`Shell_TrayWnd`),
        //    and any custom bottom/top floating dock windows.
        let mut roots: Vec<windows::Win32::Foundation::HWND> = Vec::new();
        let all_windows = super::open::list_windows();
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let push_target = |h: windows::Win32::Foundation::HWND, dst: &mut Vec<windows::Win32::Foundation::HWND>| {
            let (_, owner_raw) = probe::owner_of(h);
            let owner = probe::hwnd(owner_raw);
            if !owner.0.is_null() && !dst.contains(&owner) {
                dst.push(owner);
            }
            if !h.0.is_null() && !dst.contains(&h) {
                dst.push(h);
            }
        };
        if !fg.0.is_null() && probe::pid_of(fg) != me {
            push_target(fg, &mut roots);
        } else if let Some(ext) = super::last_external_hwnd() {
            push_target(ext, &mut roots);
        } else if let Some(top) = all_windows.first() {
            push_target(probe::hwnd(top.hwnd), &mut roots);
        }
        if let Ok(tb) = unsafe {
            windows::Win32::UI::WindowsAndMessaging::FindWindowW(windows::core::w!("Shell_TrayWnd"), PCWSTR::null())
        } && !tb.0.is_null()
            && !roots.contains(&tb)
        {
            roots.push(tb);
        }
        for w in &all_windows {
            // Custom floating docks/taskbars (e.g. OpenPixel / meniq, Nexus, RocketDock): slim bars at screen edge.
            if w.rect[3] <= 120 && w.rect[2] >= 260 && (w.rect[1] >= 700 || w.rect[1] <= 48) {
                let h = probe::hwnd(w.hwnd);
                if !roots.contains(&h) && roots.len() < 5 {
                    roots.push(h);
                }
            }
        }

        for hwnd in roots {
            let Ok(root) = (unsafe { self.uia.ElementFromHandleBuildCache(hwnd, &self.cache) }) else {
                continue;
            };
            if let Ok(mut e) = self.read(&root, false, 0) {
                map_rects(&mut e, region, frame);
                out.push(uia::to_ax(&e, &start));
            }
        }

        // 2. Append top-level open windows (`AXWindow` style summary with process/state).
        for w in all_windows.into_iter().take(40) {
            let r = uia::frame_rect(
                [w.rect[0] as f64, w.rect[1] as f64, w.rect[2] as f64, w.rect[3] as f64],
                region,
                frame,
            );
            let state = if w.minimized {
                "minimized"
            } else if w.active {
                "active"
            } else {
                "open"
            };
            out.push(AxNode {
                role: "window".into(),
                title: Some(if w.title.is_empty() { w.process.clone() } else { w.title }),
                id: Some(w.process),
                value: Some(state.into()),
                enabled: true,
                secure: false,
                owner: None,
                rect: r,
                children: Vec::new(),
                ..Default::default()
            });
        }
        Ok(out)
    }

    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        let windows = probe::windows();
        for (hwnd, _) in winlist::paint_order(&windows, target).into_iter().rev() {
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        .map_err(err("act"))?;
        Ok(act.via())
    }
}

// ---------------------------------------------------------------------------
// Tier 1 Deterministic UIA Set-of-Marks Manifest Actor (<50ms active walk)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ManifestElement {
    pub id: u32,
    pub role: String,
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub bbox_phys: [i32; 4],
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub cx: i32,
    pub cy: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveManifest {
    pub manifest_id: u64,
    pub hwnd: isize,
    pub pid: u32,
    pub process: String,
    pub title: String,
    pub dpi_scale: f64,
    pub virtual_origin_x: i32,
    pub virtual_origin_y: i32,
    pub virtual_w: i32,
    pub virtual_h: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_rect: Option<[i32; 4]>,
    pub elements: Vec<ManifestElement>,
    pub walk_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ElementExecResult {
    pub ok: bool,
    pub via: String,
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub bbox_phys: [i32; 4],
    pub dpi_scale: f64,
}

enum ManifestCmd {
    WalkActive(mpsc::Sender<Result<ActiveManifest, String>>),
    Click {
        manifest_id: Option<u64>,
        id: u32,
        button: String,
        count: u32,
        invoke_first: bool,
        hover_ms: u64,
        modifiers: Vec<String>,
        reply: mpsc::Sender<Result<ElementExecResult, String>>,
    },
    Type {
        manifest_id: Option<u64>,
        id: u32,
        text: String,
        clear_first: bool,
        press_enter: bool,
        reply: mpsc::Sender<Result<ElementExecResult, String>>,
    },
}

struct CachedManifestItem {
    id: u32,
    control_type: i32,
    is_password: bool,
    bbox_phys: [i32; 4],
    element: IUIAutomationElement,
}

struct ManifestActor {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    next_id: u64,
    last_manifest_id: u64,
    last_dpi: f64,
    items: Vec<CachedManifestItem>,
}

fn is_interactive_manifest_type(ct: i32) -> bool {
    use crate::uia::control::*;
    matches!(
        ct,
        BUTTON
            | SPLIT_BUTTON
            | EDIT
            | LIST_ITEM
            | MENU_ITEM
            | TAB_ITEM
            | HYPERLINK
            | DOCUMENT
            | CHECK_BOX
            | COMBO_BOX
            | RADIO_BUTTON
            | TREE_ITEM
            | DATA_ITEM
            | SLIDER
    )
}

fn win_title_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got as usize]).trim().to_string()
    }
}

fn virtual_screen_rect() -> [i32; 4] {
    unsafe {
        [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        ]
    }
}

fn is_leaf_control_type(ct: i32) -> bool {
    matches!(
        ct,
        uia::control::BUTTON
            | uia::control::SPLIT_BUTTON
            | uia::control::EDIT
            | uia::control::CHECK_BOX
            | uia::control::RADIO_BUTTON
            | uia::control::SLIDER
            | uia::control::IMAGE
            | uia::control::TEXT
            | uia::control::HYPERLINK
            | uia::control::MENU_ITEM
            | uia::control::TAB_ITEM
    )
}

impl ManifestActor {
    fn new() -> Result<Self, String> {
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("manifest cache"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("manifest prop"))?;
            }
            cache
                .SetTreeScope(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))
                .map_err(err("manifest scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("manifest control view"))?)
                .map_err(err("manifest filter"))?;
            Ok(Self {
                uia,
                cache,
                next_id: 0,
                last_manifest_id: 0,
                last_dpi: 1.0,
                items: Vec::new(),
            })
        }
    }

    fn walk_active(&mut self) -> Result<ActiveManifest, String> {
        let t0 = Instant::now();
        let me = std::process::id();
        let fg = unsafe { GetForegroundWindow() };
        let target_hwnd = if !fg.0.is_null() && probe::pid_of(fg) != me {
            fg
        } else if let Some(ext) = super::last_external_hwnd() {
            ext
        } else if let Some(top) = super::open::list_windows().into_iter().find(|w| !w.minimized) {
            probe::hwnd(top.hwnd)
        } else {
            return Err("uia: no active desktop window found".into());
        };

        let (owner_pid, core_raw) = probe::owner_of(target_hwnd);
        let pid = if owner_pid != 0 { owner_pid } else { probe::pid_of(target_hwnd) };
        let process = probe::image_path(pid)
            .and_then(|p| std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let title = win_title_text(target_hwnd);
        let dpi_raw = unsafe { GetDpiForWindow(target_hwnd) };
        let dpi_scale = if dpi_raw >= 96 { dpi_raw as f64 / 96.0 } else { 1.0 };
        let vs = virtual_screen_rect();

        let mut roots: Vec<HWND> = Vec::new();
        let core_hwnd = probe::hwnd(core_raw);
        if !core_hwnd.0.is_null() {
            roots.push(core_hwnd);
        }
        if !roots.contains(&target_hwnd) {
            roots.push(target_hwnd);
        }

        let soft_deadline = t0 + Duration::from_millis(48);
        let hard_deadline = t0 + Duration::from_millis(150);
        self.items.clear();
        let mut elements: Vec<ManifestElement> = Vec::new();
        let mut best_scroll: Option<(i64, [i32; 4])> = None;
        let mut visited: usize = 0;

        for hwnd in roots {
            let now = Instant::now();
            if elements.len() >= 180 || now >= hard_deadline || (elements.len() >= 15 && now >= soft_deadline) {
                break;
            }
            let Ok(root) = (unsafe { self.uia.ElementFromHandleBuildCache(hwnd, &self.cache) }) else {
                continue;
            };
            self.collect_bfs(
                root,
                soft_deadline,
                hard_deadline,
                vs,
                &mut visited,
                &mut elements,
                &mut best_scroll,
            );
        }

        self.next_id += 1;
        self.last_manifest_id = self.next_id;
        self.last_dpi = dpi_scale;
        let walk_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        Ok(ActiveManifest {
            manifest_id: self.last_manifest_id,
            hwnd: target_hwnd.0 as isize,
            pid,
            process,
            title,
            dpi_scale,
            virtual_origin_x: vs[0],
            virtual_origin_y: vs[1],
            virtual_w: vs[2],
            virtual_h: vs[3],
            scroll_rect: best_scroll.map(|(_, r)| r),
            elements,
            walk_ms,
        })
    }

    fn record_if_interactive(
        &mut self,
        e: &IUIAutomationElement,
        vs: [i32; 4],
        out: &mut Vec<ManifestElement>,
        best_scroll: &mut Option<(i64, [i32; 4])>,
    ) -> bool {
        unsafe {
            let ct = e.CachedControlType().map(|c| c.0).unwrap_or(0);
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            if is_password {
                return false;
            }
            let is_enabled = e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let w = r.right - r.left;
            let h = r.bottom - r.top;
            let visible_rect = w >= 4
                && h >= 4
                && r.right > vs[0]
                && r.bottom > vs[1]
                && r.left < vs[0] + vs[2]
                && r.top < vs[1] + vs[3];
            if !visible_rect {
                return true;
            }
            if matches!(ct, uia::control::DOCUMENT | uia::control::LIST) && w >= 240 && h >= 180 {
                let area = (w as i64) * (h as i64);
                let bonus = if r.left >= vs[0] + 180 { area / 3 } else { 0 };
                let score = area + bonus;
                if best_scroll.is_none_or(|(best, _)| score > best) {
                    *best_scroll = Some((score, [r.left, r.top, w, h]));
                }
            }
            if is_enabled && is_interactive_manifest_type(ct) {
                let name = e.CachedName().map(|s| s.to_string()).unwrap_or_default();
                let automation_id = e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default();
                let help_text = e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default();
                let has_identity = !name.trim().is_empty()
                    || !automation_id.trim().is_empty()
                    || !help_text.trim().is_empty()
                    || matches!(ct, uia::control::EDIT | uia::control::SLIDER | uia::control::COMBO_BOX);
                let dup = out.iter().any(|prev| {
                    prev.control_type == ct
                        && (prev.x - r.left).abs() <= 2
                        && (prev.y - r.top).abs() <= 2
                        && (prev.w - w).abs() <= 2
                        && (prev.h - h).abs() <= 2
                });
                if has_identity && !dup {
                    let id = (out.len() as u32) + 1;
                    let cx = r.left + w / 2;
                    let cy = r.top + h / 2;
                    let value = if uia::reads_value(ct, false, false)
                        && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        && let Ok(v) = p.CurrentValue()
                    {
                        Some(uia::clip_value(&v.to_string()))
                    } else {
                        None
                    };
                    let bbox = [r.left, r.top, r.right, r.bottom];
                    out.push(ManifestElement {
                        id,
                        role: uia::role(ct).to_string(),
                        control_type: ct,
                        name: name.trim().to_string(),
                        automation_id: automation_id.trim().to_string(),
                        help_text: help_text.trim().to_string(),
                        value,
                        bbox_phys: bbox,
                        x: r.left,
                        y: r.top,
                        w,
                        h,
                        cx,
                        cy,
                    });
                    self.items.push(CachedManifestItem {
                        id,
                        control_type: ct,
                        is_password: false,
                        bbox_phys: bbox,
                        element: e.clone(),
                    });
                }
            }
            true
        }
    }

    fn collect_bfs(
        &mut self,
        root: IUIAutomationElement,
        soft_deadline: Instant,
        hard_deadline: Instant,
        vs: [i32; 4],
        visited: &mut usize,
        out: &mut Vec<ManifestElement>,
        best_scroll: &mut Option<(i64, [i32; 4])>,
    ) {
        let mut queue: VecDeque<(IUIAutomationElement, usize, bool)> = VecDeque::new();
        let _ = self.record_if_interactive(&root, vs, out, best_scroll);
        queue.push_back((root, 0, true));

        while let Some((node, depth, is_populated)) = queue.pop_front() {
            let now = Instant::now();
            if *visited >= 1600
                || out.len() >= 180
                || (*visited > 20 && (now >= hard_deadline || (out.len() >= 15 && now >= soft_deadline)))
            {
                break;
            }
            *visited += 1;
            let parent = if is_populated {
                node
            } else if let Ok(pop) = unsafe { node.BuildUpdatedCache(&self.cache) } {
                pop
            } else {
                continue;
            };
            if depth >= 20 {
                continue;
            }
            unsafe {
                if let Ok(children) = parent.GetCachedChildren() {
                    let n = children.Length().unwrap_or(0).min(120);
                    for i in 0..n {
                        if out.len() >= 180 {
                            break;
                        }
                        if let Ok(c) = children.GetElement(i) {
                            let ok = self.record_if_interactive(&c, vs, out, best_scroll);
                            if !ok {
                                continue;
                            }
                            let ct = c.CachedControlType().map(|v| v.0).unwrap_or(0);
                            if !is_leaf_control_type(ct) && queue.len() < 1200 {
                                queue.push_back((c, depth + 1, false));
                            }
                        }
                    }
                }
            }
        }
    }

    fn resolve_live_rect(&self, item: &CachedManifestItem) -> Result<[i32; 4], String> {
        let vs = virtual_screen_rect();
        let rect = unsafe {
            item.element
                .CurrentBoundingRectangle()
                .ok()
                .filter(|r| (r.right - r.left) >= 2 && (r.bottom - r.top) >= 2)
                .map(|r| [r.left, r.top, r.right, r.bottom])
                .unwrap_or(item.bbox_phys)
        };
        let cx = rect[0] + (rect[2] - rect[0]) / 2;
        let cy = rect[1] + (rect[3] - rect[1]) / 2;
        if cx < vs[0] || cy < vs[1] || cx >= vs[0] + vs[2] || cy >= vs[1] + vs[3] {
            return Err(format!("uia: element #{} center ({cx},{cy}) is outside virtual desktop", item.id));
        }
        Ok(rect)
    }

    fn click_element(
        &self,
        manifest_id: Option<u64>,
        id: u32,
        button: &str,
        count: u32,
        invoke_first: bool,
        hover_ms: u64,
        modifiers: &[String],
    ) -> Result<ElementExecResult, String> {
        if let Some(mid) = manifest_id
            && mid != 0
            && mid != self.last_manifest_id
        {
            return Err("stale_manifest: UIA manifest refreshed; re-query manifest before clicking".into());
        }
        let item = self
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| format!("uia: unknown element id #{id}"))?;
        let bbox = self.resolve_live_rect(item)?;
        let cx = bbox[0] + (bbox[2] - bbox[0]) / 2;
        let cy = bbox[1] + (bbox[3] - bbox[1]) / 2;

        if invoke_first && modifiers.is_empty() && button.eq_ignore_ascii_case("left") && count <= 1 {
            let invoked = unsafe {
                if let Ok(p) = item.element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    && p.Invoke().is_ok()
                {
                    Some("uia-invoke")
                } else if let Ok(p) =
                    item.element
                        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    && p.Select().is_ok()
                {
                    Some("uia-select")
                } else if let Ok(p) = item.element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    && p.Toggle().is_ok()
                {
                    Some("uia-toggle")
                } else {
                    None
                }
            };
            if let Some(via) = invoked {
                return Ok(ElementExecResult {
                    ok: true,
                    via: via.into(),
                    id,
                    x: cx,
                    y: cy,
                    bbox_phys: bbox,
                    dpi_scale: self.last_dpi,
                });
            }
        }

        let btn = match button.trim().to_ascii_lowercase().as_str() {
            "right" => Button::Right,
            "middle" => Button::Middle,
            _ => Button::Left,
        };
        let clicks = count.clamp(1, 3);
        super::input::click_points_atomic(&[(cx as f64, cy as f64)], btn, clicks, hover_ms, modifiers, false)?;
        Ok(ElementExecResult {
            ok: true,
            via: if modifiers.is_empty() {
                "uia-bbox-click".into()
            } else {
                "uia-bbox-mod-click".into()
            },
            id,
            x: cx,
            y: cy,
            bbox_phys: bbox,
            dpi_scale: self.last_dpi,
        })
    }

    fn type_element(
        &self,
        manifest_id: Option<u64>,
        id: u32,
        text: &str,
        clear_first: bool,
        press_enter: bool,
    ) -> Result<ElementExecResult, String> {
        if let Some(mid) = manifest_id
            && mid != 0
            && mid != self.last_manifest_id
        {
            return Err("stale_manifest: UIA manifest refreshed; re-query manifest before typing".into());
        }
        let item = self
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| format!("uia: unknown element id #{id}"))?;
        if item.is_password {
            return Err("uia: refused to read/write password field automatically".into());
        }
        let bbox = self.resolve_live_rect(item)?;
        let cx = bbox[0] + (bbox[2] - bbox[0]) / 2;
        let cy = bbox[1] + (bbox[3] - bbox[1]) / 2;

        if clear_first
            && !press_enter
            && !text.contains('\n')
            && item.control_type == uia::control::EDIT
        {
            let set_ok = unsafe {
                if let Ok(p) = item.element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    && !p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                    && p.SetValue(&BSTR::from(text)).is_ok()
                {
                    p.CurrentValue().map(|v| v.to_string() == text).unwrap_or(false)
                } else {
                    false
                }
            };
            if set_ok {
                return Ok(ElementExecResult {
                    ok: true,
                    via: "uia-value-pattern".into(),
                    id,
                    x: cx,
                    y: cy,
                    bbox_phys: bbox,
                    dpi_scale: self.last_dpi,
                });
            }
        }

        let _ = unsafe { item.element.SetFocus() };
        let mut events = vec![
            PlannedEvent::MouseMove {
                x: cx as f64,
                y: cy as f64,
            },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
            PlannedEvent::Sleep { ms: 45 },
        ];
        if clear_first {
            events.push(PlannedEvent::KeyDown { key: "ctrl".into() });
            events.push(PlannedEvent::KeyDown { key: "a".into() });
            events.push(PlannedEvent::KeyUp { key: "a".into() });
            events.push(PlannedEvent::KeyUp { key: "ctrl".into() });
            events.push(PlannedEvent::Sleep { ms: 20 });
            events.push(PlannedEvent::KeyDown { key: "backspace".into() });
            events.push(PlannedEvent::KeyUp { key: "backspace".into() });
            events.push(PlannedEvent::Sleep { ms: 25 });
        }
        if !text.is_empty() {
            events.push(PlannedEvent::Unicode { text: text.to_string() });
        }
        if press_enter {
            events.push(PlannedEvent::Sleep { ms: 35 });
            events.push(PlannedEvent::KeyDown { key: "return".into() });
            events.push(PlannedEvent::KeyUp { key: "return".into() });
        }
        super::input::drive_physical_events(&events)?;
        Ok(ElementExecResult {
            ok: true,
            via: "uia-bbox-type".into(),
            id,
            x: cx,
            y: cy,
            bbox_phys: bbox,
            dpi_scale: self.last_dpi,
        })
    }
}

static MANIFEST_TX: OnceLock<Sender<ManifestCmd>> = OnceLock::new();

fn manifest_tx() -> &'static Sender<ManifestCmd> {
    MANIFEST_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ManifestCmd>();
        let _ = std::thread::Builder::new()
            .name("airfall-uia-manifest".into())
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let mut actor = ManifestActor::new().ok();
                while let Ok(cmd) = rx.recv() {
                    if actor.is_none() {
                        actor = ManifestActor::new().ok();
                    }
                    match cmd {
                        ManifestCmd::WalkActive(reply) => {
                            let res = match actor.as_mut() {
                                Some(a) => a.walk_active(),
                                None => Err("uia: failed to initialize CUIAutomation".into()),
                            };
                            let _ = reply.send(res);
                        }
                        ManifestCmd::Click {
                            manifest_id,
                            id,
                            button,
                            count,
                            invoke_first,
                            hover_ms,
                            modifiers,
                            reply,
                        } => {
                            let res = match actor.as_ref() {
                                Some(a) => a.click_element(
                                    manifest_id,
                                    id,
                                    &button,
                                    count,
                                    invoke_first,
                                    hover_ms,
                                    &modifiers,
                                ),
                                None => Err("uia: actor unavailable".into()),
                            };
                            let _ = reply.send(res);
                        }
                        ManifestCmd::Type {
                            manifest_id,
                            id,
                            text,
                            clear_first,
                            press_enter,
                            reply,
                        } => {
                            let res = match actor.as_ref() {
                                Some(a) => a.type_element(manifest_id, id, &text, clear_first, press_enter),
                                None => Err("uia: actor unavailable".into()),
                            };
                            let _ = reply.send(res);
                        }
                    }
                }
                CoUninitialize();
            });
        tx
    })
}

pub fn active_window_manifest() -> Result<ActiveManifest, String> {
    let (tx, rx) = mpsc::channel();
    manifest_tx()
        .send(ManifestCmd::WalkActive(tx))
        .map_err(|_| "uia: manifest worker stopped".to_string())?;
    rx.recv_timeout(Duration::from_secs(2))
        .map_err(|_| "uia: manifest walk timed out".to_string())?
}

pub fn click_manifest_element(
    manifest_id: Option<u64>,
    id: u32,
    button: &str,
    count: u32,
    invoke_first: bool,
    hover_ms: u64,
    modifiers: Vec<String>,
) -> Result<ElementExecResult, String> {
    let (tx, rx) = mpsc::channel();
    manifest_tx()
        .send(ManifestCmd::Click {
            manifest_id,
            id,
            button: button.to_string(),
            count,
            invoke_first,
            hover_ms,
            modifiers,
            reply: tx,
        })
        .map_err(|_| "uia: manifest worker stopped".to_string())?;
    rx.recv_timeout(Duration::from_secs(4))
        .map_err(|_| "uia: click_element timed out".to_string())?
}

pub fn type_manifest_element(
    manifest_id: Option<u64>,
    id: u32,
    text: &str,
    clear_first: bool,
    press_enter: bool,
) -> Result<ElementExecResult, String> {
    let (tx, rx) = mpsc::channel();
    manifest_tx()
        .send(ManifestCmd::Type {
            manifest_id,
            id,
            text: text.to_string(),
            clear_first,
            press_enter,
            reply: tx,
        })
        .map_err(|_| "uia: manifest worker stopped".to_string())?;
    rx.recv_timeout(Duration::from_secs(5))
        .map_err(|_| "uia: type_into_element timed out".to_string())?
}
