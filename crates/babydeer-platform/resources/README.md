# Files for installers

What a system has to know about Baby Deer before it runs for the first time. Windows only
needs the pictures: there the program registers its types itself.

| File | Purpose |
|---|---|
| `types.json` | pictures of file types, which `apps/desktop/icons/make.mjs` draws: `<icon>.ico` belongs into the folder `icons` beside the program on Windows, `<icon>.icns` into `Contents/Resources`; the few with a MIME type also into `share/icons/hicolor` on Linux |
| `linux/babydeer.desktop` | desktop entry of the deb and rpm packages, for `/usr/share/applications` |
| `linux/babydeer.xml` | file types that shared-mime-info does not know, or not in older versions; for `/usr/share/mime/packages`. Expects the pictures of `types.json`, because it names no others |
| `macos/Info.plist` | document types and the reason for requesting Apple Events access, merged into the `Info.plist` of the bundle |
| `macos/<language>.lproj/InfoPlist.strings` | localized program name, file types and permission prompt, for `Contents/Resources` |

All of them are generated from `src/table.rs` and `locales/<language>/system.json`. A
test fails if they do not fit any more. To write them again, on Linux:

```
BABYDEER_UPDATE_RESOURCES=1 cargo test -p babydeer-platform installers
```
