<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/airfall-banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/airfall-banner-light.svg" />
    <img alt="Airfall — Free, Open-Source Skydive Alternative for Windows 10 & 11" src="./assets/airfall-banner-dark.svg" width="100%" />
  </picture>

  <br /><br />

  <a href="https://github.com/VanshdeepSi/Airfall/releases"><img src="https://img.shields.io/badge/Windows-10%20%26%2011%20x64-0A0B0E?style=flat-square&logo=windows&logoColor=F7F6F2" alt="Windows 10 & 11" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-0A0B0E?style=flat-square" alt="MIT License" /></a>
  <a href="#bring-your-own-key-byok"><img src="https://img.shields.io/badge/BYOK-Gemini%20%7C%20OpenAI%20%7C%20Claude%20%7C%20OpenRouter%20%7C%20Ollama-0A0B0E?style=flat-square" alt="Multi-Provider BYOK" /></a>
  <a href="https://vanshdeepsi.github.io/Airfall/"><img src="https://img.shields.io/badge/Launch%20Site-vanshdeepsi.github.io%2FAirfall-0A0B0E?style=flat-square" alt="Airfall Website" /></a>

  <h3>Speak to Windows. Watch it move.</h3>
  <p>
    The fast, free, open-source alternative to <strong>Skydive</strong> built natively for Windows 10 &amp; 11.<br />
    Real-time voice &amp; vision desktop control, live 60fps click-through overlays, Hindi &amp; English speech, self-learning local memory, and Bring-Your-Own-Key freedom.
  </p>

  <p>
    <a href="https://github.com/VanshdeepSi/Airfall/releases"><strong>Download Windows Installer (.exe)</strong></a>
    &nbsp;&middot;&nbsp;
    <a href="https://vanshdeepsi.github.io/Airfall/"><strong>Explore Interactive Site</strong></a>
    &nbsp;&middot;&nbsp;
    <a href="#60-second-setup"><strong>60-Second Setup</strong></a>
  </p>
</div>

---

## Why Airfall?

Most desktop voice agents either lock you into a monthly subscription, depend on proprietary cloud relays, or treat Windows DPI scaling and background window focus as an afterthought. **Airfall** gives Windows power users, developers, and creators a native desktop instrument they fully own:

- **Native Windows 10 & 11 Shell:** Crisp top-center 46px floating command capsule, Per-Monitor DPI-aware UI element grounding (`100%`–`200%` scaling), reliable window focusing, and hardware-accelerated click-through overlays excluded from screen capture.
- **Four Purpose-Built Modes (`Drive` &middot; `Guide` &middot; `Watch` &middot; `Dry`):**
  - **Drive:** Full autonomous multi-step execution—opens apps, navigates browsers and documents, multi-selects items (`Ctrl+Click` / `Shift+Click`), opens context menus, and scrolls smoothly to named sections.
  - **Guide:** Strict read-only visual coach—renders crisp click-through brackets and labels to show you *where* to click without ever moving your mouse or keyboard.
  - **Watch:** Ambient screen-aware voice and visual observer with real-time on-screen tracking (`60fps` face/head follow, live hand finger counter, region change watch).
  - **Dry:** Plans and prints every step in the transcript without sending OS input.
- **Switchable Voices & Multilingual Speech:** Native live voices (`Puck`, `Kore`, `Fenrir`, `Aoede`, `Zephyr`, `Charon`, `Leda`, `Orus`) hot-swappable without restarting, fluent English, Hindi (`हिन्दी`), and Hinglish code-switching, plus automatic spoken playback on typed commands.
- **Taskbar Minimize & Tray Lifecycle:** Minimize cleanly to the Windows taskbar while keeping voice, timers, and background overlays responsive; exit anytime by right-clicking the Airfall system tray icon (`Close Airfall`).
- **Self-Learning Local Memory:** Blocks failed targets within the current session so errors never repeat, and saves verified app workflows cleanly in local storage under `%APPDATA%\Airfall`.
- **Instant Kill Switch (`Esc × 2`):** Global low-level double-Escape hook or one-click `Stop` button halts active actions, voice streaming, held modifier keys, and overlays in milliseconds.

---

## Bring Your Own Key (BYOK)

Paste **any** supported API key once—Airfall detects the provider automatically, stores keys encrypted per Windows user account via Windows DPAPI, and lets you switch providers live with zero restarts:

| Provider | Key Prefix | Vision &amp; Action Models | Voice Mode | Cost |
| :--- | :--- | :--- | :--- | :--- |
| **Google Gemini** *(Recommended)* | `AIza...` | `gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-carbon` | Native Realtime (`gemini-4-live`) | Free Tier &amp; Paid |
| **OpenAI** | `sk-...` / `sk-proj-...` | `gpt-6.1-terra`, `gpt-6.2-sol`, `gpt-6-luna` | Native Realtime (`gpt-realtime-2.1`) | Pay-as-you-go |
| **Anthropic Claude** | `sk-ant-...` | `claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5` | Local Voice Bridge (WinRT Speech + SAPI) | Pay-as-you-go |
| **OpenRouter** | `sk-or-...` | `openrouter/free` + any custom model ID | Local Voice Bridge (WinRT Speech + SAPI) | **$0 Free Router** |
| **Local Ollama / LM Studio** | None required | Auto-discovers installed models at `localhost:11434/v1` | Local Voice Bridge (100% Offline) | **$0 Offline** |

---

## 60-Second Setup

1. **Install Airfall:** Download `Airfall-Setup-x64.exe` (or the portable `Airfall-windows-x64.zip`) from the [Releases](https://github.com/VanshdeepSi/Airfall/releases) page and launch `Airfall.exe`.
2. **Add a Free Key (No Subscription):** Open `Drawer` &rarr; `Voice & Models`, paste a free key from [Google AI Studio](https://aistudio.google.com/apikey) (`AIza...`), [OpenRouter](https://openrouter.ai/keys) (`sk-or-...`), or select **Local Ollama**, then click **Save & Connect**.
3. **Speak or Type:** Click `Mic` (or press `Ctrl + Shift + K`) to speak naturally in English, Hindi, or Hinglish—or type a task directly into the command bar.

---

## Keyboard & Tray Controls

| Shortcut / Control | Action |
| :--- | :--- |
| `Ctrl + Shift + K` | Toggle the floating Airfall command capsule / focus input |
| `Esc` &times; `2` (Global) | Emergency kill switch—halts actions, voice, held keys, and overlays immediately |
| `Drive` / `Guide` / `Watch` / `Dry` | Switch operating mode at any time without locking buttons |
| Minimize (`—`) | Collapse to the Windows taskbar while keeping voice &amp; background tasks active |
| Tray Icon &rarr; `Close Airfall` | Cleanly shut down Airfall and its local worker |

---

## Build From Source (Windows 10 / 11)

### Prerequisites
- Windows 10 (1903+) or Windows 11 (x64) with Microsoft Edge WebView2 Runtime (pre-installed on Windows 11)
- [Rust toolchain](https://rustup.rs/) (`stable`) with Visual Studio C++ Build Tools
- Python `3.12+` (or `uv`)

### Local Development & Build

```powershell
git clone https://github.com/VanshdeepSi/Airfall.git
cd Airfall

# 1. Create virtual environment and install dependencies
python -m venv .venv
.\.venv\Scripts\Activate.ps1
pip install -e ".[dev]"

# 2. Run Python and Rust verification suites
pytest -q
cargo test --manifest-path clients/Cargo.toml --locked --offline -p freefall-windows-app -p freefall-windows

# 3. Stage the standalone Windows desktop bundle (outputs to dist\Airfall by default)
powershell -ExecutionPolicy Bypass -File .\scripts\deploy-airfall.ps1 -Launch
```

To build the redistributable Windows installer (`Airfall-Setup-<version>-x64.exe`) and portable ZIP using Inno Setup 6:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-installer.ps1 -Version "1.0.0"
```

---

## Privacy, Security & Architecture

- **Credentials Encrypted at Rest:** API keys are stored encrypted per local Windows user using Windows DPAPI under `%APPDATA%\Airfall`—never plaintext in repository files and never shared with third-party servers.
- **Capture-Excluded Overlays:** Screen overlays are hidden from standard capture buffers so screenshots and recordings stay clean.
- **Window Blackout Privacy List:** Sensitive password managers or private apps can be added to the local privacy exclusion list so screen reading skips them automatically.
- **No Unattended Telemetry:** Airfall collects zero usage analytics or crash telemetry; all screen frames and voice streams travel solely between your PC and the AI provider you configured (or stay 100% on-device with Ollama).

See [SECURITY.md](./SECURITY.md) for responsible vulnerability reporting.

---

## Author & Credits

Built by **Vanshdeep Singh** — [Portfolio](https://portfolio.vanshdeepsb.workers.dev/) &middot; [GitHub @VanshdeepSi](https://github.com/VanshdeepSi)

---

## Contributing & License

Pull requests, bug reports, and feature ideas are welcome! Please read [CONTRIBUTING.md](./CONTRIBUTING.md) and our [Code of Conduct](./CODE_OF_CONDUCT.md) before opening a PR.

Licensed under the [MIT License](./LICENSE). See [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) and [NOTICE](./NOTICE) for upstream open-source attributions.
