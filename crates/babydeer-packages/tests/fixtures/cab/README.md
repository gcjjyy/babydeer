# Cabinets

| File | Origin |
|---|---|
| `stored.cab`, `mszip.cab`, `lzx.cab` | made with `makecab` of Windows by the authors of libarchive (`test_read_format_cab_1` to `_3`) |
| `japanese.cab` | libarchive, `test_read_format_cab_filename_cp932`: names in code page 932 |
| `lzx-block.cab`, `lzx-calls.cab` | libarchive, `test_read_format_cab_lzx_16bit` and `_e8`: an uncompressed block, and translated calls |
| `test_read_format_cab_multi.p1.cab`, `Test_Read_Format_cab_multi.p2.CAB` | libarchive: one file in two cabinets; the second one was renamed here to have other capitals than the first one says |
| `quantum.cab` | the known answer of `babydeer_codecs::quantum` in a cabinet, checked with cabextract and 7-Zip |

libarchive (<https://github.com/libarchive/libarchive>) is under the BSD 2-Clause License.
