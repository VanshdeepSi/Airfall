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
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction};
use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use serde::Serialize;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationScrollItemPattern,
    IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationValuePattern, ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
    ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, TreeScope, TreeScope_Children, TreeScope_Element,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ProcessIdPropertyId, UIA_ScrollItemPatternId, UIA_ScrollPatternId, UIA_SelectionItemPatternId,
    UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetClassNameW, GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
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
pub struct ScrollPaneInfo {
    pub id: u32,
    pub name: String,
    pub control_type: i32,
    pub role: String,
    pub rect: [i32; 4],
    pub vertically_scrollable: bool,
    pub vertical_scroll_percent: f64,
    pub vertical_view_size: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScrollPaneResult {
    pub ok: bool,
    pub via: String,
    pub pane_id: u32,
    pub rect: [i32; 4],
    pub vertical_scroll_percent: f64,
    pub vertical_view_size: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PointElementInfo {
    pub ok: bool,
    pub process: String,
    pub window_title: String,
    pub window_class: String,
    pub window_rect: [i32; 4],
    pub automation_id: String,
    pub name: String,
    pub control_type: i32,
    pub role: String,
    pub class_name: String,
    pub parent_name: String,
    pub x: i32,
    pub y: i32,
    pub rel_x: f64,
    pub rel_y: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveManifest {
    pub manifest_id: u64,
    pub hwnd: isize,
    pub pid: u32,
    pub process: String,
    pub title: String,
    pub window_class: String,
    pub window_rect: [i32; 4],
    pub dpi_scale: f64,
    pub virtual_origin_x: i32,
    pub virtual_origin_y: i32,
    pub virtual_w: i32,
    pub virtual_h: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_rect: Option<[i32; 4]>,
    pub scroll_panes: Vec<ScrollPaneInfo>,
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
    ScrollPane {
        manifest_id: Option<u64>,
        pane_id: Option<u32>,
        percent: Option<f64>,
        direction: Option<String>,
        large: bool,
        reply: mpsc::Sender<Result<ScrollPaneResult, String>>,
    },
    SelectItem {
        manifest_id: Option<u64>,
        id: u32,
        reply: mpsc::Sender<Result<ElementExecResult, String>>,
    },
    ElementAtPoint {
        x: i32,
        y: i32,
        reply: mpsc::Sender<Result<PointElementInfo, String>>,
    },
}

struct CachedManifestItem {
    id: u32,
    control_type: i32,
    is_password: bool,
    bbox_phys: [i32; 4],
    element: IUIAutomationElement,
}

struct CachedScrollPane {
    id: u32,
    rect: [i32; 4],
    element: IUIAutomationElement,
}

struct ManifestActor {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    next_id: u64,
    last_manifest_id: u64,
    last_window: HWND,
    generation: u64,
    last_dpi: f64,
    items: Vec<CachedManifestItem>,
    scroll_items: Vec<CachedScrollPane>,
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

fn win_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let got = GetClassNameW(hwnd, &mut buf);
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize]).trim().to_string()
    }
}

fn win_rect_wh(hwnd: HWND) -> [i32; 4] {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_ok() {
            [r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1)]
        } else {
            [0, 0, 1, 1]
        }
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
        Self::create(false)
    }
    fn create(background: bool) -> Result<Self, String> {
        unsafe {
            let uia: IUIAutomation = if background {
                use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation2};
                use windows::core::Interface;
                let api: IUIAutomation2 =
                    CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(err("Ghost UIA"))?;
                api.SetAutoSetFocus(false).map_err(err("Ghost focus"))?;
                api.cast().map_err(err("Ghost interface"))?
            } else {
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?
            };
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
                last_window: HWND::default(),
                generation: 0,
                last_dpi: 1.0,
                items: Vec::new(),
                scroll_items: Vec::new(),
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

        self.walk_window(target_hwnd, t0)
    }

    fn walk_window(&mut self, target_hwnd: HWND, t0: Instant) -> Result<ActiveManifest, String> {
        let generation = super::skills::generation();
        let (owner_pid, core_raw) = probe::owner_of(target_hwnd);
        let pid = if owner_pid != 0 { owner_pid } else { probe::pid_of(target_hwnd) };
        let process = probe::image_path(pid)
            .and_then(|p| {
                std::path::Path::new(&p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let title = win_title_text(target_hwnd);
        let window_class = win_class_name(target_hwnd);
        let window_rect = win_rect_wh(target_hwnd);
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
        self.scroll_items.clear();
        let mut elements: Vec<ManifestElement> = Vec::new();
        let mut scroll_panes: Vec<ScrollPaneInfo> = Vec::new();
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
                &mut scroll_panes,
                &mut best_scroll,
            );
        }

        self.next_id += 1;
        self.last_manifest_id = self.next_id;
        self.last_window = target_hwnd;
        self.generation = generation;
        self.last_dpi = dpi_scale;
        let walk_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        let scroll_rect = scroll_panes
            .iter()
            .filter(|p| p.vertically_scrollable)
            .max_by_key(|p| (p.rect[2] as i64) * (p.rect[3] as i64))
            .map(|p| p.rect)
            .or_else(|| best_scroll.map(|(_, r)| r));
        Ok(ActiveManifest {
            manifest_id: self.last_manifest_id,
            hwnd: target_hwnd.0 as isize,
            pid,
            process,
            title,
            window_class,
            window_rect,
            dpi_scale,
            virtual_origin_x: vs[0],
            virtual_origin_y: vs[1],
            virtual_w: vs[2],
            virtual_h: vs[3],
            scroll_rect,
            scroll_panes,
            elements,
            walk_ms,
        })
    }

    fn record_if_interactive(
        &mut self,
        e: &IUIAutomationElement,
        vs: [i32; 4],
        out: &mut Vec<ManifestElement>,
        scroll_panes: &mut Vec<ScrollPaneInfo>,
        best_scroll: &mut Option<(i64, [i32; 4])>,
    ) -> bool {
        unsafe {
            let ct = e.CachedControlType().map(|c| c.0).unwrap_or(0);
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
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
            if matches!(ct, uia::control::DOCUMENT | uia::control::LIST | uia::control::PANE) && w >= 160 && h >= 120 {
                if let Ok(sp) = e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) {
                    let vscroll = sp.CurrentVerticallyScrollable().map(|b| b.as_bool()).unwrap_or(false);
                    if vscroll && scroll_panes.len() < 16 {
                        let pct = sp.CurrentVerticalScrollPercent().unwrap_or(-1.0);
                        let view_sz = sp.CurrentVerticalViewSize().unwrap_or(100.0);
                        let name = e.CachedName().map(|s| s.to_string()).unwrap_or_default();
                        let pane_id = (scroll_panes.len() as u32) + 1;
                        let rect = [r.left, r.top, w, h];
                        let dup_pane = scroll_panes.iter().any(|p| {
                            (p.rect[0] - rect[0]).abs() <= 4
                                && (p.rect[1] - rect[1]).abs() <= 4
                                && (p.rect[2] - rect[2]).abs() <= 4
                                && (p.rect[3] - rect[3]).abs() <= 4
                        });
                        if !dup_pane {
                            scroll_panes.push(ScrollPaneInfo {
                                id: pane_id,
                                name: name.trim().to_string(),
                                control_type: ct,
                                role: uia::role(ct).to_string(),
                                rect,
                                vertically_scrollable: true,
                                vertical_scroll_percent: pct,
                                vertical_view_size: view_sz,
                            });
                            self.scroll_items.push(CachedScrollPane {
                                id: pane_id,
                                rect,
                                element: e.clone(),
                            });
                        }
                    }
                }
                if matches!(ct, uia::control::DOCUMENT | uia::control::LIST) && w >= 240 && h >= 180 {
                    let area = (w as i64) * (h as i64);
                    let bonus = if r.left >= vs[0] + 180 { area / 3 } else { 0 };
                    let score = area + bonus;
                    if best_scroll.is_none_or(|(best, _)| score > best) {
                        *best_scroll = Some((score, [r.left, r.top, w, h]));
                    }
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
        scroll_panes: &mut Vec<ScrollPaneInfo>,
        best_scroll: &mut Option<(i64, [i32; 4])>,
    ) {
        let mut queue: VecDeque<(IUIAutomationElement, usize, bool)> = VecDeque::new();
        let _ = self.record_if_interactive(&root, vs, out, scroll_panes, best_scroll);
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
                            let ok = self.record_if_interactive(&c, vs, out, scroll_panes, best_scroll);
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

    fn current_window(&self) -> Result<(), String> {
        if self.last_window.0.is_null() || unsafe { GetForegroundWindow() } != self.last_window
            || self.generation != super::skills::generation()
        {
            return Err("stale_manifest: task stopped or foreground changed. Inspect the new window first.".into());
        }
        Ok(())
    }

    fn resolve_live_rect(&self, item: &CachedManifestItem) -> Result<[i32; 4], String> {
        self.current_window()?;
        let vs = virtual_screen_rect();
        let rect = unsafe {
            if !item.element.CurrentIsEnabled().is_ok_and(|b| b.as_bool())
                || item.element.CurrentIsOffscreen().is_ok_and(|b| b.as_bool())
            {
                return Err("stale_manifest: control unavailable or offscreen".into());
            }
            let r = item.element.CurrentBoundingRectangle().map_err(err("get live control bounds"))?;
            if r.right.saturating_sub(r.left) < 2 || r.bottom.saturating_sub(r.top) < 2 {
                return Err("stale_manifest: control no longer has usable bounds".into());
            }
            [r.left, r.top, r.right, r.bottom]
        };
        let cx = rect[0] + (rect[2] - rect[0]) / 2;
        let cy = rect[1] + (rect[3] - rect[1]) / 2;
        if cx < vs[0] || cy < vs[1] || cx >= vs[0] + vs[2] || cy >= vs[1] + vs[3] {
            return Err(format!("uia: element #{} center ({cx},{cy}) is outside virtual desktop", item.id));
        }
        Ok(rect)
    }

    fn hit_test(&self, item: &CachedManifestItem, x: i32, y: i32) -> Result<(), String> {
        self.current_window()?;
        unsafe {
            let mut hit = self.uia.ElementFromPoint(POINT { x, y }).map_err(err("hit test"))?;
            let walker = self.uia.RawViewWalker().map_err(err("UIA tree"))?;
            // The visible label or icon can be a child of the requested control.
            for _ in 0..6 {
                if self.uia.CompareElements(&item.element, &hit).is_ok_and(|v| v.as_bool()) {
                    return Ok(());
                }
                let Ok(parent) = walker.GetParentElement(&hit) else { break };
                hit = parent;
            }
        }
        Err("stale_manifest: another control covers the target".into())
    }

    fn check_field(&self, item: &CachedManifestItem) -> Result<(), String> {
        self.current_window()?;
        if !unsafe { item.element.CurrentHasKeyboardFocus() }.is_ok_and(|b| b.as_bool())
            || !unsafe { item.element.CurrentIsPassword() }.is_ok_and(|b| !b.as_bool())
        {
            return Err("uia: field lost focus or is protected. No further input sent.".into());
        }
        Ok(())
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

        self.hit_test(item, cx, cy)?;
        if invoke_first && modifiers.is_empty() && button.eq_ignore_ascii_case("left") && count <= 1 {
            let invoked = unsafe {
                if let Ok(p) = item.element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                {
                    p.Invoke().map_err(err("uia: check the result of Invoke before retrying"))?;
                    Some("uia-invoke")
                } else if let Ok(p) =
                    item.element
                        .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                {
                    p.Select().map_err(err("uia: check the selection before retrying"))?;
                    Some("uia-select")
                } else if let Ok(p) = item.element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                {
                    p.Toggle().map_err(err("uia: check the toggle before retrying"))?;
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

        self.hit_test(item, cx, cy)?;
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

        self.hit_test(item, cx, cy)?;
        if !unsafe { item.element.CurrentIsPassword() }.is_ok_and(|v| !v.as_bool()) {
            return Err("uia: protected or unreadable field".into());
        }
        let value = unsafe { item.element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.ok();
        if let Some(p) = &value
            && unsafe { p.CurrentIsReadOnly() }.is_ok_and(|v| v.as_bool())
        {
            return Err("uia: the field is read-only".into());
        }
        let previous = value.as_ref().and_then(|p| unsafe { p.CurrentValue() }.ok())
            .map(|v| v.to_string().replace("\r\n", "\n"));
        // Never replay an edit if a provider reports an error after changing its value.
        let direct = clear_first && item.control_type == uia::control::EDIT && value.is_some();
        if let Some(pattern) = value.as_ref().filter(|_| direct) {
            self.current_window()?;
            unsafe { pattern.SetValue(&BSTR::from(text)) }
                .map_err(err("uia: check the field before retrying a rejected replacement"))?;
        }
        if !direct || press_enter {
            if unsafe { item.element.SetFocus() }.is_err() || self.check_field(item).is_err() {
                self.hit_test(item, cx, cy)?;
                super::input::click_points_atomic(&[(cx as f64, cy as f64)], Button::Left, 1, 30, &[], false)?;
                std::thread::sleep(Duration::from_millis(45));
            }
            self.check_field(item)?;
        }
        let press = |key: &str| [
            PlannedEvent::KeyDown { key: key.into() },
            PlannedEvent::KeyUp { key: key.into() },
        ];
        if !direct {
            if clear_first {
                // Select first and replace in a single edit. Never erase a field before a paste can run.
                let mut select = vec![PlannedEvent::KeyDown { key: "ctrl".into() }];
                select.extend(press("a"));
                select.push(PlannedEvent::KeyUp { key: "ctrl".into() });
                super::input::drive_physical_events(&select)?;
                self.check_field(item)?;
            }
            if !text.is_empty() {
                super::input::drive_physical_events(&[PlannedEvent::Unicode { text: text.into() }])?;
            } else if clear_first {
                super::input::drive_physical_events(&press("backspace"))?;
            }
        }
        if let Some(pattern) = &value {
            let expected = text.replace("\r\n", "\n");
            let mut matched = false;
            for delay in [0, 30, 60, 100] {
                std::thread::sleep(Duration::from_millis(delay));
                self.current_window()?;
                if let Ok(current) = unsafe { pattern.CurrentValue() } {
                    let current = current.to_string().replace("\r\n", "\n");
                    let inserted = previous.as_ref().is_some_and(|old| {
                        current != *old && current.match_indices(&expected).any(|(i, _)| {
                            let tail = &current[i + expected.len()..];
                            old.starts_with(&current[..i]) && old.ends_with(tail) && old.len() >= i + tail.len()
                        })
                    });
                    if (clear_first && current == expected) || (!clear_first && (expected.is_empty() || inserted)) {
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                return Err("uia: could not verify text. Check the field before continuing. Enter was not sent.".into());
            }
        } else if !text.is_empty() || clear_first {
            return Err("uia: review the typed text. This app does not expose it for verification. Enter was not sent.".into());
        }
        if press_enter {
            self.check_field(item)?;
            super::input::drive_physical_events(&press("return"))?;
        }
        Ok(ElementExecResult {
            ok: true,
            via: if direct { "uia-value-pattern" } else { "uia-focus-type" }.into(),
            id,
            x: cx,
            y: cy,
            bbox_phys: bbox,
            dpi_scale: self.last_dpi,
        })
    }

    fn scroll_pane(
        &self,
        manifest_id: Option<u64>,
        pane_id: Option<u32>,
        percent: Option<f64>,
        direction: Option<&str>,
        large: bool,
    ) -> Result<ScrollPaneResult, String> {
        if let Some(mid) = manifest_id
            && mid != 0
            && mid != self.last_manifest_id
        {
            return Err("stale_manifest: UIA manifest refreshed; re-query before scrolling".into());
        }
        let pane = if let Some(pid) = pane_id {
            self.scroll_items.iter().find(|p| p.id == pid)
        } else {
            self.scroll_items
                .iter()
                .max_by_key(|p| (p.rect[2] as i64) * (p.rect[3] as i64))
        }
        .ok_or_else(|| "uia: no vertically scrollable pane cached".to_string())?;

        unsafe {
            let sp = pane
                .element
                .GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
                .map_err(err("scroll pattern"))?;
            let via = if let Some(pct) = percent {
                let clamped = pct.clamp(0.0, 100.0);
                sp.SetScrollPercent(-1.0, clamped).map_err(err("SetScrollPercent"))?;
                "uia-set-scroll-percent"
            } else {
                let dir = direction.unwrap_or("down").trim().to_ascii_lowercase();
                let amt = match (dir.as_str(), large) {
                    ("up", true) => ScrollAmount_LargeDecrement,
                    ("up", false) => ScrollAmount_SmallDecrement,
                    (_, true) => ScrollAmount_LargeIncrement,
                    (_, false) => ScrollAmount_SmallIncrement,
                };
                sp.Scroll(ScrollAmount_NoAmount, amt).map_err(err("Scroll"))?;
                "uia-scroll-pattern"
            };
            let v_pct = sp.CurrentVerticalScrollPercent().unwrap_or(-1.0);
            let v_size = sp.CurrentVerticalViewSize().unwrap_or(100.0);
            Ok(ScrollPaneResult {
                ok: true,
                via: via.into(),
                pane_id: pane.id,
                rect: pane.rect,
                vertical_scroll_percent: v_pct,
                vertical_view_size: v_size,
            })
        }
    }

    fn select_item(&self, manifest_id: Option<u64>, id: u32) -> Result<ElementExecResult, String> {
        if let Some(mid) = manifest_id
            && mid != 0
            && mid != self.last_manifest_id
        {
            return Err("stale_manifest: UIA manifest refreshed; re-query before selecting".into());
        }
        let item = self
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| format!("uia: unknown element id #{id}"))?;
        unsafe {
            if let Ok(si) = item
                .element
                .GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)
            {
                let _ = si.ScrollIntoView();
            }
            let via = if let Ok(sel) = item
                .element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                && sel.Select().is_ok()
            {
                "uia-scroll-select"
            } else if let Ok(inv) = item
                .element
                .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                && inv.Invoke().is_ok()
            {
                "uia-scroll-invoke"
            } else {
                return Err("uia: element supports neither SelectionItemPattern nor InvokePattern".into());
            };
            let bbox = self.resolve_live_rect(item).unwrap_or(item.bbox_phys);
            let cx = bbox[0] + (bbox[2] - bbox[0]) / 2;
            let cy = bbox[1] + (bbox[3] - bbox[1]) / 2;
            Ok(ElementExecResult {
                ok: true,
                via: via.into(),
                id,
                x: cx,
                y: cy,
                bbox_phys: bbox,
                dpi_scale: self.last_dpi,
            })
        }
    }

    fn element_at_point(&self, x: i32, y: i32) -> Result<PointElementInfo, String> {
        unsafe {
            let el = self
                .uia
                .ElementFromPoint(POINT { x, y })
                .map_err(err("ElementFromPoint"))?;
            if !el.CurrentIsPassword().is_ok_and(|v| !v.as_bool()) {
                return Err("uia: protected or unreadable field".into());
            }
            let pid = el.CurrentProcessId().unwrap_or(0) as u32;
            let ct = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
            let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            let automation_id = el.CurrentAutomationId().map(|s| s.to_string()).unwrap_or_default();
            let class_name = el.CurrentClassName().map(|s| s.to_string()).unwrap_or_default();
            let parent_name = self
                .uia
                .ControlViewWalker()
                .ok()
                .and_then(|walker| walker.GetParentElement(&el).ok())
                .and_then(|p| p.CurrentName().ok())
                .map(|s| s.to_string().trim().to_string())
                .unwrap_or_default();

            let pt_hwnd = windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(POINT { x, y });
            let root_hwnd = if !pt_hwnd.0.is_null() {
                let r = GetAncestor(pt_hwnd, GA_ROOT);
                if !r.0.is_null() { r } else { pt_hwnd }
            } else {
                GetForegroundWindow()
            };
            let win_title = if !root_hwnd.0.is_null() {
                win_title_text(root_hwnd)
            } else {
                String::new()
            };
            let win_class = if !root_hwnd.0.is_null() {
                win_class_name(root_hwnd)
            } else {
                String::new()
            };
            let win_rect = if !root_hwnd.0.is_null() {
                win_rect_wh(root_hwnd)
            } else {
                [0, 0, 1, 1]
            };
            let eff_pid = if pid != 0 {
                pid
            } else if !root_hwnd.0.is_null() {
                probe::pid_of(root_hwnd)
            } else {
                0
            };
            let process = probe::image_path(eff_pid)
                .and_then(|p| {
                    std::path::Path::new(&p)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_default();

            let rel_x = ((x - win_rect[0]) as f64 / win_rect[2].max(1) as f64).clamp(0.0, 1.0);
            let rel_y = ((y - win_rect[1]) as f64 / win_rect[3].max(1) as f64).clamp(0.0, 1.0);

            Ok(PointElementInfo {
                ok: true,
                process,
                window_title: win_title,
                window_class: win_class,
                window_rect: win_rect,
                automation_id: automation_id.trim().to_string(),
                name: name.trim().to_string(),
                control_type: ct,
                role: uia::role(ct).to_string(),
                class_name: class_name.trim().to_string(),
                parent_name,
                x,
                y,
                rel_x: (rel_x * 10000.0).round() / 10000.0,
                rel_y: (rel_y * 10000.0).round() / 10000.0,
            })
        }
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
                                Some(a) => {
                                    a.click_element(manifest_id, id, &button, count, invoke_first, hover_ms, &modifiers)
                                }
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
                        ManifestCmd::ScrollPane {
                            manifest_id,
                            pane_id,
                            percent,
                            direction,
                            large,
                            reply,
                        } => {
                            let res = match actor.as_ref() {
                                Some(a) => a.scroll_pane(manifest_id, pane_id, percent, direction.as_deref(), large),
                                None => Err("uia: actor unavailable".into()),
                            };
                            let _ = reply.send(res);
                        }
                        ManifestCmd::SelectItem {
                            manifest_id,
                            id,
                            reply,
                        } => {
                            let res = match actor.as_ref() {
                                Some(a) => a.select_item(manifest_id, id),
                                None => Err("uia: actor unavailable".into()),
                            };
                            let _ = reply.send(res);
                        }
                        ManifestCmd::ElementAtPoint { x, y, reply } => {
                            let res = match actor.as_ref() {
                                Some(a) => a.element_at_point(x, y),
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

/// Resolve a single fresh control inside exactly one background window.
pub(super) fn background_element(
    hwnd: isize,
    id: u32,
    name: &str,
    automation: &str,
    scroll: bool,
) -> Option<IUIAutomationElement> {
    let mut actor = ManifestActor::create(true).ok()?;
    let manifest = actor.walk_window(probe::hwnd(hwnd), Instant::now()).ok()?;
    if scroll {
        manifest.scroll_panes.iter().find(|e| e.id == id && e.name == name)?;
        return actor
            .scroll_items
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.element.clone());
    }
    manifest
        .elements
        .iter()
        .find(|e| e.id == id && e.name == name && e.automation_id == automation)?;
    actor
        .items
        .iter()
        .find(|e| e.id == id && !e.is_password)
        .map(|e| e.element.clone())
}

/// Independent cache so a region read cannot invalidate a planner's element IDs.
pub fn window_manifest(hwnd: isize) -> Result<ActiveManifest, String> {
    ManifestActor::new()?.walk_window(probe::hwnd(hwnd), Instant::now())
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
    rx.recv_timeout(Duration::from_secs(20))
        .map_err(|_| "uia: type_into_element timed out".to_string())?
}

pub fn scroll_manifest_pane(
    manifest_id: Option<u64>,
    pane_id: Option<u32>,
    percent: Option<f64>,
    direction: Option<String>,
    large: bool,
) -> Result<ScrollPaneResult, String> {
    let (tx, rx) = mpsc::channel();
    manifest_tx()
        .send(ManifestCmd::ScrollPane {
            manifest_id,
            pane_id,
            percent,
            direction,
            large,
            reply: tx,
        })
        .map_err(|_| "uia: manifest worker stopped".to_string())?;
    rx.recv_timeout(Duration::from_secs(3))
        .map_err(|_| "uia: scroll_pane timed out".to_string())?
}

pub fn select_manifest_item(manifest_id: Option<u64>, id: u32) -> Result<ElementExecResult, String> {
    let (tx, rx) = mpsc::channel();
    manifest_tx()
        .send(ManifestCmd::SelectItem {
            manifest_id,
            id,
            reply: tx,
        })
        .map_err(|_| "uia: manifest worker stopped".to_string())?;
    rx.recv_timeout(Duration::from_secs(3))
        .map_err(|_| "uia: select_item timed out".to_string())?
}

pub fn element_at_point(x: i32, y: i32) -> Result<PointElementInfo, String> {
    let (tx, rx) = mpsc::channel();
    manifest_tx()
        .send(ManifestCmd::ElementAtPoint { x, y, reply: tx })
        .map_err(|_| "uia: manifest worker stopped".to_string())?;
    rx.recv_timeout(Duration::from_secs(2))
        .map_err(|_| "uia: element_at_point timed out".to_string())?
}
