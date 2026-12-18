//! On-device Windows SAPI speech synthesis (`System.Speech`) + WASAPI/COM `ISpVoice`
//! with persona matching across Airfall voices and immediate `stop()` support.

use std::sync::mpsc::{Sender, channel};

use windows::Win32::Media::Speech::{
    IEnumSpObjectTokens, ISpObjectToken, ISpVoice, SPF_ASYNC, SPF_PURGEBEFORESPEAK, SpObjectTokenCategory, SpVoice,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::PCWSTR;

enum Msg {
    Speak(String),
    SetPersona(String),
    Stop,
}

fn want_female_sapi(persona: &str) -> Option<bool> {
    let p = persona.trim().to_ascii_lowercase();
    if matches!(
        p.as_str(),
        "kore" | "aoede" | "leda" | "zephyr" | "marin" | "coral" | "shimmer" | "zira"
    ) {
        Some(true)
    } else if matches!(
        p.as_str(),
        "puck" | "charon" | "fenrir" | "orus" | "cedar" | "alloy" | "ash" | "echo" | "sage" | "verse" | "david"
    ) {
        Some(false)
    } else {
        None
    }
}

unsafe fn apply_persona(voice: &ISpVoice, persona: &str) {
    let _ = unsafe { voice.SetVolume(100) };
    let rate = match persona.trim().to_ascii_lowercase().as_str() {
        "charon" | "orus" | "cedar" | "ash" => -1,
        "puck" | "zephyr" | "coral" => 1,
        _ => 0,
    };
    let _ = unsafe { voice.SetRate(rate) };

    let Some(female) = want_female_sapi(persona) else {
        return;
    };
    let cat: Result<windows::Win32::Media::Speech::ISpObjectTokenCategory, _> =
        unsafe { CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL) };
    let Ok(cat) = cat else {
        return;
    };
    let cat_id: Vec<u16> = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Speech\\Voices"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    if unsafe { cat.SetId(PCWSTR(cat_id.as_ptr()), false) }.is_err() {
        return;
    }
    let Ok(tokens): Result<IEnumSpObjectTokens, _> = (unsafe { cat.EnumTokens(PCWSTR::null(), PCWSTR::null()) }) else {
        return;
    };
    let mut fetched = 0u32;
    let mut tok_arr: [Option<ISpObjectToken>; 1] = [None];
    while unsafe { tokens.Next(1, tok_arr.as_mut_ptr(), Some(&mut fetched)) }.is_ok() && fetched == 1 {
        if let Some(tok) = tok_arr[0].take() {
            if let Ok(id_ptr) = unsafe { tok.GetId() }
                && !id_ptr.is_null()
            {
                let id_str = unsafe { id_ptr.to_string() }.unwrap_or_default().to_ascii_lowercase();
                unsafe { CoTaskMemFree(Some(id_ptr.as_ptr() as _)) };
                if (female && id_str.contains("zira")) || (!female && id_str.contains("david")) {
                    let _ = unsafe { voice.SetVoice(&tok) };
                    break;
                }
            }
        }
        fetched = 0;
    }
}

pub struct SystemSpeech {
    tx: Sender<Msg>,
}

impl SystemSpeech {
    pub fn start() -> Result<Self, String> {
        let (tx, rx) = channel::<Msg>();
        let (ready_tx, ready_rx) = channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("airfall-tts".into())
            .spawn(move || unsafe {
                let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                if hr.is_err() {
                    let _ = ready_tx.send(Err(format!("tts COM: {}", windows::core::Error::from(hr))));
                    return;
                }
                let voice: Result<ISpVoice, _> = CoCreateInstance(&SpVoice, None, CLSCTX_ALL);
                let Ok(voice) = voice else {
                    let _ = ready_tx.send(Err("tts: could not create SpVoice".into()));
                    CoUninitialize();
                    return;
                };
                let _ = voice.SetVolume(100);
                let _ = ready_tx.send(Ok(()));
                while let Ok(msg) = rx.recv() {
                    match msg {
                        Msg::Speak(text) => {
                            let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                            let _ = voice.Speak(PCWSTR(w.as_ptr()), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None);
                        }
                        Msg::SetPersona(persona) => {
                            apply_persona(&voice, &persona);
                        }
                        Msg::Stop => {
                            let _ = voice.Speak(PCWSTR::null(), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None);
                        }
                    }
                }
                drop(voice);
                CoUninitialize();
            })
            .map_err(|e| format!("tts thread: {e}"))?;
        ready_rx.recv().map_err(|_| "tts init failed".to_string())??;
        Ok(Self { tx })
    }

    pub fn speak(&self, text: &str) {
        let t = text.trim();
        if !t.is_empty() {
            let _ = self.tx.send(Msg::Speak(t.to_string()));
        }
    }

    pub fn set_voice_persona(&self, persona: &str) {
        let p = persona.trim();
        if !p.is_empty() {
            let _ = self.tx.send(Msg::SetPersona(p.to_string()));
        }
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Msg::Stop);
    }
}
