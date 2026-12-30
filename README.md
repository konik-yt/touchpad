<img src="assets/icon.svg" width="64" height="64" alt="">

# touchpad

Slide one finger along an edge of your laptop's touchpad to change the volume, the brightness or the position of a video. A tap on an edge or a corner can mute, pause or press your own shortcut.

<img src="assets/settings.png" width="768" alt="The settings window. A row of programs is at the top, a 3D touchpad with green dots under a finger is in the middle, and tiles to choose what each edge does are at the bottom.">

| Edge | What it does at first |
| --- | --- |
| Left | Volume. Up is louder. |
| Right | Brightness of the laptop screen. Up is brighter. |
| Bottom | Position in the video that is playing. Right goes forward, and the full edge covers the whole video. |
| Top | Off. You can choose an action for it in Settings. |

Each of the four edges can also scroll, zoom, change the track, press your own keyboard shortcuts, switch windows, or do nothing. Taps do nothing until you choose an action for them, so they click as before.

## Install

You need Windows 10 or 11 on a 64-bit Intel or AMD laptop with a Precision Touchpad. Most laptops from the last few years have one. The app tells you if yours does not.

1. Download `touchpad.exe` from the [releases page](https://github.com/konik-yt/touchpad/releases).
2. Move it to a folder where it can stay, because it starts with Windows from there.
3. Open it. Windows may warn about an unknown publisher, because the file is not signed. Choose More info, then Run anyway.
4. The logo plays and the settings window opens. Close the window when you are done. The app keeps running.
5. Look for its icon in the corner of the taskbar. It may be behind the small arrow.

Open `touchpad.exe` again at any time to get back to the settings. When the app starts with Windows, it stays in the corner of the taskbar.

If Windows has its own one-finger edge scrolling turned on, turn it off. The setting is under Bluetooth & devices, Touchpad, Scroll & zoom.

## Use

Put one finger on an edge and slide along it. The cursor stays still until you lift the finger. Clicks, two-finger scrolling and taps without an action work as before, and a second finger cancels the slide.

Click the taskbar icon and choose Settings to change:

- what each edge does, how wide its strip is, and its direction
- what a tap on each edge and each corner's tap, double tap, and hold do
- each corner's width, hold time, and whether its double tap is enabled
- whether brightness controls the laptop screen, an external monitor or both
- what the edges and corners do in one program, and the programs where gestures are off, such as games
- the level bar on the screen, starting with Windows, and checking for updates

Changes work on the next touch. The settings are saved in `%APPDATA%\touchpad\config.toml`, which you can also edit by hand.

### Updates

The app looks for a new version a minute after it starts and then every 4 hours. It downloads a new version in the background, compares its SHA-256 checksum with the one in the release, and shows a notification. Click the notification, or choose Restart to update in the taskbar icon's menu. If you do neither, the update installs the next time you choose Quit. Your settings stay.

Choose Check for updates in the menu to look right away. To stop the automatic check, turn off Check for updates in the settings. Versions before 0.3.0 cannot update themselves, so download the newest version by hand.

### Finding a spot in a video

A slide along the full edge covers the whole video, so a long video moves fast. Pull the finger away from the edge, towards the middle of the touchpad, to move through it more slowly.

- The speed stays the same up to 8 mm past the strip. Beyond that it halves for every 7 mm, down to 1/32.
- Move back towards the edge to go faster again. The video moves only when the finger moves along the edge.

### Switching windows

Choose Windows for an edge in settings to switch between open windows.

The switcher has two views. In General, click **Window switcher** to change between them.

- View 1 is the default. It shows the windows as a deck of cards.
- View 2 shows them as a row over the blurred desktop, drawn on the graphics card. It takes 100 to 165 MB of memory while it is open and gives it back 5 seconds after its last use. If the graphics card cannot show it, View 1 takes its place.

Both work the same way.

- Slide along the edge to move through the open windows, in the order of Alt+Tab. At default sensitivity each 10 mm is one window, and a quick short slide goes to the window you used before.
- Lift the finger to bring the chosen window to the front. Lifting on the first card changes nothing.
- A second finger or a held mouse button cancels, and so does pausing the app. The window in front then stays there.
- The window you start from stays live in its card. A minimized window shows the last picture kept of it, or else the program's icon. Windows that block screen capture show only their icon.
- Minimized windows open again if you choose them.

### Taps

Choose an edge in settings and open Tap, or click a corner and choose Tap, Double tap, or Hold. Each corner gesture can mute, play or pause, seek forward or backward in a video, go to the next or previous track, or press a keyboard shortcut. Corner seek actions use the chosen number of seconds (1–60, default 10) and stop at the start or end of the video.

- A tap is one finger that lifts within a quarter of a second and moves less than 2 mm, without pressing the pad down. A corner touch starting within 2 mm of the rim allows less than 4 mm of movement.
- A tap within 12 mm of the top or bottom and within the configured corner width (6–30 mm, default 12) belongs to that corner. Outside a corner, a tap within 12 mm of the top or bottom belongs to that edge. Other taps within 12 mm of a side belong to that side. The width of the strip for slides does not affect tap zones.
- A corner double tap waits up to 350 ms after the first lift. If no matching second tap arrives, the single tap action runs. Any intervening touch breaks the pair. A matching pair runs the double tap action once.
- A corner hold fires once after its configured duration (0.5–5 seconds, default 3). Lifting after it fires does not also tap. A corner configured with only a hold still allows ordinary short clicks.
- Sliding after landing cancels tap and hold recognition for that touch.
- A single tap on a double-tap-only corner restores the original click after the wait. A tap with an action does not click. A tap without one clicks as before, and pressing the pad down always clicks.
- A new tap within half a second after a key press, or while you press a key, does not run its action. It clicks as before, because it may be a palm or thumb that brushes the pad while you type.
- Taps are left alone while the app is paused, in a program where gestures are off, and while you hold a mouse button down. A tap that already waits for a second one still runs.

### Settings for one program

The row at the top of the settings window starts with **All**, which is the normal setup. Choose a program in the row to change what its edges and corners do.

- The plus button lists the programs that are open now. Choose one to add it. With a program selected, the same menu ends with a line that removes it. If the row is full, the last programs move into a button such as `+3`, and its menu lists them.
- A program changes only what you set. The rest follows All, and a later change there reaches the program too. A choice that comes from All has a dashed outline, and an edge or corner with a change has a green dot on the touchpad. Undo removes the changes of the open page, Slide or Tap.
- The switch under the touchpad turns gestures off in the program. This is how you turn them off in a game.
- The program in front when a finger lands decides the settings for that slide or tap. Two programs with the same file name, such as Chrome and Helium, get their own settings if you add both.

In the file, each program is an entry under `[[apps]]`. An old `disabled_apps` list still works, and the settings window moves its names into `[[apps]]` the next time it saves.

## Known limits

- Gestures may not work while a program that runs as administrator is in front.
- A tap in an assigned edge or corner zone runs the action in place of a click. A click from a separate mouse at the same moment as such a tap can be lost too.
- A double tap can feel delayed by up to 350 ms while the app waits for its second tap.
- A palm or thumb that brushes an edge more than half a second after the last key could still count as a tap. Taps have not been tested with real typing.
- Holding a key down, such as Ctrl, counts as typing while the key repeats, so a tap does not run its action then.
- Under 1 mm from an edge, Windows ignores most taps itself. A tap action still works there. If you then tap a corner that has only a double tap within about 150 ms, the click of that second tap can be lost.
- A hold needs a touchpad that keeps reporting a finger that rests still. It does not run if the reports stop for half a second.
- Store apps share `ApplicationFrameHost.exe`, so they count as one program.
- A video in a player that does not share its length with Windows moves with the arrow keys instead, and distance from the edge does not slow it down.
- Browsers may not share muted or very short videos, so the bottom edge does nothing for those.
- The level bar may not appear over games in exclusive fullscreen.
- Screen readers cannot read the settings window.

The app has been tested on one laptop, a Lenovo 83F5. If it does not work on yours, please [open an issue](https://github.com/konik-yt/touchpad/issues) and name the laptop.

## Privacy

The app collects nothing. It connects only to GitHub, to look for new versions and download them. You can turn that off in the settings. It notices that a key was pressed, so it can ignore palms while you type, but it never reads which key.

## Remove

1. Turn off Start with Windows in the settings.
2. Choose Quit in the taskbar icon's menu.
3. Delete `touchpad.exe` and the folder `%APPDATA%\touchpad`.

## Build

Install [Rust](https://rustup.rs) and the Visual Studio C++ build tools, then run:

```
cargo build --release
```

The result is `target\release\touchpad.exe`. `cargo test` runs the tests. If the app is running from that folder, add `--target-dir target/try` to build a second copy next to it. [docs/plan.md](docs/plan.md) describes how the app works.

## License

[MIT](LICENSE). The app includes the Archivo font and several Rust libraries. Their licenses are in [THIRD-PARTY.txt](THIRD-PARTY.txt).

Created in [T3 Code](https://t3.codes).
