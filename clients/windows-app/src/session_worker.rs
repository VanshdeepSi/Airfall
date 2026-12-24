//! Background session worker (MTA COM thread): owns the brain supervisor,
//! WebSocket client, screen capture, input monitor, WASAPI duplex audio,
//! SAPI TTS, and Direct2D overlay.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use freefall_client_core::privacy::{CaptureScope, TargetBinding};
use freefall_client_core::protocol::{ALL_CAPABILITIES, BrainEvent, Mode};
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEventKind};
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};
use freefall_windows::win;
use freefall_windows::win::audio::{AudioPlayer, MicCapturer};
use freefall_windows::win::monitor::{Monitor, PttEvent};
use freefall_windows::win::overlay::{
    CompanionMode, OverlayHandle, OverlayShape, UdpReceiverHandle, map_coord, map_point, parse_color,
    parse_draw_command, start_overlay, start_udp_receiver,
};
use freefall_windows::win::sidecar::{SidecarHandle, start as start_sidecar};
use freefall_windows::win::tts::SystemSpeech;
use serde::{Deserialize, Serialize};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use crate::brain::{BrainOutcome, BrainSupervisor};
use crate::crypto;
use crate::secrets;
use crate::state::{self, AppSettings, AppStateData, StepRecord, TaskRecord};

const CLIENT_NAME: &str = "airfall-windows/2.0";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static EMERGENCY_STOP: AtomicBool = AtomicBool::new(false);

pub fn trigger_emergency_stop() {
    EMERGENCY_STOP.store(true, Ordering::SeqCst);
    win::skills::cancel();
    win::xray::clear();
    win::ghost_worker::stop();
    win::lasso::abort();
    win::overlay::interrupt();
    win::input::force_release_modifiers();
    win::speech_stt::abort();
    win::recorder::abort_if_recording();
    let _ = win::system_audio::restore_ducked_sessions();
}

fn wire_mode_from_ui(ui_mode: &str) -> Mode {
    match state::normalize_ui_mode(ui_mode) {
        "drive" => Mode::Drive,
        "guide" | "watch" => Mode::Guide,
        "background" => Mode::Background,
        _ => Mode::DryRun,
    }
}

fn wire_mode_str(mode: Mode) -> &'static str {
    match mode {
        Mode::Drive => "drive",
        Mode::Guide => "guide",
        Mode::Background => "background",
        Mode::DryRun => "dry-run",
    }
}

#[derive(Debug, Clone)]
pub enum UiAction {
    SendText(String),
    SetPtt(bool),
    ToggleMic(bool),
    ToggleLive,
    SetMode(String),
    StopWatch,
    ClearOverlay,
    CycleMode,
    FallbackHydrogen,
    ApproveDryRun,
    DiscardDryRun,
    DismissNote,
    ReplyConfirm { confirm_id: String, approved: bool },
    SaveSettings(AppSettings),
    SaveKey { account: String, value: String },
    VerifyAndConfigureKey { vendor: String, value: String, base_url: Option<String> },
    SwitchVendor { vendor: String, model: Option<String>, base_url: Option<String> },
    RefreshModels { vendor: String, base_url: Option<String> },
    SetVoice(String),
    PreviewVoice(String),
    TestMic(bool),
    MemoryRefresh,
    MemoryPin { kind: String, id: i64, pinned: bool },
    MemoryUpdate { kind: String, id: i64, text: String },
    MemoryDelete { kind: String, id: i64 },
    MemoryClear,
    DemoStart,
    DemoStop { name: String, save: bool },
    DemoCancel,
    SkillRun { id: i64 },
    SkillExport { id: i64 },
    SkillImport { json: String },
    SkillDelete { id: i64 },
    MistakeRuleUpdate { id: i64, text: String },
    MistakeRuleDelete { id: i64 },
    SetConfirmBeforeSend(bool),
    SetSpokenReplies(bool),
    RefreshApps,
    PingProvider,
    Reconnect,
    Shutdown,
}

enum ControlReply {
    Checkpoints(Vec<serde_json::Value>),
    MemoryList {
        playbooks: Vec<serde_json::Value>,
        corrections: Vec<serde_json::Value>,
        mistake_rules: Vec<serde_json::Value>,
        skills: Vec<serde_json::Value>,
    },
    SkillExported(serde_json::Value),
    ActionNotice(String),
    VoiceSetDone {
        voice: String,
        error: Option<String>,
    },
    VoicePreviewDone {
        error: Option<String>,
        local_tts: Option<String>,
    },
    KeyVerified {
        ok: bool,
        message: String,
        vendor: Option<String>,
        recommended_provider: Option<String>,
        fast_provider: Option<String>,
        decider: Option<String>,
        live_provider: Option<String>,
        live_voice: Option<String>,
        models: Vec<String>,
        base_url: Option<String>,
    },
    ModelsListed {
        vendor: String,
        models: Vec<String>,
        base_url: Option<String>,
    },
    VendorSwitched {
        vendor: String,
        provider: String,
        fast_provider: String,
        decider: String,
        live_provider: String,
        live_voice: String,
        models: Vec<String>,
        base_url: Option<String>,
    },
    PingDone(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingConfirm {
    pub confirm_id: String,
    pub summary: String,
    pub countdown_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub role: String,
    pub text: String,
    pub is_final: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub connection: String,
    pub brain_note: Option<String>,
    pub billing_fallback_available: bool,
    pub active_model: String,
    pub voice_mode: String,
    pub available_models: Vec<String>,
    pub action_ticker: String,
    pub active_watch: Option<String>,
    pub recent_steps: Vec<String>,
    pub dry_run_pending: Option<String>,
    pub activity: String,
    pub live_on: bool,
    pub live_ready: bool,
    pub live_state: String,
    pub ptt_active: bool,
    pub mic_testing: bool,
    pub mic_level: f32,
    pub mic_error: Option<String>,
    pub answer: Option<String>,
    pub confirm: Option<PendingConfirm>,
    pub current_task: Option<TaskRecord>,
    pub history: Vec<TaskRecord>,
    pub transcripts: Vec<TranscriptLine>,
    pub running_apps: Vec<String>,
    pub input_devices: Vec<String>,
    pub settings: AppSettings,
    pub key_presence: std::collections::BTreeMap<String, bool>,
    pub key_status: Option<String>,
    pub ping_status: Option<String>,
    pub ghost_enabled: bool,
    pub xray_active: bool,
    pub checkpoints: Vec<serde_json::Value>,
    pub memory_playbooks: Vec<serde_json::Value>,
    pub memory_corrections: Vec<serde_json::Value>,
    pub memory_mistake_rules: Vec<serde_json::Value>,
    pub memory_skills: Vec<serde_json::Value>,
    pub demo_recording: bool,
    pub demo_step_count: usize,
    pub exported_skill_json: Option<serde_json::Value>,
    pub voice_previewing: Option<String>,
}

pub struct WorkerHandle {
    pub tx: Sender<UiAction>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl WorkerHandle {
    pub fn send(&self, action: UiAction) {
        let _ = self.tx.send(action);
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(UiAction::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn spawn_worker(on_snapshot: Box<dyn Fn(UiSnapshot) + Send + Sync>) -> WorkerHandle {
    let (tx, rx) = channel::<UiAction>();
    let handle = std::thread::Builder::new()
        .name("airfall-session-worker".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            run_worker(rx, on_snapshot);
            CoUninitialize();
        })
        .ok();
    WorkerHandle { tx, handle }
}

struct WorkerState {
    data: AppStateData,
    supervisor: BrainSupervisor,
    client: Option<Client<WsTransport>>,
    monitor: Option<Monitor>,
    overlay: Option<OverlayHandle>,
    player: Option<AudioPlayer>,
    tts: Option<SystemSpeech>,
    mic: Option<MicCapturer>,
    pre_live_audio: VecDeque<Vec<u8>>,
    connection: String,
    brain_note: Option<String>,
    activity: String,
    live_on: bool,
    live_ready: bool,
    ptt_active: bool,
    mic_testing: bool,
    mic_level: f32,
    mic_error: Option<String>,
    answer: Option<String>,
    confirm: Option<PendingConfirm>,
    current_task: Option<TaskRecord>,
    task_started: Option<Instant>,
    transcripts: VecDeque<TranscriptLine>,
    running_apps: Vec<String>,
    active_brain_url: String,
    key_status: Option<String>,
    ping_status: Option<String>,
    last_frame: Instant,
    last_state_sent: Instant,
    last_ui_push: Instant,
    needs_push: bool,
    target_binding: Option<TargetBinding>,
    dry_run_step_counter: u32,
    dry_run_pending: Option<String>,
    action_ticker: String,
    active_watch: Option<String>,
    recent_steps: Vec<String>,
    last_ext_hwnd: isize,
    _sidecar: Option<SidecarHandle>,
    sidecar_url: Option<String>,
    _udp_rx: Option<UdpReceiverHandle>,
    tracker_udp_addr: Option<String>,
    shell_token: Option<String>,
    checkpoints: Vec<serde_json::Value>,
    memory_playbooks: Vec<serde_json::Value>,
    memory_corrections: Vec<serde_json::Value>,
    memory_mistake_rules: Vec<serde_json::Value>,
    memory_skills: Vec<serde_json::Value>,
    demo_recording: bool,
    demo_step_count: usize,
    exported_skill_json: Option<serde_json::Value>,
    available_models: Vec<String>,
    voice_previewing: Option<String>,
    ctrl_tx: Sender<ControlReply>,
    on_snapshot: Arc<dyn Fn(UiSnapshot) + Send + Sync>,
}

fn short_model_name(spec: &str) -> String {
    let raw = spec.rsplit(':').next().unwrap_or(spec);
    raw.rsplit('/').next().unwrap_or(raw).trim().to_string()
}

fn has_billing_error(note: Option<&String>, provider: &str) -> bool {
    let Some(msg) = note else {
        return false;
    };
    let lower = msg.to_ascii_lowercase();
    let is_paid_model = provider.contains("gemini-4-neon") || provider.contains("gemini-4-carbon");
    (is_paid_model || lower.contains("gemini-4-neon") || lower.contains("gemini-4-carbon"))
        && (lower.contains("billing")
            || lower.contains("ai pro")
            || lower.contains("permission_denied")
            || lower.contains("http 402")
            || lower.contains("http 403")
            || lower.contains("paid"))
}

impl WorkerState {
    fn push_transcript(&mut self, role: &str, text: impl Into<String>) {
        let txt = text.into();
        if txt.trim().is_empty() {
            return;
        }
        if self.transcripts.len() >= 60 {
            self.transcripts.pop_front();
        }
        self.transcripts.push_back(TranscriptLine {
            role: role.to_string(),
            text: txt,
            is_final: true,
        });
    }

    fn snapshot(&self) -> UiSnapshot {
        let active_spec = if self.live_on {
            &self.data.settings.live_provider
        } else {
            &self.data.settings.provider
        };
        let live_state = if self.live_on && self.live_ready {
            "listening"
        } else if self.live_on {
            "connecting"
        } else {
            "idle"
        }
        .to_string();
        UiSnapshot {
            connection: self.connection.clone(),
            brain_note: self.brain_note.clone(),
            billing_fallback_available: has_billing_error(self.brain_note.as_ref(), &self.data.settings.provider),
            active_model: short_model_name(active_spec),
            voice_mode: state::voice_mode_for(&self.data.settings.active_vendor, &self.data.settings.live_provider).to_string(),
            available_models: self.available_models.clone(),
            action_ticker: self.action_ticker.clone(),
            active_watch: self.active_watch.clone(),
            recent_steps: self.recent_steps.clone(),
            dry_run_pending: self.dry_run_pending.clone(),
            activity: self.activity.clone(),
            live_on: self.live_on,
            live_ready: self.live_ready,
            live_state,
            ptt_active: self.ptt_active,
            mic_testing: self.mic_testing,
            mic_level: self.mic_level,
            mic_error: self.mic_error.clone(),
            answer: self.answer.clone(),
            confirm: self.confirm.clone(),
            current_task: self.current_task.clone(),
            history: self.data.history.clone(),
            transcripts: self.transcripts.iter().cloned().collect(),
            running_apps: self.running_apps.clone(),
            input_devices: win::audio::list_input_devices(),
            settings: self.data.settings.clone(),
            key_presence: secrets::key_presence(),
            key_status: self.key_status.clone(),
            ping_status: self.ping_status.clone(),
            ghost_enabled: win::ghost_worker::ENABLED.load(Ordering::SeqCst),
            xray_active: win::xray::active(),
            checkpoints: self.checkpoints.clone(),
            memory_playbooks: self.memory_playbooks.clone(),
            memory_corrections: self.memory_corrections.clone(),
            memory_mistake_rules: self.memory_mistake_rules.clone(),
            memory_skills: self.memory_skills.clone(),
            demo_recording: self.demo_recording,
            demo_step_count: self.demo_step_count,
            exported_skill_json: self.exported_skill_json.clone(),
            voice_previewing: self.voice_previewing.clone(),
        }
    }

    fn dispatch_memory_refresh(&self) {
        let brain_url = self.active_brain_url.clone();
        let tx = self.ctrl_tx.clone();
        std::thread::spawn(move || {
            if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                let _ = tx.send(ControlReply::Checkpoints(
                    val.get("rewind")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default(),
                ));
                let playbooks = val
                    .get("playbooks")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let corrections = val
                    .get("corrections")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mistake_rules = val
                    .get("mistake_rules")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let skills = val
                    .get("skills")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let _ = tx.send(ControlReply::MemoryList {
                    playbooks,
                    corrections,
                    mistake_rules,
                    skills,
                });
            }
        });
    }

    fn dispatch_pref_set(&self, key: &str, value: &str) {
        let brain_url = self.active_brain_url.clone();
        let k = key.to_string();
        let v = value.to_string();
        std::thread::spawn(move || {
            let _ = call_brain_control(
                &brain_url,
                serde_json::json!({"op": "pref_set", "key": k, "value": v}),
            );
        });
    }

    fn connect(&mut self) {
        self.client = None;
        self.live_on = false;
        self.live_ready = false;
        self.ptt_active = false;
        self.mic = None;
        self.confirm = None;
        self.connection = "connecting".into();
        self.active_brain_url = self.data.settings.brain_url.clone();
        self.needs_push = true;

        let s = &self.data.settings;
        win::set_cursor_speed(&s.cursor_speed);
        win::set_excluded_apps(&s.excluded_apps);
        if s.auto_start_brain {
            let keys = secrets::load_all_keys();
            match self.supervisor.ensure(
                &s.brain_url,
                &s.provider,
                &s.fast_provider,
                &s.decider,
                &s.live_provider,
                &s.live_voice,
                &s.stt,
                &s.language,
                &s.thinking_level,
                &s.live_media_resolution,
                s.live_silence_ms,
                !s.confirmations,
                self.sidecar_url.as_deref(),
                self.tracker_udp_addr.as_deref(),
                self.shell_token.as_deref(),
                &s.ollama_base_url,
                keys,
            ) {
                BrainOutcome::Started(url) => {
                    self.active_brain_url = url;
                    self.brain_note = None;
                }
                BrainOutcome::AlreadyRunning => {
                    self.brain_note = None;
                }
                BrainOutcome::Failed(msg) => {
                    self.connection = "unreachable".into();
                    self.brain_note = Some(msg);
                    self.needs_push = true;
                    return;
                }
            }
        }

        let scope = if let Some(app) = &s.private_app
            && !app.trim().is_empty()
        {
            match win::find_target(app) {
                Ok(binding) => {
                    self.target_binding = Some(binding);
                    CaptureScope::Private {
                        display: 1,
                        binding,
                        name: app.clone(),
                    }
                }
                Err(e) => {
                    self.target_binding = None;
                    self.brain_note = Some(format!("Target app '{app}' not open ({e}); using full screen."));
                    CaptureScope::FullScreen { display: 1 }
                }
            }
        } else {
            self.target_binding = None;
            CaptureScope::FullScreen { display: 1 }
        };

        let mode = wire_mode_from_ui(&s.mode);
        let backends = match win::backends(self.target_binding, mode == Mode::Background) {
            Ok(b) => b,
            Err(e) => {
                self.connection = "unreachable".into();
                self.brain_note = Some(e);
                self.needs_push = true;
                return;
            }
        };

        let mut cfg = ClientConfig::new(CLIENT_NAME);
        cfg.mode = mode;
        cfg.scope = scope;
        cfg.drive_consent = s.drive_consent;
        cfg.confirm = if s.confirmations {
            ConfirmPolicy::Deferred
        } else {
            ConfirmPolicy::Approve
        };
        cfg.confirmations = Some(s.confirmations);
        cfg.capabilities = ALL_CAPABILITIES.iter().map(|c| c.to_string()).collect();

        let mut expected_brain_proof = None;
        if let Some((nonce, app_proof, brain_proof)) = self.supervisor.owner_credentials() {
            cfg.owner_nonce = Some(nonce);
            cfg.owner_proof = Some(app_proof);
            expected_brain_proof = Some(brain_proof);
        }

        let target_url = self.active_brain_url.clone();
        let transport = match WsTransport::connect(&target_url, Duration::from_secs(5)) {
            Ok(t) => t,
            Err(e) => {
                self.connection = "unreachable".into();
                let msg = format!("Cannot reach brain at {target_url}: {e}");
                self.brain_note = Some(msg.clone());
                self.push_transcript("error", msg);
                self.needs_push = true;
                return;
            }
        };

        let mut client = Client::new(cfg, transport, backends);
        match client.start(Duration::from_secs(8)) {
            Ok(created) => {
                if let Some(expected) = expected_brain_proof {
                    let got = created.owner_proof.as_deref().unwrap_or("");
                    if !crypto::constant_time_eq(got, &expected) {
                        self.connection = "unreachable".into();
                        let msg = "Port 8765 answered with an untrusted brain proof.";
                        self.brain_note = Some(msg.into());
                        self.push_transcript("error", msg);
                        self.needs_push = true;
                        return;
                    }
                }
                self.connection = "connected".into();
                self.activity = "Idle".into();
                if let Some(ov) = &self.overlay {
                    ov.set_companion(CompanionMode::Idle, None, None, 0.0);
                    ov.set_draw_visible(s.draw_visible);
                }
                self.push_transcript("system", "Engine ready.");
                let _ = client.capture_once();
                self.last_frame = Instant::now();
                self.client = Some(client);
                let cbs_val = if self.data.settings.confirm_before_send { "true" } else { "false" };
                self.dispatch_pref_set("confirm_before_send", cbs_val);
                self.dispatch_memory_refresh();
                self.needs_push = true;
            }
            Err(e) => {
                self.connection = "unreachable".into();
                let msg = format!("Session handshake failed: {e}");
                self.brain_note = Some(msg.clone());
                self.push_transcript("error", msg);
                self.needs_push = true;
            }
        }
    }

    fn set_ptt(&mut self, down: bool) {
        if self.live_on || self.ptt_active == down {
            return;
        }
        if down {
            if let Some(p) = &self.player {
                p.clear();
            }
            if let Some(t) = &self.tts {
                t.stop();
            }
            let mic_dev = self.data.settings.mic_device.trim().to_string();
            let dev_opt = (!mic_dev.is_empty()).then_some(mic_dev.as_str());
            match MicCapturer::start_with_device(dev_opt) {
                Ok(mic) => {
                    let _ = win::system_audio::duck_other_sessions(0.12);
                    self.mic = Some(mic);
                    self.ptt_active = true;
                    self.activity = "Listening".into();
                    if let Some(ov) = &self.overlay {
                        ov.set_companion(CompanionMode::Listening, None, None, 0.15);
                    }
                    self.needs_push = true;
                }
                Err(e) => {
                    self.brain_note = Some(e);
                    self.needs_push = true;
                }
            }
        } else {
            self.ptt_active = false;
            self.mic_level = 0.0;
            let _ = win::system_audio::restore_ducked_sessions();
            if let Some(mic) = self.mic.take() {
                for chunk in mic.drain() {
                    if let Some(c) = &mut self.client {
                        let _ = c.send_audio_in(&chunk.pcm16);
                    }
                }
            }
            if let Some(c) = &mut self.client {
                let _ = c.send_audio_end();
            }
            self.activity = "Thinking".into();
            if let Some(ov) = &self.overlay {
                ov.set_companion(CompanionMode::Thinking, None, None, 0.0);
            }
            self.needs_push = true;
        }
    }

    fn set_mode(&mut self, raw_mode: &str) {
        win::skills::cancel();
        win::ghost_worker::ENABLED.store(false, Ordering::SeqCst);
        win::ghost_worker::stop();
        win::xray::clear();
        let norm = state::normalize_ui_mode(raw_mode);
        self.data.settings.mode = norm.into();
        if matches!(norm, "drive" | "guide" | "watch") {
            self.data.settings.drive_consent = true;
        }
        let _ = state::save_state(&self.data);
        let wire_mode = wire_mode_from_ui(norm);
        if let Some(c) = &mut self.client {
            c.set_mode_local(wire_mode, self.data.settings.drive_consent);
        }
        let brain_url = self.active_brain_url.clone();
        let mode_wire = wire_mode_str(wire_mode).to_string();
        let ui_mode = norm.to_string();
        let consent = self.data.settings.drive_consent;
        std::thread::spawn(move || {
            let _ = call_brain_control(
                &brain_url,
                serde_json::json!({
                    "op": "mode_set",
                    "mode": mode_wire,
                    "ui_mode": ui_mode,
                    "drive_consent": consent,
                }),
            );
        });
        self.needs_push = false;
        (self.on_snapshot)(self.snapshot());
    }

    fn set_mic_testing(&mut self, start: bool) {
        if self.live_on || self.ptt_active {
            self.mic_testing = false;
            self.needs_push = true;
            return;
        }
        if !start {
            self.mic_testing = false;
            if let Some(mic) = &self.mic {
                mic.abort();
            }
            self.mic = None;
            self.pre_live_audio.clear();
            self.mic_level = 0.0;
            self.needs_push = true;
            return;
        }
        if let Some(old) = self.mic.take() {
            old.abort();
        }
        let mic_dev = self.data.settings.mic_device.trim().to_string();
        let dev_opt = (!mic_dev.is_empty()).then_some(mic_dev.as_str());
        match MicCapturer::start_with_device(dev_opt) {
            Ok(mic) => {
                self.mic = Some(mic);
                self.mic_testing = true;
                self.mic_error = None;
                self.brain_note = None;
            }
            Err(e) => {
                self.mic_testing = false;
                self.mic_level = 0.0;
                self.mic_error = Some(e.clone());
                self.brain_note = Some(e);
            }
        }
        self.needs_push = true;
    }

    fn set_mic_active(&mut self, want_on: bool) {
        if self.live_on == want_on {
            return;
        }
        if !want_on {
            self.live_on = false;
            self.live_ready = false;
            self.mic_testing = false;
            if let Some(mic) = &self.mic {
                mic.abort();
            }
            self.mic = None;
            self.pre_live_audio.clear();
            self.mic_level = 0.0;
            let _ = win::system_audio::restore_ducked_sessions();
            if let Some(p) = &self.player {
                p.clear();
            }
            if let Some(c) = &mut self.client {
                let _ = c.send_live_stop();
            }
            self.activity = "Idle".into();
            if let Some(ov) = &self.overlay {
                ov.set_companion(CompanionMode::Idle, None, None, 0.0);
            }
            self.needs_push = true;
            return;
        }
        if self.client.is_none() {
            let msg = "Connect to the brain before starting Live voice.";
            self.brain_note = Some(msg.into());
            self.push_transcript("error", msg);
            self.needs_push = false;
            (self.on_snapshot)(self.snapshot());
            return;
        }
        let active_v = state::normalize_vendor(&self.data.settings.active_vendor);
        if let Some(req_env) = state::vendor_key_env(active_v)
            && secrets::read_key(req_env).is_none()
        {
            let msg = format!("Missing API key ({req_env}) — paste your key in Voice & Models or click 'Get a free key in 60s'.");
            self.live_on = false;
            self.live_ready = false;
            self.activity = "Idle".into();
            self.brain_note = Some("Add an API key (or switch to Local Ollama) in Voice & Models to start.".into());
            self.key_status = Some("API key required.".into());
            self.push_transcript("error", msg);
            self.needs_push = false;
            (self.on_snapshot)(self.snapshot());
            return;
        }
        let voice_mode = state::voice_mode_for(active_v, &self.data.settings.live_provider);
        let connect_msg = if voice_mode == "local_bridge" {
            "Microphone capturing — starting Local Voice Bridge..."
        } else if active_v == "openai" {
            "Microphone capturing — connecting OpenAI Realtime..."
        } else {
            "Microphone capturing — connecting Gemini Live..."
        };
        if self.mic_testing {
            if let Some(old) = self.mic.take() {
                old.abort();
            }
            self.mic_testing = false;
        }
        if self.mic.is_none() {
            let mic_dev = self.data.settings.mic_device.trim().to_string();
            let dev_opt = (!mic_dev.is_empty()).then_some(mic_dev.as_str());
            match MicCapturer::start_with_device(dev_opt) {
                Ok(mic) => {
                    let _ = win::system_audio::duck_other_sessions(0.12);
                    self.mic = Some(mic);
                    self.mic_error = None;
                    self.pre_live_audio.clear();
                    self.push_transcript("system", connect_msg);
                }
                Err(e) => {
                    self.live_on = false;
                    self.live_ready = false;
                    self.mic_level = 0.0;
                    self.mic_error = Some(e.clone());
                    self.brain_note = Some(e.clone());
                    self.push_transcript("error", e);
                    self.needs_push = false;
                    (self.on_snapshot)(self.snapshot());
                    return;
                }
            }
        }
        let live_spec = self.data.settings.live_provider.clone();
        if let Some(c) = &mut self.client
            && let Err(e) = c.send_live_start(Some(live_spec), Some(true))
        {
            if let Some(mic) = &self.mic {
                mic.abort();
            }
            self.mic = None;
            self.brain_note = Some(e.clone());
            self.push_transcript("error", e);
            self.needs_push = false;
            (self.on_snapshot)(self.snapshot());
            return;
        }
        self.live_on = true;
        self.live_ready = false;
        self.brain_note = None;
        self.activity = "Connecting".into();
        self.action_ticker = if voice_mode == "local_bridge" {
            "Starting Local Voice Bridge...".into()
        } else if active_v == "openai" {
            "Connecting to OpenAI Realtime...".into()
        } else {
            "Connecting to Gemini Live...".into()
        };
        if let Some(ov) = &self.overlay {
            ov.set_companion(CompanionMode::Thinking, None, None, 0.05);
        }
        self.needs_push = false;
        (self.on_snapshot)(self.snapshot());
    }

    fn toggle_live(&mut self) {
        self.set_mic_active(!self.live_on);
    }

    fn stop_all(&mut self) {
        win::ghost_worker::stop();
        win::ghost_worker::ENABLED.store(false, Ordering::SeqCst);
        EMERGENCY_STOP.store(false, Ordering::SeqCst);
        win::skills::cancel();
        win::xray::clear();
        win::lasso::abort();
        win::input::force_release_modifiers();
        win::speech_stt::abort();
        win::recorder::abort_if_recording();
        self.demo_recording = false;
        self.demo_step_count = 0;
        if let Some(mic) = &self.mic {
            mic.abort();
        }
        self.mic = None;
        self.pre_live_audio.clear();
        self.mic_testing = false;
        self.ptt_active = false;
        self.live_on = false;
        self.live_ready = false;
        self.mic_level = 0.0;
        if let Some(p) = &self.player {
            p.clear();
        }
        if let Some(t) = &self.tts {
            t.stop();
        }
        if let Some(ov) = &self.overlay {
            ov.clear_shapes();
            ov.set_companion(CompanionMode::Idle, None, None, 0.0);
        }
        if let Some(c) = &mut self.client {
            let _ = c.abort_queued();
            let _ = c.send_live_stop();
            let _ = c.send_draw_event("cleared", Some("user"));
        }
        let brain_url = self.active_brain_url.clone();
        std::thread::spawn(move || {
            let _ = call_brain_control(&brain_url, serde_json::json!({"op": "abort_all"}));
        });
        self.brain_note = None;
        self.confirm = None;
        self.dry_run_pending = None;
        self.active_watch = None;
        self.action_ticker.clear();
        self.activity = "Idle".into();
        self.push_transcript("system", "Stopped.");
        self.needs_push = false;
        (self.on_snapshot)(self.snapshot());
    }

    fn handle_brain_events(&mut self) {
        let Some(c) = &mut self.client else {
            return;
        };
        let events = c.drain_events();
        let voice_chunks = c.drain_voice_out();
        let draws = c.drain_draw_lines();
        let latest_map = c.latest_mapping();

        for chunk in voice_chunks {
            if let Some(p) = &self.player {
                p.push_pcm16_24k(&chunk);
            }
        }

        for (cmd, mapping) in draws {
            let verb = cmd
                .line
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if verb == "clear" {
                if let Some(ov) = &self.overlay {
                    ov.clear_shapes();
                }
                continue;
            }
            let rest = cmd
                .line
                .split_once(char::is_whitespace)
                .map(|(_, r)| r.trim())
                .unwrap_or("");
            let el_rect = cmd.element.as_ref().and_then(|er| {
                self.client
                    .as_ref()
                    .and_then(|cl| cl.resolve_element_rect(&er.table, er.n))
            });
            if let Some(shape) = parse_draw_command(&verb, rest, el_rect, mapping.as_ref().or(latest_map.as_ref()))
                && let Some(ov) = &self.overlay
            {
                ov.add_shape(shape);
            }
        }

        for ev in events {
            self.needs_push = true;
            match ev {
                BrainEvent::Label(l) => {
                    self.activity = l.label.clone();
                    if l.label.starts_with("Compiled skill")
                        || l.label.starts_with("Ghost ·")
                        || l.label.starts_with("Repairing")
                        || l.label.starts_with("Looking for ")
                    {
                        self.recent_steps.clear();
                        self.action_ticker = l.label.clone();
                    } else if l.label.contains('›') {
                        self.action_ticker = l.label.clone();
                        self.recent_steps = l
                            .label
                            .split('›')
                            .map(|p| p.trim().to_string())
                            .filter(|p| !p.is_empty())
                            .collect();
                        if self.recent_steps.len() > 6 {
                            let drop_n = self.recent_steps.len() - 6;
                            self.recent_steps.drain(0..drop_n);
                        }
                    } else if matches!(
                        l.label.as_str(),
                        "Thinking"
                            | "Thinking..."
                            | "Reading screen..."
                            | "Focusing window..."
                            | "Clicking target..."
                            | "Connecting to Gemini Live..."
                    ) {
                        self.action_ticker = if l.label == "Thinking" {
                            "Thinking...".into()
                        } else {
                            l.label.clone()
                        };
                    } else if matches!(l.label.as_str(), "Listening" | "Idle" | "Done" | "Paused")
                        && self.current_task.as_ref().is_none_or(|t| !matches!(t.state.as_str(), "active" | "queued"))
                    {
                        self.action_ticker.clear();
                    }
                    if let Some(ov) = &self.overlay {
                        let mode = if l.label.contains('›') {
                            CompanionMode::Working
                        } else {
                            match l.label.as_str() {
                                "Listening" => {
                                    if self.live_on {
                                        CompanionMode::Live
                                    } else {
                                        CompanionMode::Idle
                                    }
                                }
                                "Thinking" | "Thinking..." | "Connecting to Gemini Live..." => CompanionMode::Thinking,
                                "Working" | "Reading screen..." | "Focusing window..." | "Clicking target..." => {
                                    CompanionMode::Working
                                }
                                "Paused" => CompanionMode::Paused,
                                "Error" => CompanionMode::Error,
                                "Done" => CompanionMode::Done,
                                _ => CompanionMode::Idle,
                            }
                        };
                        ov.set_companion(mode, None, None, self.mic_level);
                    }
                }
                BrainEvent::Say(s) => {
                    if s.text.starts_with("Lookup cancelled.") || s.text.starts_with("Lookup timed out.") {
                        if self.confirm.as_ref().is_some_and(|c| c.confirm_id.starts_with("reference_")) {
                            self.confirm = None;
                        }
                    }
                    if s.text.starts_with("Restored ")
                        || s.text.ends_with("Rewind available")
                        || s.text.starts_with("Compiled skill")
                        || s.text.starts_with("Skill repaired")
                    {
                        self.dispatch_memory_refresh();
                    }
                    self.answer = Some(s.text.clone());
                    self.push_transcript("agent", &s.text);
                    if self.activity == "Thinking" || self.action_ticker == "Thinking" {
                        self.activity = if self.live_on { "Listening".into() } else { "Idle".into() };
                        self.action_ticker.clear();
                    }
                    if let Some(ov) = &self.overlay {
                        let bubble: String = if s.text.chars().count() > 160 {
                            let head: String = s.text.chars().take(157).collect();
                            format!("{head}...")
                        } else {
                            s.text.clone()
                        };
                        ov.show_bubble(bubble, Duration::from_secs(8));
                    }
                    if self.data.settings.spoken_replies && !self.live_on
                        && let Some(tts) = &self.tts
                    {
                        tts.speak(&s.text);
                    }
                }
                BrainEvent::ConfirmRequest(r) => {
                    self.confirm = Some(PendingConfirm {
                        confirm_id: r.confirm_id,
                        summary: r.summary,
                        countdown_s: r.countdown_s,
                    });
                }
                BrainEvent::SafetyStarted(s) => {
                    if let Some(t) = s.target
                        && let Some(ov) = &self.overlay
                    {
                        let (sx, sy) = freefall_windows::win::overlay::map_point(t.x, t.y, latest_map.as_ref());
                        ov.set_companion(CompanionMode::Working, Some(sx), Some(sy), 0.0);
                    }
                }
                BrainEvent::Commands(batch) => {
                    let is_dry = matches!(self.data.settings.mode.as_str(), "dry-run" | "dry_run");
                    for cmd in batch.cmds {
                        let ticker = describe_command_ticker(&cmd.line);
                        self.action_ticker = ticker.clone();
                        if !ticker.is_empty() && self.recent_steps.last().map(String::as_str) != Some(ticker.as_str()) {
                            self.recent_steps.push(ticker);
                            if self.recent_steps.len() > 6 {
                                self.recent_steps.remove(0);
                            }
                        }
                        let lower_cmd = cmd.line.trim().to_ascii_lowercase();
                        if !is_dry
                            && (lower_cmd.starts_with("click ") || lower_cmd.starts_with("double "))
                            && let Some(t) = cmd.target.as_ref()
                            && let Some(ov) = &self.overlay
                        {
                            let (sx, sy) = map_point(t.x, t.y, latest_map.as_ref());
                            ov.add_shape(OverlayShape::ClickRipple {
                                id: Some("click_ripple".into()),
                                x: sx,
                                y: sy,
                                color: [0.96, 0.62, 0.04, 0.92],
                                expires_at: Some(Instant::now() + Duration::from_millis(320)),
                                created_at: Instant::now(),
                            });
                        }
                        if is_dry {
                            self.dry_run_step_counter += 1;
                            if let Some(ov) = &self.overlay
                                && let Some(preview_shape) = dry_run_preview_shape(
                                    self.dry_run_step_counter,
                                    &cmd.line,
                                    cmd.target.as_ref(),
                                    latest_map.as_ref(),
                                )
                            {
                                ov.add_shape(preview_shape);
                            }
                        }
                        if let Some(task) = &mut self.current_task {
                            task.steps.push(StepRecord {
                                id: cmd.cmd_id,
                                line: cmd.line,
                                status: "active".into(),
                                ok: true,
                                via: String::new(),
                                total_ms: None,
                            });
                        }
                    }
                }
                BrainEvent::ClockReport(cr) => {
                    let sum = [cr.obs, cr.net, cr.inf, cr.line, cr.disp, cr.app, cr.fb]
                        .into_iter()
                        .flatten()
                        .sum::<f64>();
                    if let Some(task) = &mut self.current_task
                        && let Some(step) = task.steps.iter_mut().find(|s| s.id == cr.cmd_id)
                    {
                        step.status = "done".into();
                        step.total_ms = Some(sum.round());
                    }
                }
                BrainEvent::TaskUpdated(t) => {
                    let id = t.task_id.to_string();
                    let finished = matches!(t.state.as_str(), "done" | "stopped");
                    if self.current_task.as_ref().is_some_and(|cur| cur.id == id) {
                        if let Some(cur) = &mut self.current_task {
                            cur.state = t.state.clone();
                            cur.title = t.title.clone();
                            if let Some(st) = self.task_started {
                                cur.duration_s = (st.elapsed().as_secs_f64() * 10.0).round() / 10.0;
                            }
                            if finished {
                                if matches!(self.data.settings.mode.as_str(), "dry-run" | "dry_run")
                                    && t.state == "done"
                                    && !cur.steps.is_empty()
                                {
                                    self.dry_run_pending = Some(cur.title.clone());
                                }
                                let rec = cur.clone();
                                self.data.history.insert(0, rec);
                                if self.data.history.len() > 200 {
                                    self.data.history.truncate(200);
                                }
                                let _ = state::save_state(&self.data);
                            }
                        }
                        if finished {
                            self.confirm = None;
                            if t.state == "done" {
                                self.action_ticker = "Done".into();
                            } else {
                                self.action_ticker.clear();
                            }
                        }
                    } else {
                        self.task_started = Some(Instant::now());
                        self.dry_run_step_counter = 0;
                        self.dry_run_pending = None;
                        self.recent_steps.clear();
                        self.current_task = Some(TaskRecord {
                            id,
                            title: t.title,
                            state: t.state,
                            mode: self.data.settings.mode.clone(),
                            duration_s: 0.0,
                            steps: Vec::new(),
                        });
                    }
                }
                BrainEvent::LiveState(ls) => {
                    self.live_on = ls.on;
                    self.live_ready = ls.on;
                    if ls.on {
                        let v = state::normalize_vendor(&self.data.settings.active_vendor);
                        let ready_msg = if state::voice_mode_for(v, &self.data.settings.live_provider) == "local_bridge" {
                            "Local Voice Bridge connected — listening."
                        } else if v == "openai" {
                            "OpenAI Realtime connected — listening."
                        } else {
                            "Gemini Live connected — listening."
                        };
                        self.push_transcript("system", ready_msg);
                        self.activity = "Listening".into();
                        if matches!(
                            self.action_ticker.as_str(),
                            "Connecting to Gemini Live..." | "Connecting to OpenAI Realtime..." | "Starting Local Voice Bridge..."
                        ) {
                            self.action_ticker.clear();
                        }
                        if let Some(ov) = &self.overlay {
                            ov.set_companion(CompanionMode::Live, None, None, 0.1);
                        }
                        if ls.error.is_none() {
                            self.brain_note = None;
                        }
                        if self.mic.is_none() {
                            let mic_dev = self.data.settings.mic_device.trim().to_string();
                            let dev_opt = (!mic_dev.is_empty()).then_some(mic_dev.as_str());
                            match MicCapturer::start_with_device(dev_opt) {
                                Ok(mic) => {
                                    self.mic = Some(mic);
                                    self.mic_error = None;
                                }
                                Err(e) => {
                                    self.live_on = false;
                                    self.live_ready = false;
                                    self.pre_live_audio.clear();
                                    self.mic_error = Some(e.clone());
                                    self.brain_note = Some(e);
                                    if let Some(c) = &mut self.client {
                                        let _ = c.send_live_stop();
                                    }
                                }
                            }
                        }
                        if self.live_ready && !self.pre_live_audio.is_empty()
                            && let Some(c) = &mut self.client
                        {
                            while let Some(pcm) = self.pre_live_audio.pop_front() {
                                let _ = c.send_audio_in(&pcm);
                            }
                        }
                    } else {
                        if let Some(mic) = &self.mic {
                            mic.abort();
                        }
                        self.mic = None;
                        self.pre_live_audio.clear();
                        self.mic_level = 0.0;
                        if matches!(self.activity.as_str(), "Listening" | "Thinking") {
                            self.activity = "Idle".into();
                        }
                    }
                    if let Some(err) = ls.error {
                        self.live_on = false;
                        self.live_ready = false;
                        self.brain_note = Some(err.clone());
                        self.push_transcript("error", format!("Live error: {err}"));
                    }
                }
                BrainEvent::LiveTranscript(lt) => {
                    self.brain_note = None;
                    let role = match lt.role {
                        freefall_client_core::protocol::brain::Speaker::User => "user",
                        freefall_client_core::protocol::brain::Speaker::Agent => "agent",
                    }
                    .to_string();
                    if role == "agent" && (self.activity == "Thinking" || self.action_ticker == "Thinking") {
                        self.activity = if self.live_on { "Listening".into() } else { "Idle".into() };
                        self.action_ticker.clear();
                    }
                    let is_final = lt.is_final.unwrap_or(false);
                    if role == "agent"
                        && is_final
                        && self.live_on
                        && state::voice_mode_for(&self.data.settings.active_vendor, &self.data.settings.live_provider) == "local_bridge"
                        && let Some(t) = &self.tts
                    {
                        t.speak(&lt.text);
                    }
                    if let Some(last) = self.transcripts.back_mut()
                        && !last.is_final
                        && last.role == role
                    {
                        last.text = lt.text;
                        last.is_final = is_final;
                    } else {
                        if self.transcripts.len() >= 60 {
                            self.transcripts.pop_front();
                        }
                        self.transcripts.push_back(TranscriptLine {
                            role,
                            text: lt.text,
                            is_final,
                        });
                    }
                }
                BrainEvent::LiveActivity(la) => {
                    if la.interrupted == Some(true)
                        && let Some(p) = &self.player
                    {
                        p.clear();
                    }
                }
                BrainEvent::InkDraw(ink) => {
                    let ink_id = ink.params.get("id").and_then(|v| v.as_str());
                    let ink_kind = ink.params.get("kind").and_then(|v| v.as_str());
                    if matches!(ink.shape, freefall_client_core::protocol::brain::InkShape::Clear) {
                        if ink_id.is_none() || ink_id == Some("live_watch") {
                            self.active_watch = None;
                        }
                        if let Some(ov) = &self.overlay {
                            if let Some(target_id) = ink_id {
                                ov.clear_shape_by_id(target_id);
                            } else {
                                ov.clear_shapes();
                            }
                        }
                    } else {
                        if ink_id == Some("live_watch") || ink_kind == Some("callout") {
                            self.active_watch = ink
                                .params
                                .get("text")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .or_else(|| (ink_id == Some("live_watch")).then(|| "Watching screen".to_string()));
                        }
                        if let Some(ov) = &self.overlay
                            && let Some(s) = ink_to_shape(&ink, latest_map.as_ref())
                        {
                            ov.add_shape(s);
                        }
                    }
                }
                BrainEvent::Error(e) => {
                    self.brain_note = Some(e.message.clone());
                    self.push_transcript("error", &e.message);
                    if self.activity == "Thinking" || self.action_ticker == "Thinking" {
                        self.activity = if self.live_on { "Listening".into() } else { "Idle".into() };
                        self.action_ticker.clear();
                    }
                }
                _ => {}
            }
        }
    }
}

fn describe_command_ticker(line: &str) -> String {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = trimmed.split_once(char::is_whitespace).map(|x| x.1.trim()) {
        if lower.starts_with("open ") {
            return format!("Opening {}", rest.trim_matches('"'));
        }
        if lower.starts_with("focus ") {
            return format!("Focusing {}", rest.trim_matches('"'));
        }
        if lower.starts_with("type ") {
            return "Typing text".into();
        }
        if lower.starts_with("press ") {
            return format!("Shortcut {}", rest);
        }
        if lower.starts_with("click ") || lower.starts_with("double ") {
            return "Clicking target".into();
        }
        if lower.starts_with("circle ") || lower.starts_with("box ") || lower.starts_with("arrow ") {
            return "Drawing overlay".into();
        }
    }
    trimmed.chars().take(48).collect()
}

fn dry_run_preview_shape(
    step_num: u32,
    line: &str,
    target: Option<&freefall_client_core::protocol::Target>,
    mapping: Option<&freefall_client_core::plan::Mapping>,
) -> Option<OverlayShape> {
    let (sx, sy) = if let Some(t) = target {
        map_point(t.x, t.y, mapping)
    } else {
        return None;
    };
    let short_lbl: String = line.chars().take(28).collect();
    Some(OverlayShape::Step {
        id: Some(format!("dry_{step_num}")),
        k: step_num,
        x: sx,
        y: sy,
        label: Some(short_lbl),
        color: [0.96, 0.62, 0.04, 0.96],
        expires_at: Some(Instant::now() + Duration::from_secs(60)),
        created_at: Instant::now(),
    })
}

fn ink_to_shape(
    ink: &freefall_client_core::protocol::brain::InkDraw,
    mapping: Option<&freefall_client_core::plan::Mapping>,
) -> Option<OverlayShape> {
    use freefall_client_core::protocol::brain::InkShape;
    let now = Instant::now();
    let col = ink
        .color
        .as_deref()
        .map(|c| parse_color(c, [0.13, 0.77, 0.37, 0.96]))
        .unwrap_or([0.13, 0.77, 0.37, 0.96]);
    let exp = match ink.ttl_ms {
        Some(0) => None,
        ttl => Some(now + Duration::from_millis(ttl.unwrap_or(14_000).min(86_400_000))),
    };
    let num = |k: &str| ink.params.get(k).and_then(|v| v.as_f64());
    let str_param = |k: &str| ink.params.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let unit = ink.params.get("unit").and_then(|v| v.as_str());
    let shape_id = str_param("id");
    let kind = ink.params.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let sx = mapping.filter(|m| m.frame[0] > 0).map(|m| (m.region[2] / m.frame[0] as f64) as f32).unwrap_or(1.0);
    let sy = mapping.filter(|m| m.frame[1] > 0).map(|m| (m.region[3] / m.frame[1] as f64) as f32).unwrap_or(1.0);

    if kind == "callout" {
        let (x, y) = map_coord(num("x")?, num("y")?, unit, mapping);
        let text = str_param("text")?;
        let eyebrow = str_param("eyebrow");
        let bg_color = str_param("bg_color")
            .map(|c| parse_color(&c, [0.05, 0.06, 0.09, 0.96]))
            .unwrap_or([0.05, 0.06, 0.09, 0.96]);
        let text_color = str_param("text_color")
            .map(|c| parse_color(&c, [0.98, 0.80, 0.08, 0.98]))
            .unwrap_or([0.98, 0.80, 0.08, 0.98]);
        return Some(OverlayShape::Callout {
            id: shape_id,
            eyebrow,
            x,
            y,
            text,
            bg_color,
            text_color,
            border_color: col,
            expires_at: exp,
            created_at: now,
            updated_at: now,
        });
    }
    if kind == "beacon" {
        let (x, y) = map_coord(num("x")?, num("y")?, unit, mapping);
        let state = str_param("state").unwrap_or_else(|| "acting".into());
        return Some(OverlayShape::ActionBeacon {
            id: shape_id,
            x,
            y,
            state,
            color: col,
            expires_at: exp,
            created_at: now,
        });
    }
    if kind == "brackets" {
        let (x, y) = map_coord(num("x")?, num("y")?, unit, mapping);
        return Some(OverlayShape::Brackets {
            id: shape_id,
            x,
            y,
            w: (num("w").unwrap_or(80.0) as f32 * sx).max(16.0),
            h: (num("h").unwrap_or(40.0) as f32 * sy).max(16.0),
            label: str_param("label"),
            color: col,
            expires_at: exp,
            created_at: now,
        });
    }
    if kind == "reticle" {
        let (cx, cy) = map_coord(num("x")?, num("y")?, unit, mapping);
        return Some(OverlayShape::Reticle {
            id: shape_id,
            cx,
            cy,
            r: (num("r").unwrap_or(20.0) as f32 * sx).max(8.0),
            color: col,
            expires_at: exp,
            created_at: now,
        });
    }

    let label = str_param("label");
    match ink.shape {
        InkShape::Circle => {
            let (cx, cy) = map_coord(num("x")?, num("y")?, unit, mapping);
            Some(OverlayShape::Circle {
                fill: num("fill").unwrap_or(0.0).clamp(0., 1.) as f32,
                id: shape_id,
                cx,
                cy,
                r: (num("r").unwrap_or(28.0) as f32 * sx).max(8.0),
                label,
                color: col,
                expires_at: exp,
                created_at: now,
            })
        }
        InkShape::Rect => {
            let (x, y) = map_coord(num("x")?, num("y")?, unit, mapping);
            Some(OverlayShape::Box {
                fill: num("fill").unwrap_or(0.0).clamp(0., 1.) as f32,
                id: shape_id,
                x,
                y,
                w: (num("w").unwrap_or(80.0) as f32 * sx).max(8.0),
                h: (num("h").unwrap_or(40.0) as f32 * sy).max(8.0),
                label,
                color: col,
                expires_at: exp,
                created_at: now,
            })
        }
        InkShape::Arrow => {
            let (x1, y1) = map_coord(num("x1")?, num("y1")?, unit, mapping);
            let (x2, y2) = map_coord(num("x2")?, num("y2")?, unit, mapping);
            Some(OverlayShape::Arrow {
                id: shape_id,
                x1,
                y1,
                x2,
                y2,
                label,
                color: col,
                expires_at: exp,
                created_at: now,
            })
        }
        InkShape::Line => {
            let (x1, y1) = map_coord(num("x1")?, num("y1")?, unit, mapping);
            let (x2, y2) = map_coord(num("x2")?, num("y2")?, unit, mapping);
            Some(OverlayShape::Line {
                id: shape_id,
                x1,
                y1,
                x2,
                y2,
                color: col,
                expires_at: exp,
                created_at: now,
            })
        }
        InkShape::Text => {
            let (x, y) = map_coord(num("x")?, num("y")?, unit, mapping);
            let text = str_param("text")?;
            Some(OverlayShape::Label {
                id: shape_id,
                x,
                y,
                text,
                color: col,
                expires_at: exp,
                created_at: now,
            })
        }
        InkShape::Clear => None,
    }
}

fn call_brain_control(brain_url: &str, mut req: serde_json::Value) -> Result<serde_json::Value, String> {
    let port = BrainSupervisor::parse_local_port(brain_url).map(|(_, p)| p).unwrap_or(8765);
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| "Cannot resolve USERPROFILE for brain control".to_string())?;
    let ctrl_path = home.join(".freefall").join(format!("control-{port}.json"));
    let raw = std::fs::read_to_string(&ctrl_path).map_err(|e| format!("control info unavailable: {e}"))?;
    let info: serde_json::Value = serde_json::from_str(&raw).map_err(|e| format!("bad control json: {e}"))?;
    let ctrl_port = info.get("port").and_then(|v| v.as_u64()).ok_or("missing control port")? as u16;
    let token = info
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or("missing control token")?
        .to_string();

    let op_name = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let is_skill = op_name == "skill_run";
    let is_long_op = matches!(
        op_name,
        "voice_set" | "voice_preview" | "verify_api_key" | "list_models" | "switch_vendor"
    );
    if let Some(obj) = req.as_object_mut() {
        obj.insert("token".into(), serde_json::Value::String(token));
    }

    let addr = SocketAddr::from(([127, 0, 0, 1], ctrl_port));
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).map_err(|e| format!("control connect: {e}"))?;
    let rw_timeout = if is_skill {
        Duration::from_secs(120)
    } else if is_long_op {
        Duration::from_secs(12)
    } else {
        Duration::from_secs(4)
    };
    let _ = stream.set_read_timeout(Some(rw_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let mut payload = serde_json::to_vec(&req).map_err(|e| format!("serialize control req: {e}"))?;
    payload.push(b'\n');
    stream.write_all(&payload).map_err(|e| format!("control write: {e}"))?;
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| format!("control read: {e}"))?;
    let resp: serde_json::Value = serde_json::from_str(line.trim()).map_err(|e| format!("bad control reply: {e}"))?;
    if let Some(err) = resp.get("error").and_then(|v| v.as_str()) {
        return Err(err.to_string());
    }
    if resp.get("offline").and_then(|v| v.as_bool()) == Some(true) {
        return Err("Brain session is offline".into());
    }
    Ok(resp.get("value").cloned().unwrap_or(serde_json::Value::Null))
}

fn run_ping(settings: &AppSettings) -> String {
    let Some(py) = BrainSupervisor::find_python() else {
        return "Bundled Python not found.".into();
    };
    let keys = secrets::load_all_keys();
    let mut cmd = Command::new(&py);
    cmd.args(["-I", "-B", "-m", "freefall.cli", "doctor", "--ping", "--ping-spec", &settings.provider])
        .creation_flags(CREATE_NO_WINDOW);
    for (k, v) in keys {
        cmd.env(k, v);
    }
    match cmd.output() {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if line.contains(&settings.provider) && (line.contains("ok") || line.contains("FAIL") || line.contains("error")) {
                    return line.trim().to_string();
                }
            }
            if out.status.success() {
                "Ping succeeded.".into()
            } else {
                let err = String::from_utf8_lossy(&out.stderr);
                format!("Ping failed: {}", err.trim())
            }
        }
        Err(e) => format!("Ping error: {e}"),
    }
}

fn run_worker(rx: Receiver<UiAction>, on_snapshot: Box<dyn Fn(UiSnapshot) + Send + Sync>) {
    let on_snapshot: Arc<dyn Fn(UiSnapshot) + Send + Sync> = Arc::from(on_snapshot);
    let data = state::load_state();
    win::open::warm_app_index_async();
    let monitor = Monitor::start().ok();
    Monitor::register_abort_callback(Arc::new(|| {
        trigger_emergency_stop();
    }));
    if let Some(m) = &monitor {
        let (vk, ctrl, alt, shift) = state::ptt_vk_and_mods(&data.settings.ptt_shortcut);
        m.configure_ptt(data.settings.ptt_enabled, vk, ctrl, alt, shift);
    }
    let overlay = start_overlay().ok();
    let shell_token = crypto::random_hex(24).ok();
    let sidecar = shell_token.as_ref().and_then(|t| start_sidecar(t.clone()).ok());
    let sidecar_url = sidecar.as_ref().map(|s| s.url.clone());
    let udp_rx = match (&overlay, &shell_token) {
        (Some(ov), Some(tok)) => start_udp_receiver(ov.clone(), tok.clone()).ok(),
        _ => None,
    };
    let tracker_udp_addr = udp_rx.as_ref().map(|u| format!("127.0.0.1:{}", u.port));
    let (ctrl_tx, ctrl_rx) = channel::<ControlReply>();

    let mut player_init_err: Option<String> = None;
    let player = match AudioPlayer::start() {
        Ok(p) => Some(p),
        Err(e) => {
            player_init_err = Some(format!("Audio output unavailable: {e}"));
            None
        }
    };
    let tts = SystemSpeech::start().ok();
    if let Some(t) = &tts {
        t.set_voice_persona(&data.settings.live_voice);
    }

    let init_models = state::curated_models_for(&data.settings.active_vendor);
    let init_brain_url = data.settings.brain_url.clone();
    let mut st = WorkerState {
        running_apps: win::running_apps(),
        data,
        supervisor: BrainSupervisor::new(),
        client: None,
        monitor,
        overlay,
        player,
        tts,
        mic: None,
        pre_live_audio: VecDeque::with_capacity(25),
        connection: "connecting".into(),
        brain_note: player_init_err.clone(),
        activity: "Idle".into(),
        live_on: false,
        live_ready: false,
        ptt_active: false,
        mic_testing: false,
        mic_level: 0.0,
        mic_error: None,
        answer: None,
        confirm: None,
        current_task: None,
        task_started: None,
        transcripts: VecDeque::new(),
        active_brain_url: init_brain_url,
        key_status: None,
        ping_status: None,
        last_frame: Instant::now(),
        last_state_sent: Instant::now(),
        last_ui_push: Instant::now(),
        needs_push: true,
        target_binding: None,
        dry_run_step_counter: 0,
        dry_run_pending: None,
        action_ticker: String::new(),
        active_watch: None,
        recent_steps: Vec::new(),
        last_ext_hwnd: 0,
        _sidecar: sidecar,
        sidecar_url,
        _udp_rx: udp_rx,
        tracker_udp_addr,
        shell_token,
        checkpoints: Vec::new(),
        memory_playbooks: Vec::new(),
        memory_corrections: Vec::new(),
        memory_mistake_rules: Vec::new(),
        memory_skills: Vec::new(),
        demo_recording: false,
        demo_step_count: 0,
        exported_skill_json: None,
        available_models: init_models,
        voice_previewing: None,
        ctrl_tx,
        on_snapshot,
    };

    if let Some(err) = player_init_err {
        st.push_transcript("error", err);
    }
    st.connect();
    (st.on_snapshot)(st.snapshot());

    let mut tools = (false, false);
    loop {
        let state = (win::xray::active(), win::ghost_worker::ENABLED.load(Ordering::SeqCst));
        if tools != state {
            tools = state;
            st.needs_push = true;
        }
        let stopped = EMERGENCY_STOP.swap(false, Ordering::SeqCst);
        if stopped {
            st.stop_all();
        }
        if let Some(path) = win::ghost_worker::take_drop() {
            if st.data.settings.mode == "drive" {
                if let Some(c) = &mut st.client {
                    let _ = c.send_text(&format!("Ghost file path {path}"));
                }
            } else {
                st.push_transcript("agent", "Switch to Drive to use Ghost file drop.")
            }
        }
        let mut shutdown = false;
        let mut cancelled = stopped;
        while let Ok(action) = rx.try_recv() {
            if EMERGENCY_STOP.swap(false, Ordering::SeqCst) {
                st.stop_all();
                cancelled = true;
            }
            if cancelled
                && matches!(
                    action,
                    UiAction::SendText(_)
                        | UiAction::SkillRun { .. }
                        | UiAction::ToggleMic(true)
                        | UiAction::ToggleLive
                        | UiAction::SetPtt(true)
                )
            {
                continue;
            }
            match action {
                UiAction::Shutdown => {
                    shutdown = true;
                    break;
                }
                UiAction::SendText(text) => {
                    let t = text.trim();
                    if !t.is_empty() {
                        // The brain resolves offline commands before requiring a vendor key.
                        st.push_transcript("user", t);
                        let background = win::ghost_worker::is_background(t);
                        if !background && let Some(ext) = win::last_external_hwnd() {
                            let _ = win::open::bring_window_to_front(ext);
                        }
                        if st.client.is_none() {
                            st.connect();
                        }
                        if let Some(c) = &mut st.client {
                            if !background {
                                let _ = c.capture_once();
                            }
                            st.last_frame = Instant::now();
                            if let Err(e) = c.send_text(t) {
                                st.brain_note = Some(e.clone());
                                st.push_transcript("error", e);
                            } else {
                                st.brain_note = None;
                                st.answer = None;
                                st.dry_run_pending = None;
                                st.recent_steps.clear();
                                st.activity = "Thinking".into();
                                st.action_ticker = "Thinking...".into();
                                if let Some(ov) = &st.overlay {
                                    ov.set_companion(CompanionMode::Thinking, None, None, 0.0);
                                }
                            }
                        }
                        st.needs_push = true;
                    }
                }
                UiAction::SetPtt(down) => st.set_ptt(down),
                UiAction::ToggleMic(active) => st.set_mic_active(active),
                UiAction::ToggleLive => st.toggle_live(),
                UiAction::SetMode(mode) => st.set_mode(&mode),
                UiAction::TestMic(start) => st.set_mic_testing(start),
                UiAction::StopWatch => {
                    st.active_watch = None;
                    if let Some(ov) = &st.overlay {
                        ov.clear_shape_by_id("live_watch");
                    }
                    if let Some(c) = &mut st.client {
                        let _ = c.send_draw_event("cleared", Some("user"));
                        let _ = c.send_text("stop watch");
                    }
                    st.needs_push = true;
                }
                UiAction::DismissNote => {
                    st.brain_note = None;
                    st.needs_push = true;
                }
                UiAction::ClearOverlay => {
                    win::xray::clear();
                    win::lasso::abort();
                    st.active_watch = None;
                    if let Some(ov) = &st.overlay {
                        ov.clear_shapes();
                    }
                    if let Some(c) = &mut st.client {
                        let _ = c.send_draw_event("cleared", Some("user"));
                    }
                    st.dry_run_pending = None;
                    st.needs_push = true;
                }
                UiAction::CycleMode => {
                    let next = match st.data.settings.mode.as_str() {
                        "drive" => "guide",
                        "guide" => "watch",
                        "watch" => "dry_run",
                        _ => "drive",
                    };
                    st.set_mode(next);
                }
                UiAction::FallbackHydrogen => {
                    st.data.settings.provider = "gemini:gemini-4-hydrogen".into();
                    st.data.settings.fast_provider = "gemini:gemini-4-hydrogen".into();
                    st.data.settings.decider = "structured:gemini:gemini-4-hydrogen".into();
                    st.brain_note = None;
                    let _ = state::save_state(&st.data);
                    st.connect();
                }
                UiAction::ApproveDryRun => {
                    if let Some(task_text) = st.dry_run_pending.take() {
                        if let Some(ov) = &st.overlay {
                            ov.clear_shapes();
                        }
                        st.set_mode("drive");
                        if let Some(c) = &mut st.client {
                            let _ = c.capture_once();
                            let _ = c.send_text(&task_text);
                            st.activity = "Working".into();
                            st.action_ticker = "Executing approved plan".into();
                        }
                        st.needs_push = true;
                    }
                }
                UiAction::DiscardDryRun => {
                    st.dry_run_pending = None;
                    if let Some(ov) = &st.overlay {
                        ov.clear_shapes();
                    }
                    if let Some(c) = &mut st.client {
                        let _ = c.send_draw_event("cleared", Some("user"));
                    }
                    st.action_ticker.clear();
                    st.needs_push = true;
                }
                UiAction::ReplyConfirm { confirm_id, approved } => {
                    if let Some(c) = &mut st.client {
                        let _ = c.send_confirm_reply(&confirm_id, approved);
                    }
                    st.confirm = None;
                    st.needs_push = true;
                }
                UiAction::SaveSettings(mut new_s) => {
                    new_s.mode = state::normalize_ui_mode(&new_s.mode).into();
                    let old_s = st.data.settings.clone();
                    let needs_reconnect = new_s.brain_url != old_s.brain_url
                        || new_s.provider != old_s.provider
                        || new_s.fast_provider != old_s.fast_provider
                        || new_s.decider != old_s.decider
                        || new_s.live_provider != old_s.live_provider
                        || new_s.stt != old_s.stt
                        || new_s.private_app != old_s.private_app
                        || new_s.confirmations != old_s.confirmations
                        || new_s.thinking_level != old_s.thinking_level
                        || new_s.live_media_resolution != old_s.live_media_resolution
                        || new_s.live_silence_ms != old_s.live_silence_ms
                        || new_s.ollama_base_url != old_s.ollama_base_url
                        || new_s.active_vendor != old_s.active_vendor;
                    if new_s.launch_at_login != old_s.launch_at_login {
                        let _ = state::set_launch_at_login(new_s.launch_at_login);
                    }
                    win::set_cursor_speed(&new_s.cursor_speed);
                    win::set_excluded_apps(&new_s.excluded_apps);
                    if let Some(ov) = &st.overlay {
                        ov.set_draw_visible(new_s.draw_visible);
                    }
                    st.data.settings = new_s.clone();
                    let _ = state::save_state(&st.data);
                    if let Some(m) = &st.monitor {
                        let (vk, ctrl, alt, shift) = state::ptt_vk_and_mods(&st.data.settings.ptt_shortcut);
                        m.configure_ptt(st.data.settings.ptt_enabled, vk, ctrl, alt, shift);
                    }
                    if new_s.confirm_before_send != old_s.confirm_before_send {
                        st.dispatch_pref_set(
                            "confirm_before_send",
                            if new_s.confirm_before_send { "true" } else { "false" },
                        );
                    }
                    if new_s.language != old_s.language {
                        st.dispatch_pref_set("language", &new_s.language);
                    }
                    if new_s.live_voice != old_s.live_voice {
                        if let Some(t) = &st.tts {
                            t.set_voice_persona(&new_s.live_voice);
                        }
                        let brain_url = st.data.settings.brain_url.clone();
                        let voice_clean = new_s.live_voice.clone();
                        std::thread::spawn(move || {
                            let _ = call_brain_control(
                                &brain_url,
                                serde_json::json!({"op": "voice_set", "voice": voice_clean}),
                            );
                        });
                    }
                    if needs_reconnect {
                        st.connect();
                    } else if new_s.mode != old_s.mode {
                        st.set_mode(&new_s.mode);
                    } else {
                        st.needs_push = true;
                    }
                }
                UiAction::SaveKey { account, value } => {
                    let trimmed = value.trim().to_string();
                    if let Err(e) = secrets::write_key(&account, &trimmed) {
                        st.brain_note = Some(e.clone());
                        st.key_status = Some(e);
                        st.needs_push = true;
                    } else if trimmed.is_empty() {
                        let brain_url = st.active_brain_url.clone();
                        std::thread::spawn(move || {
                            let _ = call_brain_control(
                                &brain_url,
                                serde_json::json!({"op": "set_api_key", "account": account, "api_key": "", "clear": true}),
                            );
                        });
                        st.key_status = Some("API key cleared.".into());
                        st.needs_push = true;
                    } else {
                        let detected_vendor = secrets::detect_account_from_key(&trimmed)
                            .map(|(v, _)| v.to_string())
                            .unwrap_or_else(|| {
                                match account.as_str() {
                                    "OPENAI_API_KEY" => "openai",
                                    "ANTHROPIC_API_KEY" => "anthropic",
                                    "OPENROUTER_API_KEY" => "openrouter",
                                    _ => "gemini",
                                }
                                .to_string()
                            });
                        st.brain_note = None;
                        st.key_status = Some("Verifying API key...".into());
                        (st.on_snapshot)(st.snapshot());
                        if st.client.is_none() {
                            st.connect();
                        }
                        let brain_url = st.active_brain_url.clone();
                        let tx = st.ctrl_tx.clone();
                        std::thread::spawn(move || {
                            match call_brain_control(
                                &brain_url,
                                serde_json::json!({"op": "verify_api_key", "vendor": detected_vendor, "api_key": trimmed}),
                            ) {
                                Ok(val) => {
                                    let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let msg = if ok {
                                        val.get("message")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("API key verified — ready to use.")
                                            .to_string()
                                    } else {
                                        val.get("error")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("API key verification failed.")
                                            .to_string()
                                    };
                                    let models = val
                                        .get("models")
                                        .and_then(|v| v.as_array())
                                        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                                        .unwrap_or_default();
                                    let _ = tx.send(ControlReply::KeyVerified {
                                        ok,
                                        message: msg,
                                        vendor: val.get("vendor").and_then(|v| v.as_str()).map(str::to_string),
                                        recommended_provider: val.get("recommended_provider").and_then(|v| v.as_str()).map(str::to_string),
                                        fast_provider: val.get("fast_provider").and_then(|v| v.as_str()).map(str::to_string),
                                        decider: val.get("decider").and_then(|v| v.as_str()).map(str::to_string),
                                        live_provider: val.get("live_provider").and_then(|v| v.as_str()).map(str::to_string),
                                        live_voice: val.get("voices").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|x| x.as_str()).map(str::to_string),
                                        models,
                                        base_url: None,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(ControlReply::KeyVerified {
                                        ok: false,
                                        message: format!("Key saved locally (verification failed: {e})"),
                                        vendor: None,
                                        recommended_provider: None,
                                        fast_provider: None,
                                        decider: None,
                                        live_provider: None,
                                        live_voice: None,
                                        models: Vec::new(),
                                        base_url: None,
                                    });
                                }
                            }
                        });
                    }
                }
                UiAction::VerifyAndConfigureKey { vendor, value, base_url } => {
                    let trimmed = value.trim().to_string();
                    let chosen_v = if vendor.trim().eq_ignore_ascii_case("auto") || vendor.trim().is_empty() {
                        secrets::detect_account_from_key(&trimmed)
                            .map(|(v, _)| v.to_string())
                            .unwrap_or_else(|| state::normalize_vendor(&st.data.settings.active_vendor).to_string())
                    } else {
                        state::normalize_vendor(&vendor).to_string()
                    };
                    let eff_url = base_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| st.data.settings.ollama_base_url.clone());

                    if chosen_v == "ollama" {
                        st.data.settings.ollama_base_url = eff_url.clone();
                        let _ = state::save_state(&st.data);
                    } else if trimmed.is_empty() {
                        // Allow verifying an already-saved key when input is empty (e.g. clicking Save & Verify)
                        let env_opt = state::vendor_key_env(&chosen_v);
                        if env_opt.and_then(secrets::read_key).is_none() {
                            st.key_status = Some(format!("Enter an API key for {chosen_v} first."));
                            st.needs_push = true;
                            continue;
                        }
                    } else if let Some(acct) = state::vendor_key_env(&chosen_v)
                        && let Err(e) = secrets::write_key(acct, &trimmed)
                    {
                        st.brain_note = Some(e.clone());
                        st.key_status = Some(e);
                        st.needs_push = true;
                        continue;
                    }

                    st.brain_note = None;
                    st.key_status = Some(if chosen_v == "ollama" {
                        "Checking local Ollama server...".into()
                    } else {
                        format!("Verifying {chosen_v} API key...")
                    });
                    (st.on_snapshot)(st.snapshot());
                    if st.client.is_none() {
                        st.connect();
                    }
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    let url_send = (chosen_v == "ollama").then_some(eff_url.clone());
                    std::thread::spawn(move || {
                        match call_brain_control(
                            &brain_url,
                            serde_json::json!({
                                "op": "verify_api_key",
                                "vendor": chosen_v,
                                "api_key": trimmed,
                                "base_url": url_send,
                            }),
                        ) {
                            Ok(val) => {
                                let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                                let msg = if ok {
                                    val.get("message").and_then(|v| v.as_str()).unwrap_or("Verified — ready to use.").to_string()
                                } else {
                                    val.get("error").and_then(|v| v.as_str()).unwrap_or("Verification failed.").to_string()
                                };
                                let models = val
                                    .get("models")
                                    .and_then(|v| v.as_array())
                                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                                    .unwrap_or_default();
                                let _ = tx.send(ControlReply::KeyVerified {
                                    ok,
                                    message: msg,
                                    vendor: val.get("vendor").and_then(|v| v.as_str()).map(str::to_string).or(Some(chosen_v)),
                                    recommended_provider: val.get("recommended_provider").and_then(|v| v.as_str()).map(str::to_string),
                                    fast_provider: val.get("fast_provider").and_then(|v| v.as_str()).map(str::to_string),
                                    decider: val.get("decider").and_then(|v| v.as_str()).map(str::to_string),
                                    live_provider: val.get("live_provider").and_then(|v| v.as_str()).map(str::to_string),
                                    live_voice: val.get("voices").and_then(|v| v.as_array()).and_then(|a| a.first()).and_then(|x| x.as_str()).map(str::to_string),
                                    models,
                                    base_url: url_send,
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(ControlReply::KeyVerified {
                                    ok: false,
                                    message: format!("Verification failed: {e}"),
                                    vendor: Some(chosen_v),
                                    recommended_provider: None,
                                    fast_provider: None,
                                    decider: None,
                                    live_provider: None,
                                    live_voice: None,
                                    models: Vec::new(),
                                    base_url: url_send,
                                });
                            }
                        }
                    });
                }
                UiAction::SwitchVendor { vendor, model, base_url } => {
                    let v = state::normalize_vendor(&vendor).to_string();
                    let url_clean = base_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if let Some(u) = &url_clean
                        && v == "ollama"
                    {
                        st.data.settings.ollama_base_url = u.clone();
                    }
                    state::apply_vendor_defaults(&mut st.data.settings, &v, model.as_deref());
                    st.available_models = state::curated_models_for(&v);
                    st.key_status = None;
                    st.brain_note = None;
                    let _ = state::save_state(&st.data);
                    (st.on_snapshot)(st.snapshot());

                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    let model_arg = model.clone();
                    std::thread::spawn(move || {
                        if let Ok(val) = call_brain_control(
                            &brain_url,
                            serde_json::json!({
                                "op": "switch_vendor",
                                "vendor": v,
                                "model": model_arg,
                                "base_url": url_clean,
                            }),
                        ) {
                            let models = val
                                .get("models")
                                .and_then(|x| x.as_array())
                                .map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_string)).collect())
                                .unwrap_or_default();
                            let _ = tx.send(ControlReply::VendorSwitched {
                                vendor: val.get("vendor").and_then(|x| x.as_str()).unwrap_or(&v).to_string(),
                                provider: val.get("provider").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                                fast_provider: val.get("fast_provider").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                                decider: val.get("decider").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                                live_provider: val.get("live_provider").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                                live_voice: val.get("live_voice").and_then(|x| x.as_str()).unwrap_or("Kore").to_string(),
                                models,
                                base_url: val.get("base_url").and_then(|x| x.as_str()).map(str::to_string),
                            });
                        }
                    });
                }
                UiAction::RefreshModels { vendor, base_url } => {
                    let v = state::normalize_vendor(&vendor).to_string();
                    let url_send = base_url
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| (v == "ollama").then(|| st.data.settings.ollama_base_url.clone()));
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        if let Ok(val) = call_brain_control(
                            &brain_url,
                            serde_json::json!({"op": "list_models", "vendor": v, "base_url": url_send}),
                        ) {
                            let models = val
                                .get("models")
                                .and_then(|x| x.as_array())
                                .map(|a| a.iter().filter_map(|m| m.as_str().map(str::to_string)).collect())
                                .unwrap_or_default();
                            let _ = tx.send(ControlReply::ModelsListed {
                                vendor: val.get("vendor").and_then(|x| x.as_str()).unwrap_or(&v).to_string(),
                                models,
                                base_url: val.get("base_url").and_then(|x| x.as_str()).map(str::to_string),
                            });
                        }
                    });
                }
                UiAction::SetVoice(voice) => {
                    let clean = if voice.trim().is_empty() { "Kore".into() } else { voice.trim().to_string() };
                    st.data.settings.live_voice = clean.clone();
                    if let Some(t) = &st.tts {
                        t.set_voice_persona(&clean);
                    }
                    let _ = state::save_state(&st.data);
                    st.needs_push = true;
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let res = call_brain_control(
                            &brain_url,
                            serde_json::json!({"op": "voice_set", "voice": clean}),
                        );
                        let (voice_out, error) = match res {
                            Ok(val) => (
                                val.get("voice").and_then(|v| v.as_str()).unwrap_or(&clean).to_string(),
                                None,
                            ),
                            Err(e) => (clean, Some(e)),
                        };
                        let _ = tx.send(ControlReply::VoiceSetDone {
                            voice: voice_out,
                            error,
                        });
                    });
                }
                UiAction::PreviewVoice(voice) => {
                    let clean = if voice.trim().is_empty() { "Kore".into() } else { voice.trim().to_string() };
                    if let Some(t) = &st.tts {
                        t.set_voice_persona(&clean);
                        t.stop();
                    }
                    st.voice_previewing = Some(clean.clone());
                    st.needs_push = true;
                    if let Some(p) = &st.player {
                        p.clear();
                    }
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let (err, local_tts) = match call_brain_control(
                            &brain_url,
                            serde_json::json!({"op": "voice_preview", "voice": clean.clone()}),
                        ) {
                            Ok(val) => {
                                if val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                                    (
                                        val.get("error").and_then(|v| v.as_str()).map(str::to_string),
                                        Some(format!("Airfall {clean} voice ready.")),
                                    )
                                } else if val.get("local_tts").and_then(|v| v.as_bool()) == Some(true) {
                                    (None, val.get("text").and_then(|v| v.as_str()).map(str::to_string))
                                } else {
                                    (None, None)
                                }
                            }
                            Err(e) => (Some(e), Some(format!("Airfall {clean} voice ready."))),
                        };
                        let _ = tx.send(ControlReply::VoicePreviewDone { error: err, local_tts });
                    });
                }
                UiAction::MemoryRefresh => {
                    st.dispatch_memory_refresh();
                }
                UiAction::MemoryPin { kind, id, pinned } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(
                            &brain_url,
                            serde_json::json!({"op": "memory_pin", "kind": kind, "id": id, "pinned": pinned}),
                        );
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::MemoryUpdate { kind, id, text } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(
                            &brain_url,
                            serde_json::json!({"op": "memory_update", "kind": kind, "id": id, "text": text}),
                        );
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::MemoryDelete { kind, id } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(
                            &brain_url,
                            serde_json::json!({"op": "memory_delete", "kind": kind, "id": id}),
                        );
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::MemoryClear => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(&brain_url, serde_json::json!({"op": "memory_clear"}));
                        let _ = tx.send(ControlReply::MemoryList {
                            playbooks: Vec::new(),
                            corrections: Vec::new(),
                            mistake_rules: Vec::new(),
                            skills: Vec::new(),
                        });
                    });
                }
                UiAction::DemoStart => {
                    if let Some(ext) = win::last_external_hwnd() {
                        let _ = win::open::bring_window_to_front(ext);
                    }
                    match win::recorder::start() {
                        Ok(()) => {
                            st.demo_recording = true;
                            st.demo_step_count = 0;
                            st.action_ticker = "Recording demo · Click through once, then click Done".into();
                        }
                        Err(e) => {
                            st.brain_note = Some(format!("Demo recorder error: {e}"));
                        }
                    }
                    st.needs_push = true;
                }
                UiAction::DemoCancel => {
                    win::recorder::abort_if_recording();
                    st.demo_recording = false;
                    st.demo_step_count = 0;
                    st.action_ticker.clear();
                    st.needs_push = true;
                }
                UiAction::DemoStop { name, save } => {
                    let steps = win::recorder::stop();
                    st.demo_recording = false;
                    st.demo_step_count = 0;
                    if save && !name.trim().is_empty() && !steps.is_empty() {
                        let brain_url = st.active_brain_url.clone();
                        let tx = st.ctrl_tx.clone();
                        let sname = name.trim().to_string();
                        let steps_json = serde_json::to_value(&steps).unwrap_or_else(|_| serde_json::json!([]));
                        std::thread::spawn(move || {
                            let res = call_brain_control(
                                &brain_url,
                                serde_json::json!({"op": "demo_save", "name": sname, "steps": steps_json}),
                            );
                            let message = match res {
                                Ok(value) if value.get("ok").and_then(|v| v.as_bool()) == Some(true) => {
                                    format!("Learned skill: {sname}")
                                }
                                _ => "Could not save the demonstration. Check the connection and try Teach again.".into(),
                            };
                            let _ = tx.send(ControlReply::ActionNotice(message));
                            if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                                let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                                let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                                let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                                let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                                let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                            }
                        });
                    }
                    st.needs_push = true;
                }
                UiAction::SkillRun { id } => {
                    if let Some(ext) = win::last_external_hwnd() {
                        let _ = win::open::bring_window_to_front(ext);
                    }
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let res = call_brain_control(&brain_url, serde_json::json!({"op": "skill_run", "id": id}));
                        let msg = match res {
                            Ok(v) if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) => {
                                format!("Skill complete ({} steps)", v.get("steps_executed").and_then(|x| x.as_i64()).unwrap_or(0))
                            }
                            Ok(v) => format!("Skill failed: {}", v.get("error").and_then(|x| x.as_str()).unwrap_or("unknown")),
                            Err(e) => format!("Skill error: {e}"),
                        };
                        let _ = tx.send(ControlReply::ActionNotice(msg));
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::SkillExport { id } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "skill_export", "id": id})) {
                            let _ = tx.send(ControlReply::SkillExported(val));
                        }
                    });
                }
                UiAction::SkillImport { json } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(&brain_url, serde_json::json!({"op": "skill_import", "json": json}));
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::SkillDelete { id } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(&brain_url, serde_json::json!({"op": "skill_delete", "id": id}));
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::MistakeRuleUpdate { id, text } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(&brain_url, serde_json::json!({"op": "mistake_rule_update", "id": id, "text": text}));
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::MistakeRuleDelete { id } => {
                    let brain_url = st.active_brain_url.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let _ = call_brain_control(&brain_url, serde_json::json!({"op": "mistake_rule_delete", "id": id}));
                        if let Ok(val) = call_brain_control(&brain_url, serde_json::json!({"op": "memory_list"})) {
                            let playbooks = val.get("playbooks").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let corrections = val.get("corrections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let mistake_rules = val.get("mistake_rules").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let skills = val.get("skills").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                            let _ = tx.send(ControlReply::MemoryList { playbooks, corrections, mistake_rules, skills });
                        }
                    });
                }
                UiAction::SetConfirmBeforeSend(enabled) => {
                    st.data.settings.confirm_before_send = enabled;
                    let _ = state::save_state(&st.data);
                    st.dispatch_pref_set("confirm_before_send", if enabled { "true" } else { "false" });
                    st.needs_push = true;
                }
                UiAction::SetSpokenReplies(enabled) => {
                    st.data.settings.spoken_replies = enabled;
                    if !enabled && let Some(t) = &st.tts {
                        t.stop();
                    }
                    let _ = state::save_state(&st.data);
                    st.needs_push = true;
                }
                UiAction::RefreshApps => {
                    st.running_apps = win::running_apps();
                    st.needs_push = true;
                }
                UiAction::PingProvider => {
                    st.ping_status = Some("Pinging provider...".into());
                    (st.on_snapshot)(st.snapshot());
                    let s_clone = st.data.settings.clone();
                    let tx = st.ctrl_tx.clone();
                    std::thread::spawn(move || {
                        let res = run_ping(&s_clone);
                        let _ = tx.send(ControlReply::PingDone(res));
                    });
                }
                UiAction::Reconnect => st.connect(),
            }
        }
        while let Ok(reply) = ctrl_rx.try_recv() {
            match reply {
                ControlReply::Checkpoints(items) => {
                    st.checkpoints = items;
                    st.needs_push = true;
                }
                ControlReply::MemoryList {
                    playbooks,
                    corrections,
                    mistake_rules,
                    skills,
                } => {
                    st.memory_playbooks = playbooks;
                    st.memory_corrections = corrections;
                    st.memory_mistake_rules = mistake_rules;
                    st.memory_skills = skills;
                    st.needs_push = true;
                }
                ControlReply::SkillExported(val) => {
                    st.exported_skill_json = Some(val);
                    st.needs_push = true;
                }
                ControlReply::ActionNotice(msg) => {
                    st.action_ticker = msg;
                    st.needs_push = true;
                }
                ControlReply::VoiceSetDone { voice, error } => {
                    st.data.settings.live_voice = voice.clone();
                    if let Some(t) = &st.tts {
                        t.set_voice_persona(&voice);
                    }
                    let _ = state::save_state(&st.data);
                    if let Some(err) = error {
                        st.brain_note = Some(err);
                    }
                    st.needs_push = true;
                }
                ControlReply::VoicePreviewDone { error, local_tts } => {
                    st.voice_previewing = None;
                    if let Some(txt) = local_tts
                        && let Some(t) = &st.tts
                    {
                        t.speak(&txt);
                    }
                    if let Some(err) = error {
                        st.brain_note = Some(err);
                    }
                    st.needs_push = true;
                }
                ControlReply::KeyVerified {
                    ok,
                    message,
                    vendor,
                    recommended_provider,
                    fast_provider,
                    decider,
                    live_provider,
                    live_voice,
                    models,
                    base_url,
                } => {
                    st.key_status = Some(message.clone());
                    if ok {
                        st.brain_note = None;
                        st.data.settings.onboarding_done = true;
                        st.push_transcript("system", message);
                        if let Some(v) = vendor
                            && !v.is_empty()
                        {
                            st.data.settings.active_vendor = v;
                        }
                        if let Some(u) = base_url
                            && !u.is_empty()
                        {
                            st.data.settings.ollama_base_url = u;
                        }
                        if let Some(rec) = recommended_provider
                            && !rec.is_empty()
                        {
                            st.data.settings.provider = rec.clone();
                        }
                        if let Some(fp) = fast_provider
                            && !fp.is_empty()
                        {
                            st.data.settings.fast_provider = fp;
                        }
                        if let Some(dec) = decider
                            && !dec.is_empty()
                        {
                            st.data.settings.decider = dec;
                        }
                        if let Some(lp) = live_provider
                            && !lp.is_empty()
                        {
                            st.data.settings.live_provider = lp;
                        }
                        if let Some(lv) = live_voice
                            && !lv.is_empty()
                        {
                            st.data.settings.live_voice = lv;
                        }
                        if !models.is_empty() {
                            st.available_models = models;
                        }
                        let _ = state::save_state(&st.data);
                    } else {
                        st.brain_note = Some(message.clone());
                        st.push_transcript("error", message);
                    }
                    st.needs_push = true;
                }
                ControlReply::ModelsListed { vendor, models, base_url } => {
                    if state::normalize_vendor(&vendor) == state::normalize_vendor(&st.data.settings.active_vendor)
                        && !models.is_empty()
                    {
                        st.available_models = models;
                    }
                    if let Some(u) = base_url
                        && state::normalize_vendor(&vendor) == "ollama"
                    {
                        st.data.settings.ollama_base_url = u;
                    }
                    st.needs_push = true;
                }
                ControlReply::VendorSwitched {
                    vendor,
                    provider,
                    fast_provider,
                    decider,
                    live_provider,
                    live_voice,
                    models,
                    base_url,
                } => {
                    st.data.settings.active_vendor = vendor;
                    if !provider.is_empty() {
                        st.data.settings.provider = provider;
                    }
                    if !fast_provider.is_empty() {
                        st.data.settings.fast_provider = fast_provider;
                    }
                    if !decider.is_empty() {
                        st.data.settings.decider = decider;
                    }
                    if !live_provider.is_empty() {
                        st.data.settings.live_provider = live_provider;
                    }
                    if !live_voice.is_empty() {
                        st.data.settings.live_voice = live_voice.clone();
                        if let Some(t) = &st.tts {
                            t.set_voice_persona(&live_voice);
                        }
                    }
                    if let Some(u) = base_url
                        && !u.is_empty()
                    {
                        st.data.settings.ollama_base_url = u;
                    }
                    if !models.is_empty() {
                        st.available_models = models;
                    }
                    let _ = state::save_state(&st.data);
                    st.needs_push = true;
                }
                ControlReply::PingDone(status) => {
                    st.ping_status = Some(status);
                    st.needs_push = true;
                }
            }
        }
        if shutdown {
            break;
        }

        // Global PTT hotkey & user events
        let (ptts, events) = if let Some(m) = &st.monitor {
            (m.drain_ptt(), m.drain())
        } else {
            (Vec::new(), Vec::new())
        };
        for p in ptts {
            match p {
                PttEvent::Down => st.set_ptt(true),
                PttEvent::Up => st.set_ptt(false),
            }
        }
        if !events.is_empty() {
            let mut esc_single = false;
            for e in &events {
                if matches!(e.kind, UserEventKind::KeyDown { escape: true }) && e.tag == 0 {
                    esc_single = true;
                }
            }
            if let Some(c) = &mut st.client {
                let mut strongest = Decision::Ignore;
                for e in events {
                    match c.on_user_event(e) {
                        Ok(Decision::KillAll) => strongest = Decision::KillAll,
                        Ok(Decision::Interrupt) if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                        _ => {}
                    }
                }
                if strongest != Decision::Ignore {
                    if let Some(p) = &st.player {
                        p.clear();
                    }
                    if let Some(t) = &st.tts {
                        t.stop();
                    }
                    if let Some(ov) = &st.overlay {
                        ov.clear_shapes();
                        ov.set_companion(CompanionMode::Paused, None, None, 0.0);
                    }
                    if strongest == Decision::KillAll {
                        st.stop_all();
                        st.activity = "Idle".into();
                    } else {
                        st.activity = "Paused".into();
                        st.action_ticker = "Paused (human input)".into();
                        st.needs_push = true;
                    }
                } else if esc_single {
                    if let Some(ov) = &st.overlay {
                        ov.clear_shapes();
                    }
                    let _ = c.send_draw_event("cleared", Some("user"));
                }
            }
        }

        // Stream microphone audio if PTT, Live (buffered before live_ready, streamed once live_ready), or Settings Mic Test is active
        if (st.ptt_active || st.live_on || st.mic_testing)
            && let Some(mic) = &st.mic
        {
            for chunk in mic.drain() {
                st.mic_level = chunk.level;
                if st.ptt_active || (st.live_on && st.live_ready) {
                    if let Some(c) = &mut st.client {
                        let _ = c.send_audio_in(&chunk.pcm16);
                    }
                } else if st.live_on {
                    if st.pre_live_audio.len() >= 25 {
                        st.pre_live_audio.pop_front();
                    }
                    st.pre_live_audio.push_back(chunk.pcm16);
                }
                if (st.ptt_active || st.live_on)
                    && let Some(ov) = &st.overlay
                {
                    let mode = if st.live_on {
                        CompanionMode::Live
                    } else {
                        CompanionMode::Listening
                    };
                    ov.set_companion(mode, None, None, st.mic_level);
                }
            }
        }

        // Poll overlay hover `×` dismiss clicks
        if let Some(ov) = &st.overlay {
            let dismissed = ov.drain_dismissed();
            if !dismissed.is_empty()
                && let Some(c) = &mut st.client
            {
                let _ = c.send_draw_event("dismissed", Some("user"));
            }
        }

        // Track last non-Airfall foreground window for reliable UIA + instant window-switch capture.
        win::remember_external_foreground();
        let ext_hwnd_raw = win::last_external_hwnd().map(|h| h.0 as isize).unwrap_or(0);
        let window_switched = ext_hwnd_raw != 0 && ext_hwnd_raw != st.last_ext_hwnd;
        if window_switched {
            st.last_ext_hwnd = ext_hwnd_raw;
        }

        // Capture frames & pump brain events continuously.
        let active_task = st
            .current_task
            .as_ref()
            .is_some_and(|t| matches!(t.state.as_str(), "active" | "queued"));
        let frame_interval = if st.live_on || active_task || st.active_watch.is_some() {
            Duration::from_millis(280)
        } else {
            Duration::from_millis(750)
        };

        if let Some(c) = &mut st.client {
            if window_switched || st.last_frame.elapsed() >= frame_interval {
                let _ = c.capture_once();
                st.last_frame = Instant::now();
            }
            if window_switched || st.last_state_sent.elapsed() >= Duration::from_millis(320) {
                let ptr = win::cursor_pos();
                let fm = win::frontmost_binding();
                let _ = c.send_state(Vec::new(), ptr, fm);
                st.last_state_sent = Instant::now();
            }
            match c.pump(Duration::from_millis(15)) {
                Ok(_) => st.handle_brain_events(),
                Err(e) => {
                    st.connection = "unreachable".into();
                    st.brain_note = Some(e);
                    st.client = None;
                    st.live_on = false;
                    st.live_ready = false;
                    st.mic = None;
                    st.needs_push = true;
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(30));
        }

        if st.demo_recording {
            let rs = win::recorder::status();
            if !rs.recording {
                st.brain_note = Some("Recording stopped. Skip protected or unavailable fields and try Teach again.".into());
                st.demo_recording = false;
                st.demo_step_count = 0;
                st.needs_push = true;
            } else if rs.step_count != st.demo_step_count {
                st.demo_step_count = rs.step_count;
                st.needs_push = true;
            }
        }
        if st.needs_push || ((st.ptt_active || st.live_on || st.mic_testing || st.demo_recording) && st.last_ui_push.elapsed() >= Duration::from_millis(90)) {
            (st.on_snapshot)(st.snapshot());
            st.exported_skill_json = None;
            st.needs_push = false;
            st.last_ui_push = Instant::now();
        }
    }

    if let Some(ov) = st.overlay.take() {
        ov.close();
    }
    let _ = win::system_audio::restore_ducked_sessions();
    st.mic = None;
    st.client = None;
    st.supervisor.stop();
}

#[cfg(test)]
mod desktop_checks {
    use super::*;

    #[test]
    #[ignore = "Uses the local Airfall runtime on an interactive desktop"]
    fn mode_and_stop_smoke() {
        let (send, recv) = channel();
        let worker = spawn_worker(Box::new(move |s| {
            let _ = send.send(s);
        }));
        let wait = |predicate: &dyn Fn(&UiSnapshot) -> bool| {
            let until = Instant::now() + Duration::from_secs(30);
            loop {
                let s = recv
                    .recv_timeout(until.saturating_duration_since(Instant::now()))
                    .expect("snapshot");
                if predicate(&s) {
                    return s;
                }
            }
        };
        wait(&|s| s.connection == "connected");
        println!("Brain connected");
        for mode in ["dry_run", "watch", "guide", "drive"] {
            worker.send(UiAction::SetMode(mode.into()));
            wait(&|s| s.settings.mode == mode);
            println!("Mode {mode} ok");
        }
        std::thread::sleep(Duration::from_millis(300));
        worker.send(UiAction::SetMode("dry_run".into()));
        wait(&|s| s.settings.mode == "dry_run");
        std::thread::sleep(Duration::from_millis(200));
        win::lasso::toggle();
        std::thread::sleep(Duration::from_millis(120));
        let start = Instant::now();
        trigger_emergency_stop();
        let direct = start.elapsed();
        wait(&|s| s.transcripts.iter().any(|t| t.text == "Stopped."));
        let elapsed = start.elapsed();
        println!("Stop signal {direct:?}, worker snapshot {elapsed:?}");
        assert!(elapsed < Duration::from_millis(50));
    }
}
