# Changes

## 0.4.1

- Baby Deer (아기사슴) opens, creates and edits archives on macOS, Windows
  and Linux. It includes a desktop app and the `babydeer` command.
- This release refreshes the EGG and CHM compatibility samples. Tests check
  the Korean text after extraction, including encrypted and multiblock files.
- The new fawn appears on the app, format badges, self-extractors and setup
  screen. Colour and extension labels distinguish archive formats.
- On macOS, use Finder Quick Actions to extract here, choose a destination or
  add a folder only when needed. Press Space to preview local archives.
- Install the universal app and command with
  `brew install --cask gcjjyy/babydeer/babydeer` from the
  [Baby Deer tap](https://github.com/gcjjyy/homebrew-babydeer).
- Run `babydeer guide` to get started and `babydeer formats` to see supported
  formats. Update scripts and environment variables to use `babydeer` and
  the `BABYDEER_` prefix.
- This build has signed update packages. It has no Apple notarization or
  Windows publisher certificate. macOS may ask for confirmation at first
  launch. On Windows 11, choose *Show more options* for the archive commands.
