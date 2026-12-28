# Design language

Baby Deer is 아기사슴 in Korean. A spotted fawn appears in the app icon and
beside the hanok during setup. Use flat shapes with a terracotta coat, ivory
muzzle and deep teal background. At small sizes, its ears, forehead spots and
cream muzzle keep it recognizable. Archive icons show a format label and
colour so people can tell files apart without relying on colour alone.
The layout takes two cues from Korean homes.

## The patchwork (조각보)

*Jogakbo* is the traditional wrapping cloth sewn from left-over pieces of fabric.
It is our one decorative element, and it always carries information:

* Each kind of file has a dyed-cloth colour. A small square patch marks it in
  lists.
* The strip above the file list shows what an archive consists of: one patch per
  kind, as wide as its share of the total size.
* During a job, the patch moves beside the current file name. A continuous blue
  bar replaces the strip. The percentage stays aligned to the right as it changes.
* During setup each answer dyes a part of a small hanok. Stitches on the faded parts
  show what is left. The tiled roof and paper windows pick up the colours of the patches.

Patches are plain rectangles with sharp corners and a narrow seam between them.
Nothing else in the interface looks like that.

## The doorstep (문턱)

Things enter and leave a house over its doorstep. The bar at the bottom of the
window always shows where files will go and holds the one main button for the
current situation: *Extract*, *Compress*, or *Cancel* while something is running.
Most tasks need no dialog at all.

## Colour

Names come from natural dyes.

| Token         | Light     | Dark      | Use                                     |
|---------------|-----------|-----------|-----------------------------------------|
| ramie 모시     | `#f3f6f4` | `#151b29` | window background                       |
| paper 한지     | `#ffffff` | `#1c2436` | lists, inputs                           |
| ink 먹         | `#1d2433` | `#e6ebf2` | text                                    |
| indigo 쪽      | `#25436f` | `#8fb0e6` | selection, focus, links                 |
| gardenia 치자  | `#f2b84b` | `#f2b84b` | light in the window: main action (dark) |
| safflower 홍화 | `#c13f52` | `#f08a97` | destructive actions, errors             |

In light mode the main button is indigo; in dark mode it is gardenia yellow, like
a lit window at night.

### Patches

Each kind of file always has the same colour, whatever else is in the archive.
The order below is the order in the strip.

| Kind      | Dye            | Light     | Dark      |
|-----------|----------------|-----------|-----------|
| Documents | indigo 쪽       | `#1d5fa9` | `#317ccd` |
| Images    | gardenia 치자   | `#e5a519` | `#c68f1c` |
| Video     | safflower 홍화  | `#a2093c` | `#d94e70` |
| Audio     | gromwell 자초   | `#ab84f1` | `#ad84ea` |
| Code      | jade 옥         | `#1f9885` | `#05928c` |
| Archives  | persimmon 감    | `#bc5c0a` | `#b15508` |
| Programs  | mugwort 쑥      | `#74c881` | `#66b36f` |
| Other     | stone 돌        | `#8b93a1` | `#7a8496` |

The values were searched for, not picked by eye: neighbours differ by at least 19
(normal vision) and 11 (simulated red-green colour blindness) in OKLab ΔE × 100,
where 15 and 8 are the usual minimum. Some light-mode patches have less than 3:1
contrast to the background, so colour is never the only cue: patches carry a
label when it fits, a legend names them, and the list below shows the kind of
every file.

## Type

[Wanted Sans](https://github.com/wanteddev/wanted-sans) (OFL) for Latin and
Hangul, the system fonts for everything else. Four sizes: 12, 13 (lists and
controls), 16 (section titles), 24 (questions during setup). Numbers in columns
use tabular figures.

## Behaviour

* Left-aligned, dense but calm: 32 px rows, 8 px grid.
* Motion only answers an action, lasts at most 200 ms, and is switched off when
  the system asks for reduced motion.
* Every function is reachable with the keyboard, focus is always visible, contrast
  is at least 4.5:1.
* Buttons say what happens ("Extract 3 files"), errors say what to do next.
