The six Deflate, BZip2 and LZMA samples were built with Debian's makensis 3.08.
The other samples use makensis 3.09. Each file omits the executable stub. The tests
replace it with zeros and correct the checksum. The names indicate the compression method.
`stored-ansi` is uncompressed and uses ANSI. The `uninstaller` sample writes an uninstaller.
The script and the file contents are invented.

```
Unicode true
SetCompressor /SOLID lzma
Name "Test"
OutFile "lzma-solid.exe"
InstallDir "$PROGRAMFILES\Test"
Section
  SetOutPath $INSTDIR
  File "src/readme.txt"
  File "src/noise.bin"
  File "src/empty.dat"
  File /r "src/sub"
  File /oname=아기사슴.txt "src/sub/a.ini"
  SetOutPath "$INSTDIR\Lang"
  File /oname=copy.txt "src/readme.txt"
  SetOutPath "$OUTDIR\extra"
  File /oname=b.ini "src/sub/a.ini"
  SetOutPath $APPDATA\Test
  File /oname=c$$d.ini "src/sub/a.ini"
  File "/oname=$PROGRAMFILES64\x.ini" "src/sub/a.ini"
SectionEnd
```

7-Zip finds the same files in the installers.

`bzip2-solid-80` has a script with random texts for `DetailPrint` and the files `a.ini` and
`b.txt`. It is one of many attempts: the fourth byte of the data had to be 80 (hexadecimal), as
in about one of 256 installers of this kind. 7-Zip 23.01 cannot open it.
