# Contributing to Airfall

Thank you for helping make **Airfall** the best open-source voice & vision desktop agent for Windows.

## Development Setup (Windows 10 / 11)

1. Install **Rust (`stable`)**, **Visual Studio C++ Build Tools**, and **Python 3.12+**.
2. Clone the repository and set up the Python environment:

```powershell
git clone https://github.com/VanshdeepSi/Airfall.git
cd Airfall
python -m venv .venv
.\.venv\Scripts\Activate.ps1
pip install -e ".[dev]"
```

3. Run all verification tests before submitting changes:

```powershell
pytest -q
cargo test --manifest-path clients/Cargo.toml --locked --offline -p freefall-windows-app -p freefall-windows
```

## CI & Repository Rules

Our automated CI checks enforce strict supply-chain and privacy standards across every pull request:

1. **Dependency Pinning:** Python requirements in `pyproject.toml` must be pinned cleanly to exact versions (`name==version`).
2. **Workflow Security (`.github/workflows/*.yml`):**
   - Top-level `permissions: contents: read` (write tokens belong only on specific release publishing jobs).
   - Every `uses:` action must be pinned by its full 40-character commit SHA.
   - Every job must set an explicit `timeout-minutes:`.
   - Never use `pull_request_target` or `continue-on-error: true`.
3. **Zero Secrets & Machine Paths:** Never commit API keys (`AIza...`, `sk-...`, `sk-ant-...`, `sk-or-...`), `.env` files, `config.json`, `memory.db`, user home paths, or personal screenshots.
4. **Windows DPI & Threading Invariants:**
   - All screen coordinates use physical virtual-desktop pixels with Per-Monitor V2 DPI awareness.
   - Never block the UI thread or WebSocket control loop on synchronous audio or network calls; ensure `Esc × 2` and `Stop` abort cleanly under 100ms.

## Opening a Pull Request

- Keep PRs focused on a clear bug fix, precision improvement, provider enhancement, or documentation update.
- Include test results (Windows 10/11 DPI scaling, voice/BYOK regression checks, or website viewport checks where applicable) using the PR template.
