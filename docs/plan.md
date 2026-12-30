# Touchpad edge gestures: plan

Status: approved. Stages 1 to 4 are done. Stage 5 is ready, and the release is not published yet.

## What it does

A Windows tray app, written in Rust. Sliding one finger along any of the four edges of the touchpad controls something. Edge taps can run an action; corners have separate tap, double-tap, and hold actions, including timed media seek.

| Edge | Default action | Direction |
| --- | --- | --- |
| Right | Brightness of the laptop screen | Up raises it |
| Left | Volume | Up raises it |
| Bottom | Video position, scaled to the length of the video | Right goes forward |
| Top | Off | Right goes forward |

Every tap starts off, so an update changes nothing until the user chooses an action. It supports Windows 10 and 11 laptops with a Precision Touchpad. On any other touchpad it says the touchpad is not supported.

## Gesture rules

1. A slide can start only when a single finger first lands inside an edge strip. Strips are 8 mm wide by default and from 3 to 30 mm.
2. The slide starts after the finger moves 2 mm along the edge. If it moves 2 mm away from the edge direction first, the touch stays a normal touch until the finger lifts.
3. Edge strips are independent. In a corner, the direction of the first 2 mm picks the edge when both strips are enabled; the preview shows their overlap with alternating two-tone marks.
4. A second finger, or a mouse button that is already held down, cancels the gesture.
5. The cursor freezes from the start of the slide until the finger lifts. A separate mouse freezes too. The cursor may move slightly during the first 2 mm.
6. The freeze ends by itself if touch data stops arriving, so a fault cannot leave the cursor stuck. If no data arrives for 3 seconds, or if the app is paused, the slide cancels too.
7. Volume and brightness change from their current level. A full-length slide covers 0 to 100% at default sensitivity.
8. Raising the volume while muted also unmutes it.
9. Video seek moves from the current position. A full-length slide covers the whole video at default sensitivity. The player jumps at most every 100 ms during a slide. Moving the finger away from the edge makes the seek slower. The speed stays the same up to 8 mm past the strip. Beyond that it halves for every 7 mm, down to 1/32. Only movement along the edge moves the video, so a change of distance never makes it jump.
10. If several players are open, video seek controls the one that is playing. If none is playing, it controls the one Windows shows in its media popup.
11. If no player shares its length with Windows, video seek sends one arrow key press per 8 mm to the active window, at any distance from the edge. In a browser with no player, the video is still loading, so the slide waits for it and sends no keys.
12. Previous or next track fires once per slide. If the player has no such track, a message says so. The key is still pressed, in case the player reports it wrongly.
13. Windows shows the open windows in Alt+Tab order, advancing one card every 10 mm. Lifting the finger brings the chosen window to the front, and cancelling leaves the windows as they are.

## Tap rules

1. A tap is one finger that lifts within 250 ms and moves less than 2 mm. The pad is not pressed down. A corner touch starting within 2 mm of the rim allows less than 4 mm of movement. A slide cancels tap and hold recognition for that touch, and a click already blocked for it still happens.
2. A corner tap zone extends 12 mm inward from the top or bottom edge and uses that corner's configured horizontal width (6–30 mm, default 12 mm). Outside a corner, the top or bottom edge takes precedence over the sides within the 12 mm tap zones. The zone does not depend on the width of the slide strip, and works when the slide is off.
3. A corner decides even if it is off. Its taps then click, and do not go to an edge.
4. Edge taps can mute, play or pause, change tracks, press a keyboard shortcut, or do nothing. Corner taps, double taps, and holds have independent assignments and can also seek forward or backward by 1–60 seconds (default 10), in addition to those actions.
5. A single tap on a double-tap-only corner restores the original click after the wait. A tap with an action never clicks. A tap without one clicks as it does without the app. Pressing the pad down always clicks.
6. A second finger, a palm, pause, a program where gestures are off and a held mouse button leave the tap alone. Windows can still hold the button of the click before when the next finger lands, so a held button does not count for a finger that lands within 250 ms of the last lift.
7. A finger that lands within 500 ms after a key went down or up is left alone, and so is one that is on the pad at that moment. It runs no action and still clicks. If its click was already blocked when the key came, the action still runs. Slides do not change.
8. Mute and seek actions show the level bar for one second when enabled.
9. A corner with double tap enabled waits up to 350 ms after its first tap. If no matching second tap arrives, its single-tap action runs; a matching pair runs the double-tap action once. An intervening touch breaks the pair. A corner hold fires once after its configured 0.5–5 second duration (default 3 seconds); lifting after it fires does not also tap. A corner with only a hold assignment still allows ordinary short clicks. A touch, a slide or a key that ends the wait runs the waiting tap before anything else, and its click is not replayed during a slide. The waiting tap also runs or clicks, with the settings it was made under, after a pause, in a program where gestures are off and when touch data stops.

A click can arrive just before the report of the lift, or only after the next finger lands. The app blocks a click that arrives while the finger can still tap an action, or within 150 ms after the lift. A click within 30 ms after a landing belongs to the tap before. The button release that belongs to a blocked press is blocked too. After two quick taps, both clicks are blocked, although both can arrive after the second lift. These numbers come from a recording of one touchpad.

## Settings

- Each edge has an action, sensitivity, strip width and direction.
- Each edge has a tap action. Each corner has separate tap, double-tap, and hold assignments; corner width, hold duration, and double-tap enablement are shared across programs.
- Each program can change gesture assignments for its own edges and corners. It changes only what it sets, and the rest follows the normal setup, so a later change of the normal setup reaches it.
- The actions are volume, brightness, video seek, previous or next track, scroll, zoom, a custom pair of keyboard shortcuts, windows, and off.
- Brightness can control the laptop screen, the external monitor or both. The default is the laptop screen. If no laptop screen is active, the app uses the external monitor.
- The level bar can be turned off.
- The window switcher has two views. View 1, the default, is a deck. View 2 is a row drawn on the graphics card.
- Each program can also turn gestures off. The list of programs starts empty, and an old `disabled_apps` list still works.
- Start with Windows is on by default.
- Checking for updates is on by default. A new version is downloaded in the background and installed when the user restarts or quits the app.

The settings window shows a 3D touchpad covered in dots. The dots under a finger rise and turn green, and a strip lights up where it is touched. Clicking a strip, a corner spot or a label selects it. Slide and Tap switch between the two settings of an edge; a corner has Tap, Double tap, and Hold tabs. Tiles choose the action, sliders choose corner width, hold duration, and seek interval, and buttons choose edge direction. A tap shortcut is recorded by clicking the field with its keys. The sensitivity can be changed only in the settings file. The text uses Archivo Expanded, which is built into the `.exe` under the SIL Open Font License. Changes apply immediately. The window follows the Windows light or dark theme.

Corner width changes the visible corner spot and shortens the adjacent horizontal strip at that end. The vertical strips keep their configured lengths. Each strip is drawn independently; where strips overlap, alternating two-tone marks show both. Timed seek actions are available on corner gestures, while video position on an edge is controlled by sliding along that edge.

A row of programs at the top of the window chooses what the settings are for. **All** is the normal setup, and each other button is one program with its icon. The selected program shows its name. Programs that do not fit leave the row from the end, except the selected one, and a `+3` button lists them. The plus button lists the programs that are open and adds one, and with a program selected it can also remove it. For a program, a line under the touchpad says whether the open page has a change, with an Undo button, and a switch turns gestures off in it, which makes the settings below faint. A choice that comes from the normal setup has a dashed outline, a width from the normal setup has a hollow knob, and an edge or corner with a change has a green dot on the touchpad. Adding or removing a program saves the file at once.

The tray menu has Settings, Pause, Check for updates and Quit. When a new version is known, the third item is Restart to update to that version.

## Programs

- A program is its file name and the product name from the version information of its file. The product tells apart programs that share a file name, such as Chrome and Helium, which are both `chrome.exe`. File names ignore case, and numbers in a product name are ignored, so a new version or year still matches. `name` is what the window calls the program, and comes from the description of its file.
- An entry with a product wins over one without. An entry without a product stands in for every program with that file name.
- The program in front is looked up once, when a finger lands, and the choice stays until the finger lifts. Nothing is looked up if the file has no programs, and product names are kept for each path.
- Store apps share `ApplicationFrameHost.exe`, so they count as one program.
- The file has no paths, so the settings window keeps the icon of a program in `%APPDATA%\touchpad\icons` once it finds one. It looks in the kept file, then in a program that is open, then in the `App Paths` key of the registry, and shows the first letter if there is none.

## Level bar

Volume and brightness show a slim bar with an icon and a percentage, on the side of the screen that matches the edge. An action on the top or bottom edge shows a horizontal bar at that edge of the screen. The bar never takes focus or blocks clicks, and it disappears one second after the finger lifts.

The track action shows no level. It shows "No next track" or "No previous track" in the same place if the player says that it has none. If no player is open, the message appears only in a browser, because other programs can take the media keys without telling Windows. Turning the level bar off also turns off this message.

## How it works

| Part | Approach |
| --- | --- |
| Touch input | Windows Raw Input delivers touchpad reports in the background. The app reads the touchpad's size from its HID descriptor, so distances are in millimetres on every laptop. |
| Gesture recognizer | Plain Rust with no Windows calls. Touch positions go in and gesture events come out, so tests can replay recorded touches. |
| Tap recognizer | `tap.rs`, also with no Windows calls. It follows one touch at a time and decides which clicks belong to it. |
| Typing | Raw Input also tells the app about every key message, in the background. `typing.rs` reads only the header, which names the device, and never the data that says which key it was. Keys from SendInput have no device and do not count, because the app sends those itself. If this cannot start, taps work without it. |
| Click blocking | A low-level mouse hook that drops the press and release of a tap's click. It is installed only while a tap needs it, and taken away if touch data stops. |
| Cursor freeze | A low-level mouse hook that discards movement, active only during a slide. |
| Volume | The Windows Core Audio API. |
| Laptop brightness | The Windows WMI brightness call, on its own thread. |
| External brightness | DDC/CI, on another thread, at a lower rate. |
| Slow devices | Each thread keeps only the newest level and skips older ones, so a slow monitor cannot delay the gesture. |
| Keys, scroll and zoom | The Windows SendInput call. |
| Window switcher | View 1 is drawn on the CPU by several threads, straight into a window of its own, because GPU drawing takes more than 100 MB. The cards near the chosen one have pictures as sharp as the screen, and the others get sharper when the user moves to them. All pictures together take about 10 MB, and only while the deck is open. View 2 is drawn with Direct3D in a process of its own, started from the same `.exe`, so all of its memory goes when the process ends. |
| Window previews | Both views take the window in front live, and keep small pictures (360 by 225 at most, 3 MB in all) so that a minimized window can still show what was in it. A window that blocks screen capture is never pictured, and its kept picture is dropped. This also holds for a window that starts to block it while a switcher is open. View 2 then draws black behind the row, as its picture of the screen may have that window in it. |
| Programs | The program in front is found by its file name and the product name in its version information, when a finger lands. The changes of that program are merged into a full set of settings, so the recognizer and the actions never know about programs. |
| Settings window | A separate process started from the same `.exe`. Closing it frees its memory. |
| Start animation | `splash.rs`, a separate process started as `touchpad splash`. The app starts it after it finds a touchpad, and a second copy of the app plays it itself. The process takes the focus and then opens the settings window itself, because Windows gives the focus only to the program that already has it. The entry that starts the app with Windows, and the restart for an update, pass `startup`, which skips the animation and the window. |
| Logo | `logo.rs` draws it for the tray, the settings window and the start animation. `assets/icon.svg` and `assets/icon.ico` have the same shape. |
| Saved settings | A text file in `%APPDATA%\touchpad`. |
| Updates | `update.rs` reads `update.txt` from the newest release with WinHTTP, one minute after the start and then every 4 hours. The file has the version and the SHA-256 of the `.exe`. A new version is saved as `touchpad.new.exe`. Windows lets a running `.exe` be renamed, so when the user restarts or quits the app, the old one becomes `touchpad.old.exe` and the new one takes its place. The new copy deletes the old file after a minute. The checksum finds a damaged download, but it comes from the same place as the `.exe`, so it does not protect against a stolen GitHub account. |

The `.exe` includes the Visual C++ runtime, so it needs nothing installed.

The app connects only to GitHub, for updates, and collects nothing. It notices that a key was pressed, but never reads which key.

## Speed limits

We measure these on a release build before publishing.

| Measure | Limit |
| --- | --- |
| Handling one touch update, including finding the program in front | Under 1 ms |
| Volume change after the app receives movement | Within 10 ms |
| Laptop brightness change after the app receives movement | Within 30 ms |
| CPU while the touchpad is idle | Near 0% |
| Memory with the settings window closed | Under 30 MB |
| Memory while View 1 is open | Under 25 MB |
| Memory of the app after View 2 closed | Under 30 MB |

Measured on 2026-12-30 with the memory audit in `bench.rs`, on a 2560 by 1600 screen with a full screen window that changes ten times a second in front. Both figures are the private working set and the private bytes.

| State | Private working set | Private bytes |
| --- | --- | --- |
| View 1 open | 13.4 to 15.1 MB | 15.2 to 16.9 MB |
| View 2 open, the app | 5.2 to 5.9 MB | 6.8 to 8.3 MB |
| View 2 open, its process | 137 to 149 MB | 155 to 165 MB |
| Idle after View 2, its process ended | 5.7 to 5.9 MB | 7.3 to 7.4 MB |

With a 1600 by 1000 window in front, View 1 took up to 12.5 MB and the process of View 2 about 106 MB (15 and 120 MB of private bytes).

In an early check, five laptop brightness calls took 8 to 29 ms each, so the 30 ms limit has little room. Stage 1 will time more calls and try a faster method if needed.

## Stages

### 1. Prove the risky parts

Build a small command-line version with the three default edges and no windows.

Done when, on this laptop:
- It reads finger positions while another app is in front.
- The cursor stays still during a slide and always comes back.
- Taps, clicks and two-finger scrolling still work at the edges.
- The timings meet the limits above.

This stage also checks whether Windows one-finger edge scrolling is available here, and how to detect it. If the cursor freeze or the speed fails, we stop and revise the plan.

### 2. Gesture engine and actions

Add the tested recognizer, every action, external monitor support, saved settings and the list of programs.

Done when the replay tests pass and each action works by hand on this laptop.

### 3. Tray and level bar

Add the tray menu, pause, start with Windows and the level bar.

Done when the app runs without a console window and the bar appears correctly on both monitors.

### 4. Settings window

Add the touchpad drawing, the edge controls and the live touch highlight.

Done when every setting changes the running app without a restart.

### 5. Release

Add the README, the MIT license, and a GitHub Actions build that produces one portable `.exe`.

Done when the downloaded `.exe` runs on this laptop and the speed limits pass again. Publishing the release needs separate approval.

## Known limits

- Gestures may not work while an app running as administrator is in front.
- The window switcher does not show windows on other virtual desktops.
- View 2 takes 200 to 250 ms to appear if its process has to start during the slide. The app starts it when the finger lands, which hides most of that. If it is not on the screen 1.5 s after the slide starts, which can happen on the first use after an update, View 1 takes that slide.
- Windows of programs that run as administrator may show only their icon in the window switcher.
- A tap with an assigned action replaces the click. A single tap on a corner with double tap enabled can take up to 350 ms to run while the app waits for its pair.
- A click from a separate mouse while a finger can still tap an action, or within 150 ms after such a tap, is taken for the tap's click and lost.
- The tap numbers come from one person and one touchpad, and real typing is not tested yet.
- A palm that brushes an edge more than 500 ms after the last key can still count as a tap.
- A key that is held down, such as Ctrl, counts as typing while it repeats, so a tap does not run its action then.
- The header does not say whether a key went down or up, so a key that goes up during a touch also takes the tap away.
- Under 1 mm from an edge, Windows ignores most taps itself. The app still sees them, so actions work there.
- Store apps that share `ApplicationFrameHost.exe` count as one program.
- Long videos move in big jumps along the edge. On this touchpad, 1 mm covers about 25 seconds of a 42 minute video. Moving the finger away from the edge gives finer control, and so does a lower sensitivity.
- A player that does not share its length, such as a live stream, gets arrow keys only if no other player is open. Otherwise the slide moves the other player.
- Browsers may not share muted or very short videos with Windows. Video seek does nothing for those.
- Arrow keys do something else when a video is not focused, such as moving a text cursor.
- The level bar may not appear over games in exclusive fullscreen.
- Windows may show an unknown publisher warning, because the `.exe` is not signed.
- The settings window cannot record shortcuts that Windows keeps for itself, such as Win+L. The settings file accepts any combination of its named keys.
- The settings window works with a mouse or keyboard, but screen readers cannot read it.
- We can test only on this laptop. Other touchpads need reports from other people.
- Windows one-finger edge scrolling conflicts with this app and has to be turned off. The setting is under Bluetooth & devices, Touchpad, Scroll & zoom. A forum guide says it is stored as `SingleFingerPanningMode` in `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad`, where 0 is off, but we have not confirmed that.
