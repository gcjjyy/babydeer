Made with zpaq 7.15 (<https://mattmahoney.net/zpaq/>) from generated files. `tree`
contains an empty file, text, random data, something that looks like x86 code, a
file with a Korean name and an empty folder. Everything was changed last on
2023-11-14 22:13:21 UTC.

| File                         | Command                                               |
|------------------------------|-------------------------------------------------------|
| `method-N.zpaq`              | `zpaq a method-N.zpaq tree -method N`                 |
| `encrypted.zpaq`             | `zpaq a encrypted.zpaq tree -method 1 -key secret`    |
| `streaming.zpaq`             | `zpaq a streaming.zpaq tree -method s4.3ci1`          |
| `index.zpaq`                 | `zpaq a data.zpaq tree -method 1 -index index.zpaq`   |
| `part001.zpaq`               | `zpaq a "part???.zpaq" tree/hello.txt -method 1`      |
| `part002.zpaq`               | the same again with `tree/prog.exe` added             |
| `key1.zpaq`, `key2.zpaq`     | the same with `"key?.zpaq"` and `-key secret`         |
| `versions.zpaq`              | three updates, see below                              |
| `prog-N.zpaq`, `hello-N.zpaq` | `zpaq a prog-N.zpaq prog.exe -method N`              |

Between the updates of `versions.zpaq`, `noise.bin` was renamed to `renamed.bin`,
`hello.txt` was changed and `empty` was deleted, then `prog.exe` was deleted.
