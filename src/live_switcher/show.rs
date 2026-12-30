//! What the process of View 2 shows for one gesture.

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Dwm::DwmFlush,
    Graphics::Gdi::{
        BitBlt, CAPTUREBLT, GetDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
        MonitorFromPoint, MonitorFromRect, MonitorFromWindow, ReleaseDC, SRCCOPY,
    },
    UI::WindowsAndMessaging::{GetForegroundWindow, IsZoomed},
};

use super::draw::{Card, Painter, Picture, Target, Texture};
use super::live::Live;
use super::motion::{
    self, Corners, Place, Row, arrange, card_size, mix, mix_corners, rectangle, settle,
};
use super::wire::{Ask, Kept, Say};
use crate::switcher::{
    self,
    previews::{self, Shared, Small},
    title,
    windows::{self as open, Window},
};
use crate::theme;

/// What the open switcher does with a message.
#[derive(Debug, PartialEq)]
enum Turn {
    Step(i32),
    Pick,
    Cancel,
    /// End now and open again.
    Restart,
    Ignore,
}

fn turn(closing: bool, ask: &Ask) -> Turn {
    match ask {
        // A new gesture does not wait for the closing movement.
        Ask::Open { .. } => Turn::Restart,
        _ if closing => Turn::Ignore,
        Ask::Step(direction) => Turn::Step(*direction),
        Ask::Pick => Turn::Pick,
        Ask::Cancel => Turn::Cancel,
    }
}

/// The screen that a gesture will most likely open on.
pub(super) fn likely_screen(point: Option<(i32, i32)>) -> HMONITOR {
    unsafe {
        match point {
            Some((x, y)) => MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY),
            None => MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY),
        }
    }
}

/// The painter for a screen, made again if its graphics card is another one.
fn painter_for(painter: &mut Option<Painter>, screen: HMONITOR) -> Result<&Painter, String> {
    if painter.as_ref().is_some_and(|ready| !ready.suits(screen)) {
        *painter = None;
    }
    match painter {
        Some(ready) => Ok(ready),
        None => Ok(painter.insert(Painter::new(screen)?)),
    }
}

/// A window in the row.
struct Item {
    window: Window,
    maximized: bool,
    size: [f32; 2],
    picture: Option<Texture>,
    /// When the picture arrived. It fades in over the icon.
    since: Option<Instant>,
    icon: Option<Texture>,
    /// The icon and the name of the window.
    title: Option<Texture>,
    /// A small copy of a new picture, to keep for when the window is minimized.
    keep: Option<Kept>,
}

enum Found {
    Icon(Picture),
    Title(Picture),
    Photo(Picture, Option<Kept>),
}

/// How long the camera's shutter stays open. Longer gives more blur.
const SHUTTER: f32 = 0.017;
/// The switcher closes by itself after this long without a move.
const UNUSED: Duration = Duration::from_secs(20);

/// How long picking takes, and when the fade into the real window starts, in seconds.
const CLOSING: f32 = 0.34;
const FADE_FROM: f32 = 0.22;

/// What the threads that get the pictures send, and a way to stop them.
struct Gathering {
    found: Receiver<(usize, Found)>,
    stop: Arc<AtomicBool>,
}

impl Drop for Gathering {
    /// The switcher closed, so the rest is not needed.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Gets pictures, icons and titles on other threads, nearest window first.
fn gather(windows: &[Window], scale: f32, screen: (u32, u32)) -> Gathering {
    // A burst of captures must not queue a full-sized bitmap for every open window.
    let (send, found) = sync_channel(2);
    let stop = Arc::new(AtomicBool::new(false));
    let windows: Arc<[Window]> = windows.into();
    let icon_size = (96.0 * scale) as u32;
    {
        let (send, windows, stop) = (send.clone(), windows.clone(), stop.clone());
        thread::spawn(move || {
            for (i, window) in windows.iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let icon = open::icon(window, icon_size);
                let title = title::draw(&window.title, icon.as_ref(), screen.0, scale);
                let found = [
                    Some(Found::Title(straight(&title))),
                    icon.map(|icon| Found::Icon(straight(&icon))),
                ];
                for found in found.into_iter().flatten() {
                    if send.send((i, found)).is_err() {
                        return;
                    }
                }
            }
        });
    }
    let next = Arc::new(AtomicUsize::new(0));
    // Several at once, so that one slow program does not hold up the rest.
    for _ in 0..3 {
        let (send, windows, next, stop) =
            (send.clone(), windows.clone(), next.clone(), stop.clone());
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(window) = windows.get(i) else {
                    return;
                };
                // Read before the picture is taken, so a handle that changes hands
                // meanwhile does not match either.
                let owner = open::owner(window.handle);
                let photo = open::picture(window, screen, |width, height, pixels| {
                    let pixels: Vec<u8> = pixels
                        .iter()
                        .flat_map(|&pixel| (pixel | 0xFF00_0000).to_le_bytes())
                        .collect();
                    let small = Small::shrink(width, height, 4, &pixels);
                    let photo = Picture {
                        width,
                        height,
                        pixels,
                    };
                    (photo, small)
                });
                if let Some((photo, small)) = photo {
                    let kept = small.zip(owner).map(|(picture, owner)| Kept {
                        window: window.handle,
                        owner,
                        picture,
                    });
                    if send.send((i, Found::Photo(photo, kept))).is_err() {
                        return; // the switcher closed
                    }
                }
            }
        });
    }
    Gathering { found, stop }
}

/// A picture for the graphics card, which wants colours that are not multiplied
/// by their alpha yet.
fn straight(picture: &switcher::Picture) -> Picture {
    let pixels = picture.pixels.iter().flat_map(|&pixel| {
        let [b, g, r, a] = pixel.to_le_bytes();
        let undo = |colour: u8| {
            (u32::from(colour) * 255 + u32::from(a) / 2)
                .checked_div(u32::from(a))
                .map_or(0, |colour| colour.min(255) as u8)
        };
        [undo(b), undo(g), undo(r), a]
    });
    Picture {
        width: picture.width,
        height: picture.height,
        pixels: pixels.collect(),
    }
}

/// The screen as it is now, with every pixel solid.
fn screenshot(area: RECT) -> Option<open::Dib> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let shot = open::Dib::new(width as u32, height as u32)?;
    unsafe {
        let screen = GetDC(None);
        let copied = BitBlt(
            shot.dc,
            0,
            0,
            width,
            height,
            Some(screen),
            area.left,
            area.top,
            SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(None, screen);
        copied.ok()?;
    }
    Some(shot)
}

/// Whether all of a window is on a screen, give or take a pixel.
fn is_inside(window: RECT, screen: RECT) -> bool {
    window.left >= screen.left - 1
        && window.top >= screen.top - 1
        && window.right <= screen.right + 1
        && window.bottom <= screen.bottom + 1
}

/// The end of the switcher: which window grows back to its real place.
struct Closing {
    at: Instant,
    to: Option<i32>,
}

/// Shows the switcher until it closes. `previews` has the kept pictures that
/// the app sent for this gesture.
pub(super) fn show(
    painter: &mut Option<Painter>,
    asks: &Receiver<Ask>,
    pending: &mut VecDeque<Ask>,
    point: Option<(i32, i32)>,
    previews: &Shared,
    gesture: u32,
    say: &mut impl FnMut(Say),
) -> Result<(), String> {
    let text = |e: ::windows::core::Error| e.to_string();
    let pressed = Instant::now();
    let (windows, from_front, monitor) = switcher::survey(point).map_err(text)?;
    if windows.is_empty() {
        eprintln!("switcher: no windows are open");
        return Ok(());
    }
    let mut blocked = open::Blocked::new(&windows, open::can_capture);
    // The app's pictures of these go too, also if one started to block capture
    // after the app sent what it kept.
    for i in blocked.all() {
        say(Say::Forget(windows[i].handle));
    }
    // Set once a window that may be in the picture of the screen blocks capture.
    let mut screen_hidden = false;
    let screen = monitor.area;
    let painter = painter_for(painter, unsafe {
        MonitorFromRect(&screen, MONITOR_DEFAULTTONEAREST)
    })?;
    let mut shot = screenshot(screen).ok_or("could not copy the screen")?;
    // What the screen shows where a window blocks capture is what is behind it,
    // so that part must not become the window's picture.
    let front = (from_front
        && !windows[0].minimized
        && is_inside(windows[0].frame, screen)
        && open::can_capture(windows[0].handle))
    .then(|| windows[0].frame);
    let (behind, first) = painter
        .screen(screen, shot.solid_bytes(), front)
        .map_err(text)?;
    drop(shot);
    let mut target = Target::new(painter, screen).map_err(text)?;
    let size = target.size;
    let scale = monitor.scale;

    let gathering = gather(&windows, scale, monitor.size());
    let has_first = first.is_some();
    let mut items: Vec<Item> = windows
        .iter()
        .cloned()
        .map(|window| {
            let frame = window.frame;
            let shape = [
                (frame.right - frame.left) as f32,
                (frame.bottom - frame.top) as f32,
            ];
            // Only a minimized window needs a kept picture.
            let kept = window
                .minimized
                .then(|| previews::of(previews, window.handle));
            let picture = kept.flatten().and_then(|kept| {
                painter
                    .upload(&straight(&switcher::Picture {
                        width: kept.width,
                        height: kept.height,
                        pixels: kept.pixels(),
                    }))
                    .ok()
            });
            Item {
                maximized: unsafe { IsZoomed(HWND(window.handle as _)) }.as_bool(),
                size: card_size(shape, size),
                picture,
                window,
                since: None,
                icon: None,
                title: None,
                keep: None,
            }
        })
        .collect();
    if let Some(first) = first {
        items[0].picture = Some(first);
    }
    let sizes: Vec<_> = items.iter().map(|i| i.size).collect();
    // Without animations in Windows, everything is where it ends at once.
    let moving = theme::wants_animation();
    let mut live: Option<Live> = None;
    let mut live_frames = 0;

    let mut row = Row::new(items.len());
    let start = Instant::now();
    let (mut now, mut last_used) = (start, start);
    let mut closing: Option<Closing> = None;
    let mut previous = [None; motion::VISIBLE_SLOTS];
    let (mut frames, mut slow) = (0, 0);
    let mut restart = false;
    loop {
        loop {
            let ask = match pending.pop_front().map_or_else(|| asks.try_recv(), Ok) {
                Ok(ask) => ask,
                Err(TryRecvError::Empty) => break,
                // The app is gone, so nothing may stay on the screen.
                Err(TryRecvError::Disconnected) => return Ok(()),
            };
            last_used = now;
            match turn(closing.is_some(), &ask) {
                Turn::Restart => {
                    // It stays first in line, so the next switcher opens for it.
                    pending.push_front(ask);
                    restart = true;
                    break;
                }
                Turn::Ignore => {}
                Turn::Step(direction) => row.step(direction),
                Turn::Pick => {
                    live = None;
                    let chosen = row.chosen();
                    eprintln!("switcher: chose {} of {}", chosen + 1, items.len());
                    // Lifting on the window in front changes nothing. The app
                    // brings the window forward, behind the switcher, as only it
                    // knows whether View 1 has this gesture by now.
                    let window = (chosen != 0 || !from_front).then(|| items[chosen].window.handle);
                    say(Say::Picked { gesture, window });
                    closing = Some(Closing {
                        at: now,
                        to: Some(row.target),
                    });
                }
                Turn::Cancel => closing = Some(cancel(&mut row, from_front, now)),
            }
        }
        if restart {
            break;
        }
        target.pump();
        if now - last_used > UNUSED && closing.is_none() {
            closing = Some(cancel(&mut row, from_front, now));
        }
        // One at a time, as a large picture takes a good part of a frame.
        if let Ok((i, found)) = gathering.found.try_recv() {
            let item = &mut items[i];
            match found {
                Found::Icon(p) => item.icon = painter.upload(&p).ok(),
                Found::Title(p) => item.title = painter.upload(&p).ok(),
                // It was taken before its window blocked capture.
                Found::Photo(..) if blocked.has(i) => {}
                Found::Photo(p, kept) => {
                    item.keep = kept;
                    // The first card already shows the screen, or live frames.
                    if i != 0 || (!has_first && live_frames == 0) {
                        let first = item.picture.is_none();
                        if painter.photo(&p, &mut item.picture).is_ok() && first {
                            item.since = Some(now);
                        }
                    }
                }
            }
        }
        // No older picture of a window that blocks capture now may stay.
        for i in blocked.newly(&windows, open::can_capture) {
            let item = &mut items[i];
            item.picture = None;
            item.keep = None;
            // One that only closed leaves the picture of the screen as it is.
            screen_hidden |= !item.window.minimized && open::owner(item.window.handle).is_some();
            say(Say::Forget(item.window.handle));
        }
        if closing.is_some() || blocked.has(0) {
            live = None;
        } else if let Some(source) = &mut live {
            match source.update(painter, &mut items[0].picture) {
                Ok(true) => live_frames += 1,
                Ok(false) => {}
                Err(e) => {
                    eprintln!("switcher: live preview stopped: {e}");
                    live = None;
                }
            }
        }

        let before = now;
        now = next_frame(before);
        let passed = (now - before).as_secs_f32();
        frames += 1;
        slow += i32::from(passed > 0.025);
        // After a hiccup the row goes on from where it was, instead of jumping.
        let passed = passed.clamp(0.0005, 0.05);
        if moving {
            row.advance(passed);
        } else {
            row.jump();
        }

        let opened = if moving {
            settle((now - start).as_secs_f32(), 15.0)
        } else {
            1.0
        };
        let ending = closing.as_ref().map_or(0.0, |c| {
            if moving {
                (now - c.at).as_secs_f32()
            } else {
                CLOSING
            }
        });
        let closed = if closing.is_some() {
            settle(ending, 21.0)
        } else {
            0.0
        };
        let scene = Scene {
            painter,
            target: &target,
            screen: [screen.left as f32, screen.top as f32],
            scale,
            now,
            moving,
            opened,
            closed,
            to: closing.as_ref().and_then(|c| c.to),
            shutter: if moving {
                (SHUTTER / passed).min(1.3)
            } else {
                0.0
            },
        };
        painter.backdrop(&target, &behind, opened * (1.0 - closed), screen_hidden);
        scene.draw(&items, arrange(&sizes, row.at, size), &mut previous);
        if ending > FADE_FROM {
            target.fade(((CLOSING - ending) / (CLOSING - FADE_FROM)).clamp(0.0, 1.0));
        }
        target.present().map_err(text)?;
        if frames == 1 {
            say(Say::Shown(gesture));
            eprintln!(
                "switcher: opened with {} windows after {} ms",
                items.len(),
                pressed.elapsed().as_millis()
            );
            // Show the desktop crop before Windows initializes the capture session.
            if closing.is_none()
                && from_front
                && !items[0].window.minimized
                && !blocked.has(0)
                && open::can_capture(items[0].window.handle)
            {
                live = Live::start(&painter.device, items[0].window.handle)
                    .inspect_err(|e| eprintln!("switcher: live preview unavailable: {e}"))
                    .ok()
                    .flatten();
            }
        }
        if ending >= CLOSING {
            break;
        }
    }
    eprintln!(
        "switcher: closed, {slow} of {frames} frames were slow, {live_frames} live frames, {} pictures, {} icons, {} titles",
        items.iter().filter(|i| i.picture.is_some()).count(),
        items.iter().filter(|i| i.icon.is_some()).count(),
        items.iter().filter(|i| i.title.is_some()).count(),
    );
    for kept in items.into_iter().filter_map(|item| item.keep) {
        say(Say::Keep(kept));
    }
    drop(target);
    if restart {
        // The next picture of the screen must not have this switcher in it.
        let _ = unsafe { DwmFlush() };
    }
    Ok(())
}

fn cancel(row: &mut Row, in_front: bool, now: Instant) -> Closing {
    eprintln!("switcher: canceled");
    row.return_to_front();
    Closing {
        at: now,
        to: in_front.then_some(row.target),
    }
}

fn next_frame(before: Instant) -> Instant {
    // The screen sets the pace. This is for when it does not, such as while it is off.
    if before.elapsed() < Duration::from_millis(2) {
        thread::sleep(Duration::from_millis(3));
    }
    Instant::now()
}

/// Everything that is the same for all windows in one frame.
struct Scene<'a> {
    painter: &'a Painter,
    target: &'a Target,
    /// The top left of the screen on the desktop.
    screen: [f32; 2],
    scale: f32,
    now: Instant,
    /// Whether Windows is set to show animations.
    moving: bool,
    opened: f32,
    closed: f32,
    to: Option<i32>,
    /// How much of the movement since the last frame the camera sees.
    shutter: f32,
}

impl Scene<'_> {
    fn draw(
        &self,
        items: &[Item],
        mut places: Vec<Place>,
        previous: &mut [Option<(i32, Corners)>; motion::VISIBLE_SLOTS],
    ) {
        // Draw the destination last, then prioritize cards nearest the center.
        places.sort_by(|a, b| {
            (self.to == Some(a.slot))
                .cmp(&(self.to == Some(b.slot)))
                .then_with(|| b.offset.abs().total_cmp(&a.offset.abs()))
        });
        for place in places {
            let history =
                &mut previous[place.slot.rem_euclid(motion::VISIBLE_SLOTS as i32) as usize];
            self.item(&items[place.index], place, history);
        }
    }

    fn item(&self, item: &Item, place: Place, history: &mut Option<(i32, Corners)>) {
        let [width, _] = self.target.size;
        let frame = item.window.frame;
        let real = rectangle(
            frame.left as f32 - self.screen[0],
            frame.top as f32 - self.screen[1],
            (frame.right - frame.left) as f32,
            (frame.bottom - frame.top) as f32,
        );
        let side = place.offset.clamp(-1.0, 1.0);
        // The window in front shrinks into the row. The others come in from the side.
        let opened = self.opened;
        let shrinks = place.slot == 0
            && !item.window.minimized
            && item.picture.is_some()
            && item.since.is_none();
        let (mut corners, mut alpha) = if shrinks {
            (mix_corners(real, place.corners, opened), place.alpha)
        } else {
            let away = (1.0 - opened) * width * 0.16;
            (slide_by(place.corners, away), place.alpha * opened)
        };
        let mut row_part = opened;
        if self.closed > 0.0 {
            row_part *= 1.0 - self.closed;
            if self.to == Some(place.slot) {
                corners = mix_corners(corners, real, self.closed);
                alpha = mix(alpha, 1.0, self.closed);
            } else {
                corners = slide_by(corners, side * self.closed * width * 0.12);
                alpha *= (1.0 - self.closed * 1.4).max(0.0);
            }
        }
        let last = history
            .replace((place.slot, corners))
            .filter(|(slot, _)| *slot == place.slot)
            .map_or(corners, |(_, before)| before);
        if alpha <= 0.002 {
            return;
        }
        // The selected window should be readable throughout the zoom. Blending
        // its previous positions smears the text until the fade is almost over.
        let before = if self.closed > 0.0 && self.to == Some(place.slot) {
            corners
        } else {
            mix_corners(corners, last, self.shutter)
        };
        // Maximized windows have square corners.
        let radius = if item.maximized { 8.0 * row_part } else { 8.0 } * self.scale;
        // How wide the card really is now, for its corners and edge.
        let wide = |c: &Corners| {
            (
                (c[1][0] - c[0][0]).abs(),
                (c[3][1] - c[0][1]).abs().max((c[2][1] - c[1][1]).abs()),
            )
        };
        let (w, h) = if self.closed > 0.0 || shrinks {
            wide(&corners)
        } else {
            (item.size[0], item.size[1])
        };
        let card = Card {
            corners,
            before,
            size: [w.max(1.0), h.max(1.0)],
            radius,
            alpha,
            // The windows at the sides step back a little.
            light: mix(1.0, mix(0.6, 1.0, place.near), row_part),
            edge: 0.16 * place.near * row_part,
            texture: None,
        };
        let painter = self.painter;
        painter.shadow(
            self.target,
            &Card {
                alpha: alpha * row_part.max(0.3),
                ..card
            },
            mix(30.0, 56.0, place.near) * self.scale,
        );
        let shown = item
            .since
            .filter(|_| self.moving)
            .map_or(1.0, |since| settle((self.now - since).as_secs_f32(), 22.0));
        if item.picture.is_none() || shown < 0.99 {
            painter.card(self.target, &card);
            if let Some(icon) = &item.icon {
                painter.card(self.target, &self.on_card(&card, icon));
            }
        }
        if let Some(picture) = &item.picture {
            painter.card(
                self.target,
                &Card {
                    alpha: alpha * shown,
                    texture: Some(picture),
                    ..card
                },
            );
        }
        self.title(item, &card, place.near * place.near * row_part);
    }

    /// The icon in the middle of a window that has no picture.
    fn on_card<'a>(&self, card: &Card, icon: &'a Texture) -> Card<'a> {
        let part =
            [icon.width / card.size[0], icon.height / card.size[1]].map(|p| p.min(0.5) / 2.0);
        let inside = |c: &Corners| -> Corners {
            let at = |u: f32, v: f32| {
                let (top, bottom) = (mix_point(c[0], c[1], u), mix_point(c[3], c[2], u));
                mix_point(top, bottom, v)
            };
            let [u, v] = part;
            [
                at(0.5 - u, 0.5 - v),
                at(0.5 + u, 0.5 - v),
                at(0.5 + u, 0.5 + v),
                at(0.5 - u, 0.5 + v),
            ]
        };
        Card {
            corners: inside(&card.corners),
            before: inside(&card.before),
            size: [icon.width, icon.height],
            radius: 0.0,
            alpha: card.alpha,
            light: card.light,
            edge: 0.0,
            texture: Some(icon),
        }
    }

    /// The icon and the title below the window in the middle.
    fn title(&self, item: &Item, card: &Card, alpha: f32) {
        let Some(title) = &item.title else { return };
        let middle = |c: &Corners| (c[0][0] + c[1][0] + c[2][0] + c[3][0]) / 4.0;
        let (now, before) = (middle(&card.corners), middle(&card.before));
        // Whole pixels keep letters sharp while the row rests.
        let left = (now - title.width / 2.0).round();
        let line = (card.corners[3][1].max(card.corners[2][1]) + 34.0 * self.scale).round();
        let top = (line - title.height / 2.0).round();
        let corners = rectangle(left, top, title.width, title.height);
        self.painter.card(
            self.target,
            &Card {
                corners,
                before: slide_by(corners, before - now),
                size: [title.width, title.height],
                radius: 0.0,
                alpha,
                light: 1.0,
                edge: 0.0,
                texture: Some(title),
            },
        );
    }
}

fn slide_by(c: Corners, by: f32) -> Corners {
    c.map(|[x, y]| [x + by, y])
}

fn mix_point(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [mix(a[0], b[0], t), mix(a[1], b[1], t)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gesture_during_closing_ends_it_and_starts() {
        let open = Ask::Open {
            gesture: 2,
            kept: Vec::new(),
        };
        assert_eq!(turn(true, &open), Turn::Restart);
        // The rest of the finished gesture does not move the closing row.
        for ask in [Ask::Step(1), Ask::Pick, Ask::Cancel] {
            assert_eq!(turn(true, &ask), Turn::Ignore, "{ask:?}");
        }
        assert_eq!(turn(false, &Ask::Step(-2)), Turn::Step(-2));
        assert_eq!(turn(false, &Ask::Pick), Turn::Pick);
        assert_eq!(turn(false, &Ask::Cancel), Turn::Cancel);
    }
}
