#!/usr/bin/env python3
"""Read-only MTProto 256-byte AuthKey extractor for TatoTalk.exe & Potato.exe.

Safety rules:
- Defaults to --dry-run (never writes authkey.bin unless --save is passed).
- Never prints raw 256-byte secret material to stdout/stderr (only key_id hex & entropy).
- Supports TatoTalk.exe (32/64-bit) and legacy Potato.exe (32-bit WOW64).
"""

from __future__ import annotations

import argparse
import ctypes
import hashlib
import math
import os
import struct
import subprocess
import sys
from ctypes import wintypes as wt
from pathlib import Path
from typing import Dict, List, Optional, Tuple

CANDIDATE_PROCESSES = ("Tatotalk.exe", "Potato.exe")
AUTH_KEY_LEN = 256
MIN_SHANNON_ENTROPY = 7.2


def authkey_cache_path(override_out: Optional[str] = None) -> Path:
    """Match `config::data_dir()` in the CLI so `--save` lands where `tatotalk` reads.

    Order: `--out`, `TATOTALK_HOME`, `POTATO_CLI_HOME`, then the OS data dir
    (`%APPDATA%\\tatotalk-cli` on Windows, `$XDG_DATA_HOME/tatotalk-cli` or
    `~/.local/share/tatotalk-cli` elsewhere). The CLI still accepts an older
    debug copy at `%LOCALAPPDATA%\\tatotalk-lab\\authkey.bin` when the primary
    file is missing.
    """
    if override_out:
        return Path(override_out)
    for var in ("TATOTALK_HOME", "POTATO_CLI_HOME"):
        home = os.environ.get(var, "").strip()
        if home:
            return Path(home) / "authkey.bin"
    if os.name == "nt":
        base = os.environ.get("APPDATA") or str(Path.home())
        return Path(base) / "tatotalk-cli" / "authkey.bin"
    xdg = os.environ.get("XDG_DATA_HOME", "").strip()
    if xdg:
        return Path(xdg) / "tatotalk-cli" / "authkey.bin"
    return Path.home() / ".local" / "share" / "tatotalk-cli" / "authkey.bin"


def shannon_entropy(data: bytes) -> float:
    if not data:
        return 0.0
    counts = [0] * 256
    for b in data:
        counts[b] += 1
    n = float(len(data))
    ent = 0.0
    for c in counts:
        if c:
            p = c / n
            ent -= p * math.log2(p)
    return ent


def calc_key_id(key: bytes) -> int:
    return struct.unpack("<Q", hashlib.sha1(key).digest()[12:20])[0]


def parse_key_id(s: str) -> int:
    """Accept 0xABC..., ABC... or decimal."""
    t = s.strip().lower()
    if t.startswith("0x"):
        return int(t, 16)
    # pure hex without 0x (16 hex digits typical)
    if all(c in "0123456789abcdef" for c in t) and len(t) >= 8:
        return int(t, 16)
    return int(t, 0)


def is_cli_binary(exe_path: str) -> bool:
    low = exe_path.lower().replace("/", "\\")
    return any(
        marker in low
        for marker in (
            "tatotalk-cli",
            "potato-cli",
            "\\bin\\potato.exe",
            "\\bin\\tatotalk.exe",
        )
    )


def find_target_pids(proc_filter: str) -> List[Tuple[str, int]]:
    targets = CANDIDATE_PROCESSES if proc_filter == "auto" else (proc_filter,)
    target_lows = {t.lower() for t in targets}
    try:
        ps_cmd = (
            "Get-CimInstance Win32_Process | "
            "Where-Object { $_.Name -in @('Tatotalk.exe','Potato.exe') } | "
            'ForEach-Object { "$($_.Name)|$($_.ProcessId)|$($_.ExecutablePath)" }'
        )
        out = subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps_cmd],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=10,
            creationflags=0x08000000 if os.name == "nt" else 0,
        ).stdout
    except Exception:
        return []
    found: List[Tuple[str, int]] = []
    for line in out.splitlines():
        parts = line.strip().split("|", 2)
        if len(parts) < 3:
            continue
        pname, pid_s, exe_path = parts[0].strip(), parts[1].strip(), parts[2].strip()
        if pname.lower() not in target_lows:
            continue
        if is_cli_binary(exe_path):
            continue
        try:
            found.append((pname, int(pid_s)))
        except ValueError:
            continue
    return found


class MEMORY_BASIC_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("BaseAddress", ctypes.c_void_p),
        ("AllocationBase", ctypes.c_void_p),
        ("AllocationProtect", wt.DWORD),
        ("RegionSize", ctypes.c_size_t),
        ("State", wt.DWORD),
        ("Protect", wt.DWORD),
        ("Type", wt.DWORD),
    ]


def scan_process_authkeys(
    pid: int,
    max_results: int = 8,
    known_kid: Optional[bytes] = None,
) -> List[Tuple[bytes, int, float, int]]:
    if os.name != "nt":
        raise RuntimeError("Windows only")

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    k32.OpenProcess.restype = wt.HANDLE
    k32.CloseHandle.argtypes = [wt.HANDLE]
    k32.CloseHandle.restype = wt.BOOL
    k32.VirtualQueryEx.argtypes = [
        wt.HANDLE,
        ctypes.c_void_p,
        ctypes.POINTER(MEMORY_BASIC_INFORMATION),
        ctypes.c_size_t,
    ]
    k32.VirtualQueryEx.restype = ctypes.c_size_t
    k32.ReadProcessMemory.argtypes = [
        wt.HANDLE,
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_size_t),
    ]
    k32.ReadProcessMemory.restype = wt.BOOL

    h = k32.OpenProcess(
        0x0410, False, pid
    )  # PROCESS_QUERY_INFORMATION | PROCESS_VM_READ
    if not h:
        raise RuntimeError(
            f"OpenProcess(pid={pid}) failed: winerr={ctypes.get_last_error()}"
        )

    hits: Dict[int, Tuple[bytes, int, float, int]] = {}
    regions: List[Tuple[int, bytes]] = []
    try:
        mbi = MEMORY_BASIC_INFORMATION()
        addr = 0
        got = ctypes.c_size_t()
        max_user_addr = 0x7FFFFFFFFFFF if struct.calcsize("P") == 8 else 0x7FFFFFFF
        while addr < max_user_addr:
            ret = k32.VirtualQueryEx(
                h, ctypes.c_void_p(addr), ctypes.byref(mbi), ctypes.sizeof(mbi)
            )
            if not ret:
                break
            base = int(mbi.BaseAddress or 0)
            size = int(mbi.RegionSize or 0)
            if size <= 0 or base + size <= addr:
                break
            addr = base + size
            # Only scan committed MEM_PRIVATE (0x20000) PAGE_READWRITE (0x04) heap regions <= 16MB
            if (
                mbi.State != 0x1000
                or mbi.Type != 0x20000
                or mbi.Protect != 0x04
                or size > (16 << 20)
            ):
                continue
            buf = ctypes.create_string_buffer(size)
            if not k32.ReadProcessMemory(
                h, ctypes.c_void_p(base), buf, size, ctypes.byref(got)
            ):
                continue
            blob = buf.raw[: got.value]
            if len(blob) < AUTH_KEY_LEN + 16:
                continue
            if known_kid:
                pos = 0
                while True:
                    idx = blob.find(known_kid, pos)
                    if idx < 0:
                        break
                    for start in (idx + 8, idx - AUTH_KEY_LEN):
                        if 0 <= start and start + AUTH_KEY_LEN <= len(blob):
                            cand = blob[start : start + AUTH_KEY_LEN]
                            if hashlib.sha1(cand).digest()[12:20] == known_kid:
                                ent = shannon_entropy(cand)
                                if ent >= MIN_SHANNON_ENTROPY:
                                    kid_u64 = struct.unpack("<Q", known_kid)[0]
                                    hits[kid_u64] = (cand, kid_u64, ent, base + start)
                                    return list(hits.values())
                    pos = idx + 1
            regions.append((base, blob))
    finally:
        k32.CloseHandle(h)

    zero_page = b"\x00" * 4096
    sha1 = hashlib.sha1
    for base, blob in regions:
        n = len(blob)
        for p0 in range(0, n, 4096):
            p1 = min(p0 + 4096, n)
            if p1 - p0 == 4096 and blob[p0:p1] == zero_page:
                continue
            start_off = max(8, p0)
            end_off = min(p1, n - AUTH_KEY_LEN - 8)
            for off in range(start_off - (start_off % 4), end_off, 4):
                if blob[off] == blob[off + 1] == blob[off + 2] == blob[off + 3]:
                    continue
                if blob[off + 128] == blob[off + 129] == blob[off + 130]:
                    continue
                cand = blob[off : off + AUTH_KEY_LEN]
                kid_bytes = sha1(cand).digest()[12:20]
                if (
                    blob[off - 8 : off] == kid_bytes
                    or blob[off + AUTH_KEY_LEN : off + AUTH_KEY_LEN + 8] == kid_bytes
                ):
                    ent = shannon_entropy(cand)
                    if ent >= MIN_SHANNON_ENTROPY:
                        kid_u64 = struct.unpack("<Q", kid_bytes)[0]
                        if kid_u64 not in hits:
                            hits[kid_u64] = (cand, kid_u64, ent, base + off)
                            if len(hits) >= max_results:
                                return list(hits.values())
    return list(hits.values())


def save_authkey(key: bytes, path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".bin.tmp")
    with tmp.open("wb") as f:
        f.write(key)
        f.flush()
        os.fsync(f.fileno())
    os.replace(str(tmp), str(path))
    if os.name == "nt":
        user = os.environ.get("USERNAME") or ""
        if user:
            subprocess.run(
                ["icacls", str(path), "/inheritance:r", "/grant:r", f"{user}:(R,W)"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                creationflags=0x08000000,
            )


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Read-only AuthKey extractor for Tatotalk.exe / Potato.exe"
    )
    ap.add_argument(
        "--process",
        default="auto",
        choices=["auto", "Tatotalk.exe", "Potato.exe"],
    )
    ap.add_argument("--out", default=None, help="Custom output path for authkey.bin")
    ap.add_argument(
        "--save",
        action="store_true",
        help="Write discovered key to authkey.bin (default: dry-run)",
    )
    ap.add_argument(
        "--dry-run",
        action="store_true",
        help="Inspect only without touching authkey.bin (default)",
    )
    ap.add_argument(
        "--key-id",
        default=None,
        help="Select candidate by key_id (hex, e.g. 0x0123456789ABCDEF)",
    )
    ap.add_argument(
        "--index",
        type=int,
        default=None,
        help="Select candidate by 1-based index from the listed results (e.g. 2 or 3)",
    )
    ap.add_argument(
        "--save-all",
        action="store_true",
        help="Save every candidate as authkey-<key_id>.bin next to the main path",
    )
    args = ap.parse_args()

    cache_p = authkey_cache_path(args.out)
    cached_id: Optional[int] = None
    known_kid: Optional[bytes] = None
    if cache_p.exists():
        raw = cache_p.read_bytes()
        if len(raw) == AUTH_KEY_LEN:
            cached_id = calc_key_id(raw)
            known_kid = struct.pack("<Q", cached_id)
            print(
                f"cached authkey.bin: present (key_id=0x{cached_id:016X})", flush=True
            )
        else:
            print(f"cached authkey.bin: invalid len={len(raw)}", flush=True)
    else:
        print(f"cached authkey.bin: missing ({cache_p})", flush=True)

    pids = find_target_pids(args.process)
    if not pids:
        print(f"no running process found for --process={args.process}", file=sys.stderr)
        return 1

    # Do NOT bias the scan toward the cached key when the user explicitly asks
    # for another key_id / index / save-all — otherwise we may early-return
    # with only the cached one.
    scan_known = known_kid
    if args.key_id or args.index is not None or args.save_all:
        scan_known = None

    all_hits: List[Tuple[str, int, bytes, int, float, int]] = []
    for pname, pid in pids:
        try:
            hits = scan_process_authkeys(pid, known_kid=scan_known)
            print(
                f"process {pname} (pid={pid}): found {len(hits)} self-consistent AuthKey candidate(s)",
                flush=True,
            )
            for i, (key_b, kid, ent, vaddr) in enumerate(hits, start=1):
                match_note = " == cached" if cached_id == kid else ""
                print(
                    f"  [{i}] key_id=0x{kid:016X} entropy={ent:.3f} addr=0x{vaddr:X}{match_note}"
                )
                all_hits.append((pname, pid, key_b, kid, ent, vaddr))
        except Exception as exc:
            print(f"process {pname} (pid={pid}): scan error: {exc}", file=sys.stderr)

    if not all_hits:
        print(
            "no AuthKey candidate matched self-consistent SHA1+entropy pattern",
            file=sys.stderr,
        )
        return 2

    # Deduplicate by key_id preserving order
    seen = set()
    unique_hits: List[Tuple[str, int, bytes, int, float, int]] = []
    for h in all_hits:
        if h[3] in seen:
            continue
        seen.add(h[3])
        unique_hits.append(h)
    all_hits = unique_hits

    if args.save_all:
        for h in all_hits:
            out = cache_p.with_name(f"authkey-{h[3]:016X}.bin")
            save_authkey(h[2], out)
            print(f"saved {out.name} (key_id=0x{h[3]:016X}) from {h[0]} pid={h[1]}")
        # Also refresh main authkey.bin with the first one unless --key-id/--index given
        if not args.key_id and args.index is None:
            save_authkey(all_hits[0][2], cache_p)
            print(f"also set main authkey.bin -> key_id=0x{all_hits[0][3]:016X}")
        # fall through if user also passed --key-id / --index / --save

    if args.save and not args.dry_run:
        chosen = None

        if args.key_id:
            want = parse_key_id(args.key_id)
            chosen = next((h for h in all_hits if h[3] == want), None)
            if chosen is None:
                print(
                    f"error: key_id 0x{want:016X} not found among candidates",
                    file=sys.stderr,
                )
                print("available:", file=sys.stderr)
                for i, h in enumerate(all_hits, start=1):
                    print(f"  [{i}] 0x{h[3]:016X}", file=sys.stderr)
                return 3

        elif args.index is not None:
            if args.index < 1 or args.index > len(all_hits):
                print(
                    f"error: --index {args.index} out of range (1..{len(all_hits)})",
                    file=sys.stderr,
                )
                return 3
            chosen = all_hits[args.index - 1]

        else:
            # Prefer cached key if still present, otherwise first candidate
            chosen = next((h for h in all_hits if h[3] == cached_id), all_hits[0])

        save_authkey(chosen[2], cache_p)
        print(
            f"saved authkey.bin from {chosen[0]} (pid={chosen[1]}, key_id=0x{chosen[3]:016X}) -> {cache_p}"
        )
    elif not args.save_all:
        print(
            "dry-run complete: authkey.bin untouched (pass --save / --save-all to update)"
        )

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
