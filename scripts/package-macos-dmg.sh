#!/usr/bin/env bash
set -euo pipefail

APP_PATH="${1:-target/release/bundle/macos/Velocity Studio.app}"
DMG_OUT="${2:-target/release/bundle/dmg/Velocity Studio.dmg}"
APP_ABS="$(cd "$(dirname "${APP_PATH}")" && pwd)/$(basename "${APP_PATH}")"

if [[ ! -d "${APP_ABS}" ]]; then
  echo "App bundle not found: ${APP_ABS}" >&2
  exit 1
fi

mkdir -p "$(dirname "${DMG_OUT}")"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "${STAGE_DIR}"' EXIT

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cp -R "${APP_ABS}" "${STAGE_DIR}/Velocity Studio.app"
ln -s /Applications "${STAGE_DIR}/Applications"
mkdir -p "${STAGE_DIR}/Licenses"
for doc in LICENSE THIRD_PARTY_NOTICES.txt COPYING.LGPLv2.1; do
  if [[ -f "${ROOT_DIR}/${doc}" ]]; then
    cp "${ROOT_DIR}/${doc}" "${STAGE_DIR}/Licenses/${doc}"
  fi
done

rm -f "${DMG_OUT}"
hdiutil create \
  -volname "Velocity Studio" \
  -srcfolder "${STAGE_DIR}" \
  -ov \
  -format UDZO \
  "${DMG_OUT}"

if [[ -n "${APPLE_SIGNING_IDENTITY:-}" ]]; then
  codesign --force --sign "${APPLE_SIGNING_IDENTITY}" --timestamp "${DMG_OUT}"
  if [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
    xcrun notarytool submit "${DMG_OUT}" \
      --apple-id "${APPLE_ID}" \
      --team-id "${APPLE_TEAM_ID}" \
      --password "${APPLE_APP_PASSWORD}" \
      --wait
    xcrun stapler staple "${DMG_OUT}"
  fi
fi

ls -lh "${DMG_OUT}"
