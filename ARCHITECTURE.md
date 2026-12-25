# Velocity Studio Architecture

## 1. Product Goal & Design Principles

Velocity Studio is a pure-Rust, GPU-native non-linear video editor (NLE) specialized for gaming fragmovies, velocity remapping, and beat-synchronized montages. It combines cubic Bezier time remapping, on-device neural frame interpolation (RIFE v4.25 Lite), 3-pass linear motion blur, beat-reactive spatial impact shaders, and crash-safe `.vproj` project packages.

### Core Architectural Invariants

1. **Unified Integer Timebase (`TimeUs`):** All timeline timestamps, clip durations, audio offsets, beat markers, and keyframe positions are stored as unsigned 64-bit integer microseconds (`pub type TimeUs = u64;`, `1_000_000` per second) to prevent floating-point drift.
2. **Hexagonal Engine Boundary:** The core media, GPU, audio, project, AI, and editing crates have zero UI dependencies. `apps/vel-gpui` drives `vel-engine` through native Rust handles and lock-free state channels.
3. **Native Metal / DX12 Underlay Presentation:** `wgpu` renders directly to a native GPU presentation surface aligned to the GPUI monitor viewport bounds without pixel readbacks or frame encoding overhead.
4. **Audio Master Clock & Latest-Wins Scrubbing:** Active playback advances from the lock-free `cpal` audio callback sample counter stored in an `AtomicU64`. Rapid timeline scrubbing and 1-frame skimming coalesce via a single latest-wins `AtomicU64` slot so decoder queues never back up.
5. **Linear `Rgba16Float` GPU Pipeline:** Decoded NV12 video frames are converted to `Rgba16Float` Linear Rec.709 on the GPU prior to interpolation, motion estimation, directional/subframe motion blur, transitions, impact shaders, 3D LUT grading, and final transfer encoding.
6. **Pure-LGPL Dynamic Media Stack:** FFmpeg 7.1.1 shared libraries are compiled with `--disable-gpl --disable-nonfree --disable-version3 --enable-shared` and audited automatically during bundling (`--strict-lgpl`).

---

## 2. Workspace Topology

```text
velocity-studio/
├── Cargo.toml                            # Rust workspace root (resolver = "3", edition = "2024")
├── LICENSE                               # MIT License
├── COPYING.LGPLv2.1                      # LGPL-2.1 license text for bundled FFmpeg libraries
├── THIRD_PARTY_NOTICES.txt               # Full third-party crate, model, and icon notices
├── .github/workflows/ci.yml              # macOS arm64 + Windows x64 CI pipeline
├── scripts/
│   ├── build-ffmpeg-lgpl-macos.sh        # Pure LGPL-2.1 FFmpeg 7.1.1 build script
│   ├── bundle-gpui-macos.py              # Standalone macOS .app bundler and LGPL verifier
│   ├── bundle-windows-standalone.py      # Standalone Windows x64 bundler and LGPL verifier
│   ├── package-macos-dmg.sh              # macOS DMG packager with bundled licenses
│   └── generate-third-party-notices.py   # Third-party license inventory generator
├── crates/
│   ├── vel-schema/                       # Project schema, TimeUs, Bezier LUT, ClipParam, TransitionKind
│   ├── vel-project/                      # .vproj package I/O, SQLite index, WAL replay, LRU cache, FCPXML
│   ├── vel-media/                        # LGPL FFmpeg decode/encode, VFR detection, CFR proxy, frame cache
│   ├── vel-audio/                        # symphonia decode, rustfft beats, song structure, cpal clock, mixer
│   ├── vel-gpu/                          # wgpu WGSL render DAG (RSMB, subframe accum, impact, transitions, LUT), ort RIFE
│   ├── vel-ai/                           # VOD kill/footage scanner, Auto-Twixtor choreography, beat-synced assembler
│   ├── vel-engine/                       # Playback loop, compositor, editing ops, exporter, undo/WAL host
│   └── vel-cli/                          # Headless rendering and benchmark CLI
└── apps/
    └── vel-gpui/                         # Pure-Rust GPUI desktop application (Edit, Velocity & Blur, Beat Sync, Export)
```

### Acyclic Dependency Graph

```text
vel-schema
  ├── vel-project
  ├── vel-media
  ├── vel-audio
  ├── vel-gpu
  └── vel-ai
        └── vel-engine
              ├── vel-cli
              └── vel-gpui
```

---

## 3. Subsystem Overview

### 3.1 `vel-schema`
- Defines `ProjectSchema`, `Track`, `Clip`, `ClipAdjustments`, `VelocityConfig`, `MotionBlurConfig`, `EffectParams` (including `ShutterFlicker`), `ClipParam`, `ParamTrack` (with piecewise-linear keyframe interpolation and analytical phase integration `integral_seconds`), and `TransitionKind` (14 GPU transitions).
- Implements the monotonic cubic Bezier `VelocityTimeLut` and area-preserving `Pin-Lock` solver so modifying slow-motion depth keeps pinned kill frames locked to music beats.

### 3.2 `vel-project`
- Manages `.vproj` package directories (`project.json`, `index.sqlite` in WAL mode, CRC32-verified `journal.wal`, `Original Media/`, `Proxy Media/`, `Render Cache/`).
- Every committed edit is written atomically and replayed automatically on relaunch after an unexpected termination.

### 3.3 `vel-media`
- Links dynamically against LGPL-2.1 FFmpeg libraries (`libavcodec`, `libavformat`, `libavutil`, `libswresample`, `libswscale`).
- Provides streaming video decoding with lookahead prefetching, automatic VFR detection and Short-GOP CFR proxy generation, and hardware-accelerated export (VideoToolbox H.264/HEVC/ProRes on macOS; NVENC/AMF/QSV on Windows).

### 3.4 `vel-audio`
- Decodes audio tracks via `symphonia`, extracts waveform peak caches (`.wf`), detects BPM and Kick/Snare/Drop beats via `rustfft`, and mixes BGM, clip audio, and track audio on a lock-free `cpal` callback with extreme-slowmo auto-ducking and low-pass filtering.

### 3.5 `vel-gpu`
- Executes a linear `Rgba16Float` WGSL compute pipeline:
  - `yuv_to_linear.wgsl`: NV12 to Linear Rec.709 conversion.
  - `optical_flow_pyramid.wgsl` + `rsmb_tile_blur.wgsl` + `hud_mask.wgsl`: 3-pass linear motion blur with HUD protection.
  - `subframe_accum.wgsl`: Linear RGB Gaussian subframe accumulation for high-speed whip ramps.
  - `impact_fx.wgsl`: Damped camera shake, punch zoom, radial blur, RGB split, Dual-Kawase glow, exposure flash, and pure-black shutter flicker pass.
  - `depth_segment_fx.wgsl`: Depth scan wave and foreground rim glow.
  - `layer_composite.wgsl`: Multi-layer compositing with blend modes, transforms, crops, 2D directional smear, radial zoom/spin blur with mirrored UV wrapping, linear white flash, and scanline glitch transitions.
  - `output_transform.wgsl`: Optional `.cube` 3D LUT grading and final transfer encoding.
- Runs on-device Practical-RIFE v4.25 Lite ONNX inference via `ort` (CoreML on macOS, DirectML/CUDA on Windows).

### 3.6 `vel-engine` & `apps/vel-gpui`
- `vel-engine` owns the real-time compositor, background RIFE worker, timeline editing engine (`Timeline` with multi-layer collision-safe ripple trim, gap closing, non-overlapping track routing, linked audio grouping), and hardware exporter.
- `apps/vel-gpui` presents four native workspaces (`Edit`, `Velocity & Blur`, `Beat Sync`, `Export`) using `gpui-kit` and `gpui-fast` with neutral matte dark surfaces, custom hot-text scrubbers, stopwatch keyframing, track targeting, live skimming, and bidirectional English/Korean localization.
