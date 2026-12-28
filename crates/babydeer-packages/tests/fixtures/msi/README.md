All names and contents are invented. The packages are packed with `gzip -9n`.

| File | Content | Made with |
|---|---|---|
| `small.cab` | Three files with the keys of the packages as names | gcab 1.6 |
| `inside.msi.gz` | A package in the code page 949 with `small.cab` inside, a file that belongs next to the package, and a stream | crate [msi](https://crates.io/crates/msi) 0.11.1 |
| `outside.msi.gz` | The same, but `small.cab` belongs next to it | the same |
| `streams.cfb.gz` | A compound file with a folder, small streams and one of 5000 bytes | crate [cfb](https://crates.io/crates/cfb) 0.14 |
