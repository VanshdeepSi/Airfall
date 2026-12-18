//! Bundled Python brain process supervisor (`brain\python\python.exe`).
//! Uses a Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) plus a kept-open
//! stdin pipe (`FREEFALL_EXIT_WITH_APP=1`) so the child never outlives `Airfall.exe`.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};

use crate::crypto::{self, OWNER_APP_ROLE, OWNER_BRAIN_ROLE};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrainOutcome {
    Started(String),
    AlreadyRunning,
    Failed(String),
}

struct JobGuard(HANDLE);

unsafe impl Send for JobGuard {}
unsafe impl Sync for JobGuard {}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LaunchSig {
    brain_url: String,
    provider: String,
    fast_provider: String,
    decider: String,
    live_provider: String,
    stt: String,
    language: String,
    thinking_level: String,
    live_media_resolution: String,
    live_silence_ms: u32,
    autopilot: bool,
    shell_api_url: Option<String>,
    tracker_udp_addr: Option<String>,
    ollama_base_url: String,
    keys: BTreeMap<String, String>,
}

pub struct BrainSupervisor {
    child: Option<Child>,
    _stdin: Option<ChildStdin>,
    _job: Option<JobGuard>,
    owner_token: Option<String>,
    last_sig: Option<LaunchSig>,
}

impl Default for BrainSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl BrainSupervisor {
    pub fn new() -> Self {
        Self {
            child: None,
            _stdin: None,
            _job: None,
            owner_token: None,
            last_sig: None,
        }
    }

    pub fn log_path() -> PathBuf {
        let dir = crate::state::data_dir().join("Logs");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("brain.log")
    }

    pub fn find_python() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let mut candidates = vec![
            dir.join("brain").join("python").join("python.exe"),
            dir.join(".venv").join("Scripts").join("python.exe"),
        ];
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("brain").join("python").join("python.exe"));
            candidates.push(parent.join(".venv").join("Scripts").join("python.exe"));
            if let Some(grand) = parent.parent() {
                candidates.push(grand.join(".venv").join("Scripts").join("python.exe"));
                if let Some(great) = grand.parent() {
                    candidates.push(great.join(".venv").join("Scripts").join("python.exe"));
                }
            }
        }
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(local_app)
                    .join("Airfall")
                    .join("brain")
                    .join("python")
                    .join("python.exe"),
            );
        }
        if let Some(path_var) = std::env::var_os("PATH") {
            for entry in std::env::split_paths(&path_var) {
                candidates.push(entry.join("python.exe"));
            }
        }
        for candidate in candidates {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    pub fn parse_local_port(url: &str) -> Option<(String, u16)> {
        let rest = url.strip_prefix("ws://")?;
        let host_port = rest.split('/').next()?;
        let (host, port_s) = host_port.rsplit_once(':')?;
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return None;
        }
        let port: u16 = port_s.parse().ok()?;
        Some((if host == "localhost" { "127.0.0.1" } else { host }.to_string(), port))
    }

    pub fn is_listening(host: &str, port: u16) -> bool {
        let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
            return false;
        };
        TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
    }

    pub fn is_running(&mut self) -> bool {
        if let Some(c) = &mut self.child {
            match c.try_wait() {
                Ok(None) => true,
                _ => {
                    self.child = None;
                    false
                }
            }
        } else {
            false
        }
    }

    pub fn owner_credentials(&self) -> Option<(String, String, String)> {
        let token = self.owner_token.as_ref()?;
        let nonce = crypto::random_hex(24).ok()?;
        let app_proof = crypto::owner_proof(token, OWNER_APP_ROLE, &nonce);
        let brain_proof = crypto::owner_proof(token, OWNER_BRAIN_ROLE, &nonce);
        Some((nonce, app_proof, brain_proof))
    }

    pub fn ensure(
        &mut self,
        brain_url: &str,
        provider: &str,
        fast_provider: &str,
        decider: &str,
        live_provider: &str,
        live_voice: &str,
        stt: &str,
        language: &str,
        thinking_level: &str,
        live_media_resolution: &str,
        live_silence_ms: u32,
        autopilot: bool,
        shell_api_url: Option<&str>,
        tracker_udp_addr: Option<&str>,
        shell_token: Option<&str>,
        ollama_base_url: &str,
        keys: BTreeMap<String, String>,
    ) -> BrainOutcome {
        let Some((host, mut port)) = Self::parse_local_port(brain_url) else {
            return BrainOutcome::AlreadyRunning;
        };
        let mut active_url = brain_url.to_string();
        if !self.is_running() && Self::is_listening(&host, port) {
            if let Ok(listener) = TcpListener::bind("127.0.0.1:0")
                && let Ok(addr) = listener.local_addr()
            {
                port = addr.port();
                active_url = format!("ws://{host}:{port}/v1/session");
                drop(listener);
            } else {
                self.owner_token = None;
                return BrainOutcome::AlreadyRunning;
            }
        }
        let sig = LaunchSig {
            brain_url: active_url.clone(),
            provider: provider.to_string(),
            fast_provider: fast_provider.to_string(),
            decider: decider.to_string(),
            live_provider: live_provider.to_string(),
            stt: stt.to_string(),
            language: language.to_string(),
            thinking_level: thinking_level.to_string(),
            live_media_resolution: live_media_resolution.to_string(),
            live_silence_ms,
            autopilot,
            shell_api_url: shell_api_url.map(str::to_string),
            tracker_udp_addr: tracker_udp_addr.map(str::to_string),
            ollama_base_url: ollama_base_url.to_string(),
            keys: keys.clone(),
        };
        if self.is_running() {
            if self.last_sig.as_ref() == Some(&sig) && Self::is_listening(&host, port) {
                return BrainOutcome::Started(active_url);
            }
            self.stop();
            // After stopping our prior child, wait briefly for port release or switch to an ephemeral port if still busy.
            for _ in 0..10 {
                if !Self::is_listening(&host, port) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            if Self::is_listening(&host, port)
                && let Ok(listener) = TcpListener::bind("127.0.0.1:0")
                && let Ok(addr) = listener.local_addr()
            {
                port = addr.port();
                active_url = format!("ws://{host}:{port}/v1/session");
            }
        }
        let Some(python) = Self::find_python() else {
            return BrainOutcome::Failed(
                "Bundled Python brain not found next to Airfall.exe (expected brain\\python\\python.exe).".into(),
            );
        };
        let token = match crypto::random_hex(32) {
            Ok(t) => t,
            Err(e) => return BrainOutcome::Failed(e),
        };
        let log_path = Self::log_path();
        let stdout_file = OpenOptions::new().create(true).write(true).truncate(true).open(&log_path);
        let stderr_file = stdout_file.as_ref().ok().and_then(|f| f.try_clone().ok());

        let mut cmd = Command::new(&python);
        let mut args = vec![
            "-I".to_string(),
            "-B".to_string(),
            "-m".to_string(),
            "freefall.cli".to_string(),
            "serve".to_string(),
            "--host".to_string(),
            host.clone(),
            "--port".to_string(),
            port.to_string(),
            "--provider".to_string(),
            provider.to_string(),
            "--fast-provider".to_string(),
            fast_provider.to_string(),
            "--decider".to_string(),
            decider.to_string(),
            "--live-provider".to_string(),
            live_provider.to_string(),
            "--stt".to_string(),
            stt.to_string(),
            "--thinking-level".to_string(),
            thinking_level.to_string(),
        ];
        let voice_clean = if live_voice.trim().is_empty() {
            "Kore"
        } else {
            live_voice.trim()
        };
        args.push("--live-voice".to_string());
        args.push(voice_clean.to_string());
        if !language.trim().is_empty() {
            args.push("--stt-language".to_string());
            args.push(language.trim().to_string());
        }
        let res_flag = match live_media_resolution.trim().to_ascii_lowercase().as_str() {
            "high" => "MEDIA_RESOLUTION_HIGH",
            "low" => "MEDIA_RESOLUTION_LOW",
            _ => "MEDIA_RESOLUTION_MEDIUM",
        };
        args.push("--live-media-resolution".to_string());
        args.push(res_flag.to_string());
        args.push("--live-silence-ms".to_string());
        args.push(live_silence_ms.clamp(250, 2500).to_string());
        if autopilot {
            args.push("--autopilot".to_string());
        }
        cmd.args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .env("FREEFALL_OWNER_TOKEN", &token)
        .env("FREEFALL_EXIT_WITH_APP", "1")
        .env("FREEFALL_AUTOPILOT", if autopilot { "1" } else { "0" })
        .env("FREEFALL_LIVE_VOICE", voice_clean)
        .env("AIRFALL_LIVE_VOICE", voice_clean)
        .env("OPENBLAS_NUM_THREADS", "1")
        .env("OMP_NUM_THREADS", "1")
        .env("MKL_NUM_THREADS", "1")
        .env("PYTHONUNBUFFERED", "1");

        if let Some(url) = shell_api_url {
            cmd.env("AIRFALL_SHELL_API", url);
        }
        if let Some(udp) = tracker_udp_addr {
            cmd.env("AIRFALL_TRACKER_UDP", udp);
        }
        if let Some(tok) = shell_token {
            cmd.env("AIRFALL_SHELL_TOKEN", tok);
        }
        if !ollama_base_url.trim().is_empty() {
            cmd.env("FREEFALL_OLLAMA_BASE_URL", ollama_base_url.trim());
            cmd.env("OLLAMA_BASE_URL", ollama_base_url.trim());
        }

        let mut key_names: Vec<String> = Vec::new();
        for (k, v) in &keys {
            if !v.trim().is_empty() {
                cmd.env(k, v);
                key_names.push(k.clone());
            }
        }
        cmd.env("FREEFALL_APP_KEYS", key_names.join(","));

        if let Ok(out) = stdout_file {
            cmd.stdout(Stdio::from(out));
        }
        if let Some(err) = stderr_file {
            cmd.stderr(Stdio::from(err));
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return BrainOutcome::Failed(format!("Could not start brain ({}): {e}", python.display())),
        };

        let job = unsafe {
            let h = CreateJobObjectW(None, None).ok();
            if let Some(job_h) = h {
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok_set = SetInformationJobObject(
                    job_h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
                .is_ok();
                let proc_h = HANDLE(child.as_raw_handle() as _);
                let ok_assign = ok_set && AssignProcessToJobObject(job_h, proc_h).is_ok();
                if ok_assign {
                    Some(JobGuard(job_h))
                } else {
                    let _ = CloseHandle(job_h);
                    None
                }
            } else {
                None
            }
        };

        let stdin = child.stdin.take();
        self.child = Some(child);
        self._stdin = stdin;
        self._job = job;
        self.owner_token = Some(token);
        self.last_sig = Some(sig);

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if Self::is_listening(&host, port) {
                return BrainOutcome::Started(active_url);
            }
            if !self.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        let tail = Self::read_log_tail(2000);
        self.stop();
        if tail.is_empty() {
            BrainOutcome::Failed(format!("Brain failed to listen on {host}:{port}."))
        } else {
            BrainOutcome::Failed(format!("Brain exited early:\n{tail}"))
        }
    }

    pub fn read_log_tail(max_bytes: usize) -> String {
        let Ok(mut f) = OpenOptions::new().read(true).open(Self::log_path()) else {
            return String::new();
        };
        let mut buf = Vec::new();
        let _ = f.read_to_end(&mut buf);
        let start = buf.len().saturating_sub(max_bytes);
        String::from_utf8_lossy(&buf[start..]).trim().to_string()
    }

    pub fn stop(&mut self) {
        self._stdin = None;
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self._job = None;
        self.owner_token = None;
        self.last_sig = None;
    }
}

impl Drop for BrainSupervisor {
    fn drop(&mut self) {
        self.stop();
    }
}
