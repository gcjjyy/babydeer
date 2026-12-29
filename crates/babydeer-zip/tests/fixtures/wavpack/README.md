# WavPack in ZIPX

`waves.zipx` contains six synthetic, non-musical test signals in the WavPack
format, encoded with David Bryant's [WavPack](https://www.wavpack.com/).
Python 3's `struct` and `zlib.crc32` put each entire WV stream into a
method-97 ZIP entry with the original WAV length and CRC. The ZIP version
needed is 20, flags are zero and each filename is ASCII.

All WAVs are little endian RIFF with a 16-byte `fmt ` chunk, `data` and
a final `LIST` chunk containing `INFOclassic`. The rate is 44,100 Hz except
for mono.wav, which uses 12,345 Hz. Odd chunks have a zero padding byte.
The first five files were compressed with WavPack 4.80.0 `wavpack -hh`.
The last used WavPack 5.9.0 `wavpack -hh -m` to check block checksums and
the optional MD5. The values below specify all input frames starting at n=0.

| File | Format | Frames | Samples |
|---|---|---:|---|
| mono.wav | unsigned 8-bit | 99 | n |
| trio.wav | signed 16-bit | 29 | 901n − 9500, 9876 − 109n, 201n − 99 |
| wide.wav | signed 32-bit | 30 | 8347299n − 87323, 17493n − 543210 |
| float.wav | 32-bit float | 5 | IEEE bits in order, hex 0, 80000000, 7f800000, 7fc00001, 1, 7fffff, ff800000, ffffffff, 3f800000, be800000 |
| surround.wav | signed 24-bit | 5 | 4933(n + 1)(floor(c / 2) − 4), channels c = 0 through 15 |
| silence.wav | signed 16-bit | 44100 | 0, 0 |
