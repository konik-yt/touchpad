# Touchpad edge gestures: plan

Status: approved. Stages 1 to 4 are done. Stage 5 is ready, and the release is not published yet.

## What it does

A Windows tray app, written in Rust. Sliding one finger along any of the four edges of the touchpad controls something.

| Edge | Default action | Direction |
| --- | --- | --- |
| Right | Brightness of the laptop screen | Up raises it |
| Left | Volume | Up raises it |
| Bottom | Video position, scaled to the length of the video | Right goes forward |
| Top | Off | Right goes forward |

It supports Windows 10 and 11 laptops with a Precision Touchpad. On any other touchpad it says the touchpad is not supported.

## Gesture rules

1. A slide can start only when a single finger first lands inside an edge strip. Strips are 8 mm wide by default and from 3 to 30 mm.
2. The slide starts after the finger moves 2 mm along the edge. If it moves 2 mm away from the edge direction first, the touch stays a normal touch until the finger lifts.
3. In any corner, the direction of the first 2 mm picks the edge.
4. A second finger, or a mouse button that is already held down, cancels the gesture.
5. The cursor freezes from the start of the slide until the finger lifts. A separate mouse freezes too. The cursor may move slightly during the first 2 mm.
6. The freeze ends by itself if touch data stops arriving, so a fault cannot leave the cursor stuck.
7. Volume and brightness change from their current level. A full-length slide covers 0 to 100% at default sensitivity.
8. Raising the volume while muted also unmutes it.
9. Video seek moves from the current position. A full-length slide covers the whole video at default sensitivity. The player jumps at most every 100 ms during a slide.
10. If several players are open, video seek controls the one that is playing. If none is playing, it controls the one Windows shows in its media popup.
11. If no player shares its length with Windows, video seek sends one arrow key press per 8 mm to the active window. In a browser with no player, the video is still loading, so the slide waits for it and sends no keys.
12. Previous or next track fires once per slide.

## Settings

- Each edge has an action, sensitivity, strip width and direction.
- The actions are volume, brightness, video seek, previous or next track, scroll, zoom, a custom pair of keyboard shortcuts, and off.
- Brightness can control the laptop screen, the external monitor or both. The default is the laptop screen. If no laptop screen is active, the app uses the external monitor.
- The level bar can be turned off.
- A list names the apps where gestures are disabled. It starts empty.
- Start with Windows is on by default.

The settings window shows a 3D touchpad covered in dots. The dots under a finger rise and turn green, and a strip lights up where it is touched. Clicking a strip or its label selects that edge. Tiles choose the action, a slider chooses the width, and buttons choose the direction. The sensitivity can be changed only in the settings file. The text uses Archivo Expanded, which is built into the `.exe` under the SIL Open Font License. Changes apply immediately. The window follows the Windows light or dark theme.

The tray menu has Settings, Pause and Quit.

## Level bar

Volume and brightness show a slim bar with an icon and a percentage, on the side of the screen that matches the edge. An action on the top or bottom edge shows a horizontal bar at that edge of the screen. The bar never takes focus or blocks clicks, and it disappears one second after the finger lifts.

## How it works

| Part | Approach |
| --- | --- |
| Touch input | Windows Raw Input delivers touchpad reports in the background. The app reads the touchpad's size from its HID descriptor, so distances are in millimetres on every laptop. |
| Gesture recognizer | Plain Rust with no Windows calls. Touch positions go in and gesture events come out, so tests can replay recorded touches. |
| Cursor freeze | A low-level mouse hook that discards movement, active only during a slide. |
| Volume | The Windows Core Audio API. |
| Laptop brightness | The Windows WMI brightness call, on its own thread. |
| External brightness | DDC/CI, on another thread, at a lower rate. |
| Slow devices | Each thread keeps only the newest level and skips older ones, so a slow monitor cannot delay the gesture. |
| Keys, scroll and zoom | The Windows SendInput call. |
| Settings window | A separate process started from the same `.exe`. Closing it frees its memory. |
| Saved settings | A text file in `%APPDATA%\touchpad`. |

The `.exe` includes the Visual C++ runtime, so it needs nothing installed.

The app makes no network connections and collects nothing.

## Speed limits

We measure these on a release build before publishing.

| Measure | Limit |
| --- | --- |
| Handling one touch update | Under 1 ms |
| Volume change after the app receives movement | Within 10 ms |
| Laptop brightness change after the app receives movement | Within 30 ms |
| CPU while the touchpad is idle | Near 0% |
| Memory with the settings window closed | Under 30 MB |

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

Add the tested recognizer, every action, external monitor support, saved settings and the app exclusion list.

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
- Long videos move in big jumps. On this touchpad, 1 mm covers about 25 seconds of a 42 minute video. A lower sensitivity gives finer control.
- A player that does not share its length, such as a live stream, gets arrow keys only if no other player is open. Otherwise the slide moves the other player.
- Browsers may not share muted or very short videos with Windows. Video seek does nothing for those.
- Arrow keys do something else when a video is not focused, such as moving a text cursor.
- The level bar may not appear over games in exclusive fullscreen.
- Windows may show an unknown publisher warning, because the `.exe` is not signed.
- The settings window cannot record shortcuts that Windows keeps for itself, such as Win+L. The settings file accepts any combination of its named keys.
- The settings window works with a mouse or keyboard, but screen readers cannot read it.
- We can test only on this laptop. Other touchpads need reports from other people.
- Windows one-finger edge scrolling conflicts with this app and has to be turned off. The setting is under Bluetooth & devices, Touchpad, Scroll & zoom. A forum guide says it is stored as `SingleFingerPanningMode` in `HKCU\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad`, where 0 is off, but we have not confirmed that.
