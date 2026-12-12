# PxPaste

[简体中文](README.md) · **English**

PxPaste is a desktop tool for screenshots, annotation, OCR, scrolling capture, screen recording, and desktop pinning on Windows and macOS. The interface is available in Simplified Chinese and English.

## Download and Use

Choose the package for your operating system and processor. [Download the latest release](https://github.com/billguocs/pxpaste/releases/latest)

| Platform | Package |
| --- | --- |
| Windows x64 | Portable ZIP, MSI installer, or EXE installer |
| macOS Apple Silicon | DMG with `aarch64-apple-darwin` in the filename |
| macOS Intel | DMG with `x86_64-apple-darwin` in the filename |

Once PxPaste is running, left-click the tray icon to open the dashboard or right-click to see the action menu and shortcuts. You can change shortcuts in Settings. The First-Use Guide walks through capturing and pasting an image, and you can reopen it from Overview.

## Capture History and Backups

Upgrading or saving settings does not automatically remove capture history. In Settings → Capture History, enter how many entries to keep, preview the changes, then choose Back Up and Clean Up. Pins are not affected. Undo Last Removal restores the latest cleanup or individual removal, even after restarting. Use History → Recently Deleted to preview and restore individual captures. The `history-backups` folder in the app data directory contains the database and image files. Recovery data is kept locally, so cleanup does not immediately free disk space.

## Workspace Architecture

- **`crates/core`** handles mixed-DPI multi-monitor coordinate mapping, including negative coordinates and polygon or multi-rectangle transparency masks. It provides immutable `ImageDocument` objects, source-coordinate annotations with 200-step undo and redo, a Rust software compositor, pin groups and recovery, SQLite and atomic blob storage, cancellable AI tasks, and allowlisted three-way config sync.
- **`crates/media`** uses `rxing` for 13-format QR and industrial barcode decoding. It provides Smart Erase with harmonic inpainting, Auto-Mosaic with template matching, and vertical and horizontal scrolling capture with rollback trim. It handles segment-backed recording, GIF/WebP/MP4 export, encoding previews, paginated PDF 1.4 export, CSV/XLSX tables, Markdown/LaTeX/DOCX documents, LaTeX/MathML/Typst/AsciiMath/Word OMML formulas, and translation backfill.
- **`crates/platform`** provides native OS backends. On Windows it uses DXGI Desktop Duplication with GDI fallback, Per-Monitor DPI v2, DWM window snapping, UI Automation control snapping, `PrintWindow` live capture, WinRT OCR and text-to-speech, and WASAPI loopback audio. On macOS it uses CoreGraphics, AppKit clipboard and speech, and the system's Screen Recording permissions.
- **`crates/app`** provides shared application state (`AppState`), worker-thread capture sessions that discard stale results, pin and group management, studio tools, scrolling capture, recording, AI services, and headless CLI entrypoints.
- **`crates/desktop` (`pxpaste`)** uses Rust and Iced 0.14 for the screenshot overlay, pins, floating dock, dashboard, scrolling capture, and recording windows. It provides the system tray, global hotkeys, native file dialogs, a bilingual interface, and CLI flags including `--ocr`, `--decode-barcode`, `--capture`, `--pin-clipboard`, and `--dashboard`.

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

# Portable ZIP. Add -SelfSign for local Authenticode signing.
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-portable.ps1 -SelfSign

# Per-user Windows MSI installer via WiX Toolset v4/v5
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-msi.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-msi.ps1 -SelfSign

# Standalone NSIS 3.x installer
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-windows-nsis.ps1 -SelfSign

# Headless CLI examples
.\target\release\pxpaste.exe --ocr sample.png zh-Hans
.\target\release\pxpaste.exe --decode-barcode sample_qr.png
```

The same packaging command works on Intel and Apple Silicon Macs.

```bash
./scripts/build-macos-bundle.sh
```

## GitHub Actions Releases

`CI` runs on pushes to `main`, pull requests, and manual dispatch. It checks formatting,
Clippy, and workspace tests, then uploads release packages as Actions artifacts:

- `release-windows-x64`: portable ZIP, WiX MSI, NSIS installer, and SHA-256 files.
- `release-aarch64-apple-darwin`: Apple Silicon DMG and SHA-256 file.
- `release-x86_64-apple-darwin`: Intel DMG and SHA-256 file.

To publish, update `[workspace.package].version` in `Cargo.toml`, update `Cargo.lock`,
and commit the changes. Push a matching version tag, replacing `X.Y.Z` with the release version.

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

`Release` verifies the tag against the workspace version, runs the same CI builds,
verifies all five packages' checksums, then publishes the assets to GitHub Releases.
It uses the built-in `GITHUB_TOKEN`; no personal access token is needed. To retry,
rerun the workflow or manually run `Release` with the existing tag selected as its ref.
Packaging scripts read the version from Cargo metadata. Windows CI packages are unsigned.
macOS bundles use ad-hoc signing by default. Set `APPLE_SIGNING_IDENTITY` to sign a local
macOS build with a specific identity. The workflows do not perform Apple notarization.
