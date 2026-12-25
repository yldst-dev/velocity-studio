#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FFMPEG_VERSION="${FFMPEG_VERSION:-7.1.1}"
VENDOR_DIR="${ROOT_DIR}/.vendor"
SRC_DIR="${VENDOR_DIR}/src/ffmpeg-${FFMPEG_VERSION}"
PREFIX_DIR="${VENDOR_DIR}/ffmpeg-lgpl"
TARBALL="${VENDOR_DIR}/src/ffmpeg-${FFMPEG_VERSION}.tar.xz"

if [[ -f "${PREFIX_DIR}/lib/pkgconfig/libavcodec.pc" ]] && [[ "${FORCE_REBUILD:-0}" != "1" ]]; then
  echo "Pure LGPL FFmpeg already built at ${PREFIX_DIR}"
  exit 0
fi

mkdir -p "${VENDOR_DIR}/src" "${PREFIX_DIR}"

if [[ ! -f "${TARBALL}" ]]; then
  echo "Downloading FFmpeg ${FFMPEG_VERSION}..."
  curl -fSL -o "${TARBALL}" "https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"
fi

if [[ ! -d "${SRC_DIR}" ]]; then
  tar -xf "${TARBALL}" -C "${VENDOR_DIR}/src"
fi

pushd "${SRC_DIR}" >/dev/null
make distclean >/dev/null 2>&1 || true

./configure \
  --prefix="${PREFIX_DIR}" \
  --disable-gpl \
  --disable-nonfree \
  --disable-version3 \
  --enable-shared \
  --disable-static \
  --disable-programs \
  --disable-doc \
  --disable-avdevice \
  --disable-avfilter \
  --disable-network \
  --disable-autodetect \
  --enable-videotoolbox \
  --enable-audiotoolbox \
  --enable-zlib \
  --enable-bzlib \
  --disable-iconv \
  --disable-encoders \
  --enable-encoder=aac,h264_videotoolbox,hevc_videotoolbox,prores_videotoolbox,mpeg4,pcm_s16le,pcm_f32le \
  --disable-decoders \
  --enable-decoder=h264,hevc,av1,vp9,vp8,prores,mpeg4,aac,mp3,flac,opus,vorbis,pcm_s16le,pcm_s24le,pcm_f32le \
  --disable-hwaccels \
  --enable-hwaccel=h264_videotoolbox,hevc_videotoolbox,prores_videotoolbox,vp9_videotoolbox,av1_videotoolbox \
  --disable-muxers \
  --enable-muxer=mp4,mov,matroska,wav \
  --disable-demuxers \
  --enable-demuxer=mov,matroska,wav,mp3,flac,ogg,aac,rawvideo \
  --disable-parsers \
  --enable-parser=h264,hevc,av1,vp9,vp8,aac,mpegaudio,opus,vorbis,flac \
  --disable-bsfs \
  --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,aac_adtstoasc,extract_extradata \
  --disable-protocols \
  --enable-protocol=file

make -j"$(sysctl -n hw.ncpu)"
make install
popd >/dev/null

echo "Pure LGPL FFmpeg ${FFMPEG_VERSION} installed to ${PREFIX_DIR}"
ls -lh "${PREFIX_DIR}/lib/"*.dylib
