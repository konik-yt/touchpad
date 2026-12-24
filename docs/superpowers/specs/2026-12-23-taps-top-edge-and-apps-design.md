# Top edge, taps and settings per app

Status: approved on 2026-12-23.

## Why

The app has three edges, and each does one thing in every program. This change adds more places to act from, and lets each program use them differently. A video player, Photoshop and a code editor need different actions from the same edge.

## Goals

- Slides work on the top edge, with the same choices as the other three.
- A single tap on an edge or a corner runs an action.
- Each program can change any slide or tap. Everything it does not change follows the normal setup.
- A tap with an action never clicks. A tap without one clicks as it does now.

## Not part of this

- Double taps, holding, and splitting an edge into halves.
- Opening programs and muting the microphone from a tap.
- A level bar that differs per program.
- Changes to how slides feel.

## What must not happen

- An update changes what an existing user's touchpad does.
- A normal click disappears, or a tap with an action also clicks.
- Resting palms or typing trigger actions.

## What the recording showed

One person recorded this on a Lenovo 83F5 with a 117 by 72 mm touchpad. `touchpad record` makes a recording, and `tools/read_recording.py` sums it up.

| Finding | Result |
| --- | --- |
| Taps under 1 mm from the left, right or bottom edge that clicked | 2 of 54 |
| Taps 1 to 8 mm from any edge that clicked | 104 of 105 |
| Clicks from taps in the 8 mm strip that the mouse hook blocked | 31 of 31 |
| Longest time from lifting the finger to the click | 77 ms |
| Longest touch that still clicked | under 250 ms |
| Clicks from taps that arrived up to 0.6 ms before the report of the lift | 2 of about 160 |
| Clicks from pressing the pad that arrived before the report of the press | 0 |
| Time from the last lift to the button release of a blocked click | 130 to 230 ms |
| Corner taps within 10 mm of both edges | 89 of 89 |
| Taps in the last left edge step within 8 mm, and within 12 mm | 1 and 13 of 15 |
| Touches in the pointer, scroll and palm steps that would count as an edge tap | 1 of 100 |

Real typing is not tested yet. The typing step recorded no keys, only hands in the typing position. None of its 16 touches would count as an edge tap.

## Behavior

### Top edge

The top edge takes the same settings as the bottom edge. Right is forward. It is off by default, so an update changes nothing.

### Taps

1. A tap is one finger that lifts within 250 ms and moves less than 2 mm. The pad is not pressed down.
2. A tap within 12 mm of two edges belongs to that corner. A tap within 12 mm of one edge belongs to that edge.
3. The tap area does not depend on the width of the slide strip, and works when the slide is off.
4. The corner decides even if it is off. Its taps then click, and do not go to an edge.
5. Every edge and corner starts off.
6. The actions are mute, play or pause, next track, previous track, a keyboard shortcut, and off.
7. The action runs when the finger lifts. It does not wait for the click.
8. Pause, a program where gestures are off, and a mouse button that is held down all leave the tap alone.
9. Mute shows the level bar for one second, if the level bar is on.

### Blocking the click

- The app blocks a click only if it comes from a tap that ran an action.
- A click that arrives within 30 ms after a finger lands belongs to the tap before. Otherwise it belongs to the current or the last touch.
- A click can arrive just before the report of the lift. If the finger could still make a tap with an action, the click is blocked, and the action runs when the finger lifts.
- The button release that belongs to a blocked press is blocked too.
- Pressing the pad down always clicks.
- The mouse hook is active only from the landing of a finger that could tap an action until 150 ms after it lifts, or until the release of a blocked press arrives. If touch data stops, the hook is removed as it is for slides.

### Wide strips that overlap

- The first 2 mm decide the edge. Left or right picks the top or bottom edge. Up or down picks a side edge. The recognizer already works this way.
- A slide stays with its edge until the finger lifts.

### Programs

- The app looks up the program in front once, when the finger lands. That choice stays until the finger lifts.
- Each setting of a slide or a tap is looked up in the program first, then in the normal setup.
- A program can turn all gestures off. Its other changes are kept.
- A program is matched by its file name. If the settings also name a product, that has to match too. Helium and Chrome are both `chrome.exe`, and only the product name differs.
- Numbers in product names are ignored, so `Adobe Photoshop 2026` still matches after a yearly update.

## Settings file

Every key that exists now keeps its meaning. A file from version 0.1.0 loads without changes and behaves the same.

```toml
[top]
action = "off"

[taps]
left = "mute"
top_right = "play-pause"
bottom = "Ctrl+W"            # Anything else is a shortcut

[[apps]]
program = "Photoshop.exe"
product = "Adobe Photoshop"  # Optional
gestures = true
bottom = { action = "zoom" }
taps = { top_right = "off" }
```

- `disabled_apps` still works. The window shows those programs with their gestures off, and turning one on removes it from the list.
- `sensitivity` stays in the file, but the window no longer shows it.
- Version 0.1.0 rejects a file that has the new keys, so going back to it needs a reset.

## Settings window

The approved mockup is layout A with icons.

- A row at the top has **All**, the programs and a plus button. Programs show their real icon, or their first letter if the icon cannot be read. Only the selected program shows its name, and pointing at an icon shows its name.
- Programs that do not fit go into a menu that shows how many there are. A program picked there moves into the row.
- The drawing has four bars and four corner spots. Changing the width of one bar never changes the length of another. Stripes in both colors fill the area that two bars share.
- **Slide** and **Tap** switch between the two settings of an edge. A corner has only taps.
- Width is a slider from 3 to 30 mm in steps of 1 mm. The bar follows while it moves. A value set in the file, such as 8.5 mm, stays until the slider moves.
- When a program is selected, its own settings are marked in green and have **Undo**. Settings from the normal setup have a dashed outline. A switch turns gestures off for that program.
- This switch replaces **Gestures are off in**.
- The keyboard reaches every new control.

## Approaches

**Blocking clicks.** We could turn off taps in Windows and make every click ourselves, or block single clicks with the mouse hook. Making every click would put normal clicking at risk if the app stopped. We chose the hook, which blocked every click in the recording.

**Single or double taps.** A double tap keeps single clicks at the edge, but delays them by about 200 ms. The user chose single taps.

**Settings per program.** A program could have a full copy of the settings, or only its changes. The user chose only the changes, so a change to the normal setup reaches every program.

**Window layout.** We compared programs along the top, separate views for slides and taps, and a list at the side. The user chose programs along the top.

## Order of work

Each step is its own pull request.

1. **Top edge.** Settings, recognizer, level bar at the top of the screen, and the window with four bars, the width slider and fixed bar lengths.
2. **Programs.** The lookup, the settings file and the program row.
3. **Taps.** The recognizer, click blocking, actions, corner spots and the Tap page.

## Checks

- The recording is replayed through the recognizer on the laptop that made it. It is not in the repository, which is public. Every tap that meets the rules runs its action once, and the pointer, scroll and palm steps run at most the one tap in the table.
- A live test sends clicks and shows that only the right ones are blocked, including a tap at the edge followed at once by a tap in the middle.
- A 0.1.0 settings file loads, and gives the same result for every edge as before.
- One touch update takes under 1 ms on a release build, including the program lookup.
- The user runs it for a day of normal use, with real typing, and counts accidental actions.

## Left to the builder

- The names of types and modules, and how the icons are read and cached.
- The exact look of the stripes, the switch and the menu, as long as they match the mockup.
- Where the recording used by the tests is kept, and how it is made smaller.

## Known limits

- The numbers come from one person and one touchpad.
- Under 1 mm from an edge, Windows ignores most taps itself. The app still sees them, so actions work there.
- A tap within 12 mm of an edge that has a tap action no longer clicks.
