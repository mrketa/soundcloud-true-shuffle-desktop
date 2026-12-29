#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
SKIP_BUILD=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-build)
      SKIP_BUILD=1
      shift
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

ARCH_UNAME="$(uname -m)"
case "$ARCH_UNAME" in
  x86_64|amd64)
    ARCH_LABEL="x86_64"
    DEB_ARCH="amd64"
    ;;
  aarch64|arm64)
    ARCH_LABEL="arm64"
    DEB_ARCH="arm64"
    ;;
  *)
    ARCH_LABEL="$ARCH_UNAME"
    DEB_ARCH="$ARCH_UNAME"
    ;;
esac

if [[ "$SKIP_BUILD" -eq 0 ]]; then
  (cd "$ROOT_DIR" && cargo build --release --workspace)
fi

BIN_DIR="$ROOT_DIR/target/release"
for bin in sc-desktop-player sc-login-helper sc-dj-voice; do
  if [[ ! -s "$BIN_DIR/$bin" ]]; then
    echo "Missing or empty binary: $BIN_DIR/$bin" >&2
    exit 1
  fi
done

mkdir -p "$DIST_DIR"
PKG_ID="soundcloud-true-shuffle-desktop"
APP_TITLE="SoundCloud True Shuffle Desktop"
LIB_REL="usr/lib/${PKG_ID}"

ICON_STAGE="$DIST_DIR/.icons-stage"
rm -rf "$ICON_STAGE"
mkdir -p "$ICON_STAGE"
python3 - "$ROOT_DIR/packaging/logo.png" "$ICON_STAGE" <<'PY'
import shutil, sys
from pathlib import Path
src = Path(sys.argv[1])
out = Path(sys.argv[2])
sizes = [128, 256, 512]
try:
    from PIL import Image
    img = Image.open(src).convert("RGBA")
    for s in sizes:
        img.resize((s, s), Image.Resampling.LANCZOS).save(out / f"{s}.png")
except Exception:
    for s in sizes:
        shutil.copy2(src, out / f"{s}.png")
PY

stage_shared_libs() {
  local src_dir="$1"
  local dst_dir="$2"
  local seen=""
  shopt -s nullglob
  for so in "$src_dir"/*.so "$src_dir"/*.so.*; do
    local real
    real="$(readlink -f "$so")"
    [[ -f "$real" ]] || continue
    local real_base
    real_base="$(basename "$real")"
    if [[ ":$seen:" != *":$real_base:"* ]]; then
      cp -f "$real" "$dst_dir/$real_base"
      chmod 755 "$dst_dir/$real_base"
      seen="${seen}:${real_base}"
    fi
    local link_name
    link_name="$(basename "$so")"
    if [[ "$link_name" != "$real_base" ]]; then
      ln -sfn "$real_base" "$dst_dir/$link_name"
    fi
  done
  shopt -u nullglob
}

# 1) Portable .tar.gz archive
TAR_STAGE="$DIST_DIR/.tar-stage/${PKG_ID}-v${VERSION}-linux-${ARCH_LABEL}"
TAR_NAME="SoundCloud-True-Shuffle-Desktop-v${VERSION}-linux-${ARCH_LABEL}.tar.gz"
rm -rf "$DIST_DIR/.tar-stage" "$DIST_DIR/$TAR_NAME"
mkdir -p "$TAR_STAGE"
cp "$BIN_DIR/sc-desktop-player" "$BIN_DIR/sc-login-helper" "$BIN_DIR/sc-dj-voice" "$TAR_STAGE/"
chmod +x "$TAR_STAGE/sc-desktop-player" "$TAR_STAGE/sc-login-helper" "$TAR_STAGE/sc-dj-voice"
stage_shared_libs "$BIN_DIR" "$TAR_STAGE"
cp "$ROOT_DIR/LICENSE" "$TAR_STAGE/"
[[ -f "$ROOT_DIR/THIRD_PARTY_NOTICES.md" ]] && cp "$ROOT_DIR/THIRD_PARTY_NOTICES.md" "$TAR_STAGE/"
cp "$ICON_STAGE/256.png" "$TAR_STAGE/icon.png"
tar -czf "$DIST_DIR/$TAR_NAME" -C "$DIST_DIR/.tar-stage" "$(basename "$TAR_STAGE")"
rm -rf "$DIST_DIR/.tar-stage"

# 2) Debian .deb package
DEB_STAGE="$DIST_DIR/.deb-stage"
DEB_NAME="SoundCloud-True-Shuffle-Desktop-v${VERSION}-linux-${ARCH_LABEL}.deb"
rm -rf "$DEB_STAGE" "$DIST_DIR/$DEB_NAME"
mkdir -p "$DEB_STAGE/DEBIAN" \
  "$DEB_STAGE/$LIB_REL" \
  "$DEB_STAGE/usr/bin" \
  "$DEB_STAGE/usr/share/applications" \
  "$DEB_STAGE/usr/share/doc/${PKG_ID}" \
  "$DEB_STAGE/usr/share/icons/hicolor/128x128/apps" \
  "$DEB_STAGE/usr/share/icons/hicolor/256x256/apps" \
  "$DEB_STAGE/usr/share/icons/hicolor/512x512/apps"

cp "$BIN_DIR/sc-desktop-player" "$BIN_DIR/sc-login-helper" "$BIN_DIR/sc-dj-voice" "$DEB_STAGE/$LIB_REL/"
chmod 755 "$DEB_STAGE/$LIB_REL/sc-desktop-player" "$DEB_STAGE/$LIB_REL/sc-login-helper" "$DEB_STAGE/$LIB_REL/sc-dj-voice"
stage_shared_libs "$BIN_DIR" "$DEB_STAGE/$LIB_REL"

cat > "$DEB_STAGE/usr/bin/${PKG_ID}" <<EOF
#!/bin/sh
exec /${LIB_REL}/sc-desktop-player "\$@"
EOF
chmod 755 "$DEB_STAGE/usr/bin/${PKG_ID}"

cat > "$DEB_STAGE/usr/share/applications/${PKG_ID}.desktop" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=${APP_TITLE}
Comment=Native Low-RAM SoundCloud Desktop Player
Exec=${PKG_ID}
Icon=${PKG_ID}
Terminal=false
Categories=AudioVideo;Audio;Player;
StartupWMClass=${PKG_ID}
EOF

cp "$ICON_STAGE/128.png" "$DEB_STAGE/usr/share/icons/hicolor/128x128/apps/${PKG_ID}.png"
cp "$ICON_STAGE/256.png" "$DEB_STAGE/usr/share/icons/hicolor/256x256/apps/${PKG_ID}.png"
cp "$ICON_STAGE/512.png" "$DEB_STAGE/usr/share/icons/hicolor/512x512/apps/${PKG_ID}.png"
cp "$ROOT_DIR/LICENSE" "$DEB_STAGE/usr/share/doc/${PKG_ID}/LICENSE"
[[ -f "$ROOT_DIR/THIRD_PARTY_NOTICES.md" ]] && cp "$ROOT_DIR/THIRD_PARTY_NOTICES.md" "$DEB_STAGE/usr/share/doc/${PKG_ID}/THIRD_PARTY_NOTICES.md"

cat > "$DEB_STAGE/DEBIAN/control" <<EOF
Package: ${PKG_ID}
Version: ${VERSION}
Section: sound
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: mrketa <https://github.com/mrketa/soundcloud-true-shuffle-desktop>
Depends: libasound2t64 | libasound2, libgtk-3-0t64 | libgtk-3-0, libwebkit2gtk-4.1-0, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libssl3t64 | libssl3
Recommends: gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-libav, gstreamer1.0-alsa | gstreamer1.0-pulseaudio | pipewire-alsa
Description: Native low-RAM SoundCloud desktop player with True Shuffle and True DJ
 Lightweight Rust SoundCloud client featuring native audio playback, 5-band EQ,
 Bezier crossfade curves, True Shuffle queueing, and opt-in local AI DJ voice.
EOF

dpkg-deb --root-owner-group --build "$DEB_STAGE" "$DIST_DIR/$DEB_NAME" >/dev/null
rm -rf "$DEB_STAGE"

# 3) Optional .AppImage when appimagetool is available
APPIMAGETOOL_BIN="${APPIMAGETOOL:-}"
if [[ -z "$APPIMAGETOOL_BIN" ]] && command -v appimagetool >/dev/null 2>&1; then
  APPIMAGETOOL_BIN="$(command -v appimagetool)"
fi

APPIMAGE_NAME="SoundCloud-True-Shuffle-Desktop-v${VERSION}-linux-${ARCH_LABEL}.AppImage"
if [[ -n "$APPIMAGETOOL_BIN" ]]; then
  APPDIR="$DIST_DIR/.AppDir"
  rm -rf "$APPDIR" "$DIST_DIR/$APPIMAGE_NAME"
  mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/icons/hicolor/256x256/apps"
  cp "$BIN_DIR/sc-desktop-player" "$BIN_DIR/sc-login-helper" "$BIN_DIR/sc-dj-voice" "$APPDIR/usr/bin/"
  chmod 755 "$APPDIR/usr/bin/sc-desktop-player" "$APPDIR/usr/bin/sc-login-helper" "$APPDIR/usr/bin/sc-dj-voice"
  stage_shared_libs "$BIN_DIR" "$APPDIR/usr/bin"
  cp "$ICON_STAGE/256.png" "$APPDIR/${PKG_ID}.png"
  cp "$ICON_STAGE/256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/${PKG_ID}.png"
  cat > "$APPDIR/${PKG_ID}.desktop" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=${APP_TITLE}
Comment=Native Low-RAM SoundCloud Desktop Player
Exec=sc-desktop-player
Icon=${PKG_ID}
Terminal=false
Categories=AudioVideo;Audio;Player;
StartupWMClass=${PKG_ID}
EOF
  cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export LD_LIBRARY_PATH="${HERE}/usr/bin${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "${HERE}/usr/bin/sc-desktop-player" "$@"
EOF
  chmod 755 "$APPDIR/AppRun"
  ARCH="$ARCH_UNAME" APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL_BIN" --no-appstream "$APPDIR" "$DIST_DIR/$APPIMAGE_NAME" >/dev/null
  rm -rf "$APPDIR"
fi

rm -rf "$ICON_STAGE"

(
  cd "$DIST_DIR"
  FILES=("$TAR_NAME" "$DEB_NAME")
  [[ -f "$APPIMAGE_NAME" ]] && FILES+=("$APPIMAGE_NAME")
  sha256sum "${FILES[@]}" > SHA256SUMS-linux-"$ARCH_LABEL".txt
)

echo "Linux packages created in $DIST_DIR:"
ls -lh "$DIST_DIR/$TAR_NAME" "$DIST_DIR/$DEB_NAME" ${APPIMAGETOOL_BIN:+"$DIST_DIR/$APPIMAGE_NAME"}
