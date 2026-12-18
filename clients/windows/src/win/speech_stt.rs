//! On-device Windows Speech Recognition (`System.Speech.Recognition.SpeechRecognitionEngine`)
//! bridge for local voice transcription on providers without native realtime sockets
//! (Anthropic Claude, OpenRouter, Local Ollama). Runs zero cloud calls ($0 cost) in a warm
//! hidden worker process that aborts instantaneously on `Stop` / `Esc x 2`.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_WAV_B64_BYTES: usize = 20 * 1024 * 1024;

static WORKER: OnceLock<Mutex<Option<SttWorker>>> = OnceLock::new();
static ACTIVE_PID: AtomicU32 = AtomicU32::new(0);
static ABORTED: AtomicBool = AtomicBool::new(false);
static SEQ: AtomicU64 = AtomicU64::new(1);

struct SttWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[derive(Deserialize)]
struct WorkerReply {
    ok: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    error: String,
}

fn worker_slot() -> &'static Mutex<Option<SttWorker>> {
    WORKER.get_or_init(|| Mutex::new(None))
}

fn spawn_worker() -> Result<SttWorker, String> {
    let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$rec.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
while (($line = [Console]::In.ReadLine()) -ne $null) {
    $p = $line.Trim()
    if (-not $p) { continue }
    try {
        $rec.SetInputToWaveFile($p)
        $parts = @()
        while ($true) {
            $res = $rec.Recognize()
            if ($null -eq $res) { break }
            if ($res.Text) { $parts += $res.Text }
        }
        $rec.SetInputToNull()
        [Console]::Out.WriteLine((@{ ok = $true; text = ($parts -join ' ') } | ConvertTo-Json -Compress))
    } catch {
        try { $rec.SetInputToNull() } catch {}
        [Console]::Out.WriteLine((@{ ok = $false; error = $_.Exception.Message } | ConvertTo-Json -Compress))
    }
    [Console]::Out.Flush()
}
"#;
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().map_err(|e| format!("spawn SpeechRecognition worker: {e}"))?;
    ACTIVE_PID.store(child.id(), Ordering::SeqCst);
    let stdin = child.stdin.take().ok_or_else(|| "stt worker stdin missing".to_string())?;
    let stdout = child.stdout.take().ok_or_else(|| "stt worker stdout missing".to_string())?;
    Ok(SttWorker {
        child,
        stdin,
        stdout: BufReader::new(stdout),
    })
}

/// Immediately cancel any in-flight Windows Speech transcription (`<5ms`).
pub fn abort() {
    ABORTED.store(true, Ordering::SeqCst);
    let pid = ACTIVE_PID.swap(0, Ordering::SeqCst);
    if pid != 0 {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(handle, 1);
                let _ = CloseHandle(handle);
            }
        }
    }
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte: 0x{b:02x}")),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

struct TempWav(PathBuf);

impl Drop for TempWav {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn transcribe_wav_b64(wav_b64: &str) -> Result<String, String> {
    let trimmed = wav_b64.trim();
    if trimmed.is_empty() {
        return Err("empty wav_b64 payload".into());
    }
    if trimmed.len() > MAX_WAV_B64_BYTES {
        return Err("audio clip too large for local STT".into());
    }
    ABORTED.store(false, Ordering::SeqCst);
    let wav_bytes = decode_base64(trimmed)?;
    if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" {
        return Err("invalid WAV header".into());
    }
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let wav_path = std::env::temp_dir().join(format!("airfall_stt_{}_{id}.wav", std::process::id()));
    fs::write(&wav_path, &wav_bytes).map_err(|e| format!("write temp wav: {e}"))?;
    let _guard = TempWav(wav_path.clone());

    let mut slot = worker_slot().lock().map_err(|_| "stt worker lock poisoned".to_string())?;
    for attempt in 0..2 {
        if ABORTED.load(Ordering::SeqCst) {
            return Err("aborted".into());
        }
        if slot.is_none() {
            *slot = Some(spawn_worker()?);
        }
        let worker = slot.as_mut().expect("worker present");
        let path_str = wav_path.to_string_lossy();
        if writeln!(worker.stdin, "{path_str}").is_ok() && worker.stdin.flush().is_ok() {
            let mut line = String::new();
            match worker.stdout.read_line(&mut line) {
                Ok(n) if n > 0 => {
                    let parsed: WorkerReply =
                        serde_json::from_str(line.trim()).map_err(|e| format!("stt bad json: {e}"))?;
                    if parsed.ok {
                        return Ok(parsed.text.trim().to_string());
                    }
                    return Err(if parsed.error.is_empty() {
                        "local speech recognition failed".into()
                    } else {
                        parsed.error
                    });
                }
                _ => {}
            }
        }
        // Respawn once if worker crashed or was killed.
        if let Some(mut old) = slot.take() {
            let _ = old.child.kill();
            let _ = old.child.wait();
        }
        ACTIVE_PID.store(0, Ordering::SeqCst);
        if ABORTED.load(Ordering::SeqCst) {
            return Err("aborted".into());
        }
        if attempt == 1 {
            return Err("local speech worker exited unexpectedly".into());
        }
    }
    Err("local speech worker failed".into())
}

#[cfg(test)]
mod tests {
    use super::decode_base64;

    #[test]
    fn decodes_standard_base64_cleanly() {
        assert_eq!(decode_base64("UklGRg==").unwrap(), b"RIFF");
        assert_eq!(decode_base64("QWlyZmFsbA==").unwrap(), b"Airfall");
        assert!(decode_base64("invalid*char").is_err());
    }
}
