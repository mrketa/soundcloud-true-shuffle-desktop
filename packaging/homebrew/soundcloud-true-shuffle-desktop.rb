cask "soundcloud-true-shuffle-desktop" do
  version "0.4.1"

  on_arm do
    sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    url "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/download/v#{version}/SoundCloud-True-Shuffle-Desktop-v#{version}-macos-arm64.dmg"
  end
  on_intel do
    sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    url "https://github.com/mrketa/soundcloud-true-shuffle-desktop/releases/download/v#{version}/SoundCloud-True-Shuffle-Desktop-v#{version}-macos-x86_64.dmg"
  end

  name "SoundCloud True Shuffle Desktop"
  desc "Lightweight native Rust SoundCloud player with True Shuffle and gapless dual-deck audio"
  homepage "https://github.com/mrketa/soundcloud-true-shuffle-desktop"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "SoundCloud True Shuffle Desktop.app"

  caveats <<~EOS
    Builds are currently ad-hoc signed without an Apple Developer ID.
    If Gatekeeper blocks the first launch, run:
      xattr -cr "/Applications/SoundCloud True Shuffle Desktop.app"
  EOS

  zap trash: [
    "~/Library/Application Support/sc-desktop-player",
    "~/Library/Logs/sc-desktop-player",
  ]
end
