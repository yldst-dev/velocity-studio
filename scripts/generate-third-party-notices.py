#!/usr/bin/env python3
import json
import os
import subprocess
from pathlib import Path


TARGETS = ("aarch64-apple-darwin", "x86_64-pc-windows-msvc")


def collect_runtime_crates(repo_root: Path) -> tuple[dict[tuple[str, str], dict], dict[str, Path]]:
    crates: dict[tuple[str, str], dict] = {}
    crate_dirs: dict[str, Path] = {}
    env = os.environ.copy()
    ffmpeg_dir = repo_root / ".vendor" / "ffmpeg-lgpl"
    if ffmpeg_dir.is_dir() and "FFMPEG_DIR" not in env:
        env["FFMPEG_DIR"] = str(ffmpeg_dir)

    for target in TARGETS:
        raw = subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--filter-platform", target],
            cwd=repo_root,
            env=env,
        )
        meta = json.loads(raw)
        ws_ids = set(meta["workspace_members"])
        pkgs = {p["id"]: p for p in meta["packages"]}
        nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

        seen: set[str] = set()
        stack = list(ws_ids)
        while stack:
            cur = stack.pop()
            if cur in seen:
                continue
            seen.add(cur)
            for dep in nodes.get(cur, {}).get("deps", []):
                kinds = [dk.get("kind") for dk in dep.get("dep_kinds", [])]
                if any(k is None for k in kinds):
                    stack.append(dep["pkg"])

        for pid in seen:
            if pid in ws_ids:
                continue
            p = pkgs[pid]
            key = (p["name"], p["version"])
            entry = crates.setdefault(
                key,
                {
                    "name": p["name"],
                    "version": p["version"],
                    "license": p.get("license") or f"FILE:{p.get('license_file')}",
                    "repository": p.get("repository") or p.get("homepage") or "",
                    "authors": p.get("authors") or [],
                    "targets": set(),
                },
            )
            entry["targets"].add(target)
            crate_dirs.setdefault(p["name"], Path(p["manifest_path"]).parent)

    return crates, crate_dirs


def read_crate_file(crate_dirs: dict[str, Path], crate_name: str, filename: str) -> str:
    d = crate_dirs.get(crate_name)
    if d is None:
        return ""
    p = d / filename
    if not p.is_file():
        return ""
    return p.read_text(encoding="utf-8", errors="replace").strip()


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    crates, crate_dirs = collect_runtime_crates(repo_root)

    lines: list[str] = []
    lines.append("THIRD-PARTY SOFTWARE NOTICES AND INFORMATION")
    lines.append("============================================")
    lines.append("")
    lines.append("Velocity Studio incorporates or dynamically links the third-party open-source")
    lines.append("components, neural network weights, and icon assets listed below.")
    lines.append("Each component remains subject to its own copyright and license terms.")
    lines.append("")

    lines.append("1. FFMPEG (LGPL-2.1-or-later, DYNAMICALLY LINKED)")
    lines.append("--------------------------------------------------")
    lines.append("Velocity Studio uses libraries from the FFmpeg project (version 7.1.1)")
    lines.append("under the GNU Lesser General Public License version 2.1 (LGPL-2.1-or-later).")
    lines.append("Bundled shared libraries: libavcodec, libavformat, libavutil, libswresample, libswscale.")
    lines.append("FFmpeg is built strictly with --disable-gpl --disable-nonfree --disable-version3 --enable-shared.")
    lines.append("Complete LGPL-2.1 license text is provided in COPYING.LGPLv2.1.")
    lines.append("Upstream FFmpeg 7.1.1 source archive:")
    lines.append("  https://ffmpeg.org/releases/ffmpeg-7.1.1.tar.xz")
    lines.append("Exact macOS LGPL build script:")
    lines.append("  scripts/build-ffmpeg-lgpl-macos.sh")
    lines.append("Users are free to replace the dynamically linked FFmpeg shared libraries in the")
    lines.append("application bundle with compatible LGPL-2.1 builds in accordance with LGPL-2.1.")
    lines.append("")

    lines.append("2. ONNX RUNTIME (MIT) AND PRACTICAL-RIFE v4.25 LITE MODEL (MIT)")
    lines.append("---------------------------------------------------------------")
    lines.append("- Microsoft ONNX Runtime (linked via ort 2.0.0-rc.15)")
    lines.append("  License: MIT License")
    lines.append("  Copyright (c) Microsoft Corporation")
    lines.append("  Source: https://github.com/microsoft/onnxruntime")
    lines.append("")
    lines.append("- Practical-RIFE v4.25 Lite ONNX Model (resources/models/rife_v4.onnx)")
    lines.append("  SHA-256: 610b5de57cdcfbcce9914c23e60a1cd357779a6f9582a1bcfcb035f8eb38509b")
    lines.append("  License: MIT License")
    lines.append("  Upstream RIFE: https://github.com/hzwer/Practical-RIFE")
    lines.append("  ONNX packaging: https://huggingface.co/latentdivergence/fixflix-rife-lite")
    lines.append("")

    lines.append("3. GPUI, GPUI-KIT, AND LUCIDE ICONS")
    lines.append("-----------------------------------")
    lines.append("- GPUI (gpui 0.3.0): Apache-2.0 — Copyright (c) 2022-2025 Zed Industries, Inc.")
    lines.append("- GPUI Fast & GPUI Kit (gpui-fast 0.1.24, gpui-kit 1.1.0): Apache-2.0 — Copyright (c) 2026 Longbridge")
    lines.append("- Lucide Icons (gpui-kit-assets 1.1.0): ISC License — Copyright (c) 2026 Lucide Icons and Contributors")
    lines.append("")

    lines.append("4. MPL-2.0 COMPONENTS (UNMODIFIED UPSTREAM SOURCES)")
    lines.append("---------------------------------------------------")
    lines.append("The following components are licensed under the Mozilla Public License 2.0 (MPL-2.0).")
    lines.append("Unmodified source code is available from the respective upstream repositories:")
    mpl_crates = sorted(
        (v for v in crates.values() if "MPL-2.0" in v["license"]),
        key=lambda x: (x["name"], x["version"]),
    )
    for item in mpl_crates:
        repo = item["repository"] or "https://crates.io/crates/" + item["name"]
        lines.append(f"  - {item['name']} {item['version']} ({item['license']}) — {repo}")
    lines.append("")

    lines.append("5. OPTIONAL PLATFORM / EXTERNAL COMPONENTS")
    lines.append("------------------------------------------")
    lines.append("- SQLite (bundled via rusqlite / libsqlite3-sys): Public Domain (SQLite) / MIT (rusqlite)")
    lines.append("- DirectML (Windows standalone builds only): Microsoft.AI.DirectML Redistributable License")
    lines.append("- yt-dlp (optional external CLI downloaded on user request, not bundled): The Unlicense")
    lines.append("  Source: https://github.com/yt-dlp/yt-dlp")
    lines.append("")

    lines.append("6. COMPLETE RUNTIME RUST CRATE INVENTORY")
    lines.append("----------------------------------------")
    lines.append(f"Total unique runtime Rust crates (macOS arm64 + Windows x64): {len(crates)}")
    lines.append("")
    for key in sorted(crates.keys()):
        item = crates[key]
        repo = f" — {item['repository']}" if item["repository"] else ""
        lines.append(f"- {item['name']} {item['version']} | {item['license']}{repo}")
    lines.append("")

    license_sources = [
        ("APACHE LICENSE, VERSION 2.0", "gpui", "LICENSE-APACHE"),
        ("MOZILLA PUBLIC LICENSE, VERSION 2.0", "symphonia", "LICENSE"),
        ("LUCIDE ICONS — ISC LICENSE (AND FEATHER NOTICE)", "gpui-kit-assets", "LICENSE-LUCIDE"),
        ("RING — LICENSE NOTICE", "ring", "LICENSE"),
        ("RING — ISC LICENSE", "ring", "LICENSE-other-bits"),
        ("BSD-3-CLAUSE LICENSE (EXAMPLE: subtle)", "subtle", "LICENSE"),
        ("BSD-2-CLAUSE LICENSE (EXAMPLE: rav1e)", "rav1e", "LICENSE"),
        ("UNICODE LICENSE V3 (EXAMPLE: icu_locale_core)", "icu_locale_core", "LICENSE"),
        ("CDLA-PERMISSIVE-2.0 (webpki-roots)", "webpki-roots", "LICENSE-CDLA"),
        ("ZLIB LICENSE (EXAMPLE: zlib-rs)", "zlib-rs", "LICENSE-ZLIB"),
        ("BOOST SOFTWARE LICENSE 1.0 (xxhash-rust)", "xxhash-rust", "LICENSE"),
        ("0BSD LICENSE (EXAMPLE: enum-iterator)", "enum-iterator", "LICENSE"),
        ("WTFPL VERSION 2 (ffmpeg-next / ffmpeg-sys-next)", "ffmpeg-next", "LICENSE"),
    ]

    lines.append("7. LICENSE TEXTS")
    lines.append("================")
    lines.append("")
    for heading, crate_name, filename in license_sources:
        text = read_crate_file(crate_dirs, crate_name, filename)
        if not text:
            d = crate_dirs.get(crate_name)
            if d:
                for cand in sorted(d.iterdir()):
                    if cand.is_file() and "licen" in cand.name.lower():
                        text = cand.read_text(encoding="utf-8", errors="replace").strip()
                        break
        if text:
            lines.append(f"--- {heading} ---")
            lines.append("")
            lines.append(text)
            lines.append("")

    out_path = repo_root / "THIRD_PARTY_NOTICES.txt"
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"Wrote {out_path} ({out_path.stat().st_size} bytes, {len(crates)} crates)")


if __name__ == "__main__":
    main()
