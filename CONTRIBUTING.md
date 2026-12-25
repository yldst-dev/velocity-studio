# Contributing to Velocity Studio

Thank you for your interest in contributing to Velocity Studio.

## Development Setup (macOS Apple Silicon)

1. Install the Rust toolchain specified in `rust-toolchain.toml` and `pkg-config`.
2. Build pure LGPL-2.1 FFmpeg shared libraries:
   ```bash
   bash scripts/build-ffmpeg-lgpl-macos.sh
   ```
3. Export `FFMPEG_DIR` and run checks before opening a pull request:
   ```bash
   export FFMPEG_DIR="$PWD/.vendor/ffmpeg-lgpl"
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

## Guidelines

- Keep all media dependencies compatible with LGPL-2.1 (never link GPL or nonfree FFmpeg encoders/libraries).
- Keep schema updates backward-compatible with `#[serde(default)]`.
- If you add or update runtime Cargo dependencies, regenerate third-party notices:
  ```bash
  python3 scripts/generate-third-party-notices.py
  ```
- Include focused unit or UI tests for bug fixes and new features.
