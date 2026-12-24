//! Gets the icons, titles and pictures of the windows on worker threads, because
//! some programs take long to answer.

use std::sync::mpsc::{self, Receiver};
use std::thread;

use super::overlay::wake;
use super::windows::{self as open, Window};
use super::{Picture, title};

/// More windows than this show their icon, to keep memory bounded.
const MAX_PICTURES: usize = 16;
/// The largest part of the screen that a card in the deck covers.
const PART: f32 = 0.5;
/// The size of the icon on a card without a picture, at 100% scaling.
const ICON: f32 = 96.0;
/// Total base-pixel budget across all loaded window pictures (~5 MB with RGB24 + mips).
const TOTAL_PIXELS: u64 = 1_250_000;

pub enum Loaded {
    Picture(usize, Picture),
    Icon(usize, Picture),
    Title(usize, Picture),
}

/// Computes the maximum `(width, height)` for a window capture so that all
/// loaded cards stay within `TOTAL_PIXELS` regardless of monitor resolution or
/// open window count.
pub fn picture_limit(screen: (u32, u32), count: usize, is_front: bool) -> (u32, u32) {
    let slots = count.clamp(1, MAX_PICTURES) as u64;
    let front_budget = (TOTAL_PIXELS / slots).clamp(240_000, 480_000);
    let budget = if is_front || slots == 1 {
        front_budget
    } else {
        let rest = TOTAL_PIXELS.saturating_sub(front_budget);
        (rest / (slots - 1)).clamp(60_000, 360_000)
    };
    let cap_w = ((screen.0 as f32 * PART) as u32).clamp(1, if is_front { 960 } else { 768 });
    let cap_h = ((screen.1 as f32 * PART) as u32).clamp(1, if is_front { 600 } else { 480 });
    let area = u64::from(cap_w) * u64::from(cap_h);
    if area <= budget {
        (cap_w, cap_h)
    } else {
        let scale = (budget as f64 / area as f64).sqrt();
        (
            ((f64::from(cap_w) * scale).round() as u32).max(1),
            ((f64::from(cap_h) * scale).round() as u32).max(1),
        )
    }
}

/// Starts to load everything, the nearest cards first. A single picture worker
/// and a bounded channel keep peak memory low. Threads end early if the receiver
/// is dropped.
pub fn start(
    windows: &[Window],
    has_first: bool,
    screen: (u32, u32),
    scale: f32,
    overlay: isize,
) -> Receiver<Loaded> {
    let (sender, receiver) = mpsc::sync_channel(2);
    let order = nearest_first(windows.len());
    let queue: Vec<_> = order
        .iter()
        .filter(|&&i| !(windows[i].minimized || has_first && i == 0))
        .take(MAX_PICTURES)
        .map(|&i| (i, windows[i].clone()))
        .collect();
    let count = windows.len();
    let limit = picture_limit(screen, count, false);
    let front_limit = picture_limit(screen, count, true);

    let pic_sender = sender.clone();
    let _ = thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            for (index, window) in queue {
                let cap = if index == 0 { front_limit } else { limit };
                if let Some(picture) = open::picture(&window, cap) {
                    if pic_sender.send(Loaded::Picture(index, picture)).is_err() {
                        return;
                    }
                    wake(overlay);
                }
            }
        });

    let windows: Vec<_> = order.iter().map(|&i| (i, windows[i].clone())).collect();
    let _ = thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            for (index, window) in windows {
                let icon = open::icon(&window, (ICON * scale) as u32);
                let title = title::draw(&window.title, icon.as_ref(), screen.0, scale);
                if sender.send(Loaded::Title(index, title)).is_err() {
                    return;
                }
                if let Some(icon) = icon
                    && sender.send(Loaded::Icon(index, icon)).is_err()
                {
                    return;
                }
                wake(overlay);
            }
        });
    receiver
}

/// The first card, then the ones beside it, and so on.
fn nearest_first(count: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|&i| i.min(count - i));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cards_beside_the_first_are_loaded_next() {
        assert_eq!(nearest_first(0), []);
        assert_eq!(nearest_first(1), [0]);
        assert_eq!(nearest_first(5), [0, 1, 4, 2, 3]);
        assert_eq!(nearest_first(6), [0, 1, 5, 2, 4, 3]);
    }

    #[test]
    fn picture_limit_keeps_total_pixels_bounded() {
        let screen = (2560, 1440);
        for count in [1, 4, 12, 30] {
            let front = picture_limit(screen, count, true);
            let other = picture_limit(screen, count, false);
            let total = u64::from(front.0) * u64::from(front.1)
                + count.min(MAX_PICTURES).saturating_sub(1) as u64
                    * u64::from(other.0)
                    * u64::from(other.1);
            // Generous rounding slack around TOTAL_PIXELS (~5 MB).
            assert!(
                total <= TOTAL_PIXELS + 150_000,
                "count={count} total={total}"
            );
        }
    }
}
