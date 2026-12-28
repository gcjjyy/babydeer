# Desktop interface

Svelte 5 (runes), TypeScript, Vite, plain CSS. How it looks is decided in
[DESIGN.md](../../docs/DESIGN.md), what it does in [GUI.md](../../docs/GUI.md),
and what it needs from Rust in [`src/lib/api/types.ts`](src/lib/api/types.ts).

It runs in a normal browser with a made-up computer behind it, so the interface
can be built and tested without the application:

```
npm ci
npm run dev       # http://localhost:5173
npm run check     # types, unused CSS, accessibility
npm test          # logic, in Node
npm run format
```

The end-to-end tests use the built files and the Chromium of Playwright's
container, so no browser has to be installed:

```
npm run build
podman run --rm --ipc=host --security-opt label=disable \
  -v "$PWD/../..:/w" -w /w/apps/desktop \
  mcr.microsoft.com/playwright:v1.57.0-noble npx playwright test
```

## Opening a state directly

Every state has an address, for looking at it and for screenshots, e.g.
`/?archive=photos&state=conflict&theme=dark&lang=ko`.

| Parameter  | Values                                                                                                                                                                                                                                                 |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `view`     | `start` `archive` `archives` (what to do with several) `create` `convert` `hash` `settings` `setup` `task`                                                                                                                                             |
| `archive`  | `photos` `source` `huge` (200 000 files) `laptop` (all kinds) `inner` (inside of another one, with programs) `film` `scans` `korean` `japanese` `old` (guessed encoding) `locked` (names, too) `contracts` (password: moon) `damaged` `empty` `broken` |
| `state`    | start: `empty` `drop-archive` `drop-archives` `drop-file` `drop-files` `drop-both`; archive: the names in [`play.ts`](src/lib/api/mock/play.ts); hash: `list` (a file with checksums); task: `conflict`                                                |
| `page`     | page of the settings: `general` `files` `menu` `extract` `create` `passwords` `terminal` `about`                                                                                                                                                       |
| `task`     | `test` `create`, otherwise the task window extracts                                                                                                                                                                                                    |
| `fail`     | what goes wrong, separated by commas: `job` (the disk is full) `read` (some files) `verify` (some checksums) `system` (changes by the setup) `menu` (no file manager can have one) `settings` (reading them from a file)                               |
| `speed`    | how fast jobs are, 1 is normal                                                                                                                                                                                                                         |
| `theme`    | `light` `dark`                                                                                                                                                                                                                                         |
| `lang`     | a folder in `locales/`                                                                                                                                                                                                                                 |
| `platform` | `linux` `macos` `windows`                                                                                                                                                                                                                              |
| `sfx`      | `on`: archives can become programs that extract themselves, which the engine cannot do yet                                                                                                                                                             |
| `preview`  | `off`                                                                                                                                                                                                                                                  |

In the console, `mock` is the computer: `mock.drag("over", mock.samples(), 200, 200)`
drags files over the window, `mock.copy(paths)` copies them in the file manager,
`mock.pressClose()` presses the button that closes the window, and `mock.sendIntent(…)`
is another program asking for something. `mock.requests` are all jobs that were started.
What would have happened outside of the window is logged as `[mock] …`.

In the same container, `node e2e/screenshots.ts <folder>` takes the pictures for the
website, and `node e2e/layout.ts <folder> <language>...` looks for texts that do not fit.

## Icons

`npm run icons app` draws the icons of the program from [`assets/brand`](../../assets/brand)
into `src-tauri/icons`. Run `npm run icons sfx` to update the self-extractor.
Installers generate the format badges with `npm run icons files <folder>`
from [`icons/deer.mjs`](icons/deer.mjs).

## Where things are

```
src/App.svelte         shows the current view
src/lib/app.svelte.ts  App: current view, settings, formats; getApp() in components
src/lib/api/           contract with the backend, connect.ts, mock/
src/lib/components/    everything that is used in more than one view
src/lib/jobs/          jobs: requests, a running one (JobState), progress and result in words
src/lib/i18n/          texts, plural forms, sizes, dates
src/lib/list/          long lists: sorting, selection, keys and pointer, columns, trees
src/lib/strip/         geometry of the strip
src/panels/            panels for more than one view: conflict, password, result, problem
src/views/<name>/      one folder per view, with its own panels
locales/<language>/    texts, one file per view (namespace) and some shared ones
```

- **A view** is a folder in `src/views`, shown by `App.svelte`. `app.show(view)` opens
  one on top of the current one, `app.back()` returns. What it does is in a class next
  to it (`state.svelte.ts`), what can be decided without Svelte in plain modules with
  tests.
- **A setting** has an entry in `src/views/settings/pages.ts` with the words it is found
  by, and is shown on its page in `pages/`.
- **Texts** are only in `locales/`, never in components. Every view has a
  namespace. A new one is added to `Namespaces` in `src/lib/i18n/messages.ts`,
  and keys are typed after the English file. `errors.json` has two texts per
  error code: what happened (`disk_full`) and what to do next (`disk_full_hint`).
  `menu.json` has the words of the right-click menu, by the ids of its items; the part of
  Baby Deer that adds them to the system uses the same.
- **The real backend** implements `Backend` in `src/lib/api/tauri.ts`;
  `connect.ts` chooses between it and the mock. Show the window only after
  `ready`, otherwise it flashes in the wrong theme. On macOS, text fields need a menu
  _Edit_ in the application; its _Copy_ and _Paste_ reach the list of files as well,
  through the events of the same names.

## The application

`src-tauri` puts the interface into windows. What it does is in the crate `babydeer-app`,
module `desktop`, where it is tested without windows; here is only what needs a system
with a screen:

| File in `src-tauri/src` | For                                                                   |
| ----------------------- | --------------------------------------------------------------------- |
| `commands.rs`           | the calls of the contract, one function each                          |
| `grants.rs`             | which files a page may use: only what somebody has pointed to         |
| `windows.rs`            | windows, one per archive, and small ones for jobs from the menu       |
| `start.rs`              | what the program was started for, and how a second start tells it     |
| `host.rs`               | other programs: opening files with them, showing files in a folder    |
| `clipboard.rs`          | files and text on the clipboard                                       |
| `media.rs`              | pictures, sounds and films from archives, at addresses `babydeer://…` |
| `menu.rs`               | the menu bar of macOS                                                 |

```
npm exec tauri dev            # the application, with the interface updating itself
cargo test -p babydeer-gui     # at the root of the repository
```

A page may only call what is listed in `capabilities/windows.json`. To add a call, write it
in `types.ts`, `tauri.ts`, `commands.rs`, `main.rs` and that list; `npm test` compares them.

`app-test` uses the real application like somebody who has just installed it: the first
start, opening, looking, extracting, creating, passwords, a second start, the clipboard.
Only on Linux, because only WebKitGTK can be driven from outside. `run.sh` says which
packages it needs, and shows nothing on your screen:

```
npm run build -- --mode app
cargo build -p babydeer-gui --features custom-protocol && cargo build -p babydeer-cli
bash app-test/run.sh ../../target/debug/babydeer-gui ../../target/debug/babydeer pictures
```

`node scripts/bundle.mjs` builds the installers of the system it runs on, into
`target/<target>/release/bundle`.

## Texts

```ts
t("archive.extractAll");
t("archive.extractFiles", { count: 3 }); // "Extract 3 files"
formatSize(1536); // "1.5 KB"
```

A text is a string with `{placeholders}`, or an object with one string per plural
category, chosen by `count`. Numbers are formatted by `t`; sizes, dates and
durations by `format.ts`. Tests check that all languages have the same keys, the
plural forms they need and no unknown placeholders.

Placeholders may be left out or reordered in a translation. Do not build
sentences from parts, and in Korean do not put a particle directly after a
placeholder.

## Components

Each file begins with a comment that says what it is for; the types of the props
are the full documentation. All of them work with the keyboard, mirror for
right-to-left languages and need no wrapper for screen readers.

| Component                               | For                                                                                                                                                  |
| --------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Frame`                                 | every view: snippets `header`, `strip`, `doorstep`, `panel`; the content are the children                                                            |
| `ViewHeader`                            | header with the way back and a title                                                                                                                 |
| `Doorstep`                              | what will happen (children), secondary buttons (`actions`) and the `main` action                                                                     |
| `DoorstepField`                         | a label and a value on the doorstep that opens a menu                                                                                                |
| `Panel`                                 | rises from the doorstep: `title`, `main`, `onclose`, `actions`, `note`. Enter runs `main`, Escape closes. `data-autofocus` marks what gets the focus |
| `Button`                                | `look`: `plain` `main` `danger` `quiet`; with `label` it is an icon with a tooltip                                                                   |
| `Field`, `PasswordField`, `SearchField` | text inputs with label, hint and error                                                                                                               |
| `Checkbox`, `Choice`, `Select`          | yes or no (`box`, `switch`, or `setting` with the switch at the end); one of a few (`segments`, `tiles`, `rows`); one of many                        |
| `FormRow`, `FolderField`                | a label with what belongs to it; a folder with the usual ones in a menu                                                                              |
| `List`, `Tiles`                         | rows with columns, or thumbnails, for a `ListModel`, any number of them                                                                              |
| `Strip`, `Legend`                       | what is inside, by kind; `onchoose` makes them a filter                                                                                              |
| `ProgressBar`                           | job progress, with a marker when the total is unknown; `fawn` walks along                                                                            |
| `Breadcrumb`, `FileName`, `LongName`    | paths, names (cut in the middle)                                                                                                                     |
| `FileIcon`, `Patch`                     | the kind of a file: an icon in lists, a dot in the legend                                                                                            |
| `Fawn`, `FawnMark`, `HomeButton`        | the fawn, with a `pose` and a `mood`; its face in the header                                                                                         |
| `Notice`                                | one line above the content with one action                                                                                                           |
| `Message`                               | instead of missing content: what is the matter and what to do                                                                                        |
| `FileTypes`, `MenuPicture`              | which files open with Baby Deer; what the right-click menu looks like                                                                                |
| `Player`, `CopyDetails`                 | sound; details of problems for the clipboard                                                                                                         |

Two things are attached to elements instead of being components:

```svelte
<button {@attach menuButton(() => [{ label: t("…"), action: … }, "line", { heading: t("…") }])}>
<span {@attach tooltip(() => path)}>
```

`showContextMenu(event, entries, { label, below })` opens the same menu at the
pointer or below an element. Shortcuts are defined once, in `shortcuts.ts`:
`isAction(event, "extract")` in a handler, `keysOf("extract")` in menus.

Most views have one job at a time, which a `JobRunner` runs. While `runner.job` is there,
the view shows `JobStrip` instead of its strip, `JobStatus` and `JobButtons` on the
doorstep, and `JobPanel` if there is a question or something went wrong;
`views/hash` is a small example. The words come from `describe.ts`.

```ts
const runner = new JobRunner(app.backend);
const result = await runner.run({ kind: "test", archives: [path], password: null }, name);
```

## Rules

- Colours, sizes and durations are the custom properties in `styles/tokens.css`.
  Each is written once, for both themes.
- `margin-inline-start`, never `margin-left`. Only the numbers in columns are
  aligned at the right in all languages.
- Names of files are `LongName` or have `dir="auto"`, because their direction is
  not that of the interface.
- Motion lasts at most `--slow` and is off if the system asks for it.
