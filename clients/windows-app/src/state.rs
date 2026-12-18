//! Persistent Airfall settings and task history in `%APPDATA%\Airfall\app-state.json`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub id: String,
    pub line: String,
    pub status: String,
    pub ok: bool,
    pub via: String,
    pub total_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub title: String,
    pub state: String,
    pub mode: String,
    pub duration_s: f64,
    pub steps: Vec<StepRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub settings_version: u32,
    /// Active primary vendor: "gemini" | "openai" | "anthropic" | "openrouter" | "ollama"
    pub active_vendor: String,
    /// Custom base URL for local Ollama / OpenAI-compatible server
    pub ollama_base_url: String,
    /// Planner Model (e.g. gemini:gemini-4-hydrogen, openai:gpt-6.1-terra, anthropic:claude-haiku-5-5, openrouter:openrouter/free, ollama:llama3.2-vision)
    pub provider: String,
    /// Fast Vision / Action / Decider Model (default: gemini:gemini-4-hydrogen)
    pub fast_provider: String,
    /// Real-time Live Voice + Screen Model (default: gemini-live:gemini-4-live)
    pub live_provider: String,
    /// Native Gemini Live prebuilt voice name (default: Kore)
    pub live_voice: String,
    /// Gemini Live video resolution: "medium" | "high" | "low"
    pub live_media_resolution: String,
    /// Gemini Live VAD end-of-speech pause (ms): 450 | 650 | 900
    pub live_silence_ms: u32,
    /// Preferred Windows microphone device name (empty = system communications default)
    pub mic_device: String,
    /// Gemini 4 thinking depth: "low" | "medium" | "high"
    pub thinking_level: String,
    pub decider: String,
    pub stt: String,
    /// Language preference: "auto" | "en" | "hi" | "hinglish"
    pub language: String,
    /// Drive pointer speed: "instant" | "fast" | "smooth"
    pub cursor_speed: String,
    pub excluded_apps: Vec<String>,
    pub mode: String,
    pub private_app: Option<String>,
    pub drive_consent: bool,
    pub confirmations: bool,
    /// Pause for confirmation before autonomous email/message send actions
    pub confirm_before_send: bool,
    pub spoken_replies: bool,
    pub ptt_enabled: bool,
    pub ptt_shortcut: String,
    pub draw_visible: bool,
    pub auto_start_brain: bool,
    pub launch_at_login: bool,
    pub onboarding_done: bool,
    pub brain_url: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        let has_gemini = crate::secrets::read_key("GEMINI_API_KEY").is_some()
            || crate::secrets::read_key("GOOGLE_API_KEY").is_some();
        let has_anthropic = crate::secrets::read_key("ANTHROPIC_API_KEY").is_some();
        let has_openai = crate::secrets::read_key("OPENAI_API_KEY").is_some();
        let has_openrouter = crate::secrets::read_key("OPENROUTER_API_KEY").is_some();
        let (active_vendor, provider, fast_provider, decider, live_provider, live_voice, stt) = if has_gemini {
            (
                "gemini".into(),
                "gemini:gemini-4-hydrogen".into(),
                "gemini:gemini-4-hydrogen".into(),
                "structured:gemini:gemini-4-hydrogen".into(),
                "gemini-live:gemini-4-live".into(),
                "Kore".into(),
                "gemini:gemini-4-hydrogen".into(),
            )
        } else if has_openai {
            (
                "openai".into(),
                "openai:gpt-6.1-terra".into(),
                "openai:gpt-6.1-terra".into(),
                "openai:gpt-6-luna".into(),
                "openai-realtime:gpt-realtime-2.1".into(),
                "Marin".into(),
                "openai:gpt-4o-mini-transcribe".into(),
            )
        } else if has_anthropic {
            (
                "anthropic".into(),
                "anthropic:claude-haiku-5-5".into(),
                "anthropic:claude-haiku-5-5".into(),
                "structured:anthropic:claude-haiku-5-5".into(),
                "bridge:anthropic:claude-haiku-5-5".into(),
                "Windows Default".into(),
                "anthropic:claude-haiku-5-5".into(),
            )
        } else if has_openrouter {
            (
                "openrouter".into(),
                "openrouter:openrouter/free".into(),
                "openrouter:openrouter/free".into(),
                "structured:openrouter:openrouter/free".into(),
                "bridge:openrouter:openrouter/free".into(),
                "Windows Default".into(),
                "openrouter:openrouter/free".into(),
            )
        } else {
            (
                "gemini".into(),
                "gemini:gemini-4-hydrogen".into(),
                "gemini:gemini-4-hydrogen".into(),
                "structured:gemini:gemini-4-hydrogen".into(),
                "gemini-live:gemini-4-live".into(),
                "Kore".into(),
                "gemini:gemini-4-hydrogen".into(),
            )
        };
        Self {
            settings_version: 5,
            active_vendor,
            ollama_base_url: "http://localhost:11434/v1".into(),
            provider,
            fast_provider,
            live_provider,
            live_voice,
            live_media_resolution: "high".into(),
            live_silence_ms: 650,
            mic_device: String::new(),
            thinking_level: "low".into(),
            decider,
            stt,
            language: "auto".into(),
            cursor_speed: "fast".into(),
            excluded_apps: vec!["1Password".into(), "Bitwarden".into(), "KeePassXC".into()],
            mode: "drive".into(),
            private_app: None,
            drive_consent: true,
            confirmations: false,
            confirm_before_send: false,
            spoken_replies: true,
            ptt_enabled: true,
            ptt_shortcut: "ctrl+space".into(),
            draw_visible: false,
            auto_start_brain: true,
            launch_at_login: false,
            onboarding_done: has_gemini || has_anthropic || has_openai || has_openrouter,
            brain_url: "ws://127.0.0.1:8765/v1/session".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppStateData {
    pub settings: AppSettings,
    pub history: Vec<TaskRecord>,
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Airfall");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn normalize_ui_mode(mode: &str) -> &'static str {
    match mode.trim().to_ascii_lowercase().as_str() {
        "drive" => "drive",
        "guide" => "guide",
        "watch" => "watch",
        "dry_run" | "dry-run" | "dry" => "dry_run",
        "background" | "bg" => "background",
        _ => "drive",
    }
}

pub fn state_path() -> PathBuf {
    data_dir().join("app-state.json")
}

fn migrate_legacy_models(settings: &mut AppSettings) -> bool {
    let mut changed = false;
    let replace_legacy = |val: &mut String, replacement: &str| {
        if val.contains("3.1-flash-lite") || val.contains("3.5-flash-lite") || val.is_empty() {
            *val = replacement.to_string();
            return true;
        }
        false
    };
    changed |= replace_legacy(&mut settings.provider, "gemini:gemini-4-hydrogen");
    changed |= replace_legacy(&mut settings.fast_provider, "gemini:gemini-4-hydrogen");
    changed |= replace_legacy(&mut settings.decider, "structured:gemini:gemini-4-hydrogen");
    changed |= replace_legacy(&mut settings.stt, "gemini:gemini-4-hydrogen");
    if settings.live_provider.is_empty() || settings.live_provider.contains("3.") {
        settings.live_provider = "gemini-live:gemini-4-live".into();
        changed = true;
    }
    if !matches!(settings.thinking_level.as_str(), "low" | "medium" | "high") {
        settings.thinking_level = "low".into();
        changed = true;
    }
    if settings.language.is_empty() {
        settings.language = "auto".into();
        changed = true;
    }
    if !matches!(settings.cursor_speed.as_str(), "instant" | "fast" | "smooth") {
        settings.cursor_speed = "fast".into();
        changed = true;
    }
    if !matches!(settings.live_media_resolution.as_str(), "low" | "medium" | "high") {
        settings.live_media_resolution = "high".into();
        changed = true;
    }
    if settings.live_silence_ms == 0 || settings.live_silence_ms > 3000 {
        settings.live_silence_ms = 650;
        changed = true;
    }
    if settings.settings_version < 2 {
        settings.settings_version = 2;
        settings.confirmations = false;
        settings.drive_consent = true;
        if settings.live_silence_ms == 300 {
            settings.live_silence_ms = 650;
        }
        changed = true;
    }
    if settings.settings_version < 3 {
        settings.settings_version = 3;
        settings.live_media_resolution = "high".into();
        changed = true;
    }
    if settings.live_voice.trim().is_empty() {
        settings.live_voice = "Kore".into();
        changed = true;
    }
    let norm_mode = normalize_ui_mode(&settings.mode);
    if settings.mode != norm_mode {
        settings.mode = norm_mode.to_string();
        changed = true;
    }
    if settings.settings_version < 4 {
        settings.settings_version = 4;
        changed = true;
    }
    if settings.ollama_base_url.trim().is_empty() {
        settings.ollama_base_url = "http://localhost:11434/v1".into();
        changed = true;
    }
    if settings.active_vendor.trim().is_empty() {
        settings.active_vendor = normalize_vendor(settings.provider.split(':').next().unwrap_or("gemini")).into();
        changed = true;
    }
    if settings.settings_version < 5 {
        settings.settings_version = 5;
        changed = true;
    }
    if settings.settings_version < 6 {
        settings.spoken_replies = true;
        settings.settings_version = 6;
        changed = true;
    }
    changed
}

pub fn normalize_vendor(vendor: &str) -> &'static str {
    match vendor.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai-realtime" => "openai",
        "anthropic" | "claude" => "anthropic",
        "openrouter" => "openrouter",
        "ollama" | "local" | "openai-compatible" | "lmstudio" => "ollama",
        _ => "gemini",
    }
}

pub fn vendor_key_env(vendor: &str) -> Option<&'static str> {
    match normalize_vendor(vendor) {
        "gemini" => Some("GEMINI_API_KEY"),
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "openrouter" => Some("OPENROUTER_API_KEY"),
        "ollama" => None,
        _ => Some("GEMINI_API_KEY"),
    }
}

pub fn voice_mode_for(vendor: &str, live_provider: &str) -> &'static str {
    if live_provider.starts_with("bridge:") {
        return "local_bridge";
    }
    match normalize_vendor(vendor) {
        "gemini" | "openai" => "native_realtime",
        _ => "local_bridge",
    }
}

pub fn curated_models_for(vendor: &str) -> Vec<String> {
    match normalize_vendor(vendor) {
        "openai" => vec!["gpt-6.1-terra".into(), "gpt-6.2-sol".into(), "gpt-6-luna".into()],
        "anthropic" => vec!["claude-haiku-5-5".into(), "claude-sonnet-5-5".into(), "claude-opus-5-5".into()],
        "openrouter" => vec![
            "openrouter/free".into(),
            "google/gemini-2.5-flash".into(),
            "anthropic/claude-haiku-4.5".into(),
            "openai/gpt-5-mini".into(),
        ],
        "ollama" => vec!["llama3.2-vision".into(), "qwen2.5vl:7b".into(), "llava:latest".into()],
        _ => vec![
            "gemini-4-hydrogen".into(),
            "gemini-4-neon".into(),
            "gemini-4-carbon".into(),
            "gemini-3-flash-preview".into(),
        ],
    }
}

pub fn apply_vendor_defaults(settings: &mut AppSettings, vendor: &str, model_override: Option<&str>) {
    let v = normalize_vendor(vendor);
    let model = model_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| curated_models_for(v).into_iter().next().unwrap_or_default());
    let prev = settings.active_vendor.clone();
    settings.active_vendor = v.into();
    match v {
        "openai" => {
            settings.provider = format!("openai:{model}");
            settings.fast_provider = "openai:gpt-6.1-terra".into();
            settings.decider = "openai:gpt-6-luna".into();
            settings.live_provider = "openai-realtime:gpt-realtime-2.1".into();
            settings.stt = "openai:gpt-4o-mini-transcribe".into();
            if prev != "openai" {
                settings.live_voice = "Marin".into();
            }
        }
        "anthropic" => {
            settings.provider = format!("anthropic:{model}");
            settings.fast_provider = "anthropic:claude-haiku-5-5".into();
            settings.decider = format!("structured:anthropic:{model}");
            settings.live_provider = format!("bridge:anthropic:{model}");
            settings.stt = format!("anthropic:{model}");
            if prev != "anthropic" {
                settings.live_voice = "Windows Default".into();
            }
        }
        "openrouter" => {
            settings.provider = format!("openrouter:{model}");
            settings.fast_provider = format!("openrouter:{model}");
            settings.decider = format!("structured:openrouter:{model}");
            settings.live_provider = format!("bridge:openrouter:{model}");
            settings.stt = format!("openrouter:{model}");
            if prev != "openrouter" {
                settings.live_voice = "Windows Default".into();
            }
        }
        "ollama" => {
            settings.provider = format!("ollama:{model}");
            settings.fast_provider = format!("ollama:{model}");
            settings.decider = "local".into();
            settings.live_provider = format!("bridge:ollama:{model}");
            settings.stt = format!("ollama:{model}");
            if prev != "ollama" {
                settings.live_voice = "Windows Default".into();
            }
        }
        _ => {
            settings.provider = format!("gemini:{model}");
            settings.fast_provider = "gemini:gemini-4-hydrogen".into();
            settings.decider = format!("structured:gemini:{model}");
            settings.live_provider = "gemini-live:gemini-4-live".into();
            settings.stt = "gemini:gemini-4-hydrogen".into();
            if prev != "gemini" {
                settings.live_voice = "Kore".into();
            }
        }
    }
}

pub fn load_state() -> AppStateData {
    let p = state_path();
    let raw = std::fs::read_to_string(&p).ok();
    if let Some(raw) = raw
        && let Ok(mut data) = serde_json::from_str::<AppStateData>(&raw)
    {
        let migrated = migrate_legacy_models(&mut data.settings);
        if data.history.len() > 200 {
            data.history.truncate(200);
        }
        if migrated || !p.is_file() {
            let _ = save_state(&data);
        }
        return data;
    }
    let fresh = AppStateData::default();
    let _ = save_state(&fresh);
    fresh
}

pub fn save_state(data: &AppStateData) -> Result<(), String> {
    let mut clone = data.clone();
    if clone.history.len() > 200 {
        clone.history.truncate(200);
    }
    let json = serde_json::to_string_pretty(&clone).map_err(|e| format!("serialize state: {e}"))?;
    std::fs::write(state_path(), json).map_err(|e| format!("write state: {e}"))
}

pub fn ptt_vk_and_mods(shortcut: &str) -> (u32, bool, bool, bool) {
    match shortcut.trim().to_ascii_lowercase().as_str() {
        "alt+space" => (0x20, false, true, false),
        "ctrl+shift+space" => (0x20, true, false, true),
        _ => (0x20, true, false, false), // ctrl+space
    }
}

pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let sub: Vec<u16> = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val_name: Vec<u16> = "Airfall".encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), Some(0), KEY_SET_VALUE, &mut hkey) }
        .ok()
        .map_err(|e| format!("open Run key: {e}"))?;

    let res = if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let quoted = format!("\"{}\"", exe.display());
        let w: Vec<u16> = quoted.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe { std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2) };
        unsafe { RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), Some(0), REG_SZ, Some(bytes)) }
            .ok()
            .map_err(|e| format!("set Run key: {e}"))
    } else {
        let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
        Ok(())
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}
