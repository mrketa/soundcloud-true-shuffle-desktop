#!/usr/bin/env python3
"""Generate WinGet, Scoop, Homebrew Cask, and AUR package manager manifests.

Usage:
  python3 packaging/generate-package-manifests.py --version 0.4.0 --out-dir packaging
  python3 packaging/generate-package-manifests.py --version 0.4.0 --checksums dist/SHA256SUMS.txt --out-dir dist/manifests
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

REPO = "mrketa/soundcloud-true-shuffle-desktop"
REPO_URL = f"https://github.com/{REPO}"
PKG_ID = "soundcloud-true-shuffle-desktop"
APP_NAME = "SoundCloud True Shuffle Desktop"
PRODUCT_CODE = "{8D6B5E3F-2D7E-4D6A-9E3B-45F6C2B8D104}_is1"
PLACEHOLDER_SHA256 = "0" * 64


def parse_checksums(path: Path | None) -> dict[str, str]:
    out: dict[str, str] = {}
    if path is None or not path.is_file():
        return out
    for raw_line in path.read_text(encoding="utf-8-sig").splitlines():
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            continue
        digest, fname = parts[0].strip(), parts[1].strip().lstrip("*").strip()
        if len(digest) == 64 and all(c in "0123456789abcdefABCDEF" for c in digest):
            out[Path(fname).name] = digest.lower()
    return out


def sha_for(checksums: dict[str, str], filename: str) -> str:
    return checksums.get(filename, PLACEHOLDER_SHA256)


def generate(version: str, checksums: dict[str, str], out_dir: Path) -> None:
    tag = f"v{version}"
    win_setup = f"SoundCloud-True-Shuffle-Desktop-{tag}-win64-setup.exe"
    win_portable = f"SoundCloud-True-Shuffle-Desktop-{tag}-win64-portable.zip"
    mac_arm = f"SoundCloud-True-Shuffle-Desktop-{tag}-macos-arm64.dmg"
    mac_x64 = f"SoundCloud-True-Shuffle-Desktop-{tag}-macos-x86_64.dmg"
    linux_tar = f"SoundCloud-True-Shuffle-Desktop-{tag}-linux-x86_64.tar.gz"

    base_dl = f"{REPO_URL}/releases/download/{tag}"

    # 1) Scoop
    scoop_dir = out_dir / "scoop"
    scoop_dir.mkdir(parents=True, exist_ok=True)
    scoop_manifest = {
        "version": version,
        "description": "Lightweight native Rust SoundCloud player with True Shuffle, gapless dual-deck audio, low-RAM tray mode, and optional local AI DJ.",
        "homepage": REPO_URL,
        "license": "MIT",
        "architecture": {
            "64bit": {
                "url": f"{base_dl}/{win_portable}",
                "hash": sha_for(checksums, win_portable),
            }
        },
        "bin": [
            ["sc-desktop-player.exe", "soundcloud-true-shuffle-desktop"]
        ],
        "shortcuts": [
            ["sc-desktop-player.exe", APP_NAME]
        ],
        "persist": ["data"],
        "checkver": {
            "github": REPO_URL
        },
        "autoupdate": {
            "architecture": {
                "64bit": {
                    "url": f"{REPO_URL}/releases/download/v$version/SoundCloud-True-Shuffle-Desktop-v$version-win64-portable.zip"
                }
            },
            "hash": {
                "url": f"{REPO_URL}/releases/download/v$version/SHA256SUMS.txt"
            }
        }
    }
    (scoop_dir / f"{PKG_ID}.json").write_text(
        json.dumps(scoop_manifest, indent=2) + "\n", encoding="utf-8"
    )

    # 2) WinGet (1.6.0 multi-file manifest)
    winget_dir = out_dir / "winget"
    winget_dir.mkdir(parents=True, exist_ok=True)
    wg_id = "mrketa.SoundCloudTrueShuffleDesktop"
    (winget_dir / f"{wg_id}.yaml").write_text(
        f"""# yaml-language-server: $schema=https://aka.ms/winget-manifest.version.1.6.0.schema.json
PackageIdentifier: {wg_id}
PackageVersion: {version}
DefaultLocale: en-US
ManifestType: version
ManifestVersion: 1.6.0
""",
        encoding="utf-8",
    )
    (winget_dir / f"{wg_id}.installer.yaml").write_text(
        f"""# yaml-language-server: $schema=https://aka.ms/winget-manifest.installer.1.6.0.schema.json
PackageIdentifier: {wg_id}
PackageVersion: {version}
Platform:
  - Windows.Desktop
MinimumOSVersion: 10.0.17763.0
InstallerType: inno
Scope: user
InstallModes:
  - interactive
  - silent
  - silentWithProgress
UpgradeBehavior: install
ProductCode: '{PRODUCT_CODE}'
Installers:
  - Architecture: x64
    InstallerUrl: {base_dl}/{win_setup}
    InstallerSha256: {sha_for(checksums, win_setup).upper()}
ManifestType: installer
ManifestVersion: 1.6.0
""",
        encoding="utf-8",
    )
    (winget_dir / f"{wg_id}.locale.en-US.yaml").write_text(
        f"""# yaml-language-server: $schema=https://aka.ms/winget-manifest.defaultLocale.1.6.0.schema.json
PackageIdentifier: {wg_id}
PackageVersion: {version}
PackageLocale: en-US
Publisher: mrketa
PublisherUrl: https://github.com/mrketa
PublisherSupportUrl: {REPO_URL}/issues
PackageName: {APP_NAME}
PackageUrl: {REPO_URL}
License: MIT
LicenseUrl: {REPO_URL}/blob/main/LICENSE
ShortDescription: Lightweight native Rust SoundCloud player with True Shuffle, gapless dual-deck audio, and optional local AI DJ.
Tags:
  - soundcloud
  - music
  - audio-player
  - shuffle
  - rust
ReleaseNotesUrl: {REPO_URL}/releases/tag/{tag}
ManifestType: defaultLocale
ManifestVersion: 1.6.0
""",
        encoding="utf-8",
    )

    # 3) Homebrew Cask
    hb_dir = out_dir / "homebrew"
    hb_dir.mkdir(parents=True, exist_ok=True)
    (hb_dir / f"{PKG_ID}.rb").write_text(
        f'''cask "{PKG_ID}" do
  version "{version}"

  on_arm do
    sha256 "{sha_for(checksums, mac_arm)}"
    url "{REPO_URL}/releases/download/v#{{version}}/SoundCloud-True-Shuffle-Desktop-v#{{version}}-macos-arm64.dmg"
  end
  on_intel do
    sha256 "{sha_for(checksums, mac_x64)}"
    url "{REPO_URL}/releases/download/v#{{version}}/SoundCloud-True-Shuffle-Desktop-v#{{version}}-macos-x86_64.dmg"
  end

  name "{APP_NAME}"
  desc "Lightweight native Rust SoundCloud player with True Shuffle and gapless dual-deck audio"
  homepage "{REPO_URL}"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "{APP_NAME}.app"

  caveats <<~EOS
    Builds are currently ad-hoc signed without an Apple Developer ID.
    If Gatekeeper blocks the first launch, run:
      xattr -cr "/Applications/{APP_NAME}.app"
  EOS

  zap trash: [
    "~/Library/Application Support/sc-desktop-player",
    "~/Library/Logs/sc-desktop-player",
  ]
end
''',
        encoding="utf-8",
    )

    # 4) AUR (PKGBUILD + .SRCINFO)
    aur_dir = out_dir / "aur"
    aur_dir.mkdir(parents=True, exist_ok=True)
    aur_pkg = f"{PKG_ID}-bin"
    linux_sha = sha_for(checksums, linux_tar)
    (aur_dir / "PKGBUILD").write_text(
        f"""# Maintainer: mrketa <{REPO_URL}>
pkgname={aur_pkg}
pkgver={version}
pkgrel=1
pkgdesc="Lightweight native Rust SoundCloud player with True Shuffle, gapless dual-deck audio, and optional local AI DJ"
arch=('x86_64')
url="{REPO_URL}"
license=('MIT')
depends=('alsa-lib' 'gtk3' 'webkit2gtk-4.1' 'libxkbcommon' 'libxkbcommon-x11' 'wayland' 'openssl')
provides=('{PKG_ID}')
conflicts=('{PKG_ID}')
source=("{base_dl}/{linux_tar}")
sha256sums=('{linux_sha}')

package() {{
  local srcdir_pkg="${{srcdir}}/{PKG_ID}-v${{pkgver}}-linux-x86_64"
  install -d "${{pkgdir}}/usr/lib/{PKG_ID}" "${{pkgdir}}/usr/bin" \\
    "${{pkgdir}}/usr/share/applications" \\
    "${{pkgdir}}/usr/share/icons/hicolor/256x256/apps" \\
    "${{pkgdir}}/usr/share/licenses/${{pkgname}}"

  cp -a "${{srcdir_pkg}}"/* "${{pkgdir}}/usr/lib/{PKG_ID}/"
  chmod 755 "${{pkgdir}}/usr/lib/{PKG_ID}/sc-desktop-player" \\
    "${{pkgdir}}/usr/lib/{PKG_ID}/sc-login-helper" \\
    "${{pkgdir}}/usr/lib/{PKG_ID}/sc-dj-voice"

  ln -s "/usr/lib/{PKG_ID}/sc-desktop-player" "${{pkgdir}}/usr/bin/sc-desktop-player"
  install -Dm644 "${{srcdir_pkg}}/icon.png" "${{pkgdir}}/usr/share/icons/hicolor/256x256/apps/{PKG_ID}.png"
  install -Dm644 "${{srcdir_pkg}}/LICENSE" "${{pkgdir}}/usr/share/licenses/${{pkgname}}/LICENSE"

  cat > "${{pkgdir}}/usr/share/applications/{PKG_ID}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name={APP_NAME}
Exec=sc-desktop-player
Icon={PKG_ID}
Categories=AudioVideo;Audio;Player;
Comment=Native Rust SoundCloud player with True Shuffle and gapless dual-deck audio
Terminal=false
StartupWMClass={PKG_ID}
EOF
}}
""",
        encoding="utf-8",
    )
    (aur_dir / ".SRCINFO").write_text(
        f"""pkgbase = {aur_pkg}
\tpkgdesc = Lightweight native Rust SoundCloud player with True Shuffle, gapless dual-deck audio, and optional local AI DJ
\tpkgver = {version}
\tpkgrel = 1
\turl = {REPO_URL}
\tarch = x86_64
\tlicense = MIT
\tdepends = alsa-lib
\tdepends = gtk3
\tdepends = webkit2gtk-4.1
\tdepends = libxkbcommon
\tdepends = libxkbcommon-x11
\tdepends = wayland
\tdepends = openssl
\tprovides = {PKG_ID}
\tconflicts = {PKG_ID}
\tsource = {base_dl}/{linux_tar}
\tsha256sums = {linux_sha}

pkgname = {aur_pkg}
""",
        encoding="utf-8",
    )


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate package manager manifests")
    parser.add_argument("--version", required=True, help="Release version without leading 'v'")
    parser.add_argument("--checksums", type=Path, default=None, help="Path to SHA256SUMS.txt")
    parser.add_argument("--out-dir", type=Path, required=True, help="Output directory")
    args = parser.parse_args()

    version = args.version.strip().lstrip("v")
    checksums = parse_checksums(args.checksums)
    generate(version, checksums, args.out_dir)
    print(f"Generated manifests for v{version} in {args.out_dir}")


if __name__ == "__main__":
    main()
