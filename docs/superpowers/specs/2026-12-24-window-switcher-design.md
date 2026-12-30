# Window switcher

Status: designed on 2026-12-24. The user gave free rein on the details and reviews the pull request. The blurred desktop and the live card in the middle were added on 2026-12-30. A second view, a row drawn on the graphics card, was in the test copies of 0.5.0 and was removed the same day.

## Why

Sliding along an edge can press Ctrl+Tab, but it cannot switch windows. Alt+Tab needs Alt held down while Tab is pressed, and the shortcut action releases every key after each press. This adds a slide action that shows the open windows and brings one to the front.

## Goals

- A slide moves through the open windows, and lifting the finger switches to the chosen one.
- The windows appear in an animation made for this app, which the finger moves.
- Cancelling never switches.
- An update changes nothing until the user chooses the action.

## Not part of this

- Closing or moving windows, and windows on other virtual desktops.
- Live video in cards other than the chosen one. Each of those is one picture, taken when the slide starts, and again when the card gets close enough to need a sharper one. A card that was chosen keeps its last live picture.
- A tap that opens the switcher.

## What must not happen

- The overlay stays on the screen after the touch ends or its data stops.
- The overlay takes the focus or a click.
- A picture of a window reaches the disk or leaves the app.
- A window that blocks screen capture is pictured, also as a part of the desktop, or an older picture of it is shown.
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
9. The chosen card shows its window live.
10. A minimized window shows what was in it. A window that blocks screen capture shows its icon. If any window starts to block capture while the switcher is open, its picture goes within a moment, also when its card is not the chosen one, and so does the blurred desktop.
11. The desktop behind the deck is blurred.

## The animation

The deck uses the look of the settings window: a dark floor of dots in perspective, green where something is chosen, and Archivo Expanded for text.

| Phase | What happens |
| --- | --- |
| Open, about 280 ms | The screen blurs and dims. The picture of the window in front shrinks from its real place into the middle card, while the others fan out from behind it, the nearest first. |
| Browse | The deck goes from card to card, and a spring takes the chosen one to the middle in about 180 ms. The middle card faces the viewer. Cards at the sides turn, move back and get darker. Dots under the chosen card rise and turn green, and a change of card sends a ripple through the floor. |
| Switch, about 220 ms | The chosen card grows into the real place of its window, the others fall back, and the overlay fades when the card has arrived. |
| Cancel, about 180 ms | The first card returns to its place and the rest fades. |

If Windows has animations turned off, the deck appears and disappears without movement, and jumps from card to card.

A card without a picture shows the icon of the program on a dark surface. That happens for windows that protect their content, for minimized windows that Windows has no picture of, and until the picture arrives. The picture then fades in.

## How it works

| Part | Approach |
| --- | --- |
| `switcher.rs` | The overlay's thread, its window and its commands. Also `touchpad switcher-demo`, which plays a slide without a finger and prints the frame times. |
| `switcher/scene.rs` | All motion and layout. It makes no Windows calls. Time and finger movement go in, and the places of cards, dots and titles come out. |
| `switcher/render.rs` | Draws on the CPU with several threads. Each takes strips of rows, draws them and copies them to the window. Cards keep smaller copies of their picture for when they are small. |
| `switcher/windows.rs` | The list of windows, their icons and pictures, and bringing one to the front. |
| `switcher/thumbnail.rs` | Pictures of one window from the thumbnail that the desktop window manager has of it. |
| `switcher/backdrop.rs`, `render/blurred.rs` | The picture of the desktop, when it has to go, and its blur. |
| `switcher/preview.rs` | Takes new pictures of the chosen window, one at a time, while the deck is open. |
| `switcher/previews.rs` | The small pictures that are kept. |

The drawing threads and buffers are made when a finger lands on an edge that has this action, and freed after a time without use. Without the action, the app never makes them.

Pictures come from worker threads, nearest card first. The chosen card gets a picture with as many pixels as it covers, and the others get less detail, so all pictures stay under 2.4 million pixels. When the choice moves, the new card gets a sharper picture and the far ones give theirs up. The picture of the window in front is taken when the finger lands. If no slide follows, it is freed with the drawing buffers.

A picture of a window comes from the thumbnail that the desktop window manager has of it, the one that Alt+Tab shows. The manager draws it into a hidden window of the app, outside of every screen, and the app copies that window. The program of the pictured window has no part in this, so one that hangs does not hold up anything, and a minimized window still has its content. This replaced a copy of the window itself, which took 20 to 50 ms, needed the program's help and gave nothing for minimized windows. A user who minimizes most windows saw little but icons. The copy is still there for when a window has no thumbnail.

The live picture is made the same way. One thread follows the chosen card, whatever the user does, and rests 25 ms between two pictures, which take about 10 ms each. A picture that is the same as the last one is not drawn again. Each picture knows its card and when it was taken. One of a card that is no longer chosen is dropped, and an older picture never replaces a newer one. Drawing from Windows Graphics Capture was tried, and the deck then took more than 25 MB, even with the software renderer of Direct3D.

## The blurred desktop

When a finger lands, a thread copies the screen into a picture a quarter as wide and high, which takes about 20 ms. It is averaged to one point for every 8 pixels and blurred three times, and every pixel mixes the four points around it. The blur has the same strength as the darkness, from nothing on the first frame to all of it when the deck is open, so nothing jumps. While the deck leaves after a switch, the picture fades into the windows as they are by then.

The picture has to be ready before the deck is on the screen, or the deck would be in it. If it is not ready 60 ms after the slide starts, that deck has only the darkness.

Windows leaves windows that block capture out of the picture. The app notes every window on that screen before and after the copy, also those that Alt+Tab leaves out. If one starts to block capture during the copy, the picture is not used. If one starts to while the deck is open, the picture goes within 50 ms and the desktop is only dark.

## Kept pictures

Windows can lack a thumbnail of a minimized window, so the app keeps small copies of the pictures it takes, at most 360 by 225 pixels and 3 MB in all, which is about 16 of them. The oldest ones make room for new ones. Closed windows leave the store within half a second. A window is told apart by its handle, process and thread, because Windows can give the handle of a closed window to a new one. Whether a window blocks capture is asked before a picture of it is taken, before it is kept and before it is shown again. A kept picture of a window that blocks capture now is dropped. The pictures are in memory only. They go when the app ends.

## Approaches

**Drawing.** The level bar is painted on the CPU and copied to a layered window. At 2560 by 1600 that takes longer than one frame. Live thumbnails that the desktop window manager draws straight on the screen cost nothing, but cannot turn, have round corners or fade into an icon. So the app copies them. Drawing on the GPU is fast but takes more than 100 MB. We chose our own drawing on the CPU with several threads and vector instructions, and one picture per window.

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

[The plan](../../plan.md) has the measured memory.

## Checks

- Tests for the motion: the choice after any movement, wrapping, the start and end places of cards, and that every phase ends.
- Replayed touches show that a lift and a cancel are different events.
- The demo runs on this laptop with its real windows, and pictures of the frames are looked at.
- The window that comes to the front is the chosen one, also if it was minimized.
- Tests for windows that block capture, for a desktop picture that may no longer be shown, for late pictures, and for windows with an open dialog. None of them needs a screen.
- `cargo test --release memory_audit -- --ignored --nocapture` with `TOUCHPAD_TEST_SCREEN` set to a point on the screen to use, measures the memory.
- `touchpad switcher-demo 3000,0` plays a slide on the screen with that point.
