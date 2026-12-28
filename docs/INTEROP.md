# EGG and ALZ reader checks

These checks require Python 3.9 or later and a local Baby Deer CLI. Owners of
licensed ALZip or Bandizip installations can use either reader independently.
The script only starts Baby Deer.

## Generate the cases

Run from the repository root. Choose a new directory outside the checkout.

```sh
python3 scripts/interop/corpus.py generate ../reader-test --babydeer target/release/babydeer
python3 scripts/interop/corpus.py verify ../reader-test/babydeer
```

On Windows, use `py -3` and the path to `babydeer.exe`. Omit `--babydeer` if
the command is already on PATH.

The generator checks archive settings, extracts each case with Baby Deer and
writes the first-volume names and SHA-256 hashes to `manifest.json`. Each case
has a unique marker, Korean names, UTF-8 text, binary data, an empty folder
and an empty file. Input bytes are reproducible. Encryption uses fresh random
values, so archive hashes can differ.

| Format | Cases |
|---|---|
| EGG | Store, Deflate, BZip2, LZMA, solid Deflate, AES-128/256, LEA-128/256, ZipCrypto, split Store, split AES-256 |
| ALZ | Store, Deflate, ZipCrypto, split Store, split ZipCrypto |

## Check another reader

1. Open the first file for each case in `reader-test/archives/<case>/`.
   Keep all parts together. Start with `.vol1.egg` or `.alz` for split cases.
2. Extract directly into the empty `reader-test/alzip/<case>/` or
   `reader-test/bandizip/<case>/` directory. Preserve paths and disable any
   automatic wrapper folder. The first folder should be `아기사슴`. Use
   **babydeer-test** for encrypted cases. ALZ names use CP949.
3. After extraction finishes, run the corresponding check.

```sh
python3 scripts/interop/corpus.py verify ../reader-test/alzip
python3 scripts/interop/corpus.py verify ../reader-test/bandizip
python3 scripts/interop/corpus.py verify ../reader-test/alzip --case egg-split
```

The verifier reconstructs expected files from the script. Missing or extra
entries, links, reparse points and changed contents fail verification. Record
the reader version, OS, case, any unsupported feature and the exact error.

Passing these round trips checks the local reader and writer. The commercial
ALZip and Bandizip readers still need independent testing.
