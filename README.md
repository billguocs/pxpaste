# PxPaste

Pure **Rust + Iced 0.14** cross-platform native screenshot, annotation, OCR, scrolling capture, screen recording, and desktop pinning utility targeting Windows x64, macOS Intel (`x86_64-apple-darwin`), and macOS Apple Silicon (`aarch64-apple-darwin`) — with **zero WebView2 / Chromium / Node.js runtime dependencies**.

## Workspace Architecture

- **`crates/core`**: Mixed-DPI multi-monitor coordinate mapping (including negative secondary monitors & polygon/multi-rect transparent masks), immutable `ImageDocument` + source-coordinate annotation objects with 200-step undo/redo, pure-Rust software compositor, pin groups & recovery, SQLite + atomic blob storage, cancellable AI task manager, and whitelisted 3-way cloud config sync.
- **`crates/media`**: 13-format QR & industrial barcode decoder (`rxing`), Smart Erase harmonic inpainting, Auto-Mosaic template matching, vertical/horizontal Long Screenshot stitcher with rollback trim, segment-backed Screen Recorder with GIF/WebP/MP4 export, live Encoding Preview, paginated PDF 1.4 exporter, and structured exporters (CSV/XLSX, Markdown/LaTeX/DOCX, LaTeX/MathML/Typst/AsciiMath/Word OMML, translation backfill).
- **`crates/platform`**: OS-isolated native backends (Windows DXGI Desktop Duplication + GDI fallback, Per-Monitor DPI v2, DWM window snap, UI Automation control snap, `PrintWindow` live capture, WinRT OCR & TTS, WASAPI loopback audio; macOS CoreGraphics, AppKit clipboard & TTS, Screen Recording permissions). Zero shell/PowerShell/osascript spawning.
- **`crates/app`**: Shared headless application state (`AppState`), worker-thread capture session lifecycle with generation-based stale-result discarding, pin/group/studio/longshot/recorder operations, AI service, and headless CLI entrypoints.
- **`crates/desktop` (`pxpaste`)**: Native Iced 0.14 `daemon` desktop runtime hosting all 6 window classes (`Overlay`, `Pin`, `Dock`, `Dashboard`, `Longshot`, `Recorder`), native system tray (`tray-icon`), global hotkeys (`global-hotkey`), native file dialogs (`rfd`), full `zh-CN` / `en-US` bilingual UI, and CLI flags (`--ocr`, `--decode-barcode`, `--capture`, `--pin-clipboard`, `--dashboard`).

## Build, Test & Packaging

```powershell
# Environment precheck (Windows)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\check-environment.ps1

# Format, strict clippy, and workspace unit tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Run desktop app (starts in system tray; use --capture or --dashboard to open immediately)
cargo run -p pxpaste
cargo run --release -p pxpaste -- --dashboard

# Build Windows x64 Release binary & current-user NSIS installer
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1
# (Optional local self-signed build)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1 -SelfSign

# Headless CLI examples
.\target\release\pxpaste.exe --ocr sample.png zh-Hans
.\target\release\pxpaste.exe --decode-barcode sample_qr.png
```

On macOS (Intel or Apple Silicon):

```bash
./scripts/build-macos-bundle.sh
```
