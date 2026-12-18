# Security Policy

## Supported Versions

Security fixes are applied on the latest `main` branch and included in tagged Windows releases (`v1.x`).

## Local Privacy & Security Design

- **Encrypted Credential Storage:** Provider API keys entered into Airfall are encrypted per-user at rest via Windows DPAPI inside `%APPDATA%\Airfall` and passed locally over localhost IPC to the local brain process.
- **No Cloud Middlemen:** Screen frames, UI trees, and voice streams go directly from your machine to the AI provider you configured (or remain 100% on-device with local Ollama / LM Studio).
- **Instant Hardware Abort:** Global `Esc × 2` and the `Stop` control immediately cancel active loops, voice streams, and release any held modifier keys (`Ctrl`, `Shift`, `Alt`).
- **Privacy Blackout List & Capture Exclusion:** Screen overlays set capture-exclusion flags (`WDA_EXCLUDEFROMCAPTURE`), and users can exclude sensitive windows from screen capture in settings.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities involving local privilege escalation, credential leakage, unintended command execution, or unsafe IPC exposure.

Instead, report privately via **GitHub Security Advisories** (`Security` tab &rarr; `Report a vulnerability`) on the repository:
`https://github.com/VanshdeepSi/Airfall/security/advisories/new`

Include:
1. Affected version or commit hash.
2. Clear reproduction steps or proof-of-concept.
3. Expected vs. actual impact.

We will acknowledge valid reports promptly and coordinate a fix before public disclosure.
