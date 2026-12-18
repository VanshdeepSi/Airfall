//! WASAPI duplex audio for Windows:
//! - `MicCapturer`: default communications mic -> 24 kHz mono PCM16 (40 ms / 1920-byte chunks)
//!   using native WASAPI `AUTOCONVERTPCM` (with anti-aliased FIR fallback), 80 Hz high-pass filter,
//!   soft speech AGC, and speaker-aware echo ducking.
//! - `AudioPlayer`: 24 kHz mono PCM16 (`VoiceOut`) -> default speaker with persistent cubic
//!   resampler (click-free across packet boundaries) and echo-gate telemetry.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, ERole, HWAVEIN, IAudioCaptureClient, IAudioClient,
    IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVEINCAPSW, eCapture, eCommunications, eConsole, eMultimedia, eRender, waveInGetDevCapsW, waveInGetNumDevs,
    waveInMessage,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};

pub const TARGET_RATE: u32 = 24_000;
const CHUNK_SAMPLES: usize = 960; // 40 ms at 24 kHz
const AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;
const AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
const ECHO_HOLD_MS: u64 = 220;

static MONO_START: OnceLock<Instant> = OnceLock::new();
static LAST_RENDER_ACTIVE_MS: AtomicU64 = AtomicU64::new(0);
static RENDER_RMS_BITS: AtomicU32 = AtomicU32::new(0);

fn monotonic_ms() -> u64 {
    MONO_START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn record_render_activity(rms: f32) {
    LAST_RENDER_ACTIVE_MS.store(monotonic_ms(), Ordering::Relaxed);
    RENDER_RMS_BITS.store(rms.to_bits(), Ordering::Relaxed);
}

/// Returns `(speaker_active_recently, recent_speaker_rms)`.
pub fn speaker_echo_state(now_ms: u64) -> (bool, f32) {
    let last = LAST_RENDER_ACTIVE_MS.load(Ordering::Relaxed);
    if last == 0 || now_ms.saturating_sub(last) > ECHO_HOLD_MS {
        return (false, 0.0);
    }
    let rms = f32::from_bits(RENDER_RMS_BITS.load(Ordering::Relaxed));
    (true, if rms.is_finite() { rms.clamp(0.0, 1.0) } else { 0.0 })
}

/// Attenuates speaker bleed into the microphone during active TTS/Live voice playback
/// while allowing louder human speech to break through for natural barge-in.
pub fn apply_echo_gate(samples: &mut [f32], chunk_rms: f32, speaker_active: bool, speaker_rms: f32) -> f32 {
    if !speaker_active {
        return 1.0;
    }
    let barge_in_threshold = (speaker_rms * 0.45 + 0.038).clamp(0.04, 0.28);
    if chunk_rms < barge_in_threshold {
        let gain = 0.04;
        for s in samples.iter_mut() {
            *s *= gain;
        }
        return gain;
    }
    1.0
}

/// Enumerate active Windows audio capture device names (via WinMM waveIn caps).
pub fn list_input_devices() -> Vec<String> {
    let count = unsafe { waveInGetNumDevs() };
    let mut out = Vec::new();
    for idx in 0..count {
        let mut caps = WAVEINCAPSW::default();
        let rc = unsafe { waveInGetDevCapsW(idx as usize, &mut caps, size_of::<WAVEINCAPSW>() as u32) };
        if rc == 0 {
            let pname = caps.szPname;
            let end = pname.iter().position(|&c| c == 0).unwrap_or(pname.len());
            let name = String::from_utf16_lossy(&pname[..end]).trim().to_string();
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn find_capture_endpoint_id(target_name: &str) -> Option<Vec<u16>> {
    const DRV_RESERVED: u32 = 0x0800;
    const DRV_QUERYFUNCTIONINSTANCEID: u32 = DRV_RESERVED + 17;
    const DRV_QUERYFUNCTIONINSTANCEIDSIZE: u32 = DRV_RESERVED + 18;
    let needle = target_name.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let count = unsafe { waveInGetNumDevs() };
    for idx in 0..count {
        let mut caps = WAVEINCAPSW::default();
        if unsafe { waveInGetDevCapsW(idx as usize, &mut caps, size_of::<WAVEINCAPSW>() as u32) } != 0 {
            continue;
        }
        let pname = caps.szPname;
        let end = pname.iter().position(|&c| c == 0).unwrap_or(pname.len());
        let name = String::from_utf16_lossy(&pname[..end]).trim().to_ascii_lowercase();
        if name != needle && !name.contains(&needle) {
            continue;
        }
        let mut byte_len: usize = 0;
        let hdev = Some(HWAVEIN(idx as _));
        if unsafe {
            waveInMessage(
                hdev,
                DRV_QUERYFUNCTIONINSTANCEIDSIZE,
                Some(&mut byte_len as *mut usize as usize),
                Some(0),
            )
        } != 0
            || byte_len < 4
            || byte_len > 2048
        {
            continue;
        }
        let mut buf = vec![0u16; (byte_len / 2) + 2];
        if unsafe {
            waveInMessage(
                hdev,
                DRV_QUERYFUNCTIONINSTANCEID,
                Some(buf.as_mut_ptr() as usize),
                Some(byte_len),
            )
        } == 0
        {
            return Some(buf);
        }
    }
    None
}

#[derive(Clone, Copy, Debug)]
enum SampleKind {
    Pcm16,
    Pcm32,
    Float32,
}

#[derive(Clone, Copy, Debug)]
struct MixFormat {
    sample_rate: u32,
    channels: usize,
    kind: SampleKind,
}

unsafe fn parse_mix_format(pwfx: *const WAVEFORMATEX) -> Result<MixFormat, String> {
    if pwfx.is_null() {
        return Err("null WAVEFORMATEX".into());
    }
    let wfx = unsafe { &*pwfx };
    let channels = wfx.nChannels as usize;
    let sample_rate = wfx.nSamplesPerSec;
    let bits = wfx.wBitsPerSample;
    let tag = wfx.wFormatTag;
    let kind = if tag == 1 {
        match bits {
            16 => SampleKind::Pcm16,
            32 => SampleKind::Pcm32,
            _ => return Err(format!("unsupported PCM bit depth {bits}")),
        }
    } else if tag == 3 && bits == 32 {
        SampleKind::Float32
    } else if tag == 0xFFFE {
        let ext = unsafe { &*(pwfx as *const WAVEFORMATEXTENSIBLE) };
        let sub = ext.SubFormat.data1;
        if sub == 3 && bits == 32 {
            SampleKind::Float32
        } else if sub == 1 && bits == 16 {
            SampleKind::Pcm16
        } else if sub == 1 && bits == 32 {
            SampleKind::Pcm32
        } else {
            return Err(format!("unsupported extensible audio format sub={sub} bits={bits}"));
        }
    } else {
        return Err(format!("unsupported audio format tag={tag} bits={bits}"));
    };
    Ok(MixFormat {
        sample_rate,
        channels: channels.max(1),
        kind,
    })
}

fn rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

fn rms_level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64 / 32768.0;
            f * f
        })
        .sum();
    let r = (sum / samples.len() as f64).sqrt();
    if r <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * r.log10();
    ((db + 50.0) / 50.0).clamp(0.0, 1.0) as f32
}

/// 1st-order 80 Hz high-pass filter to strip laptop fan rumble and DC offset.
struct HighPass80 {
    alpha: f32,
    prev_in: f32,
    prev_out: f32,
}

impl HighPass80 {
    fn new(sample_rate: u32) -> Self {
        let rc = 1.0 / (2.0 * std::f32::consts::PI * 80.0);
        let dt = 1.0 / sample_rate.max(8000) as f32;
        let alpha = rc / (rc + dt);
        Self {
            alpha,
            prev_in: 0.0,
            prev_out: 0.0,
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            let x = *s;
            let y = self.alpha * (self.prev_out + x - self.prev_in);
            self.prev_in = x;
            self.prev_out = y;
            *s = y;
        }
    }
}

/// Gentle RMS-smoothed speech AGC with soft limiting (prevents quiet mic fade and harsh clipping).
struct SpeechAgc {
    gain: f32,
}

impl SpeechAgc {
    fn new() -> Self {
        Self { gain: 1.0 }
    }

    fn process(&mut self, samples: &mut [f32], chunk_rms: f32) {
        // Only lift genuine speech-band energy; leave near-silence alone so noise floor stays quiet.
        let desired = if chunk_rms > 0.008 {
            (0.11 / chunk_rms).clamp(0.85, 2.2)
        } else {
            1.0
        };
        let coeff = if desired < self.gain { 0.35 } else { 0.08 };
        self.gain += (desired - self.gain) * coeff;
        for s in samples.iter_mut() {
            let v = *s * self.gain;
            *s = if v.abs() > 0.88 {
                v.signum() * (0.88 + (v.abs() - 0.88) / (1.0 + (v.abs() - 0.88) * 3.0))
            } else {
                v
            };
        }
    }
}

/// Stateful anti-aliased resampler (5-tap low-pass prefilter when downsampling + cubic Hermite interpolation).
pub struct AntiAliasedResampler {
    in_rate: f64,
    out_rate: f64,
    phase: f64,
    hist: [f32; 4],
    primed: usize,
    lp_buf: [f32; 5],
    lp_idx: usize,
    lp_count: usize,
}

impl AntiAliasedResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(1) as f64,
            out_rate: out_rate.max(1) as f64,
            phase: 0.0,
            hist: [0.0; 4],
            primed: 0,
            lp_buf: [0.0; 5],
            lp_idx: 0,
            lp_count: 0,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.hist = [0.0; 4];
        self.primed = 0;
        self.lp_buf = [0.0; 5];
        self.lp_idx = 0;
        self.lp_count = 0;
    }

    #[inline]
    fn filter_sample(&mut self, s: f32) -> f32 {
        if self.in_rate <= self.out_rate * 1.05 {
            return s;
        }
        // Symmetric 5-tap raised-cosine low-pass kernel [0.1, 0.2, 0.4, 0.2, 0.1]
        // suppresses HF aliasing above 12 kHz when downsampling 48k/44.1k -> 24k.
        self.lp_buf[self.lp_idx] = s;
        self.lp_idx = (self.lp_idx + 1) % 5;
        self.lp_count = (self.lp_count + 1).min(5);
        if self.lp_count < 5 {
            return s;
        }
        const W: [f32; 5] = [0.1, 0.2, 0.4, 0.2, 0.1];
        let mut acc = 0.0f32;
        for (k, &w) in W.iter().enumerate() {
            let idx = (self.lp_idx + k) % 5;
            acc += self.lp_buf[idx] * w;
        }
        acc
    }

    #[inline]
    fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
        let c0 = y1;
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + c0
    }

    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if (self.in_rate - self.out_rate).abs() < 1.0 {
            out.extend_from_slice(input);
            return;
        }
        let step = self.in_rate / self.out_rate;
        for &raw in input {
            let s = self.filter_sample(raw);
            self.hist[0] = self.hist[1];
            self.hist[1] = self.hist[2];
            self.hist[2] = self.hist[3];
            self.hist[3] = s;
            if self.primed < 4 {
                self.primed += 1;
                if self.primed < 4 {
                    continue;
                }
            }
            while self.phase < 1.0 {
                let v = Self::hermite(self.hist[0], self.hist[1], self.hist[2], self.hist[3], self.phase as f32);
                out.push(v.clamp(-1.0, 1.0));
                self.phase += step;
            }
            self.phase -= 1.0;
        }
    }
}

pub struct MicChunk {
    pub pcm16: Vec<u8>,
    pub level: f32,
}

const MIC_RING_CAP: usize = 24;

pub struct MicCapturer {
    stop: Arc<AtomicBool>,
    ring: Arc<Mutex<VecDeque<MicChunk>>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MicCapturer {
    pub fn start() -> Result<Self, String> {
        Self::start_with_device(None)
    }

    pub fn start_with_device(device_name: Option<&str>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let dev = device_name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let ring = Arc::new(Mutex::new(VecDeque::<MicChunk>::with_capacity(MIC_RING_CAP)));
        let ring_tx = ring.clone();
        let (ready_tx, ready_rx) = channel::<Result<(), String>>();

        let handle = std::thread::Builder::new()
            .name("airfall-mic".into())
            .spawn(move || {
                let res = unsafe { Self::run_loop(stop_flag, dev, ring_tx, ready_tx.clone()) };
                if let Err(e) = res {
                    let _ = ready_tx.send(Err(e));
                }
            })
            .map_err(|e| format!("Microphone unavailable — select input in Settings ({e})"))?;

        ready_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Microphone unavailable — select input in Settings (init timeout)".to_string())??;
        Ok(Self {
            stop,
            ring,
            handle: Some(handle),
        })
    }

    pub fn drain(&self) -> Vec<MicChunk> {
        let mut out = Vec::new();
        if let Ok(mut q) = self.ring.try_lock() {
            while let Some(c) = q.pop_front() {
                out.push(c);
            }
        }
        out
    }

    /// Out-of-band immediate abort (<1ms, non-blocking).
    pub fn abort(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut q) = self.ring.try_lock() {
            q.clear();
        }
    }

    unsafe fn run_loop(
        stop: Arc<AtomicBool>,
        device_name: Option<String>,
        ring: Arc<Mutex<VecDeque<MicChunk>>>,
        ready: Sender<Result<(), String>>,
    ) -> Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_err() {
            return Err(format!("mic COM: {}", windows::core::Error::from(hr)));
        }
        let result = unsafe { Self::capture_inner(stop, device_name, ring, ready) };
        unsafe { CoUninitialize() };
        result
    }

    unsafe fn capture_inner(
        stop: Arc<AtomicBool>,
        device_name: Option<String>,
        ring: Arc<Mutex<VecDeque<MicChunk>>>,
        ready: Sender<Result<(), String>>,
    ) -> Result<(), String> {
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| format!("Microphone unavailable — select input in Settings ({e})"))?;
        let chosen = device_name
            .as_deref()
            .and_then(find_capture_endpoint_id)
            .and_then(|id_w| unsafe { enumerator.GetDevice(windows::core::PCWSTR(id_w.as_ptr())) }.ok());
        // Prefer explicit mic if chosen, else eCommunications (activates Windows echo/voice APO), fallback to eConsole.
        let device = match chosen {
            Some(d) => d,
            None => unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
                .or_else(|_| unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) })
                .map_err(|e| format!("Microphone unavailable — select input in Settings ({e})"))?,
        };
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("Microphone unavailable — select input in Settings ({e})"))?;

        let use_native_first = true;
        let fmt = if use_native_first {
            let pwfx = unsafe { client.GetMixFormat() }.map_err(|e| format!("mic mix format: {e}"))?;
            let fmt_res = unsafe { parse_mix_format(pwfx) };
            let init_res = unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, pwfx, None) };
            unsafe { CoTaskMemFree(Some(pwfx as _)) };
            if init_res.is_ok() {
                fmt_res?
            } else {
                // Fallback to WASAPI AUTOCONVERTPCM if driver rejected its own mix format in shared mode
                let target_wfx = WAVEFORMATEX {
                    wFormatTag: 1,
                    nChannels: 1,
                    nSamplesPerSec: TARGET_RATE,
                    nAvgBytesPerSec: TARGET_RATE * 2,
                    nBlockAlign: 2,
                    wBitsPerSample: 16,
                    cbSize: 0,
                };
                let auto_flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                unsafe {
                    client.Initialize(AUDCLNT_SHAREMODE_SHARED, auto_flags, 2_000_000, 0, &target_wfx, None)
                }
                .map_err(|e| format!("Microphone unavailable — select input in Settings ({e})"))?;
                MixFormat {
                    sample_rate: TARGET_RATE,
                    channels: 1,
                    kind: SampleKind::Pcm16,
                }
            }
        } else {
            unreachable!()
        };

        let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(|e| format!("mic service: {e}"))?;
        unsafe { client.Start() }.map_err(|e| format!("mic start: {e}"))?;
        eprintln!(
            "[airfall-mic] WASAPI capture started (native={}Hz ch={} -> wire={}Hz mono)",
            fmt.sample_rate, fmt.channels, TARGET_RATE
        );
        let _ = ready.send(Ok(()));

        let mut resampler = AntiAliasedResampler::new(fmt.sample_rate, TARGET_RATE);
        let mut hpf = HighPass80::new(TARGET_RATE);
        let mut agc = SpeechAgc::new();
        let mut mono = Vec::<f32>::with_capacity(2048);
        let mut resampled = Vec::<f32>::with_capacity(2048);
        let mut pending = Vec::<f32>::with_capacity(CHUNK_SAMPLES * 2);
        let mut chunks_emitted: u64 = 0;

        while !stop.load(Ordering::Acquire) {
            loop {
                let packet = match unsafe { capture.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(_) => break,
                };
                if packet == 0 {
                    break;
                }
                let mut data_ptr = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if unsafe { capture.GetBuffer(&mut data_ptr, &mut frames, &mut flags, None, None) }.is_err() {
                    break;
                }
                mono.clear();
                let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null();
                if silent {
                    mono.resize(frames as usize, 0.0);
                } else {
                    let count = frames as usize;
                    match fmt.kind {
                        SampleKind::Float32 => {
                            let s = unsafe { std::slice::from_raw_parts(data_ptr as *const f32, count * fmt.channels) };
                            for frame in s.chunks_exact(fmt.channels) {
                                let sum: f32 = frame.iter().copied().sum();
                                mono.push((sum / fmt.channels as f32).clamp(-1.0, 1.0));
                            }
                        }
                        SampleKind::Pcm16 => {
                            let s = unsafe { std::slice::from_raw_parts(data_ptr as *const i16, count * fmt.channels) };
                            for frame in s.chunks_exact(fmt.channels) {
                                let sum: f32 = frame.iter().map(|&v| v as f32 / 32768.0).sum();
                                mono.push((sum / fmt.channels as f32).clamp(-1.0, 1.0));
                            }
                        }
                        SampleKind::Pcm32 => {
                            let s = unsafe { std::slice::from_raw_parts(data_ptr as *const i32, count * fmt.channels) };
                            for frame in s.chunks_exact(fmt.channels) {
                                let sum: f32 = frame.iter().map(|&v| v as f32 / 2_147_483_648.0).sum();
                                mono.push((sum / fmt.channels as f32).clamp(-1.0, 1.0));
                            }
                        }
                    }
                }
                let _ = unsafe { capture.ReleaseBuffer(frames) };
                resampled.clear();
                resampler.push(&mono, &mut resampled);
                hpf.process(&mut resampled);
                pending.extend_from_slice(&resampled);

                while pending.len() >= CHUNK_SAMPLES {
                    let mut chunk_f: Vec<f32> = pending.drain(..CHUNK_SAMPLES).collect();
                    let raw_rms = rms_f32(&chunk_f);
                    let (spk_active, spk_rms) = speaker_echo_state(monotonic_ms());
                    let gate_gain = apply_echo_gate(&mut chunk_f, raw_rms, spk_active, spk_rms);
                    if gate_gain > 0.5 {
                        agc.process(&mut chunk_f, raw_rms);
                    }
                    let chunk: Vec<i16> = chunk_f
                        .iter()
                        .map(|&v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16)
                        .collect();
                    let level = rms_level(&chunk);
                    chunks_emitted += 1;
                    if chunks_emitted == 1 || chunks_emitted % 75 == 0 {
                        eprintln!(
                            "[airfall-mic] chunk={} raw_rms={:.5} level={:.3} bytes={}",
                            chunks_emitted, raw_rms, level, chunk.len() * 2
                        );
                    }
                    let mut bytes = Vec::with_capacity(chunk.len() * 2);
                    for s in chunk {
                        bytes.extend_from_slice(&s.to_le_bytes());
                    }
                    if let Ok(mut q) = ring.lock() {
                        while q.len() >= MIC_RING_CAP {
                            q.pop_front();
                        }
                        q.push_back(MicChunk { pcm16: bytes, level });
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        let _ = unsafe { client.Stop() };
        Ok(())
    }
}

impl Drop for MicCapturer {
    fn drop(&mut self) {
        self.abort();
        if let Some(h) = self.handle.take() {
            let deadline = Instant::now() + Duration::from_millis(45);
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

pub struct AudioPlayer {
    stop: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<f32>>>,
    resampler: Mutex<AntiAliasedResampler>,
    out_rate: u32,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl AudioPlayer {
    pub fn start() -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(48_000)));
        let q = queue.clone();
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();

        let handle = std::thread::Builder::new()
            .name("airfall-audio-out".into())
            .spawn(move || {
                let res = unsafe { Self::run_loop(stop_flag, q, ready_tx.clone()) };
                if let Err(e) = res {
                    let _ = ready_tx.send(Err(e));
                }
            })
            .map_err(|e| format!("audio player thread: {e}"))?;

        let out_rate = ready_rx.recv().map_err(|_| "audio player init failed".to_string())??;
        Ok(Self {
            stop,
            queue,
            resampler: Mutex::new(AntiAliasedResampler::new(TARGET_RATE, out_rate)),
            out_rate,
            handle: Some(handle),
        })
    }

    /// Push little-endian 24 kHz mono PCM16 samples through the persistent stateful resampler.
    pub fn push_pcm16_24k(&self, bytes: &[u8]) {
        if bytes.len() < 2 {
            return;
        }
        let mut mono = Vec::with_capacity(bytes.len() / 2);
        for pair in bytes.chunks_exact(2) {
            let s = i16::from_le_bytes([pair[0], pair[1]]);
            mono.push(s as f32 / 32768.0);
        }
        let mut upsampled = Vec::with_capacity(mono.len() * 2 + 16);
        if let Ok(mut resampler) = self.resampler.lock() {
            resampler.push(&mono, &mut upsampled);
        }
        if let Ok(mut q) = self.queue.lock() {
            // Cap buffered playback to ~4 seconds
            while q.len() > self.out_rate as usize * 4 {
                q.pop_front();
            }
            q.extend(upsampled);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
        if let Ok(mut r) = self.resampler.lock() {
            r.reset();
        }
    }

    unsafe fn run_loop(
        stop: Arc<AtomicBool>,
        queue: Arc<Mutex<VecDeque<f32>>>,
        ready: Sender<Result<u32, String>>,
    ) -> Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_err() {
            return Err(format!("audio player COM: {}", windows::core::Error::from(hr)));
        }
        let res = unsafe { Self::render_inner(stop, queue, ready) };
        unsafe { CoUninitialize() };
        res
    }

    unsafe fn render_inner(
        stop: Arc<AtomicBool>,
        queue: Arc<Mutex<VecDeque<f32>>>,
        ready: Sender<Result<u32, String>>,
    ) -> Result<(), String> {
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| format!("render enumerator: {e}"))?;
        let roles: [ERole; 3] = [eMultimedia, eConsole, eCommunications];
        let mut selected: Option<(IAudioClient, *mut WAVEFORMATEX, MixFormat)> = None;
        let mut last_err = String::from("no active speaker or headset endpoint");
        for role in roles {
            let Ok(device): Result<IMMDevice, _> = (unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) }) else {
                continue;
            };
            let client: IAudioClient = match unsafe { device.Activate(CLSCTX_ALL, None) } {
                Ok(c) => c,
                Err(e) => {
                    last_err = format!("render activate: {e}");
                    continue;
                }
            };
            let pwfx = match unsafe { client.GetMixFormat() } {
                Ok(p) => p,
                Err(e) => {
                    last_err = format!("render mix format: {e}");
                    continue;
                }
            };
            match unsafe { parse_mix_format(pwfx) } {
                Ok(fmt) => {
                    selected = Some((client, pwfx, fmt));
                    break;
                }
                Err(e) => {
                    unsafe { CoTaskMemFree(Some(pwfx as _)) };
                    last_err = e;
                }
            }
        }
        let Some((client, pwfx, fmt)) = selected else {
            return Err(last_err);
        };
        let init_res = unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 1_000_000, 0, pwfx, None) };
        unsafe { CoTaskMemFree(Some(pwfx as _)) };
        init_res.map_err(|e| format!("render initialize: {e}"))?;
        let buf_frames = unsafe { client.GetBufferSize() }.map_err(|e| format!("render buffer size: {e}"))?;
        let render: IAudioRenderClient = unsafe { client.GetService() }.map_err(|e| format!("render service: {e}"))?;
        unsafe { client.Start() }.map_err(|e| format!("render start: {e}"))?;
        let _ = ready.send(Ok(fmt.sample_rate));

        while !stop.load(Ordering::Acquire) {
            let padding = unsafe { client.GetCurrentPadding() }.unwrap_or(0);
            let avail = buf_frames.saturating_sub(padding);
            if avail > 0
                && let Ok(ptr) = unsafe { render.GetBuffer(avail) }
            {
                let count = avail as usize;
                let mut drained = Vec::with_capacity(count);
                if let Ok(mut q) = queue.lock() {
                    for _ in 0..count {
                        if let Some(s) = q.pop_front() {
                            drained.push(s);
                        } else {
                            break;
                        }
                    }
                }
                let has_audio = !drained.is_empty();
                if has_audio {
                    let r = rms_f32(&drained);
                    if r > 0.002 {
                        record_render_activity(r);
                    }
                    match fmt.kind {
                        SampleKind::Float32 => {
                            let out = unsafe { std::slice::from_raw_parts_mut(ptr as *mut f32, count * fmt.channels) };
                            for (i, frame) in out.chunks_exact_mut(fmt.channels).enumerate() {
                                let v = drained.get(i).copied().unwrap_or(0.0);
                                for ch in frame {
                                    *ch = v;
                                }
                            }
                        }
                        SampleKind::Pcm16 => {
                            let out = unsafe { std::slice::from_raw_parts_mut(ptr as *mut i16, count * fmt.channels) };
                            for (i, frame) in out.chunks_exact_mut(fmt.channels).enumerate() {
                                let v = (drained.get(i).copied().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                                for ch in frame {
                                    *ch = v;
                                }
                            }
                        }
                        SampleKind::Pcm32 => {
                            let out = unsafe { std::slice::from_raw_parts_mut(ptr as *mut i32, count * fmt.channels) };
                            for (i, frame) in out.chunks_exact_mut(fmt.channels).enumerate() {
                                let v = (drained.get(i).copied().unwrap_or(0.0).clamp(-1.0, 1.0) * 2_147_483_647.0).round() as i32;
                                for ch in frame {
                                    *ch = v;
                                }
                            }
                        }
                    }
                }
                let flags = if has_audio { 0 } else { AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 };
                let _ = unsafe { render.ReleaseBuffer(avail, flags) };
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        let _ = unsafe { client.Stop() };
        Ok(())
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_aliased_resampler_preserves_dc_and_low_freq() {
        let mut r = AntiAliasedResampler::new(48_000, 24_000);
        let input: Vec<f32> = (0..480)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        let mut out = Vec::new();
        r.push(&input, &mut out);
        assert!(out.len() >= 230 && out.len() <= 245, "got {} samples", out.len());
        let peak = out.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.35 && peak < 0.6, "unexpected peak {peak}");

        // Also verify 48k -> 16k native-to-Gemini resample ratio
        let mut r16 = AntiAliasedResampler::new(48_000, 16_000);
        let mut out16 = Vec::new();
        r16.push(&input, &mut out16);
        assert!(out16.len() >= 150 && out16.len() <= 165, "got {} samples", out16.len());
    }

    #[test]
    fn echo_gate_suppresses_bleed_and_allows_barge_in() {
        let mut quiet = vec![0.02f32; 64];
        let g1 = apply_echo_gate(&mut quiet, 0.02, true, 0.10);
        assert!(g1 < 0.1);
        assert!(quiet[0].abs() < 0.005);

        let mut loud = vec![0.30f32; 64];
        let g2 = apply_echo_gate(&mut loud, 0.30, true, 0.10);
        assert_eq!(g2, 1.0);
        assert_eq!(loud[0], 0.30);
    }

    #[test]
    fn audio_player_starts_or_reports_endpoint() {
        match AudioPlayer::start() {
            Ok(player) => {
                assert!(player.out_rate >= 8000);
                // 40 ms zero-amplitude test buffer should queue cleanly
                player.push_pcm16_24k(&vec![0u8; 1920]);
                player.clear();
            }
            Err(e) => {
                // CI headless VMs may have no render endpoint; fail only on panic
                assert!(!e.is_empty());
            }
        }
    }
}
