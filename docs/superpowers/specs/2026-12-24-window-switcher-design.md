# Window switcher

Status: designed on 2026-12-24. The user gave free rein on the details and reviews the pull request.

## Why

Sliding along an edge can press Ctrl+Tab, but it cannot switch windows. Alt+Tab needs Alt held down while Tab is pressed, and the shortcut action releases every key after each press. This adds a slide action that shows the open windows and brings one to the front.

## Goals

- A slide moves through the open windows, and lifting the finger switches to the chosen one.
- The windows appear in an animation made for this app, which the finger moves.
- Cancelling never switches.
- An update changes nothing until the user chooses the action.

## Not part of this

- Closing or moving windows, and windows on other virtual desktops.
- Live video in the cards. Each card is one picture, taken when the slide starts.
- A tap that opens the switcher.

## What must not happen

- The overlay stays on the screen after the touch ends or its data stops.
- The overlay takes the focus or a click.
- A picture of a window reaches the disk or leaves the app.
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

## The animation

The deck uses the look of the settings window: a dark floor of dots in perspective, green where something is chosen, and Archivo Expanded for text.

| Phase | What happens |
| --- | --- |
| Open, about 280 ms | The screen dims. The picture of the window in front shrinks from its real place into the middle card, while the others fan out from behind it, the nearest first. |
| Browse | The deck goes from card to card, and a spring takes the chosen one to the middle in about 180 ms. The middle card faces the viewer. Cards at the sides turn, move back and get darker. Dots under the chosen card rise and turn green, and a change of card sends a ripple through the floor. |
| Switch, about 220 ms | The chosen card grows into the real place of its window, the others fall back, and the overlay fades when the card has arrived. |
| Cancel, about 180 ms | The first card returns to its place and the rest fades. |

If Windows has animations turned off, the deck appears and disappears without movement, and jumps from card to card.

A card without a picture shows the icon of the program on a dark surface. That happens for windows that are minimized, hang or protect their content, and until the picture arrives. The picture then fades in.

## How it works

| Part | Approach |
| --- | --- |
| `switcher.rs` | The overlay's thread, its window and its commands. Also `touchpad switcher-demo`, which plays a slide without a finger and prints the frame times. |
| `switcher/scene.rs` | All motion and layout. It makes no Windows calls. Time and finger movement go in, and the places of cards, dots and titles come out. |
| `switcher/render.rs` | Direct3D 11 and DirectComposition. Shaders draw the round corners, shadows and dots, so there are no jagged edges and the cards keep their mip levels when small. |
| `switcher/windows.rs` | The list of windows, their icons and pictures, and bringing one to the front. |

The GPU parts are made when a finger lands on an edge that has this action, and freed after 5 seconds without use, because they take more than 100 MB. Without the action, the app never loads them.

Pictures come from worker threads, nearest card first. They are kept in memory only while the deck is open. The picture of the window in front is taken when the finger lands. If no slide follows, it is freed with the GPU parts.

## Approaches

**Drawing.** The level bar is painted on the CPU and copied to a layered window. At 2560 by 1600 that takes longer than one frame. Live thumbnails from the desktop window manager cost nothing to draw, but cannot turn, have round corners or fade into an icon. We chose our own GPU drawing with one picture per window.

**Switching.** Holding Alt and pressing Tab would use the switcher that Windows has, with its look, and a fault could leave Alt held down. We chose our own list.

**Layout.** A flat row like Alt+Tab shows more windows at once. A deck moves with the finger and needs no aiming, because the choice is always in the middle.

## Limits to meet

| Measure | Limit |
| --- | --- |
| Handling one touch update | Under 1 ms, as before |
| First picture on the screen after the slide starts | Within 50 ms if the GPU parts are ready |
| Drawing one frame on the CPU | Under 2 ms |
| Memory with the action off, settings closed | Under 30 MB, as before |

## Checks

- Tests for the motion: the choice after any movement, wrapping, the start and end places of cards, and that every phase ends.
- Replayed touches show that a lift and a cancel are different events.
- The demo runs on this laptop with its real windows, and pictures of the frames are looked at.
- The window that comes to the front is the chosen one, also if it was minimized.
