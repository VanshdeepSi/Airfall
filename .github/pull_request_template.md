## Summary

<!-- Describe what this PR changes and why. Link any related issue (`Fixes #...`). -->

## Verification Checklist

- [ ] `pytest -q` passes locally (or relevant Windows/BYOK/CI gate suites).
- [ ] `cargo test --manifest-path clients/Cargo.toml --locked --offline -p freefall-windows-app -p freefall-windows` passes (for Rust/UI changes).
- [ ] `python scripts/ci/gate.py leaks`, `conflicts`, `workflows`, and `pins` all pass.
- [ ] Verified across Windows DPI scaling (`100%` / `125%` / `150%`) or desktop + mobile viewports if UI/website changed.
- [ ] Confirmed ZERO hardcoded API keys, `.env` files, personal screenshots, or local machine paths are included.
