<div align="center">
  <img src="assets/haven.svg" width="96" height="96" alt="Haven app icon">

  <h1>Haven</h1>
  <p><strong>A compact, lossless desktop music player.</strong></p>
  <p>Play your local music, manage a queue, and keep the controls close at hand.</p>

  <a href="https://github.com/dev-howl/Haven/releases"><img alt="View Windows release" src="https://img.shields.io/badge/Download-Windows-2563eb?style=for-the-badge&amp;logo=windows&amp;logoColor=white"></a>
  <a href="https://github.com/dev-howl/Haven/releases"><img alt="View macOS release" src="https://img.shields.io/badge/Download-macOS-334155?style=for-the-badge&amp;logo=apple&amp;logoColor=white"></a>

  <p><a href="https://github.com/dev-howl/Haven/releases">Releases</a> · <a href="#features">Features</a> · <a href="#build-from-source">Build from source</a></p>
</div>

---

<div align="center">
  <img src="docs/screenshots/now-playing.png" width="560" alt="Haven playing a track, with the title banner, waveform and progress ring">
</div>

## Features

| | |
| --- | --- |
| **Local lossless playback** | Play supported audio files directly from your computer. Haven does not upload your music. |
| **Playlist and queue** | Open files or folders, drag and drop music, reorder playback by selecting tracks, and choose shuffle or repeat. |
| **Compact player** | Use the small, medium, or large player, with a waveform, progress ring, volume, and track details. |
| **Mini Mixer** | Right-click the player for previous, play/pause, next, volume, shuffle, repeat, playlist, and settings controls. |
| **Ten-band equalizer** | Adjust 32 Hz to 16 kHz with Flat, Bass, Vocal, and Treble presets. Settings persist between launches. |
| **Output-device following** | Haven follows the system’s default audio output and resumes playback when that output changes. |
| **macOS support** | Universal app for Intel and Apple silicon, with macOS 12 or later. A Menu Bar mode is available in Settings → Window → Work in menu bar only. |
| **Built-in updates** | Check for releases in Settings → Updates. Windows and macOS installers are published with tagged releases. |

## Get started

1. Download the installer for your operating system from [GitHub Releases](https://github.com/dev-howl/Haven/releases).
2. Install and open Haven.
3. Drop audio files or a folder onto the player, or use **Open** from the Mini Mixer menu.
4. Use the player controls or press Space to play and pause. Right-click the player to open the Mini Mixer.

## Screenshots

### Player

| Playing | Idle |
| --- | --- |
| <img src="docs/screenshots/player-playing.png" width="420" alt="Player while a track is playing, with elapsed and remaining time"> | <img src="docs/screenshots/player-idle.png" width="420" alt="Player with no track loaded"> |

### Mini Mixer and playlist

| Mini Mixer | Playlist |
| --- | --- |
| <img src="docs/screenshots/mini-mixer.png" width="380" alt="Mini Mixer with previous, next, volume, shuffle, repeat and playlist controls"> | <img src="docs/screenshots/playlist.png" width="420" alt="Player with the playlist open and one track queued"> |

### Settings

<div align="center">
  <img src="docs/screenshots/settings-panel.png" width="380" alt="Settings with window options, player size, equalizer, waveform styles and updates">
</div>

### macOS menu bar

On macOS, Haven can live in the menu bar. Click its icon to open the player, settings, and playlist.

| Player | Settings | Playlist |
| --- | --- | --- |
| <img src="docs/screenshots/macos-menu-bar.png" width="280" alt="Menu bar popover with playback controls, volume, playlist and EQ"> | <img src="docs/screenshots/macos-menu-bar-settings.png" width="280" alt="Menu bar popover with the Settings panel and Work in menu bar only turned on"> | <img src="docs/screenshots/macos-menu-bar-playlist.png" width="280" alt="Menu bar popover with an empty playlist"> |

## Downloads

| Platform | Download | Requirements |
| --- | --- | --- |
| Windows | [Windows installer](https://github.com/dev-howl/Haven/releases) | Windows 10/11, 64-bit |
| macOS | [macOS disk image](https://github.com/dev-howl/Haven/releases) | macOS 12+, Intel or Apple silicon |

Release assets are attached to the [latest release](https://github.com/dev-howl/Haven/releases). macOS builds are ad-hoc signed and are not notarized; Gatekeeper may require approval when opening a downloaded app.

## Controls

- **Space** — play or pause
- **Left / Right** — seek five seconds
- **Shift + Left / Right** — previous or next track
- **Up / Down** — volume
- **M** — mute
- **E** — toggle the equalizer
- **Click or drag the waveform** — seek
- **Right-click the player** — open the Mini Mixer
- **Drop files or folders** — add music to the queue

The Mini Mixer includes playback controls, a volume slider, shuffle and repeat modes, playlist access, file and folder open actions, settings, minimize, and exit.

## Audio formats

Haven uses Symphonia to decode FLAC, ALAC, WAV, AIFF, MP3, AAC, and OGG audio. Output is handled by CPAL using the operating system’s audio backend. The equalizer runs in the decoder path; with EQ disabled or all bands at 0 dB, samples are passed through without EQ processing.

At the end of the queue, one press of Play restarts playback. Haven follows the system’s default output device and attempts to resume when the selected device changes or disconnects.

## Build from source

### Requirements

- Rust stable toolchain
- Windows: Visual Studio Build Tools with the **Desktop development with C++** workload
- macOS: Xcode Command Line Tools (`xcode-select --install`)

### Run

```sh
git clone https://github.com/dev-howl/Haven.git
cd Haven
cargo run --release
```

To open a music file or folder at launch:

```sh
cargo run --release -- "/path/to/music"
```

On Windows, use a path such as `"D:\\Music\\Album"`.

### Package

Install the packager and build for the current operating system:

```sh
cargo install cargo-packager --locked
cargo packager --release
```

The GitHub Actions [build workflow](.github/workflows/build.yml) creates a Windows installer and a macOS disk image. The macOS package contains a Universal 2 app targeting macOS 12.0 and later.

### Universal macOS executable

The release workflow builds both architectures and combines them into one app. To create a universal executable locally on a Mac:

```sh
export MACOSX_DEPLOYMENT_TARGET=12.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --target aarch64-apple-darwin
cargo build --release --target x86_64-apple-darwin
lipo -create \
  -output haven \
  target/aarch64-apple-darwin/release/haven \
  target/x86_64-apple-darwin/release/haven
```

## Updates and releases

Haven checks for updates after launch, at most once per day, and can check manually from **Settings → Updates**. When a release is available, the update action downloads and verifies the installer before attempting to install and relaunch Haven. If automatic installation is unavailable, open the downloaded installer and complete the update manually.

To publish a release, update the version in `Cargo.toml` and `Cargo.lock`, commit the changes, and push a matching version tag such as `v0.1.14`. The workflow verifies that the tag matches the Cargo version, builds the platform packages, and attaches them to the GitHub release.

## macOS notes

The macOS app supports macOS 12 and later. If Gatekeeper reports that Haven is damaged, move `Haven.app` to Applications and try:

```sh
xattr -cr /Applications/Haven.app
```

Open `Haven.app` from Applications rather than the executable inside its bundle. The Menu Bar option is experimental; it is intended to place Haven beside the system status icons and remove its regular Dock presence.

## Privacy

Haven plays local files and does not send audio to a server. The updater contacts the project’s GitHub Releases endpoint to check for and download published updates.

## Contributing

Bug reports and pull requests are welcome. Include your operating system, Haven version, and steps to reproduce the issue. Do not attach private audio files or sensitive system information.
