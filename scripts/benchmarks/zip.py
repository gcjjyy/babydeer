#!/usr/bin/env python3
"""Compare installed command-line tools on the same reproducible ZIP workloads."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import shutil
import statistics
import struct
import subprocess
import tempfile
import time
import zipfile
import zlib

MIB = 1 << 20
HOLE = 101 << 30
# zlib.crc32 applied successively to 101 * 1024 zero-filled blocks of 1 MiB.
ZERO_CRC = 0xFA73C3A3
MARKER = b"Selected entry beyond the 100 GiB boundary.\n"


def sparse_zip(path):
    """A real ZIP64 member occupying a hole, followed by a small stored file."""
    with path.open("xb") as out:
        out.seek(MIB)
        out.write(b"\0")
        out.flush()
        if getattr(os.fstat(out.fileno()), "st_blocks", 2048) >= 2048:
            raise RuntimeError("No sparse file support. Run with --skip-sparse.")
        out.seek(0)
        out.truncate()
        central = bytearray()
        for name, length, crc in [
            (b"zeros.bin", HOLE, ZERO_CRC),
            (b"tail.txt", len(MARKER), zlib.crc32(MARKER)),
        ]:
            start = out.tell()
            size = min(length, 0xFFFFFFFF)
            extra = struct.pack("<HHQQ", 1, 16, length, length) if length == HOLE else b""
            fields = (45, 0, 0, 0, 33, crc, size, size, len(name))
            out.write(struct.pack("<4s5H3I2H", b"PK\x03\x04", *fields, len(extra)))
            out.write(name + extra)
            if length == HOLE:
                out.seek(length, os.SEEK_CUR)
            else:
                out.write(MARKER)
                extra = struct.pack("<HHQ", 1, 8, start)
            central += struct.pack(
                "<4s6H3I5H2I", b"PK\x01\x02", 45, *fields, len(extra), 0, 0, 0, 0,
                min(start, 0xFFFFFFFF),
            ) + name + extra
        offset = out.tell()
        out.write(central)
        end = out.tell()
        out.write(struct.pack("<4sQ2H2I4Q", b"PK\x06\x06", 44, 45, 45, 0, 0, 2, 2, len(central), offset))
        out.write(struct.pack("<4sIQI", b"PK\x06\x07", 0, end, 1))
        out.write(struct.pack("<4s4H2IH", b"PK\x05\x06", 0, 0, 2, 2, len(central), 0xFFFFFFFF, 0))
    with zipfile.ZipFile(path) as archive:
        if archive.getinfo("tail.txt").header_offset < HOLE or archive.read("tail.txt") != MARKER:
            raise RuntimeError("ZIP64 fixture failed independent validation")
    return {"tail.txt": hashlib.sha256(MARKER).hexdigest()}


def digest(stream):
    result = hashlib.sha256()
    while True:
        block = stream.read(MIB)
        if not block:
            return result.hexdigest()
        result.update(block)


def source_zip(path, source, small, mib):
    rng = random.Random(12345)
    expected = {}
    source.mkdir()
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=5) as archive:
        if small:
            for index in range(small):
                name = f"{index // 100:04d}/item-{index:06d}.bin"
                content = rng.randbytes(512) * 2
                expected[name] = hashlib.sha256(content).hexdigest()
                file = source / name
                file.parent.mkdir(exist_ok=True)
                file.write_bytes(content)
                archive.writestr(name, content)
        else:
            name = "large.bin"
            hasher = hashlib.sha256()
            with (source / name).open("wb") as file, archive.open(name, "w") as item:
                for _ in range(mib):
                    block = b"".join(rng.randbytes(8192) * 2 for _ in range(64))
                    hasher.update(block)
                    file.write(block)
                    item.write(block)
            expected[name] = hasher.hexdigest()
    return expected


def check_output(path, expected, create):
    actual = {}
    if create:
        with zipfile.ZipFile(path) as archive:
            for item in archive.infolist():
                if item.is_dir():
                    continue
                if item.filename in actual:
                    raise RuntimeError("Duplicate entry " + item.filename)
                with archive.open(item) as stream:
                    actual[item.filename] = digest(stream)
    else:
        for file in path.rglob("*"):
            if file.is_file():
                with file.open("rb") as stream:
                    actual[file.relative_to(path).as_posix()] = digest(stream)
    if actual != expected:
        raise RuntimeError(f"SHA-256 or path mismatch in {path}")


def commands(args, source, archive, output, create, sparse):
    tools = {}
    for label, exe in [("BabyDeer", args.babydeer), ("7-Zip", args.sevenzip)]:
        if label == "BabyDeer":
            flags = ["--threads", str(args.threads), "--quiet", "--no-input"]
            if create:
                cmd = [exe, "create", *flags, "--level", "5", "--method", "deflate", output, *source]
            else:
                cmd = [exe, "extract", *flags, "--folder", "never", "--output", output, archive]
        else:
            flags = ["-mmt=" + str(args.threads), "-bd", "-y"]
            if create:
                cmd = [exe, "a", *flags, "-tzip", "-mm=Deflate", "-mx=5", output, *source]
            else:
                cmd = [exe, "x", *flags, "-o" + str(output), archive]
        if sparse:
            cmd.append("tail.txt")
        tools[label] = cmd
    return tools


def measure(args, work, scenario, create, expected, report):
    source = work / "source"
    archive = work / "source.zip"
    output = work / ("created.zip" if create else "out")
    sparse = scenario == "zip64"
    names = [] if sparse else sorted(file.name for file in source.iterdir())
    tools = commands(args, names, archive, output, create, sparse)
    operation = "create" if create else "extract"
    trials = {name: [] for name in tools}
    for i in range(args.runs):
        order = reversed(tools) if i % 2 else iter(tools)
        for name in order:
            started = time.monotonic()
            subprocess.run(
                tools[name],
                cwd=work if sparse else source,
                check=True,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                timeout=args.timeout,
            )
            elapsed = time.monotonic() - started
            check_output(output, expected, create)
            trials[name].append({
                "seconds": round(elapsed, 6),
                "zip_bytes": (output if create else archive).stat().st_size,
            })
            print(f"{scenario} {operation} {name} {elapsed:.3f}s verified", flush=True)
            if create:
                output.unlink()
            else:
                shutil.rmtree(output)
    report[scenario + "_" + operation] = {
        name: {"median_s": statistics.median(trial["seconds"] for trial in results), "runs": results}
        for name, results in trials.items()
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--babydeer", default="babydeer")
    parser.add_argument("--sevenzip", default="7zz")
    parser.add_argument("--work-dir", type=Path, default=Path(tempfile.gettempdir()))
    parser.add_argument("--report", type=Path)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=150, help="seconds per invocation")
    parser.add_argument("--files", type=int, default=10000)
    parser.add_argument("--mib", type=int, default=1024)
    parser.add_argument("--skip-sparse", action="store_true")
    parser.add_argument("--create", action="store_true", help="also time creation with Deflate level 5")
    args = parser.parse_args()
    if min(args.runs, args.threads, args.timeout, args.files, args.mib) < 1 or args.mib > 2047:
        parser.error("Positive values required, maximum --mib 2047")
    if args.report and (args.report.exists() or not args.report.parent.is_dir()):
        parser.error("--report needs a new file in an existing directory")
    if not args.work_dir.is_dir():
        parser.error("--work-dir needs an existing directory")
    report = {"os": platform.platform(), "python": platform.python_version(),
              "files": args.files, "mib": args.mib, "threads": args.threads}
    for name, version in [("babydeer", "--version"), ("sevenzip", "i")]:
        exe = shutil.which(getattr(args, name))
        if not exe:
            parser.error(f"No executable for --{name}")
        setattr(args, name, str(Path(exe).absolute()))
        report[name] = subprocess.check_output([exe, version], text=True, timeout=10).strip().splitlines()[0]
    for scenario in ("zip64", "small", "large"):
        if scenario == "zip64" and args.skip_sparse:
            continue
        print(f"Preparing {scenario}", flush=True)
        with tempfile.TemporaryDirectory(dir=args.work_dir.absolute(), prefix="babydeer-bench-") as folder:
            work = Path(folder)
            archive = work / "source.zip"
            if scenario == "zip64":
                expected = sparse_zip(archive)
            else:
                count = args.files if scenario == "small" else 0
                expected = source_zip(archive, work / "source", count, args.mib)
            measure(args, work, scenario, False, expected, report)
            if args.create and scenario != "zip64":
                measure(args, work, scenario, True, expected, report)
    result = json.dumps(report, indent=2) + "\n"
    if args.report:
        with args.report.open("x", encoding="utf8") as output:
            output.write(result)
    print(result)


if __name__ == "__main__":
    main()
