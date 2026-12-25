#!/usr/bin/env python3
import argparse
import os
import plistlib
import shutil
import subprocess
from collections import deque
from pathlib import Path

SYSTEM_PREFIXES = ("/System/", "/usr/lib/")
GPL_LIBRARY_PREFIXES = (
    "libx264",
    "libx265",
    "libxvid",
    "libfdk-aac",
    "librubberband",
    "libvidstab",
    "libpostproc",
    "libgpl",
)


def run(cmd: list[str]) -> str:
    res = subprocess.run(cmd, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    return res.stdout


def parse_otool_deps(binary: Path) -> list[str]:
    out = run(["otool", "-L", str(binary)])
    deps: list[str] = []
    for line in out.splitlines()[1:]:
        trimmed = line.strip()
        if not trimmed:
            continue
        dep = trimmed.split(" (", 1)[0]
        deps.append(dep)
    return deps


def parse_rpaths(binary: Path) -> list[str]:
    out = run(["otool", "-l", str(binary)])
    lines = out.splitlines()
    rpaths: list[str] = []
    for i, line in enumerate(lines):
        if "cmd LC_RPATH" in line:
            for j in range(i + 1, min(i + 6, len(lines))):
                if "path " in lines[j]:
                    rpaths.append(lines[j].split("path ", 1)[1].split(" (", 1)[0].strip())
                    break
    return rpaths


def resolve_dep(dep: str, loader_src: Path, loader_rpaths: list[str], repo_root: Path) -> Path | None:
    if dep.startswith(SYSTEM_PREFIXES):
        return None
    ffmpeg_dir = os.environ.get("FFMPEG_DIR")
    lgpl_candidates: list[Path] = []
    if ffmpeg_dir:
        lgpl_candidates.append(Path(ffmpeg_dir) / "lib")
    repo_lgpl = repo_root / ".vendor" / "ffmpeg-lgpl" / "lib"
    if repo_lgpl.is_dir():
        lgpl_candidates.append(repo_lgpl)

    if dep.startswith("@executable_path/") or dep.startswith("@rpath/") or dep.startswith("@loader_path/"):
        rel = dep.split("/", 1)[1]
        candidates: list[Path] = [base / rel for base in lgpl_candidates]
        if dep.startswith("@loader_path/"):
            candidates.append(loader_src.parent / rel)
        for rp in loader_rpaths:
            if rp.startswith("@loader_path"):
                rp_dir = loader_src.parent / rp.replace("@loader_path", "").lstrip("/")
                candidates.append(rp_dir / rel)
            elif not rp.startswith("@"):
                candidates.append(Path(rp) / rel)
        candidates.extend([
            loader_src.parent / rel,
            Path("/opt/homebrew/lib") / rel,
            Path("/opt/homebrew/opt/ffmpeg/lib") / rel,
            Path("/usr/local/lib") / rel,
        ])
        for cand in candidates:
            if cand.exists():
                return cand.resolve()
        raise RuntimeError(f"Unresolved dynamic dependency {dep} from {loader_src}")

    p = Path(dep)
    if p.exists():
        return p.resolve()
    for base in lgpl_candidates:
        cand = base / p.name
        if cand.exists():
            return cand.resolve()
    raise RuntimeError(f"Missing dynamic library {dep} referenced by {loader_src}")


def ensure_rpath(binary: Path, target_rpath: str) -> None:
    if target_rpath not in parse_rpaths(binary):
        run(["install_name_tool", "-add_rpath", target_rpath, str(binary)])


def audit_gpl_libraries(targets: list[Path]) -> list[str]:
    hits: set[str] = set()
    for target in targets:
        for dep in parse_otool_deps(target):
            name = Path(dep).name.lower()
            if any(name.startswith(prefix) for prefix in GPL_LIBRARY_PREFIXES):
                hits.add(f"{target.name} -> {Path(dep).name}")
    return sorted(hits)


def main() -> None:
    repo_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--binary",
        default=str(repo_root / "target" / "release" / "vel-gpui"),
    )
    parser.add_argument(
        "--output",
        default=str(repo_root / "target" / "release" / "bundle" / "macos" / "Velocity Studio.app"),
    )
    parser.add_argument("--strict-lgpl", action="store_true")
    parser.add_argument("--version", default="0.1.0-alpha.1")
    parser.add_argument("--sign-identity", default=os.environ.get("APPLE_SIGNING_IDENTITY", "-"))
    args = parser.parse_args()

    src_bin = Path(args.binary).resolve()
    app_path = Path(args.output).resolve()
    icon_src = repo_root / "apps" / "vel-gpui" / "resources" / "icons" / "icon.icns"
    model_src = repo_root / "apps" / "vel-gpui" / "resources" / "models" / "rife_v4.onnx"

    if not src_bin.is_file():
        raise SystemExit(f"Release binary not found: {src_bin}")
    if not icon_src.is_file():
        raise SystemExit(f"App icon not found: {icon_src}")
    if not model_src.is_file():
        raise SystemExit(f"Bundled RIFE model not found: {model_src}")

    if app_path.exists():
        shutil.rmtree(app_path)

    contents_dir = app_path / "Contents"
    macos_dir = contents_dir / "MacOS"
    frameworks_dir = contents_dir / "Frameworks"
    resources_dir = contents_dir / "Resources"
    models_dir = resources_dir / "models"
    licenses_dir = resources_dir / "licenses"
    for d in (macos_dir, frameworks_dir, models_dir, licenses_dir):
        d.mkdir(parents=True, exist_ok=True)

    main_bin = macos_dir / "vel-gpui"
    shutil.copy2(src_bin, main_bin)
    os.chmod(main_bin, 0o755)

    shutil.copy2(icon_src, resources_dir / "AppIcon.icns")
    bundled_model = models_dir / "rife_v4.onnx"
    shutil.copy2(model_src, bundled_model)

    for rel in (
        "LICENSE",
        "THIRD_PARTY_NOTICES.txt",
        "COPYING.LGPLv2.1",
        "scripts/build-ffmpeg-lgpl-macos.sh",
    ):
        src_doc = repo_root / rel
        if src_doc.is_file():
            shutil.copy2(src_doc, licenses_dir / src_doc.name)

    short_version = args.version
    bundle_version = short_version.split("-", 1)[0]
    info_plist = {
        "CFBundleName": "Velocity Studio",
        "CFBundleDisplayName": "Velocity Studio",
        "CFBundleIdentifier": "com.velocitystudio.gpui",
        "CFBundleVersion": bundle_version,
        "CFBundleShortVersionString": short_version,
        "CFBundleExecutable": "vel-gpui",
        "CFBundleIconFile": "AppIcon",
        "CFBundlePackageType": "APPL",
        "LSMinimumSystemVersion": "13.0",
        "NSHighResolutionCapable": True,
        "NSSupportsAutomaticGraphicsSwitching": True,
        "CFBundleDocumentTypes": [
            {
                "CFBundleTypeName": "Velocity Studio Project",
                "CFBundleTypeRole": "Editor",
                "LSHandlerRank": "Owner",
                "LSItemContentTypes": ["com.velocitystudio.project"],
                "CFBundleTypeExtensions": ["vproj"],
                "CFBundleTypeIconFile": "AppIcon",
                "LSTypeIsPackage": True,
            }
        ],
        "UTExportedTypeDeclarations": [
            {
                "UTTypeIdentifier": "com.velocitystudio.project",
                "UTTypeDescription": "Velocity Studio Project",
                "UTTypeConformsTo": ["com.apple.package", "public.composite-content"],
                "UTTypeIconFile": "AppIcon",
                "UTTypeTagSpecification": {
                    "public.filename-extension": ["vproj"],
                },
            }
        ],
    }
    with (contents_dir / "Info.plist").open("wb") as fp:
        plistlib.dump(info_plist, fp)

    dep_map: dict[str, Path] = {}
    name_for_real: dict[Path, str] = {}
    queue: deque[tuple[Path, Path]] = deque([(main_bin, main_bin)])
    visited_sources: set[Path] = {main_bin}

    while queue:
        src_path, target_path = queue.popleft()
        rpaths = parse_rpaths(src_path)
        for dep in parse_otool_deps(src_path):
            if dep.startswith(SYSTEM_PREFIXES):
                continue
            if dep == str(src_path) or dep == f"@rpath/{target_path.name}":
                continue
            resolved = resolve_dep(dep, src_path, rpaths, repo_root)
            if resolved is None or resolved == src_path.resolve():
                continue

            dep_basename = Path(dep).name
            if resolved in name_for_real:
                canonical_name = name_for_real[resolved]
            else:
                canonical_name = dep_basename
                name_for_real[resolved] = canonical_name
                dst = frameworks_dir / canonical_name
                shutil.copy2(resolved, dst)
                os.chmod(dst, 0o755)
                if resolved not in visited_sources:
                    visited_sources.add(resolved)
                    queue.append((resolved, dst))

            dep_map[dep] = frameworks_dir / canonical_name

    ensure_rpath(main_bin, "@executable_path/../Frameworks")
    for dep in parse_otool_deps(main_bin):
        if dep in dep_map:
            run(["install_name_tool", "-change", dep, f"@rpath/{dep_map[dep].name}", str(main_bin)])

    bundled_dylibs = sorted(frameworks_dir.glob("*.dylib"))
    for dylib in bundled_dylibs:
        run(["install_name_tool", "-id", f"@rpath/{dylib.name}", str(dylib)])
        ensure_rpath(dylib, "@loader_path")
        for dep in parse_otool_deps(dylib):
            if dep.startswith(SYSTEM_PREFIXES) or dep == f"@rpath/{dylib.name}":
                continue
            if dep in dep_map:
                run(["install_name_tool", "-change", dep, f"@rpath/{dep_map[dep].name}", str(dylib)])
            elif dep.startswith("@rpath/") or dep.startswith("@loader_path/"):
                cand_name = Path(dep).name
                if (frameworks_dir / cand_name).is_file():
                    run(["install_name_tool", "-change", dep, f"@rpath/{cand_name}", str(dylib)])

    all_targets = [main_bin, *bundled_dylibs]
    for check_target in all_targets:
        for dep in parse_otool_deps(check_target):
            if dep.startswith(("/opt/homebrew/", "/usr/local/", str(repo_root))):
                raise SystemExit(f"External dependency leaked in {check_target}: {dep}")

    gpl_hits = audit_gpl_libraries(all_targets)
    if gpl_hits and args.strict_lgpl:
        raise SystemExit("LGPL compliance failed; GPL libraries linked:\n" + "\n".join(gpl_hits))

    sign_flags = ["--force", "--sign", args.sign_identity]
    if args.sign_identity != "-":
        sign_flags.extend(["--options", "runtime", "--timestamp"])

    for dylib in bundled_dylibs:
        run(["codesign", *sign_flags, str(dylib)])
    run(["codesign", *sign_flags, "--deep", str(app_path)])
    run(["codesign", "--verify", "--deep", "--strict", str(app_path)])

    lsregister = Path(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
    )
    if lsregister.is_file():
        subprocess.run([str(lsregister), "-f", str(app_path)], check=False)

    lgpl_status = "PURE LGPL (0 GPL dylibs)" if not gpl_hits else f"WARNING: {len(gpl_hits)} GPL refs"
    print(
        f"GPUI standalone bundle verified: {app_path}\n"
        f"  {len(bundled_dylibs)} frameworks bundled, RIFE model {bundled_model.stat().st_size} bytes, "
        f"0 external dylibs, {lgpl_status}."
    )


if __name__ == "__main__":
    main()
