<div align="center">

# Velocity Studio

**Pure-Rust GPU-Native NLE for Fragmovies, Velocity Remapping, and Beat-Synced Edits**

[English](README.md) | [한국어](README.ko.md)

[![Release](https://img.shields.io/github/v/release/yldst-dev/velocity-studio?include_prereleases&style=flat-square&color=2D8CEB)](https://github.com/yldst-dev/velocity-studio/releases)
[![Platform](https://img.shields.io/badge/platform-macOS%20Apple%20Silicon-1D1D1D?style=flat-square)](https://github.com/yldst-dev/velocity-studio/releases)
[![Rust](https://img.shields.io/badge/rust-1.100%2B-1D1D1D?style=flat-square)](rust-toolchain.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-2D8CEB?style=flat-square)](LICENSE)
[![FFmpeg: LGPL-2.1](https://img.shields.io/badge/FFmpeg-LGPL--2.1-1D1D1D?style=flat-square)](COPYING.LGPLv2.1)

</div>

---

Velocity Studio is a standalone desktop non-linear video editor built in pure Rust with `gpui` and `wgpu`. It combines beat-pinned cubic Bezier time remapping, bundled on-device RIFE v4.25 Lite frame interpolation, 3-pass linear motion blur, shutter flicker, 14 GPU transitions, and crash-resilient `.vproj` project packages without WebView or browser runtime overhead.

> **Alpha Status (`v0.1.0-alpha.1`):** Currently available for **macOS (Apple Silicon, macOS 13+)**. Windows x64 builds are planned for upcoming releases.

## Highlights

| Area | Capabilities |
| --- | --- |
| **Velocity & Frame Interpolation** | Monotonic cubic Bezier speed graphs, beat-pinned area-preserving `Pin-Lock` solver, on-device RIFE v4.25 Lite (CoreML), WGSL optical flow, frame blend, and nearest modes |
| **Auto-Twixtor Choreography** | Automatic kill/footage role classification, post-impact offset curves, burst/continuous/whip match-cut assembly, and instant zero-rescan macro dials (`Depth`, `Whip`, `Mix`, `Impact`) |
| **Motion Blur & Impact FX** | 3-pass linear `Rgba16Float` RSMB with HUD protection zones, high-speed linear subframe accumulation, camera shake, punch zoom, Dual-Kawase glow, radial RGB split, 3D depth scan, and keyframeable **Shutter Flicker** (`0-60 Hz`) |
| **14 GPU Transitions** | Cross Dissolve, Dip to Black, Dip to White, Camera Flash, Whip Pan, Whip Up, Zoom In, Zoom Out, Spin Cut, Glitch Cut, Shutter Cut, Slide Push, Linear Wipe, and Split Curtain |
| **Beat Sync & Audio** | FFT onset/BPM detection, Kick/Snare/Drop/Music marker tracks, tap tempo, lock-free `cpal` audio master clock, auto-ducking + LPF during extreme slow-motion, and direct YouTube BGM import |
| **Pro NLE Editing** | Multi-layer non-overlapping timelines (`FX`, `V1..Vn`, `A1..An`), Premiere-style `Q`/`W`/`E` multi-layer ripple trim and gap closing, `A`/`Shift+A` track select forward/backward, `Shift+Cmd+D` split-and-lift, live 1-frame skimming, and `.vproj` WAL crash recovery |
| **Hardware Export** | VideoToolbox H.264 / HEVC / Apple ProRes 422, 16:9 and 9:16 vertical shorts reframing, `.cube` 3D LUT grading, and FCPXML export |

## Architecture

```mermaid
flowchart LR
    UI["apps/vel-gpui\nPure-Rust GPUI Interface"] --> Engine["crates/vel-engine\nPlayback, Compositor, Export"]
    Engine --> Schema["crates/vel-schema\nTimeUs, Bezier LUT, Schema"]
    Engine --> Project["crates/vel-project\n.vproj Bundle, SQLite, WAL"]
    Engine --> Media["crates/vel-media\nLGPL FFmpeg, VFR Proxy"]
    Engine --> Audio["crates/vel-audio\nsymphonia, rustfft, cpal"]
    Engine --> Gpu["crates/vel-gpu\nwgpu WGSL DAG, ort RIFE"]
    Engine --> Ai["crates/vel-ai\nVOD Scanner, Auto-Twixtor"]
```

For full subsystem details, see [ARCHITECTURE.md](ARCHITECTURE.md).

## Installation (macOS Apple Silicon Alpha)

1. Download `Velocity-Studio-0.1.0-alpha.1-macos-arm64.dmg` from [GitHub Releases](https://github.com/yldst-dev/velocity-studio/releases).
2. Open the `.dmg` and drag **Velocity Studio.app** into **Applications**.
3. Because this alpha build is ad-hoc signed (not yet Apple Developer notarized), clear the macOS quarantine attribute once in Terminal before first launch:

```bash
xattr -dr com.apple.quarantine "/Applications/Velocity Studio.app"
```

4. Launch **Velocity Studio** from Applications.

## Keyboard Shortcuts

| Action | Shortcut |
| --- | --- |
| Workspaces (`Edit`, `Velocity & Blur`, `Beat Sync`, `Export`) | `Cmd+1` .. `Cmd+4` |
| Play / Pause / Shuttle | `Space`, `J` / `K` / `L` |
| Tools (`Select`, `Track Select Fwd/Bwd`, `Razor`, `Ripple`, `Slip`, `Hand`, `Zoom`) | `V`, `A` / `Shift+A`, `C`, `B`, `Y`, `H`, `Z` |
| Split / Split & Lift | `Cmd+K` or `Cmd+B`, `Shift+Cmd+D` |
| Multi-Layer Ripple Trim Start / End (and Gap Close) | `Q`, `W` or `E` |
| Trim Start / End to Playhead | `Opt+[`, `Opt+]` |
| Lift Delete / Ripple Delete | `Backspace`, `Shift+Backspace` |
| Snap / Skimming Toggle | `S`, `Shift+S` |
| Add Marker / Next / Previous Marker | `M`, `Shift+M`, `Shift+Cmd+M` |
| Timeline Zoom In / Out / Fit | `=`, `-`, `\` or `Shift+Z` |
| Import Media / Export / Undo / Redo | `Cmd+I`, `Cmd+E`, `Cmd+Z`, `Shift+Cmd+Z` |

## Building from Source (macOS Apple Silicon)

### Prerequisites

- macOS 13+ on Apple Silicon (`arm64`)
- Rust toolchain specified in [rust-toolchain.toml](rust-toolchain.toml)
- `pkg-config` (`brew install pkg-config`) and Xcode Command Line Tools

### Build & Package

```bash
# 1. Build pure LGPL-2.1 FFmpeg 7.1.1 shared libraries into .vendor/ffmpeg-lgpl
bash scripts/build-ffmpeg-lgpl-macos.sh

# 2. Build and test workspace
export FFMPEG_DIR="$PWD/.vendor/ffmpeg-lgpl"
cargo test --workspace

# 3. Build Release standalone macOS app bundle (with strict LGPL audit)
cargo build --release -p vel-gpui
python3 scripts/bundle-gpui-macos.py --strict-lgpl

# 4. Package DMG installer
bash scripts/package-macos-dmg.sh \
  "target/release/bundle/macos/Velocity Studio.app" \
  "target/release/bundle/dmg/Velocity-Studio-0.1.0-alpha.1-macos-arm64.dmg"
```

## Licensing & Third-Party Notices

- **Velocity Studio** is released under the [MIT License](LICENSE).
- **FFmpeg 7.1.1** shared libraries (`libavcodec`, `libavformat`, `libavutil`, `libswresample`, `libswscale`) are dynamically linked and built strictly under **LGPL-2.1-or-later** (`--disable-gpl --disable-nonfree --disable-version3`). The full license text is included in [COPYING.LGPLv2.1](COPYING.LGPLv2.1) and bundled inside every distributed `.app` and `.dmg`.
- **Practical-RIFE v4.25 Lite** (`rife_v4.onnx`), **Microsoft ONNX Runtime**, **GPUI / GPUI Kit** (`Apache-2.0`), **Lucide Icons** (`ISC`), **Symphonia** (`MPL-2.0`), and all runtime Rust crates are documented with full license texts in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

## Contributing

Bug reports, macOS alpha feedback, and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).
