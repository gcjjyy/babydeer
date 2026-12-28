# ARJ samples

Made with the open-source ARJ 3.10.22 (package `arj` of Debian 12) from the files
`text.txt`, `folder/noise.bin`, `folder/한글.txt` and `empty`, which are in `unix.arj`.
Ciphers other than garbling and volumes need the 32-bit version of the program; that for
64 bits writes damaged archives.

| file | options |
|------|---------|
| `method0.arj` ... `method4.arj` | `-m0` ... `-m4` |
| `unix.arj` | `-a1 -2o2`: all kinds of files, owners by name |
| `dos.arj` | `-a1 -2d`: headers like those of ARJ for DOS |
| `links.arj` | `-a1`; a hard link, two symbolic links, a pipe |
| `comments.arj` | `-z`, then `arj c -jz` |
| `garbled.arj`, `garbled-korean.arj` | `-g`, passwords `secret` and `암호` |
| `two-passwords.arj` | other files, `one` and `ab` added with `-gfirst`, `zeros` and `exe.sh` with `-gsecond` |
| `gost.arj`, `gost-long.arj` | `-g -hg` with the module `arjcrypt`, passwords `secret` and `a much longer password than thirty-two characters` |
| `gost40.arj` | `-g -hg!`, password `secret` |
| `chapters.arj` | made in three steps with `arj ac` |
| `protected.arj` | `-hk`, has data for repairs at its end |
| `volumes.arj`, `volumes.a01` | `-v10000 -m0` |
