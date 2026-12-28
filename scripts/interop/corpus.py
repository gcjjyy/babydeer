#!/usr/bin/env python3
"""Make EGG/ALZ reader fixtures or check an independent program's extraction."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import unicodedata

PASSWORD = b"babydeer-test\n"
FIXED_TIME = 1704067200
# Each case has a separate folder. Changing the case also changes a marker in its files.
CASES = {
    "egg-store": ("store", None),
    "egg-deflate": ("deflate", None),
    "egg-lzma": ("lzma", None),
    "egg-bzip2": ("bzip2", None),
    "egg-solid": ("deflate", None),
    "egg-aes128": ("deflate", "aes128"),
    "egg-aes256": ("deflate", "aes256"),
    "egg-lea128": ("deflate", "lea128"),
    "egg-lea256": ("deflate", "lea256"),
    "egg-zipcrypto": ("deflate", "zipcrypto"),
    "egg-split": ("store", None),
    "egg-split-aes256": ("deflate", "aes256"),
    "alz-store": ("store", None),
    "alz-deflate": ("deflate", None),
    "alz-zipcrypto": ("deflate", "zipcrypto"),
    "alz-split": ("store", None),
    "alz-split-zipcrypto": ("deflate", "zipcrypto"),
}


def tree(case):
    # Korean names also fit ALZ's CP949. The text payload itself is UTF-8.
    return {
        "아기사슴": {
            "case.txt": (case + "\n").encode("ascii"),
            "빈 파일.txt": b"",
            "빈 폴더": {},
            "한글 자료": {
                "읽어 보세요.txt": "아기사슴 압축 풀기 시험 🏠\n".encode("utf-8") * 128,
                "data.bin": hashlib.shake_256(b"BabyDeer reader test").digest(90 * 1024),
            },
        },
    }


def write_tree(folder, entries):
    folder.mkdir()
    for name, content in entries.items():
        path = folder / name
        if isinstance(content, dict):
            write_tree(path, content)
        else:
            path.write_bytes(content)
        os.utime(path, (FIXED_TIME, FIXED_TIME))


def check_type(path, directory):
    info = path.lstat()
    if getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"reparse point at {path!r}")
    if directory and stat.S_ISDIR(info.st_mode):
        return info
    if not directory and stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
        return info
    raise ValueError(f"unexpected file type or link at {path!r}")


def check_names(folder, entries):
    check_type(folder, True)
    missing = set(entries)
    with os.scandir(folder) as items:
        for item in items:
            name = unicodedata.normalize("NFC", item.name)
            if name not in missing:
                raise ValueError(f"extra or duplicate entry {item.name!r} in {folder!r}")
            missing.remove(name)
    if missing:
        raise ValueError(f"missing {sorted(missing)!r} in {folder!r}")


def verify_tree(folder, entries):
    """Walk only names and depths compiled into this script. Ignore no extra files."""
    check_names(folder, entries)
    hashes = {}
    for name, expected in entries.items():
        path = folder / name
        if isinstance(expected, dict):
            hashes[name] = verify_tree(path, expected)
            continue
        info = check_type(path, False)
        if info.st_size != len(expected):
            raise ValueError(f"size mismatch at {path!r}")
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
        with os.fdopen(os.open(path, flags), "rb") as stream:
            if not os.path.samestat(info, os.fstat(stream.fileno())):
                raise ValueError(f"file changed at {path!r}")
            digest = hashlib.sha256(stream.read(len(expected) + 1)).hexdigest()
        if digest != hashlib.sha256(expected).hexdigest():
            raise ValueError(f"SHA-256 mismatch at {path!r}")
        hashes[name] = digest
    return hashes


def verify(root, only=None):
    if only:
        check_type(root, True)
    else:
        check_names(root, CASES)
    failures = 0
    for case in [only] if only else CASES:
        try:
            verify_tree(root / case, tree(case))
        except (ValueError, OSError) as error:
            failures += 1
            print(f"FAIL {case}  {error}", file=sys.stderr)
        else:
            print(f"PASS {case}")
    return failures == 0


def check_archive(cli, first, case):
    report = subprocess.check_output([cli, "info", "--json", first], timeout=30)
    data = json.loads(report)["data"]
    method, cipher = CASES[case]
    names = [name.lower().replace("-", "") for name in data["methods"]]
    if (
        data["format"] != case.split("-")[0]
        or not any(name.startswith(method) for name in names)
        or data["encrypted"] != bool(cipher)
        or (cipher and data["format"] == "egg" and not any(cipher in name for name in names))
        or data["solid"] != (case == "egg-solid")
        or (len(data["volumes"]) > 1) != ("-split" in case)
    ):
        raise ValueError(f"unexpected archive settings for {case}")


def generate(root, executable):
    found = shutil.which(executable)
    if not found:
        raise ValueError(f"cannot find {executable!r}")
    cli = Path(found).absolute()
    root.mkdir(mode=0o700)
    version = subprocess.check_output([cli, "--version"], text=True, timeout=10).strip()
    manifest = {"writer": version, "cases": {}}
    for part in ("sources", "archives", "babydeer", "alzip", "bandizip"):
        (root / part).mkdir()
    for case, (method, cipher) in CASES.items():
        extension = case.split("-")[0]
        split = "-split" in case
        source = root / "sources" / case
        expected = tree(case)
        write_tree(source, expected)
        for part in ("archives", "babydeer", "alzip", "bandizip"):
            (root / part / case).mkdir()
        archives = root / "archives" / case
        output = archives / f"{case}.{extension}"
        first = archives / f"{case}.vol1.egg" if split and extension == "egg" else output
        create = ["create", "--method", method]
        if split:
            create.extend(["--volume", "64K"])
        if case == "egg-solid":
            create.extend(["--solid", "yes"])
        if cipher:
            create.extend(["--encryption", cipher])
        common = ["--no-input", "--threads", "1", "--quiet"]
        if cipher:
            common.append("--password-stdin")
        destination = root / "babydeer" / case
        for action in [
            [*create, output, "아기사슴"],
            ["extract", "--folder", "never", "--output", destination, first],
        ]:
            subprocess.run(
                [cli, *action, *common],
                cwd=source,
                input=PASSWORD if cipher else b"",
                check=True,
                timeout=60,
            )
        check_archive(cli, first, case)
        hashes = verify_tree(destination, expected)
        manifest["cases"][case] = {"first": first.name, "sha256": hashes}
        print(f"PASS {case}  {first.name}", flush=True)
    with (root / "manifest.json").open("x", encoding="utf-8") as file:
        json.dump(manifest, file, ensure_ascii=False, indent=2)
        file.write("\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    make = actions.add_parser("generate")
    make.add_argument("directory", type=Path)
    make.add_argument("--babydeer", default="babydeer")
    check = actions.add_parser("verify")
    check.add_argument("directory", type=Path)
    check.add_argument("--case", choices=CASES)
    args = parser.parse_args()
    try:
        if args.action == "generate":
            generate(args.directory.absolute(), args.babydeer)
            return 0
        return 0 if verify(args.directory.absolute(), args.case) else 1
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
