#!/usr/bin/env bash
set -euo pipefail

# Builds native macOS PxPaste.app and PxPaste_<version>_<arch>.dmg (Intel or Apple Silicon)
# Preserves bundle identifier dev.pxpaste.desktop, macOS 13.0 minimum version, and entitlements.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT_DIR}"
VERSION="$(cargo metadata --locked --no-deps --format-version 1 | python3 -c 'import json, sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "pxpaste"))')"
TARGET="${1:-$(rustc -vV | awk '/host:/ {print $2}')}"
SIGN_IDENTITY="${APPLE_SIGNING_IDENTITY:--}"

echo "[1/4] Building Rust release binary for ${TARGET}..."
cargo build --locked --release -p pxpaste --target "${TARGET}"

BIN_PATH="${ROOT_DIR}/target/${TARGET}/release/pxpaste"
BUNDLE_DIR="${ROOT_DIR}/target/${TARGET}/release/bundle/macos"
APP_DIR="${BUNDLE_DIR}/PxPaste.app"
DMG_PATH="${BUNDLE_DIR}/PxPaste_${VERSION}_${TARGET}.dmg"

rm -rf "${APP_DIR}" "${DMG_PATH}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

echo "[2/4] Assembling PxPaste.app bundle..."
cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/pxpaste"
chmod +x "${APP_DIR}/Contents/MacOS/pxpaste"
cp "${ROOT_DIR}/assets/icons/icon.png" "${APP_DIR}/Contents/Resources/icon.png"

cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>PxPaste</string>
  <key>CFBundleDisplayName</key>
  <string>PxPaste</string>
  <key>CFBundleIdentifier</key>
  <string>dev.pxpaste.desktop</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleExecutable</key>
  <string>pxpaste</string>
  <key>CFBundleIconFile</key>
  <string>icon.png</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSScreenCaptureUsageDescription</key>
  <string>PxPaste requires Screen Recording permission to capture screenshots, long screenshots, and screen recordings.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>PxPaste uses your microphone only when you enable microphone recording during a screen recording session.</string>
  <key>NSCameraUsageDescription</key>
  <string>PxPaste uses your camera only when you enable Camera Picture-in-Picture during screen recording.</string>
</dict>
</plist>
EOF

echo "[3/4] Signing app bundle with identity '${SIGN_IDENTITY}'..."
codesign --force --deep --options runtime \
  --entitlements "${ROOT_DIR}/assets/macos/entitlements.plist" \
  --sign "${SIGN_IDENTITY}" "${APP_DIR}"
codesign --verify --deep --strict "${APP_DIR}"

echo "[4/4] Creating DMG at ${DMG_PATH}..."
hdiutil create -volname "PxPaste ${VERSION}" -srcfolder "${APP_DIR}" -ov -format UDZO "${DMG_PATH}"
echo "[OK] macOS bundle ready: ${DMG_PATH}"
