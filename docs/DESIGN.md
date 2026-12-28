# Design language

Calm, clean and a little cute. Surfaces have few lines. A single accent marks actions
and the fawn gives the app its character.

## The fawn (아기사슴)

Baby Deer is 아기사슴 in Korean. The fawn has a round head, ears that lie to the side,
white spots, and a small cream muzzle. Do not draw a mask or upright pointed ears, or it
turns into a fox. The app icon shows the same face on forest green, and the icons of
archives show it with the coat dyed in the colour of the format and the extension on a
label, so that nobody has to tell files apart by colour alone.

It is more than decoration: its mood follows what is going on.

| Mood    | When                                     | Looks                       |
|---------|------------------------------------------|-----------------------------|
| calm    | usually                                  | open eyes                   |
| curious | files are held over the window           | ears up, large eyes         |
| sleepy  | a job is paused                          | closed eyes                 |
| happy   | a job or the setup is done               | laughing eyes               |
| sad     | something failed or cannot be read       | hanging ears                |

It lies in the meadow on the start screen, during setup and while an archive is locked,
looks over the doorstep from the preview pane if there is room, and walks along on top of
the progress bar. There is never a second one of the same pose in a view, and none among
settings or forms. A text always says the same as the mood; screen readers skip the fawn.

## The doorstep (문턱)

Things enter and leave over the doorstep. The bar at the bottom of the
window always shows where files will go and holds the one main button for the
current situation: *Extract*, *Compress*, or *Cancel* while something is running.
Most tasks need no dialog at all.

## Colour

| Token     | Light     | Dark      | Use                                           |
|-----------|-----------|-----------|-----------------------------------------------|
| paper     | `#ffffff` | `#19211f` | window, lists, inputs                         |
| mist      | `#f3f7f5` | `#212b28` | areas on it: preview, choices, settings       |
| meadow    | `#dcece3` | `#24403a` | where the fawn lies                           |
| ink       | `#1f2c28` | `#e7efec` | text                                          |
| forest    | `#2c6a5c` | `#93d6bf` | main action, selection, focus, links, progress |
| safflower | `#c13f52` | `#f08a97` | destructive actions, errors                   |

The fawn has the same coat by day and by night: `#cf9264`, with `#f3a998` for its cheeks.

Green is the default accent. The blue and violet options change the forest,
main hover, selection and fill tokens together in both themes. The meadow,
file kinds and warnings keep their usual colours.

Backgrounds separate areas. Only text fields have an outline. Selection has
a pale tint of the accent colour. A ring marks keyboard focus and the chosen
tile in a group.

### Kinds of files

Each kind of file always has the same colour, whatever else is in the archive.
The order below is the order in the strip.

| Kind      | Light     | Dark      |
|-----------|-----------|-----------|
| Documents | `#5e93d6` | `#78abe6` |
| Images    | `#eeb346` | `#ecc25b` |
| Video     | `#ec6879` | `#f67d8c` |
| Audio     | `#a08ce5` | `#aca3ff` |
| Code      | `#3ca996` | `#4ec2ae` |
| Archives  | `#cf843f` | `#dc9356` |
| Programs  | `#55dd6f` | `#9bde99` |
| Other     | `#9caaa8` | `#8b9a94` |

The values were searched for, not picked by eye: neighbours differ by at least 19
(normal vision) and 11 (simulated red-green colour blindness) in OKLab ΔE × 100,
where 15 and 8 are the usual minimum. Colour is never the only cue: the legend names the
kinds with their shares, and files have an icon with a small picture.

## Shape

Controls and rows have a radius of 10 px, areas 18, the meadow 26, and what is inside of a
control 7. The strip is a thin bar with round ends. Shadows are only for menus.

## Type

[Wanted Sans](https://github.com/wanteddev/wanted-sans) (OFL) for Latin and
Hangul, the system fonts for everything else. Sizes: 12, 13 (lists and
controls), 16 (titles), 20 (pages of the settings), 26 (questions during setup), and up to
34 on the start screen. Numbers in columns use tabular figures.

## Behaviour

* Left-aligned, dense but calm: 32 px rows, 8 px grid.
* Motion only answers an action, lasts at most 200 ms, and is switched off when
  the system asks for reduced motion.
* Every function is reachable with the keyboard, focus is always visible, contrast
  is at least 4.5:1.
* Buttons say what happens ("Extract 3 files"), errors say what to do next.
