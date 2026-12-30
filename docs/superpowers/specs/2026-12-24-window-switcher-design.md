# Window switcher

Status: designed on 2026-12-24. The user gave free rein on the details and reviews the pull request. View 2 and the window previews were added on 2026-12-30.

## Why

Sliding along an edge can press Ctrl+Tab, but it cannot switch windows. Alt+Tab needs Alt held down while Tab is pressed, and the shortcut action releases every key after each press. This adds a slide action that shows the open windows and brings one to the front.

## Goals

- A slide moves through the open windows, and lifting the finger switches to the chosen one.
- The windows appear in an animation made for this app, which the finger moves.
- Cancelling never switches.
- An update changes nothing until the user chooses the action.

## Not part of this

- Closing or moving windows, and windows on other virtual desktops.
- Live video in cards other than the first. Each of those is one picture, taken when the slide starts, and again when the card gets close enough to need a sharper one.
- A tap that opens the switcher.

## What must not happen

- The overlay stays on the screen after the touch ends or its data stops.
- The overlay takes the focus or a click.
- A picture of a window reaches the disk or leaves the app.
- A window that blocks screen capture is pictured, or an older picture of it is shown.
- A program that hangs stops the overlay or the gestures.

## Behavior

1. The action is called `windows` in the file and Windows in the settings. Every edge can have it. Right and up go to the next window. `reversed` and `sensitivity` work as for the other actions.
2. The order is that of Alt+Tab. The first card is the window in front, then the one used before it.
3. 10 mm of movement is one card. The deck stands still until the finger is 6 mm from the chosen card, and then it goes to the next one. Going back takes 2 mm, so a finger that trembles does not move the deck. A quick short slide switches to the window used before.
4. The cards wrap. Sliding back from the first goes to the last.
5. Lifting the finger brings the chosen window to the front at once, while the animation still ends. A minimized window opens again. Lifting on the first card changes nothing.
6. A second finger, a pressed mouse button or a pause cancels, and the deck goes back. If no touch data arrives for 3 seconds, the deck closes the same way.
7. The overlay is on the monitor of the window in front.
8. With no open windows, nothing appears.
9. The window in front stays live in its card.
10. A minimized window shows the last picture that was kept of it. A window that blocks screen capture shows its icon. If any window starts to block capture while the switcher is open, its picture goes within a moment, also when its card is not the chosen one.

## The animation

The deck uses the look of the settings window: a dark floor of dots in perspective, green where something is chosen, and Archivo Expanded for text.

| Phase | What happens |
| --- | --- |
| Open, about 280 ms | The screen dims. The picture of the window in front shrinks from its real place into the middle card, while the others fan out from behind it, the nearest first. |
| Browse | The deck goes from card to card, and a spring takes the chosen one to the middle in about 180 ms. The middle card faces the viewer. Cards at the sides turn, move back and get darker. Dots under the chosen card rise and turn green, and a change of card sends a ripple through the floor. |
| Switch, about 220 ms | The chosen card grows into the real place of its window, the others fall back, and the overlay fades when the card has arrived. |
| Cancel, about 180 ms | The first card returns to its place and the rest fades. |

If Windows has animations turned off, the deck appears and disappears without movement, and jumps from card to card.

A card without a picture shows the icon of the program on a dark surface. That happens for windows that hang or protect their content, for minimized windows without a kept picture, and until the picture arrives. The picture then fades in.

## How it works

| Part | Approach |
| --- | --- |
| `switcher.rs` | The overlay's thread, its window and its commands. Also `touchpad switcher-demo`, which plays a slide without a finger and prints the frame times. |
| `switcher/scene.rs` | All motion and layout. It makes no Windows calls. Time and finger movement go in, and the places of cards, dots and titles come out. |
| `switcher/render.rs` | Draws on the CPU with several threads. Each takes strips of rows, draws them and copies them to the window. Cards keep smaller copies of their picture for when they are small. |
| `switcher/windows.rs` | The list of windows, their icons and pictures, and bringing one to the front. Both views use it. |
| `switcher/preview.rs` | Takes new pictures of the window in front, one at a time, while the deck is open. |
| `switcher/previews.rs` | The small pictures that are kept. Both views use it. |

The drawing threads and buffers are made when a finger lands on an edge that has this action, and freed after a time without use. Without the action, the app never makes them.

Pictures come from worker threads, nearest card first. The chosen card gets a picture with as many pixels as it covers, and the others get less detail, so all pictures stay under 2.4 million pixels. When the choice moves, the new card gets a sharper picture and the far ones give theirs up. The picture of the window in front is taken when the finger lands. If no slide follows, it is freed with the drawing buffers.

The live picture of the window in front is made with the same GDI calls as the other pictures, about 15 times a second. Each one takes 20 to 36 ms, depending on the size of the window, and the next starts 40 ms after it. Drawing it from Windows Graphics Capture was tried, and the deck then took more than 25 MB, even with the software renderer of Direct3D.

## Kept pictures

A minimized window has no picture to take, so each view keeps small copies of the pictures it takes, at most 360 by 225 pixels and 3 MB in all, which is about 16 of them. The oldest ones make room for new ones. Closed windows leave the store within half a second. A window is told apart by its handle, process and thread, because Windows can give the handle of a closed window to a new one. Whether a window blocks capture is asked before a picture of it is taken, before it is kept and before it is shown again. A kept picture of a window that blocks capture now is dropped. The pictures are in memory only. They are cleared when the user goes back to View 1 and when the app ends.

## View 2

View 2 shows the windows as a flat row over the blurred desktop, drawn with Direct3D 11 and DirectComposition. The row wraps, the side windows step back a little, and fast movement blurs like in a camera. The window in front shrinks into the row, its card stays live through Windows Graphics Capture without the yellow border, and the chosen window grows back into its real place. The finger moves it by the same rule as the deck, and it follows the animation setting of Windows in the same way. The overlay takes no click and no focus. The desktop behind the row is one picture, taken as the switcher opens. If a window that may be in it starts to block capture, View 2 draws black there instead.

It runs as `touchpad live-switcher`, a process of its own. Releasing the Direct3D device inside the app left about 15 MB of private bytes behind on this laptop, which with the app and the kept pictures reaches its limit of 30 MB. The app starts the process when a finger lands on an edge with this action and ends it 5 seconds after its last use. The two talk over the input and output pipes of the process. Kept pictures go only that way.

| Part | Approach |
| --- | --- |
| `live_switcher/host.rs` | The app's side. It starts and ends the process and passes it the slide. |
| `live_switcher/route.rs` | Decides which view shows each gesture and when the process starts and ends. It makes no Windows calls. |
| `live_switcher/wire.rs` | The messages on the pipes. |
| `live_switcher/child.rs` | The process of View 2. |
| `live_switcher/show.rs` | What it shows for one gesture. |
| `live_switcher/draw.rs`, `live.rs`, `motion.rs` | The drawing, the live frames and the movement. |

The app gives a gesture to View 1 if the graphics card cannot show it, if the process ends or cannot start, or if View 2 is not on the screen 1.5 s after the slide starts. View 1 goes to the same card. A View 2 that is still on the screen 3 s after the finger lifted is ended, so it cannot stay there. A gesture that arrives while View 2 closes ends the closing movement and opens the switcher again.

View 2 draws on the graphics card that drives the screen it shows on. On a laptop with two cards, drawing on the other one copied every frame across, and the row ran at 30 frames a second instead of about 185.

## Approaches

**Drawing.** The level bar is painted on the CPU and copied to a layered window. At 2560 by 1600 that takes longer than one frame. Live thumbnails from the desktop window manager cost nothing to draw, but cannot turn, have round corners or fade into an icon. Drawing on the GPU is fast but takes more than 100 MB. We chose our own drawing on the CPU with several threads and vector instructions, and one picture per window.

**Switching.** Holding Alt and pressing Tab would use the switcher that Windows has, with its look, and a fault could leave Alt held down. We chose our own list.

**Layout.** A flat row like Alt+Tab shows more windows at once. A deck moves with the finger and needs no aiming, because the choice is always in the middle.

## Limits to meet

| Measure | Limit |
| --- | --- |
| Handling one touch update | Under 1 ms, as before |
| First picture on the screen after the slide starts | Within 50 ms if the drawing buffers are ready |
| Drawing one frame at 2560 by 1600 | Under 8 ms for most frames |
| Memory while the deck is open | Under 25 MB |
| Memory with the action off, settings closed | Under 30 MB, as before |
| Memory of the app after View 2 closed | Under 30 MB |

[The plan](../../plan.md) has the measured memory of both views.

## Checks

- Tests for the motion: the choice after any movement, wrapping, the start and end places of cards, and that every phase ends.
- Replayed touches show that a lift and a cancel are different events.
- The demo runs on this laptop with its real windows, and pictures of the frames are looked at.
- The window that comes to the front is the chosen one, also if it was minimized.
- Tests for windows that block capture, for windows with an open dialog, for a gesture during closing, and for a graphics card that cannot show View 2. None of them needs a screen.
- `cargo build --release`, then `cargo test --release memory_audit -- --ignored --nocapture` with `TOUCHPAD_TEST_SCREEN` set to a point on the screen to use, measures both views.
- `touchpad switcher-demo row 3000,0` plays a slide in View 2 on the screen with that point.
