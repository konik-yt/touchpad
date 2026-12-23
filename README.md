<img src="assets/icon.svg" width="64" height="64" alt="">

# touchpad

Slide one finger along an edge of your laptop's touchpad to change the volume, the brightness or the position of a video.

<img src="assets/settings.png" width="768" alt="The settings window. A row of programs is at the top, a 3D touchpad with green dots under a finger is in the middle, and tiles to choose what each edge does are at the bottom.">

| Edge | What it does at first |
| --- | --- |
| Left | Volume. Up is louder. |
| Right | Brightness of the laptop screen. Up is brighter. |
| Bottom | Position in the video that is playing. Right goes forward, and the full edge covers the whole video. |
| Top | Off. You can choose an action for it in Settings. |

Each of the four edges can also scroll, zoom, change the track, press your own keyboard shortcuts, or do nothing.

## Install

You need Windows 10 or 11 on a 64-bit Intel or AMD laptop with a Precision Touchpad. Most laptops from the last few years have one. The app tells you if yours does not.

1. Download `touchpad.exe` from the [releases page](https://github.com/konik-yt/touchpad/releases).
2. Move it to a folder where it can stay, because it starts with Windows from there.
3. Open it. Windows may warn about an unknown publisher, because the file is not signed. Choose More info, then Run anyway.
4. Look for its icon in the corner of the taskbar. It may be behind the small arrow.

If Windows has its own one-finger edge scrolling turned on, turn it off. The setting is under Bluetooth & devices, Touchpad, Scroll & zoom.

## Use

Put one finger on an edge and slide along it. The cursor stays still until you lift the finger. Taps, clicks and two-finger scrolling work as before, and a second finger cancels the slide.

Click the taskbar icon and choose Settings to change:

- what each edge does, how wide its strip is, and its direction
- whether brightness controls the laptop screen, an external monitor or both
- what the edges do in one program, and the programs where gestures are off, such as games
- the level bar on the screen, and starting with Windows

Changes work on the next slide. The settings are saved in `%APPDATA%\touchpad\config.toml`, which you can also edit by hand.

### Settings for one program

The row at the top of the settings window starts with **All**, which is the normal setup. Choose a program in the row to change what its edges do.

- The plus button lists the programs that are open now. Choose one to add it. With a program selected, the same menu ends with a line that removes it. If the row is full, the last programs move into a button such as `+3`, and its menu lists them.
- A program changes only what you set. The rest follows All, and a later change there reaches the program too. A choice that comes from All has a dashed outline, and an edge with a change has a green dot on the touchpad. Undo removes the changes of the selected edge.
- The switch under the touchpad turns gestures off in the program. This is how you turn them off in a game.
- The program in front when a finger lands decides the settings for that slide. Two programs with the same file name, such as Chrome and Helium, get their own settings if you add both.

In the file, each program is an entry under `[[apps]]`. An old `disabled_apps` list still works, and the settings window moves its names into `[[apps]]` the next time it saves.

## Known limits

- Gestures may not work while a program that runs as administrator is in front.
- Store apps share `ApplicationFrameHost.exe`, so they count as one program.
- A video in a player that does not share its length with Windows moves with the arrow keys instead.
- Browsers may not share muted or very short videos, so the bottom edge does nothing for those.
- The level bar may not appear over games in exclusive fullscreen.
- Screen readers cannot read the settings window.

The app has been tested on one laptop, a Lenovo 83F5. If it does not work on yours, please [open an issue](https://github.com/konik-yt/touchpad/issues) and name the laptop.

## Privacy

The app makes no network connections and collects nothing.

## Remove

1. Turn off Start with Windows in the settings.
2. Choose Quit in the taskbar icon's menu.
3. Delete `touchpad.exe` and the folder `%APPDATA%\touchpad`.

## Build

Install [Rust](https://rustup.rs) and the Visual Studio C++ build tools, then run:

```
cargo build --release
```

The result is `target\release\touchpad.exe`. `cargo test` runs the tests. [docs/plan.md](docs/plan.md) describes how the app works.

## License

[MIT](LICENSE). The app includes the Archivo font and several Rust libraries. Their licenses are in [THIRD-PARTY.txt](THIRD-PARTY.txt).

Created in [T3 Code](https://t3.codes).
