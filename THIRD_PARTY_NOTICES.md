# Third-Party Notices

Airfall includes code derived from open-source software and bundles standard ecosystem dependencies under permissive licenses.

## Upstream Project Attribution

- **Freefall** (`https://github.com/walidboulanouar/freefall`)
  - License: MIT License
  - Copyright (c) 2026 Freefall contributors
  - Used as the initial open-source foundation for protocol design and cross-platform architecture before Airfall's Windows-native shell, UI Automation grounding, Direct2D overlay engine, and Multi-LLM BYOK extensions.

## Core Runtime Dependencies

- **Windows App & Win32 Bindings** (`windows-rs`, Microsoft) — MIT OR Apache-2.0
- **Microsoft Edge WebView2 (`webview2-com`)** — MIT
- **Tokio / Serde / Tungstenite / Image / Rusqlite (Rust crate ecosystem)** — MIT / Apache-2.0
- **Python Standard & Ecosystem Libraries** (`websockets`, `httpx`, `sounddevice`, `numpy`, `Pillow`, `pydantic`, `mediapipe` optional) — Permissive OSI licenses (MIT, BSD, Apache-2.0, PSF-2.0)

Full license texts for upstream Rust and Python packages can be inspected via `cargo deny` / `pip-licenses` in CI.
