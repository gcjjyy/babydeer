# Translating Baby Deer

All texts of the window and the command line are in `locales/<language>/*.json`. English
(`en`) is the original. A language appears in the program as soon as its folder exists.

## A new language

1. Copy `locales/en` to a folder with the code of the language, such as `nl` or `pt-BR`.
2. Translate the values, not the keys.
3. Run `cargo test -p babydeer-app` and, in `apps/desktop`, `npm test`. They tell which texts
   or plural forms are missing.
4. Look at it: `npm run dev` in `apps/desktop`, then open
   `http://localhost:5173/?view=setup&lang=nl`. The other addresses are listed in
   [apps/desktop/README.md](../apps/desktop/README.md), which also describes
   `e2e/layout.ts`: it goes through all of them and finds texts that are cut off.

## The files

`sfx.json` has the texts of self-extracting programs. It is optional, because these programs
carry all its translations and should stay small.

`help.json` holds what `babydeer --help` says about commands and options. Its English version is
made from the program; do not edit it by hand. Everything between two backquotes, and names
such as `--level`, stay as they are.

A text is a string. Words in braces are filled in by the program and stay as they are:

```json
"deleteFile": "Delete {name}?"
```

Where the text depends on a number it has one version for every plural form of the language,
named as in [Unicode's list](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html):

```json
"files": { "one": "{count} file", "other": "{count} files" }
```

Japanese, Korean, Chinese, Vietnamese, Thai and Indonesian only have `other`; Polish,
Russian and Ukrainian have `one`, `few`, `many` and `other`. The names in `kinds.json` also
stand alone, as headings and labels: then `other` is used.

## How Baby Deer talks

* Short and plain, the way you would explain it to somebody sitting next to you. No
  technical terms where an everyday word exists.
* Buttons say what happens: "Extract 3 files", not "OK".
* Errors say what happened and what to do next. They do not apologise.
* No exclamation marks, no "please" in front of every sentence.
* The same thing has the same name everywhere. Use the words your system uses for files,
  folders, the trash and the file manager.
* Choose one way of addressing people and keep it: German "Sie", French "vous", Korean
  "해요체" ("압축을 풀었어요"), Japanese "です・ます".
* The program is called Baby Deer, in Korean 아기사슴.

Buttons and menus have little room. If a translation is more than half as long again as the
English text, look at it in the smallest window (640 × 440).
