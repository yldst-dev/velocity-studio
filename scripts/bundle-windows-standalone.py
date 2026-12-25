#!/usr/bin/env python3
import argparse
import os
import shutil
import struct
from pathlib import Path

GPL_DLL_PREFIXES = (
    "libx264",
    "x264",
    "libx265",
    "x265",
    "libxvid",
    "fdk-aac",
    "libfdk-aac",
    "postproc",
)

WINDOWS_SYSTEM_DLLS = {
    "kernel32.dll",
    "user32.dll",
    "gdi32.dll",
    "advapi32.dll",
    "shell32.dll",
    "ole32.dll",
    "oleaut32.dll",
    "bcrypt.dll",
    "bcryptprimitives.dll",
    "crypt32.dll",
    "ws2_32.dll",
    "ntdll.dll",
    "msvcrt.dll",
    "ucrtbase.dll",
    "shlwapi.dll",
    "comctl32.dll",
    "comdlg32.dll",
    "imm32.dll",
    "winmm.dll",
    "dwmapi.dll",
    "uxtheme.dll",
    "dxgi.dll",
    "d3d11.dll",
    "d3d12.dll",
    "d3dcompiler_47.dll",
    "mfplat.dll",
    "mfuuid.dll",
    "propsys.dll",
    "secur32.dll",
    "userenv.dll",
    "version.dll",
    "setupapi.dll",
    "cfgmgr32.dll",
    "rpcrt4.dll",
    "powrprof.dll",
}

REQUIRED_PREFIXES = (
    "avcodec",
    "avformat",
    "avutil",
    "swscale",
    "swresample",
    "directml",
    "onnxruntime",
)


def parse_pe_imports(pe_path: Path) -> list[str]:
    data = pe_path.read_bytes()
    if len(data) < 0x40 or data[:2] != b"MZ":
        return []
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_offset + 24 > len(data) or data[pe_offset : pe_offset + 4] != b"PE\x00\x00":
        return []
    num_sections = struct.unpack_from("<H", data, pe_offset + 6)[0]
    opt_size = struct.unpack_from("<H", data, pe_offset + 20)[0]
    opt_off = pe_offset + 24
    magic = struct.unpack_from("<H", data, opt_off)[0]
    import_dir_rva_off = opt_off + (120 if magic == 0x20B else 104)
    if import_dir_rva_off + 8 > len(data):
        return []
    import_rva, import_size = struct.unpack_from("<II", data, import_dir_rva_off)
    if import_rva == 0 or import_size == 0:
        return []

    sec_off = opt_off + opt_size
    sections: list[tuple[int, int, int]] = []
    for i in range(num_sections):
        off = sec_off + i * 40
        if off + 40 > len(data):
            break
        vsize, vaddr, raw_size, raw_ptr = struct.unpack_from("<IIII", data, off + 8)
        sections.append((vaddr, max(vsize, raw_size), raw_ptr))

    def rva_to_offset(rva: int) -> int | None:
        for vaddr, span, raw_ptr in sections:
            if vaddr <= rva < vaddr + span:
                return raw_ptr + (rva - vaddr)
        return None

    desc_off = rva_to_offset(import_rva)
    if desc_off is None:
        return []

    imports: list[str] = []
    while desc_off + 20 <= len(data):
        orig_first, _, _, name_rva, first_thunk = struct.unpack_from("<IIIII", data, desc_off)
        if orig_first == 0 and name_rva == 0 and first_thunk == 0:
            break
        name_off = rva_to_offset(name_rva)
        if name_off is not None:
            end = data.find(b"\x00", name_off)
            if end > name_off:
                imports.append(data[name_off:end].decode("ascii", errors="ignore"))
        desc_off += 20
    return imports


def search_dirs() -> list[Path]:
    dirs: list[Path] = []
    for env_key in ("FFMPEG_DIR", "VCPKG_ROOT", "ORT_LIB_LOCATION"):
        val = os.environ.get(env_key)
        if not val:
            continue
        base = Path(val)
        for sub in ("bin", "lib", "installed/x64-windows/bin", "installed/x64-windows-static-md/bin", "."):
            cand = base / sub
            if cand.is_dir():
                dirs.append(cand)
    return dirs


def find_dll(dll_name: str, dirs: list[Path]) -> Path | None:
    lower = dll_name.lower()
    for d in dirs:
        for item in d.glob("*.dll"):
            if item.name.lower() == lower:
                return item
    return None


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("exe_path", help="Path to vel-gpui.exe")
    parser.add_argument("--out-dir", help="Output bundle directory (defaults to exe parent)")
    parser.add_argument("--strict-lgpl", action="store_true")
    args = parser.parse_args()

    exe_path = Path(args.exe_path).resolve()
    if not exe_path.is_file():
        raise SystemExit(f"Windows executable not found: {exe_path}")

    out_dir = Path(args.out_dir).resolve() if args.out_dir else exe_path.parent
    out_dir.mkdir(parents=True, exist_ok=True)
    dst_exe = out_dir / exe_path.name
    if dst_exe != exe_path:
        shutil.copy2(exe_path, dst_exe)

    model_src = Path(__file__).resolve().parent.parent / "apps" / "vel-gpui" / "resources" / "models" / "rife_v4.onnx"
    model_dst = out_dir / "resources" / "models" / "rife_v4.onnx"
    if model_src.is_file():
        model_dst.parent.mkdir(parents=True, exist_ok=True)
        if model_dst != model_src:
            shutil.copy2(model_src, model_dst)
    if not model_dst.is_file():
        raise SystemExit(f"Bundled RIFE model missing: {model_dst}")

    repo_root = Path(__file__).resolve().parent.parent
    licenses_dir = out_dir / "licenses"
    licenses_dir.mkdir(parents=True, exist_ok=True)
    for name in ("LICENSE", "THIRD_PARTY_NOTICES.txt", "COPYING.LGPLv2.1"):
        src_doc = repo_root / name
        if src_doc.is_file():
            shutil.copy2(src_doc, licenses_dir / name)

    dirs = [exe_path.parent, *search_dirs()]
    visited: set[str] = set()
    queue: list[Path] = [dst_exe]
    bundled: list[Path] = []
    gpl_hits: list[str] = []

    while queue:
        current = queue.pop(0)
        for imp in parse_pe_imports(current):
            low = imp.lower()
            if any(low.startswith(pref) for pref in GPL_DLL_PREFIXES):
                gpl_hits.append(f"{current.name} -> {imp}")
            if low.startswith("api-ms-win-") or low.startswith("ext-ms-win-") or low in WINDOWS_SYSTEM_DLLS:
                continue
            if low in visited:
                continue
            visited.add(low)
            found = find_dll(imp, dirs)
            if found is not None:
                dst = out_dir / found.name
                if dst != found:
                    shutil.copy2(found, dst)
                bundled.append(dst)
                queue.append(dst)

    for d in dirs:
        for dll in d.glob("*.dll"):
            low = dll.name.lower()
            if any(low.startswith(pref) for pref in REQUIRED_PREFIXES) and low not in visited:
                visited.add(low)
                dst = out_dir / dll.name
                if dst != dll:
                    shutil.copy2(dll, dst)
                bundled.append(dst)

    if gpl_hits and args.strict_lgpl:
        raise SystemExit("LGPL compliance failed; GPL DLLs imported:\n" + "\n".join(sorted(set(gpl_hits))))

    lgpl_status = "PURE LGPL (0 GPL DLLs)" if not gpl_hits else f"WARNING: {len(gpl_hits)} GPL refs"
    print(
        f"Windows standalone bundle verified: {len(bundled)} DLLs bundled, "
        f"RIFE model {model_dst.stat().st_size} bytes, {lgpl_status}."
    )


if __name__ == "__main__":
    main()
