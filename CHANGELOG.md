# Changes

## 0.4.3

- The Finder extraction window now shows file counts and sizes on one row,
  with remaining time and speed below. It grows to fit longer values and
  translations, with extra space for the macOS title bar and the current filename.
- The app, file icons and setup illustration use flat colours and simpler shapes.
- Install from the [shared Homebrew tap](https://github.com/gcjjyy/homebrew-tap)
  with `brew install --cask gcjjyy/tap/babydeer`. If you used the previous tap,
  [move your installation](https://github.com/gcjjyy/homebrew-tap#move-from-an-older-tap--기존-탭에서-옮기기)
  before running `brew update`.
- Update packages are signed. This release has no Apple notarization or Windows
  publisher certificate, so the system may ask before first launch.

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
  `brew install --cask gcjjyy/tap/babydeer` from the
  [shared Homebrew tap](https://github.com/gcjjyy/homebrew-tap).
- Run `babydeer guide` to get started and `babydeer formats` to see supported
  formats. Update scripts and environment variables to use `babydeer` and
  the `BABYDEER_` prefix.
- This build has signed update packages. It has no Apple notarization or
  Windows publisher certificate. macOS may ask for confirmation at first
  launch. On Windows 11, choose *Show more options* for the archive commands.
