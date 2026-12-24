# Airfall for Windows

[![Airfall uses your Windows apps by voice or text. See five everyday tasks in 30 seconds.](./docs/og-image.png)](https://vanshdeepsi.github.io/Airfall/#demo)

[Download v2.0.2](https://github.com/VanshdeepSi/Airfall/releases/latest) · [Watch the 30-second demo](https://vanshdeepsi.github.io/Airfall/#demo) · [Try the playground](https://vanshdeepsi.github.io/Airfall/#sandbox) · [Release notes](CHANGELOG.md) · [MIT license](LICENSE)

Airfall is an AI assistant for Windows 10 and 11 x64. Tell it what you need by voice or text. **Drive** can open an app, click controls and enter data. **Guide** highlights the next step so you can do it yourself.

## Watch Airfall use your apps

In this [30-second screen recording](https://vanshdeepsi.github.io/Airfall/airfall-tour.mp4), we run five saved routines by name in the Airfall bar. The edit pairs the actual bar with cropped Windows recordings. The application form, event guide and offline chat are sample pages in Chrome.

| Time | Typed command | Result |
| --- | --- | --- |
| 0:00 | Fill my details | Airfall fills four fields on a job application and leaves it open for review. |
| 0:06 | Chart the week | Excel plots daily orders and leaves the total out of the chart. |
| 0:12 | Find sunset walks | The event guide filters down to a walk at Lakeside Park. |
| 0:18 | Go to slide 4 | PowerPoint jumps to the slide with the meeting time and location. |
| 0:24 | Draft a reply | After approval, Airfall types a reply in the offline chat. Nothing is sent. |

For a **new request**, connect a model and ask in plain language. Try “Quiz me on these notes”, “Compare these two train fares” or “Show me how to turn off notifications”. Open the relevant app or page first and choose a vision-capable model for screen tasks.

For a **repeated task**, open **Memory → Teach**, demonstrate the steps and name the routine. Return to the same app and starting position, select Drive and type its name. Matching compiled steps run locally. New requests and live speech can incur provider charges.

[Watch the longer Excel example](https://vanshdeepsi.github.io/Airfall/airfall-in-excel.mp4) to see data entry, a formula and a chart in one worksheet.

## Install and connect

1. Download the Windows installer from [Releases](https://github.com/VanshdeepSi/Airfall/releases/latest), or extract the complete portable ZIP to a writable folder. Keep the bundled runtime alongside `Airfall.exe`. The executable alone needs an existing runtime.
2. Compare the download with `SHA256SUMS.txt` using `Get-FileHash -Algorithm SHA256 <download>`. Install the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) if Windows lacks it.
3. Open **Voice & Models**. Verify your own Gemini, OpenAI, Anthropic or OpenRouter key, or connect a local Ollama endpoint. Choose a vision-capable model for screen tasks. Providers determine availability and pricing.
4. Select your microphone and press **Ctrl + Shift + K** for Live Voice. Gemini uses `gemini-4-live`. The local voice bridge uses Windows speech recognition for compatible providers. Install the language packs you need for recognition and OCR.
5. Open the Transcript drawer and choose an example. Edit the request, then press Enter. Try “Open Calculator” in Drive or “Walk me through exporting this report” in Guide. **Stop** or **Esc twice** cancels active work and clears overlays. Exit through **Close Airfall** in the system tray.

## What you can do

| Tool | Try it | How it works |
| --- | --- | --- |
| Point, Lasso & Speak | Circle a date, then point to a calendar and say “Put this here.” | Press **Alt + Space** or **Lasso** for each gesture. A is the source and B the destination. The next grounded turn receives the physical selection, image, OCR, intersecting controls and pointer. |
| Compiled skills | In **Memory**, choose **Teach**, demonstrate a routine and save it. Run it again by name in Drive. | Supported demonstrations and verified multi-step plans compile into validated local steps. The **Compiled · 0 tokens** badge identifies local replay. A missing selector can ask a vision model for one replacement, then save a successful repair. |
| Rewind | Say “Undo last task” or “Rewind 2 steps”, or use the scrubber in **Transcript**. | Drive journals supported changes and restores them in reverse order. Review the transcript for restored items or conflicts. |
| X-Ray | Say “Turn on X-Ray translate to English” or use **X-Ray** in Transcript. | Windows OCR reads the active window. A model translates uncached text. Guide trails advance as you click the highlighted controls. Switching windows or pressing Stop ends the overlay. |
| Ghost Worker | In Drive, say “In the background, select the Summary tab in Excel.” | Name an open window. Ghost targets its accessible controls and shows progress in a draggable corner preview. A foreground-only step pauses. Allow returns to Drive for your next instruction. |

### When Airfall needs help

If Airfall pauses after a click or edit, check the app before repeating the command. The first attempt may already have changed something. In **Transcript**, choose **Teach** to show the steps, then select **Done** and name the routine. Keep secrets out of demonstrations. Recorded text can be saved with the skill. With the same app focused, try a natural variant such as “Please show the fourth slide” for a skill named “Go to slide 4”.

| Transcript tool | Example | What happens |
| --- | --- | --- |
| Web | `/web How do I freeze the top row in Excel for Windows?` | A compatible Gemini model searches for instructions and returns sources. |
| Image | Select the relevant part of a picture with Lasso, then type `/image Which icon opens the chart settings?` | The selected vision provider receives the question and Lasso regions. |
| YouTube | `/video <public YouTube link> Which steps add a chart?` | A compatible Gemini model studies the supplied video and is asked to cite timestamps. |
| Saved guides | `/save-guide Excel charts`, then `/guide Excel charts` | Keep the latest answer locally and read it again offline. Use `/guide` to list names or `/forget-guide Excel charts` to delete one. |

Lookups ask before sharing, including in Autopilot. Review the question and selection first. Web and video lookups require your own Gemini access and may incur charges. A lookup sends no desktop capture beyond any explicitly selected regions for Image. Live voice and other screen features have their own sharing settings. Reference answers are displayed as text. Airfall checks quoted labels against the current window locally and lists unique matches under **Visible now**. Use Teach to turn steps you verified into a runnable skill.

Some apps hide their controls, block input, or expose incomplete text. In these cases Airfall can pause for you to check the result. Use Guide for unfamiliar tasks and review any action that sends, deletes or purchases something.

### Controls and overlays

| Control | Action |
| --- | --- |
| Alt + K | Show or hide the capsule |
| Ctrl + D | Cycle Drive, Guide, Watch and Dry |
| Ctrl + Shift + K | Toggle Live Voice |
| Alt + Space | Arm a pen stroke or point. Release the mouse to restore click-through |
| Esc twice or Stop | Interrupt the current task, voice, drawing and background jobs |

**Watch** follows changes on screen. **Dry** previews a plan without desktop input. For a timed drawing, ask “Draw a hollow circle here for 30 seconds.” Try “Fill the box in translucent green and keep it until I clear it.” Use **Clear Overlays** to remove annotations. Set `AIRFALL_LASSO_HOTKEY` to `alt+shift+space` or `off` if Alt + Space conflicts with another tool. Set `AIRFALL_LASSO_MODE=hold` for hold activation. Restart Airfall after changing either setting.

### Replay, cost and privacy

- Typed commands that match a compiled skill can replay without any model calls. A trigger like `Write {{value}}` can bind text to a step. Live speech, planning, translation and selector repairs can incur provider charges. Ambiguous triggers do not auto-run.
- Airfall imports and exports `.airfall` source steps. Review them before importing or sharing. Steps can include recorded text and defaults. Avoid demonstrations involving credentials.
- The Mistake Firewall checks saved rules before supported actions. Guide and Dry are useful for reviewing unfamiliar workflows. Background apps vary in UI Automation support. Ghost can use Invoke, Value, Selection, Toggle and Scroll, native edit controls and a PowerPoint slide bridge. Dropping a file in Drive can place its path in a single empty edit field. It does not guarantee an attachment or upload.
- Keys use per-user Windows protection. Local memory and cached translations live in `%APPDATA%\Airfall\memory.db`. Cloud providers may receive audio, screenshots, selected regions or window text. Review **Privacy** and exclude sensitive apps before starting. For local processing, use a compatible local provider and local speech recognition.

### What Rewind can restore

Up to 20 checkpoints are kept in `%APPDATA%\Airfall\rewind\` with Windows DPAPI protection. Airfall records window placements, clipboard text and supported edits. For an app edit, bring the original window forward first. Apps decide how edits are grouped in their undo stack. Avoid making unrelated edits before rewinding.

Explicit file commands require confirmation and quoted absolute paths. Examples use placeholders for your files.

```text
rename file "<original path>" to "<new path>"
move file "<source path>" to "<destination path>"
create file "<new path>" with "Meeting notes"
overwrite file "<existing path>" with "Revised meeting notes"
delete file "<existing path>"
```

Files must be individual local files under 25 MiB. Rewind checks scoped paths and file contents and stops on conflicting changes. It cannot reverse purchases, messages, remote changes or arbitrary work done inside another application.

## Build and verify

Use a Windows x64 machine with Visual Studio C++ Build Tools, the Windows SDK, Rust stable MSVC, Python 3.12 and Node.js. From the checkout root in PowerShell, populate the Cargo cache before running the offline gate.

```powershell
python -m venv .venv
.\.venv\Scripts\Activate.ps1
python -m pip install -e ".[dev,voice]"
Push-Location clients
cargo fetch --locked
cargo test --workspace --locked --offline
cargo build --release --locked --offline -p freefall-windows-app -p freefall-windows
Pop-Location
pytest -q
Push-Location website
npm ci
npm run build
npm test
Pop-Location
```

The website smoke tests use the installed Chrome browser. Set `$env:BROWSER_CHANNEL="msedge"` to use Edge instead.

The WebView2 capsule lives in `clients/windows-app/src/ui.html`. The Win32, UI Automation and Direct2D modules live under `clients/windows/src/win/`. The Python WebSocket brain, Live tools and SQLite store live under `src/freefall/`. The website builds from `website/` into `docs/`.

Use `scripts/package-release.ps1` with `-PythonDir` pointing to a complete standalone Python distribution with the project and voice dependencies installed. For an installer, use Inno Setup 6 and `scripts/build-installer.ps1 -Version 2.0.2 -PythonDir <runtime>`. Test the staged app with `Airfall.exe --self-test`.

See [LICENSE](LICENSE), [NOTICE](NOTICE) and [third-party notices](THIRD_PARTY_NOTICES.md).
