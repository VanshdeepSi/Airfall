//! Deterministic Windows Core Audio master volume control (`IAudioEndpointVolume`)
//! and per-session background media ducking (`ISimpleAudioVolume` via `IAudioSessionManager2`).
//! Zero UI clicking required. Always preserves Airfall's own TTS audio session untouched.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    IAudioSessionControl, IAudioSessionControl2, IAudioSessionEnumerator, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{GUID, Interface};

struct SavedSession {
    pid: u32,
    original_volume: f32,
}

static DUCKED: OnceLock<Mutex<HashMap<String, SavedSession>>> = OnceLock::new();

fn ducked_map() -> &'static Mutex<HashMap<String, SavedSession>> {
    DUCKED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn default_render_endpoint() -> Result<windows::Win32::Media::Audio::IMMDevice, String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
        enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("GetDefaultAudioEndpoint: {e}"))
    }
}

fn endpoint_volume() -> Result<IAudioEndpointVolume, String> {
    let device = default_render_endpoint()?;
    unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| format!("IAudioEndpointVolume: {e}"))
}

pub fn get_volume() -> Result<Value, String> {
    let ep = endpoint_volume()?;
    unsafe {
        let scalar = ep
            .GetMasterVolumeLevelScalar()
            .map_err(|e| format!("GetMasterVolumeLevelScalar: {e}"))?;
        let muted = ep.GetMute().map_err(|e| format!("GetMute: {e}"))?.as_bool();
        let pct = (scalar.clamp(0.0, 1.0) * 100.0).round();
        Ok(json!({ "ok": true, "level": pct as i32, "muted": muted }))
    }
}

pub fn set_volume(level: Option<f64>, delta: Option<f64>, mute: Option<bool>) -> Result<Value, String> {
    let ep = endpoint_volume()?;
    unsafe {
        if let Some(m) = mute {
            ep.SetMute(m, &GUID::zeroed())
                .map_err(|e| format!("SetMute: {e}"))?;
        }
        let mut scalar = ep
            .GetMasterVolumeLevelScalar()
            .map_err(|e| format!("GetMasterVolumeLevelScalar: {e}"))?;
        if let Some(lvl) = level {
            if !lvl.is_finite() {
                return Err("volume level must be finite".into());
            }
            scalar = (lvl as f32 / 100.0).clamp(0.0, 1.0);
            ep.SetMasterVolumeLevelScalar(scalar, &GUID::zeroed())
                .map_err(|e| format!("SetMasterVolumeLevelScalar: {e}"))?;
            if scalar > 0.0 && mute.is_none() {
                let _ = ep.SetMute(false, &GUID::zeroed());
            }
        } else if let Some(d) = delta {
            if !d.is_finite() {
                return Err("volume delta must be finite".into());
            }
            scalar = (scalar + (d as f32 / 100.0)).clamp(0.0, 1.0);
            ep.SetMasterVolumeLevelScalar(scalar, &GUID::zeroed())
                .map_err(|e| format!("SetMasterVolumeLevelScalar: {e}"))?;
            if scalar > 0.0 && mute.is_none() && d > 0.0 {
                let _ = ep.SetMute(false, &GUID::zeroed());
            }
        }
        let out_level = ep
            .GetMasterVolumeLevelScalar()
            .map_err(|e| format!("GetMasterVolumeLevelScalar: {e}"))?;
        let out_muted = ep.GetMute().map_err(|e| format!("GetMute: {e}"))?.as_bool();
        Ok(json!({
            "ok": true,
            "level": (out_level.clamp(0.0, 1.0) * 100.0).round() as i32,
            "muted": out_muted,
        }))
    }
}

fn for_each_other_session(mut cb: impl FnMut(&str, u32, &ISimpleAudioVolume)) -> Result<(), String> {
    let device = default_render_endpoint()?;
    let my_pid = std::process::id();
    unsafe {
        let mgr: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| format!("IAudioSessionManager2: {e}"))?;
        let enumerator: IAudioSessionEnumerator = mgr
            .GetSessionEnumerator()
            .map_err(|e| format!("GetSessionEnumerator: {e}"))?;
        let count = enumerator.GetCount().map_err(|e| format!("GetCount: {e}"))?;
        for idx in 0..count {
            let Ok(ctrl): Result<IAudioSessionControl, _> = enumerator.GetSession(idx) else {
                continue;
            };
            let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let pid = ctrl2.GetProcessId().unwrap_or(0);
            if pid == 0 || pid == my_pid {
                continue;
            }
            let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>() else {
                continue;
            };
            let id_pwstr = match ctrl2.GetSessionInstanceIdentifier() {
                Ok(p) => p,
                Err(_) => continue,
            };
            let id = id_pwstr.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(id_pwstr.0 as _));
            if id.is_empty() {
                continue;
            }
            cb(&id, pid, &vol);
        }
    }
    Ok(())
}

/// Duck all non-Airfall render audio sessions to `ratio` (clamped 0.05..=0.50),
/// saving exact prior volumes so `restore_ducked_sessions` brings them back.
pub fn duck_other_sessions(ratio: f32) -> Result<Value, String> {
    let target = ratio.clamp(0.05, 0.50);
    let mut map = ducked_map()
        .lock()
        .map_err(|_| "duck state lock poisoned".to_string())?;
    let mut count = 0u32;
    let _ = for_each_other_session(|id, pid, vol| unsafe {
        let Ok(cur) = vol.GetMasterVolume() else {
            return;
        };
        if !map.contains_key(id) && cur > target + 0.01 {
            map.insert(
                id.to_string(),
                SavedSession {
                    pid,
                    original_volume: cur,
                },
            );
        }
        if cur > target && vol.SetMasterVolume(target, &GUID::zeroed()).is_ok() {
            count += 1;
        }
    });
    Ok(json!({ "ok": true, "ducked": true, "sessions": count, "tracked": map.len(), "ratio": target }))
}

/// Restore exact original volumes of any sessions ducked by `duck_other_sessions`.
pub fn restore_ducked_sessions() -> Result<Value, String> {
    let saved = {
        let mut map = ducked_map()
            .lock()
            .map_err(|_| "duck state lock poisoned".to_string())?;
        std::mem::take(&mut *map)
    };
    if saved.is_empty() {
        return Ok(json!({ "ok": true, "ducked": false, "restored": 0 }));
    }
    let mut restored = 0u32;
    let _ = for_each_other_session(|id, pid, vol| {
        if let Some(entry) = saved.get(id)
            && entry.pid == pid
            && unsafe { vol.SetMasterVolume(entry.original_volume.clamp(0.0, 1.0), &GUID::zeroed()) }.is_ok()
        {
            restored += 1;
        }
    });
    Ok(json!({ "ok": true, "ducked": false, "restored": restored }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn ratio_clamp_range_is_safe() {
        assert!((0.0f32.clamp(0.05, 0.50) - 0.05).abs() < 1e-6);
        assert!((0.9f32.clamp(0.05, 0.50) - 0.50).abs() < 1e-6);
        assert!((0.12f32.clamp(0.05, 0.50) - 0.12).abs() < 1e-6);
    }
}
