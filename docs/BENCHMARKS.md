# ZIP benchmarks

Use Python 3.9 or newer with the two command-line programs on PATH. To
measure a local release build, pass its path with `--babydeer`.

```sh
python3 scripts/benchmarks/zip.py --babydeer target/release/babydeer --sevenzip 7zz --report local.json
python3 scripts/benchmarks/zip.py --work-dir /mnt/nas --skip-sparse --report nas.json
```

The work directory must exist and have about 3 GiB free. The script makes
a private temporary directory there for the input, ZIP and output, then removes
it. For SMB, mount the share first. Use `--skip-sparse` on network volumes,
Windows, and any filesystem that may allocate space for holes. Use a new path
for each report.

The default run alternates the programs' order across three trials with one
worker each. `--runs`, `--threads` and `--timeout` (seconds per invocation)
adjust these choices. To include creation at Deflate level 5, try
`--create --files 100 --mib 4` first. The two programs tune levels independently.

## Extraction results

On 27 December 2026, the predecessor CLI (version 0.2.1, Linux x64)
and 7-Zip 26.06 ran on Rocky Linux 9.9, Intel Xeon E31245, with Python 3.9.25.
The benchmark used `--work-dir /dev/shm` (tmpfs). Concurrent builds and tests
shared the host. Results describe this run only. Physical disk and network
throughput remain unmeasured. Bandizip and ALZip were unavailable.

| Median elapsed time | Predecessor | 7-Zip |
|---|---:|---:|
| ZIP64 tail only | 14.12 ms | 6.99 ms |
| 10,000 × 1 KiB files | 0.768 s | 0.729 s |
| One 1 GiB file | 4.627 s | 8.650 s |
| 1 GiB throughput | 221.3 MiB/s | 118.4 MiB/s |

[Raw timings and archive sizes](../scripts/benchmarks/linux-tmpfs.json) include all three trials.

Times include process startup and writing extracted files. Outside the timer,
the script checks every relative path and SHA-256 digest. Both programs extract
the same Python-generated Deflate level 5 archives. Each small file repeats
512 seeded pseudorandom bytes twice. The large file repeats each successive
8 KiB block twice.

The ZIP64 case selects only `tail.txt` after a valid 101 GiB stored member of
zeros represented by a sparse hole. Python independently checks the tail offset
and data. This exercises large offsets without reading or extracting 101 GiB.
