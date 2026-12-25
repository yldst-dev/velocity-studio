<div align="center">

# Velocity Studio

**프랙무비·벨로시티 리매핑·비트 싱크 편집에 특화된 순수 Rust GPU 네이티브 NLE**

[English](README.md) | [한국어](README.ko.md)

[![Release](https://img.shields.io/github/v/release/yldst-dev/velocity-studio?include_prereleases&style=flat-square&color=2D8CEB)](https://github.com/yldst-dev/velocity-studio/releases)
[![Platform](https://img.shields.io/badge/platform-macOS%20Apple%20Silicon-1D1D1D?style=flat-square)](https://github.com/yldst-dev/velocity-studio/releases)
[![Rust](https://img.shields.io/badge/rust-1.100%2B-1D1D1D?style=flat-square)](rust-toolchain.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-2D8CEB?style=flat-square)](LICENSE)
[![FFmpeg: LGPL-2.1](https://img.shields.io/badge/FFmpeg-LGPL--2.1-1D1D1D?style=flat-square)](COPYING.LGPLv2.1)

</div>

---

Velocity Studio는 WebView나 브라우저 런타임 없이 순수 Rust(`gpui` + `wgpu`)로 제작된 데스크톱 비선형 영상 편집기(NLE)입니다. 비트 고정 베지어 속도 그래프, 온디바이스 RIFE v4.25 Lite 신경망 프레임 보간, 3-Pass 리니어 모션 블러, 키프레임 셔터 깜빡임, 14종 GPU 화면 전환 트랜지션, 크래시 복구 지원 `.vproj` 단일 패키지 프로젝트를 하나로 통합합니다.

> **알파 버전 안내 (`v0.1.0-alpha.1`):** 현재 **macOS Apple Silicon (macOS 13 이상)** 전용 알파 빌드가 배포되며, Windows x64 빌드는 추후 릴리즈 예정입니다.

## 주요 기능

- **벨로시티 및 AI 프레임 보간:** 3차 베지어 속도 그래프, 비트 싱크 면적 보존 `Pin-Lock` 솔버, 번들 RIFE v4.25 Lite(CoreML), WGSL 옵티컬 플로우, 프레임 블렌드 지원
- **Auto-Twixtor 코레오그래피:** 킬 클립·푸티지 자동 분류, 타격 직후 마이크로 오프셋 커브, 멀티킬 분절·휩 매치 컷 자동 조립, 무지연 매크로 다이얼(`Depth`, `Whip`, `Mix`, `Impact`)
- **모션 블러 및 임팩트 효과:** HUD 보호 구역 지원 3-Pass 리니어 RSMB, 고속 구간 리니어 서브프레임 누적 블러, 카메라 셰이크, 펀치 줌, 리니어 글로우, RGB 분리, 3D 뎁스 스캔, 속도·키프레임 조절 가능한 **셔터 깜빡임(`0~60 Hz`)**
- **14종 GPU 화면 전환 트랜지션:** 크로스 디졸브, 딥 투 블랙, 딥 투 화이트, 카메라 플래시, 휩 팬, 휩 업, 줌 인, 줌 아웃, 스핀 컷, 글리치 컷, 셔터 컷, 슬라이드 푸시, 리니어 와이프, 스플릿 커튼
- **비트 싱크 및 오디오:** FFT 비트·BPM 분석, 킥/스네어/드롭/음악 레이어 마커, 탭 템포, 락프리 `cpal` 마스터 클럭, 극저속 오토 더킹 + LPF, YouTube BGM 가져오기
- **네이티브 프로 NLE 편집:** 다중 레이어 비겹침 배치(`FX`, `V1..Vn`, `A1..An`), `Q`/`W`/`E` 다중 레이어 리플 트림 및 빈 구간 닫기, `A`/`Shift+A` 트랙 전방·후방 일괄 선택, `Shift+Cmd+D` 분할 후 위로 올리기, 1프레임 실시간 스키밍, WAL 자동 저장·복구
- **하드웨어 가속 익스포트:** VideoToolbox H.264 / HEVC / Apple ProRes 422, 16:9 및 9:16 세로 쇼츠 리프레이밍, `.cube` 3D LUT 색보정, FCPXML 내보내기

## 설치 방법 (macOS Apple Silicon 알파)

1. [GitHub Releases](https://github.com/yldst-dev/velocity-studio/releases)에서 `Velocity-Studio-0.1.0-alpha.1-macos-arm64.dmg`를 다운로드합니다.
2. `.dmg` 파일을 열고 **Velocity Studio.app**을 **Applications(응용 프로그램)** 폴더로 드래그합니다.
3. 알파 버전은 임시 서명(ad-hoc) 상태이므로 최초 실행 전 터미널에서 아래 명령으로 격리 속성을 해제해 주세요.

```bash
xattr -dr com.apple.quarantine "/Applications/Velocity Studio.app"
```

4. Applications 폴더에서 **Velocity Studio**를 실행합니다.

## 주요 단축키

| 기능 | 단축키 |
| --- | --- |
| 워크스페이스 전환 (`Edit`, `Velocity & Blur`, `Beat Sync`, `Export`) | `Cmd+1` ~ `Cmd+4` |
| 재생 / 정지 / 셔틀 | `Space`, `J` / `K` / `L` |
| 도구 전환 (`선택`, `트랙 전방/후방`, `자르기`, `리플`, `슬립`, `손`, `줌`) | `V`, `A` / `Shift+A`, `C`, `B`, `Y`, `H`, `Z` |
| 플레이헤드 분할 / 분할 후 위로 올리기 | `Cmd+K` 또는 `Cmd+B`, `Shift+Cmd+D` |
| 다중 레이어 시작/끝 리플 트림 및 빈 구간 닫기 | `Q`, `W` 또는 `E` |
| 시작/끝 일반 트림 | `Opt+[`, `Opt+]` |
| 삭제 / 리플 삭제 | `Backspace`, `Shift+Backspace` |
| 스냅 / 스키밍 전환 | `S`, `Shift+S` |
| 마커 찍기 / 다음 / 이전 마커 | `M`, `Shift+M`, `Shift+Cmd+M` |
| 타임라인 확대 / 축소 / 맞춤 | `=`, `-`, `\` 또는 `Shift+Z` |
| 미디어 가져오기 / 내보내기 / 실행 취소 / 다시 실행 | `Cmd+I`, `Cmd+E`, `Cmd+Z`, `Shift+Cmd+Z` |

## 소스 빌드 (macOS Apple Silicon)

```bash
bash scripts/build-ffmpeg-lgpl-macos.sh
export FFMPEG_DIR="$PWD/.vendor/ffmpeg-lgpl"
cargo test --workspace
cargo build --release -p vel-gpui
python3 scripts/bundle-gpui-macos.py --strict-lgpl
```

## 라이선스 및 오픈소스 고지

- **Velocity Studio** 본체는 [MIT License](LICENSE)로 배포됩니다.
- **FFmpeg 7.1.1** 공유 라이브러리(`libavcodec`, `libavformat`, `libavutil`, `libswresample`, `libswscale`)는 `--disable-gpl --disable-nonfree --disable-version3 --enable-shared` 옵션으로 빌드되어 **LGPL-2.1-or-later** 라이선스로 동적 링크됩니다. 전문은 [COPYING.LGPLv2.1](COPYING.LGPLv2.1)과 앱 번들 내부 `Contents/Resources/licenses/`에 포함됩니다.
- **Practical-RIFE v4.25 Lite**, **Microsoft ONNX Runtime**, **GPUI / GPUI Kit**, **Lucide Icons**, **Symphonia** 등 모든 서드파티 의존성의 저작권 고지와 전문은 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)에서 확인할 수 있습니다.
