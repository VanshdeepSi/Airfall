# Airfall v2.1.0

December 25, 2026 · Windows 10 and 11 x64

- **Tier 1 native Windows tools:** Added direct Windows Core Audio volume control (`system_volume` set, delta, mute), Win32 `window_control` (list, focus, minimize, maximize, restore, close), local `filesystem_find` across user folders, `#32770` Open/Save `handle_file_dialog` automation, and continuous multi-stroke `draw_paths` for MS Paint and canvas apps.
- **Reliable multi-task execution:** Fixed a crash in Drive-mode `hotkey` calls that paused subsequent actions, reset paused/local-turn flags reliably on new voice or typed instructions, waited for post-click screen frames before verifying clicks, loosened unique editable-field matching for `combobox`/`document` controls, and removed the 60-second idle receive timeout on always-on Gemini Live voice sessions.
- **Audio ducking & hallucination filtering:** Automatically ducks other audio sessions to 12% during mic capture and restores exact prior volumes on stop or exit; filters common STT noise hallucinations and expands stop/exit phrases (`airfall stop`, `ruk ja`, `band karo`, `close airfall`).
- **HUD pass-through & emergency stop:** Toggles `WS_EX_TRANSPARENT | WS_EX_NOACTIVATE` during pointer/dialog automation so the floating bar never intercepts clicks or steals focus; adds `Ctrl+Shift+X` emergency kill switch, releases stuck mouse buttons and `ClipCursor`, and shuts down cleanly via tray or voice exit.
- **Autonomous planner & clean skill memory:** Added milestone tracking, `(action, target, screen_hash)` repeat blocking with strategy escalation, interruptible waits, schema v2 pruning of self-referential HUD skills, and absolute coordinate stripping when semantic UIA selectors exist.

# Airfall v2.0.3

December 24, 2026 · Windows 10 and 11 x64

- Saved routines now require matching words or a recognized navigation phrase. Asking to turn notifications off can no longer trigger a saved routine that turns them on through spelling similarity.
- For slides, pages, tabs and sheets, Airfall recognizes spoken numbers from one to twelve. “Go to slide 4”, “Show slide four” and “Show the 4th slide” can run the same local routine.

# Airfall v2.0.2

December 24, 2026 · Windows 10 and 11 x64

- Fixed a one-pixel pointer offset. Airfall checks the window and cursor before clicking, and stops when a zoomed target is unclear.
- Added field checks for Windows UI Automation, protected clipboard handling, and an automatic pause on uncertain results in the Live goal loop.
- Added Teach, Web, Image, YouTube and Saved guides to Transcript. Supported routines can run locally with more natural phrasing. Teach keeps demonstration steps local during compilation.
- Reference lookups request approval. Web and public YouTube video support require compatible Gemini access. Image uses Lasso and the selected vision provider. Save a guide locally to review it later. Reference text cannot run commands.

# Website update

December 24, 2026

- The [30-second tour](https://vanshdeepsi.github.io/Airfall/#demo) shows five saved routines across Chrome, Excel, PowerPoint and an offline chat. Each task has a chapter, captions and a transcript.
- The homepage illustrates translating an event listing and drafting a reply. Visitors can pause the animation, download the Windows installer directly or choose the portable ZIP.

# Airfall v2.0.1

December 24, 2026 · Windows 10 and 11 x64

- **Getting started** keeps example requests visible after the engine connects. Each mode explains what it does. Select an example to edit it, then press Enter to run it.
- **Desktop** makes the selected mode easier to see and displays the installed version in About.
- **[Watch Airfall work in Excel](https://vanshdeepsi.github.io/Airfall/airfall-in-excel.mp4)** shows three saved routines in 24 seconds. The edited screen recording includes captions, chapter controls, a transcript and an MP4 download.
- **Website** introduces an animated spreadsheet, scrolling examples, a motion toggle and reduced-motion support.

# Airfall v2.0.0

Released December 24, 2026 for Windows 10 and 11 x64.

- **Point, Lasso & Speak** adds physical A and B selections, cropped images, local OCR, UI Automation and cursor context to voice and typed requests.
- **Compiled skills** replay supported demonstrations and verified workflows locally. Matching steps use zero model tokens. Optional visual repair can rebind a missing selector through the selected provider.
- **Rewind** adds 20 protected checkpoints, a transcript scrubber and voice commands for supported file changes, clipboard text, window layouts and app edits.
- **X-Ray** translates visible text in place and advances Guide trails as you click each target.
- **Ghost Worker** uses background UI Automation with a draggable live preview, Stop and an explicit foreground handoff for unsupported controls.
- **Desktop and overlays** gain a persistent Stop button, compact tool controls, clearer labels, adjustable drawing duration, filled and hollow shapes and display-change handling.
- **Website** adds interactive previews, a redesigned four-mode playground, voice samples, responsive layouts and reduced-motion support.

## Upgrading

Install the setup package or extract the entire portable ZIP. Keep your existing settings and memory. Airfall upgrades the skills database on first use. Back up important data before upgrading.

Live models and repairs may incur provider charges. Ghost support depends on the application. Rewind only covers recorded actions and cannot reverse external side effects. Press **Esc twice** to stop active work.
