# Airfall Public Launch Checklist

Everything needed to publish **Airfall** cleanly to GitHub (`https://github.com/VanshdeepSi/Airfall`) and enable GitHub Pages.

---

## 1. GitHub Repository Settings

- **Repository Description:**
  > Free, open-source alternative to Skydive for Windows 10 & 11. Real-time voice & vision desktop agent with 60fps overlays, Hindi/English speech, local self-learning memory, and Multi-LLM BYOK.
- **Website URL:**
  > `https://vanshdeepsi.github.io/Airfall/`
- **Topics (copy-paste into GitHub About -> Topics):**
  `skydive-alternative`, `windows-automation`, `voice-assistant`, `computer-use`, `ai-agent`, `gemini`, `byok`, `rust`, `python`, `windows-11`, `desktop-agent`, `open-source`
- **Social Preview Image:**
  Upload `assets/social-preview.png` (`1280×640`) under **Settings -> General -> Social preview**.
- **GitHub Pages:**
  Set **Settings -> Pages -> Deploy from a branch -> `main` / `/docs`**.

---

## 2. Pre-Push Verification Commands

Run these locally right before pushing:

```powershell
# Confirm zero machine paths, personal emails, or merge conflicts
python scripts/ci/gate.py leaks
python scripts/ci/gate.py conflicts
python scripts/ci/gate.py workflows
python scripts/ci/gate.py pins

# Run automated tests
.\.venv\Scripts\python.exe -m pytest -q
cargo test --manifest-path clients/Cargo.toml --locked --offline -p freefall-windows-app -p freefall-windows
```

---

## 3. Ready-to-Paste `v1.0.0` Release Notes

```markdown
## Airfall v1.0.0 — Speak to Windows. Watch it move.

The first flagship open-source release of **Airfall**, a native Windows 10 & 11 real-time voice, vision, and screen-control desktop agent (open-source MIT alternative to Skydive).

### Highlights
- **Native Windows 10 & 11 Capsule (`Ctrl + Shift + K`):** 46px translucent command bar with live mic meter, taskbar minimize, system tray lifecycle (`Close Airfall`), and global `Esc × 2` kill switch.
- **Four Operating Modes:** Switch seamlessly between **Drive**, **Guide** (read-only visual overlay), **Watch**, and **Dry**.
- **DPI-Exact Grounding (`100%`–`200%`):** Native UI Automation element IDs, physical 1:1 crop fallback, right-click & hover targeting, `Ctrl+Click` / `Shift+Click` multi-select, reliable foreground window focus, and instant continuous smart scrolling.
- **60fps Click-Through Overlays & Trackers:** Smooth vector brackets, reticles, face tracking, and live hand finger counting.
- **Multi-LLM Bring-Your-Own-Key (BYOK):** Auto-detects **Google Gemini** (`gemini-4-live`, `gemini-4-hydrogen`, `gemini-4-neon`), **OpenAI** (`gpt-6.1-terra`, `gpt-realtime-2.1`), **Anthropic Claude** (`claude-haiku-5-5`, `claude-sonnet-5-5`), **OpenRouter** (`openrouter/free` $0 router), and offline **Ollama / LM Studio**, encrypted locally via Windows DPAPI.
- **Multilingual & Switchable Voices:** Native English, हिन्दी, and Hinglish speech, hot-swappable Gemini/OpenAI voices, SAPI spoken playback on typed answers, and self-learning local memory.

### Downloads
- **`Airfall-Setup-1.0.0-x64.exe`** — Standard Windows 10/11 installer
- **`Airfall-windows-x64.zip`** — Portable zip archive (extract and run `Airfall.exe`)
- **`SHA256SUMS.txt`** — File integrity checksums
```
