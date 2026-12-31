#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
SKIP_BUILD=0
TARGET=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --target)
      TARGET="${2:-}"
      if [[ -z "$TARGET" ]]; then
        echo "Missing value for --target" >&2
        exit 1
      fi
      shift 2
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

VERSION="$(awk -F'"' '/^version[[:space:]]*=[[:space:]]*"/{print $2; exit}' "$ROOT_DIR/Cargo.toml")"
if [[ -z "$VERSION" ]]; then
  echo "Failed to read workspace version from Cargo.toml" >&2
  exit 1
fi

if [[ -n "$TARGET" ]]; then
  BIN_DIR="$ROOT_DIR/target/$TARGET/release"
  case "$TARGET" in
    aarch64-apple-darwin) ARCH_LABEL="arm64" ;;
    x86_64-apple-darwin) ARCH_LABEL="x86_64" ;;
    *) ARCH_LABEL="$TARGET" ;;
  esac
  if [[ "$SKIP_BUILD" -eq 0 ]]; then
    (cd "$ROOT_DIR" && cargo build --release --workspace --target "$TARGET")
  fi
else
  BIN_DIR="$ROOT_DIR/target/release"
  HOST_ARCH="$(uname -m)"
  if [[ "$HOST_ARCH" == "arm64" || "$HOST_ARCH" == "aarch64" ]]; then
    ARCH_LABEL="arm64"
  else
    ARCH_LABEL="x86_64"
  fi
  if [[ "$SKIP_BUILD" -eq 0 ]]; then
    (cd "$ROOT_DIR" && cargo build --release --workspace)
  fi
fi

for bin in sc-desktop-player sc-login-helper sc-dj-voice; do
  if [[ ! -s "$BIN_DIR/$bin" ]]; then
    echo "Missing or empty binary: $BIN_DIR/$bin" >&2
    exit 1
  fi
done

APP_NAME="SoundCloud True Shuffle Desktop"
BUNDLE_DIR="$DIST_DIR/${APP_NAME}.app"
CONTENTS_DIR="$BUNDLE_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"
STAGING_DIR="$DIST_DIR/.dmg-staging"
DMG_NAME="SoundCloud-True-Shuffle-Desktop-v${VERSION}-macos-${ARCH_LABEL}.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"

rm -rf "$BUNDLE_DIR" "$STAGING_DIR" "$DMG_PATH"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR" "$STAGING_DIR"

cp "$BIN_DIR/sc-desktop-player" "$MACOS_DIR/sc-desktop-player"
cp "$BIN_DIR/sc-login-helper" "$MACOS_DIR/sc-login-helper"
cp "$BIN_DIR/sc-dj-voice" "$MACOS_DIR/sc-dj-voice"
chmod +x "$MACOS_DIR/sc-desktop-player" "$MACOS_DIR/sc-login-helper" "$MACOS_DIR/sc-dj-voice"

# Copy any runtime shared libraries emitted alongside binaries (e.g. libonnxruntime*.dylib).
stage_shared_libs() {
  local src_dir="$1"
  local dst_dir="$2"
  local seen=""
  shopt -s nullglob
  for dylib in "$src_dir"/*.dylib; do
    local real
    if command -v python3 >/dev/null 2>&1; then
      real="$(python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$dylib")"
    else
      real="$(readlink -f "$dylib")"
    fi
    [[ -f "$real" ]] || continue
    local real_base
    real_base="$(basename "$real")"
    if [[ ":$seen:" != *":$real_base:"* ]]; then
      cp -f "$real" "$dst_dir/$real_base"
      chmod 755 "$dst_dir/$real_base"
      seen="${seen}:${real_base}"
    fi
    local link_name
    link_name="$(basename "$dylib")"
    if [[ "$link_name" != "$real_base" ]]; then
      ln -sfn "$real_base" "$dst_dir/$link_name"
    fi
  done
  shopt -u nullglob
}
stage_shared_libs "$BIN_DIR" "$MACOS_DIR"

cp "$ROOT_DIR/LICENSE" "$RESOURCES_DIR/LICENSE"
if [[ -f "$ROOT_DIR/THIRD_PARTY_NOTICES.md" ]]; then
  cp "$ROOT_DIR/THIRD_PARTY_NOTICES.md" "$RESOURCES_DIR/THIRD_PARTY_NOTICES.md"
fi

# Generate AppIcon.icns from packaging/logo.png using native macOS tools.
ICONSET_DIR="$DIST_DIR/.AppIcon.iconset"
rm -rf "$ICONSET_DIR"
mkdir -p "$ICONSET_DIR"
if [[ -f "$ROOT_DIR/packaging/logo.png" ]] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
  SRC_ICON="$ROOT_DIR/packaging/logo.png"
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$SRC_ICON" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$SRC_ICON" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET_DIR" -o "$RESOURCES_DIR/AppIcon.icns"
fi
rm -rf "$ICONSET_DIR"

if [[ "$ARCH_LABEL" == "arm64" ]]; then
  MIN_MACOS="13.4"
else
  MIN_MACOS="12.0"
fi

cat > "$CONTENTS_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>${APP_NAME}</string>
  <key>CFBundleExecutable</key>
  <string>sc-desktop-player</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.mrketa.soundcloud-true-shuffle-desktop</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${APP_NAME}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>${MIN_MACOS}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSHumanReadableCopyright</key>
  <string>MIT License</string>
</dict>
</plist>
EOF

DANGLING="$(find "$BUNDLE_DIR" -type l ! -exec test -e {} \; -print)"
if [[ -n "$DANGLING" ]]; then
  echo "ERROR: dangling symlinks in macOS app bundle:" >&2
  echo "$DANGLING" >&2
  exit 1
fi

if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$BUNDLE_DIR"
fi

cp -R "$BUNDLE_DIR" "$STAGING_DIR/${APP_NAME}.app"
ln -s /Applications "$STAGING_DIR/Applications"

sync
sleep 2

HDIUTIL_OK=0
for attempt in 1 2 3 4 5; do
  rm -f "$DMG_PATH"
  if [[ -d "/Volumes/$APP_NAME" ]]; then
    hdiutil detach "/Volumes/$APP_NAME" -force >/dev/null 2>&1 || true
  fi
  if hdiutil create \
    -volname "$APP_NAME" \
    -srcfolder "$STAGING_DIR" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null; then
    HDIUTIL_OK=1
    break
  fi
  echo "hdiutil create failed (attempt ${attempt}/5), retrying in $((attempt * 5))s..." >&2
  sleep $((attempt * 5))
done

if [[ "$HDIUTIL_OK" -ne 1 ]]; then
  echo "ERROR: hdiutil create failed after 5 attempts" >&2
  exit 1
fi

rm -rf "$STAGING_DIR"

(cd "$DIST_DIR" && shasum -a 256 "$DMG_NAME" > SHA256SUMS-macos-"$ARCH_LABEL".txt)
echo "macOS package created: $DMG_PATH ($(wc -c < "$DMG_PATH" | tr -d ' ') bytes)"
