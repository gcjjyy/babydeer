`methods.ha` was made by HA 0.999p for Linux (Debian i386). The file `demo` contains
`abc`. Each of the other files contains the bytes of `BabyDeer!\n` twelve times followed
by bytes 0 through 255, with that whole sequence repeated 150 times. Timestamps were
set to 1049522828 (Unix seconds). The original program verified the archive with
`ha t methods.ha`.

```
ha a0 methods.ha demo
ha a1 methods.ha 한글/asc.txt
ha a2 methods.ha 한글/hsc.txt
ha ad methods.ha 한글
```

`asc.ha` and `hsc.ha` contain the text of the Apache License 2.0, compressed by HA.
They are from the test set of [unarc-rs 0.7.2](https://github.com/mkrueger/unarc-rs)
(MIT or Apache 2.0).

`small.ha` exercises ASC length escape rescaling. With Python 3, set
`r = random.Random(3)` and write `bytes(r.randrange(6) for _ in range(6200))` to
`text`, then run `ha a1 small.ha text` with the same Linux version of HA.
