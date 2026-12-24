//! Gets the icons, titles and pictures of the windows on worker threads, because
//! some programs take long to answer.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use super::overlay::wake;
use super::windows::{self as open, Window};
use super::{Picture, title};

/// How many pictures are taken at the same time.
const WORKERS: usize = 3;
/// More windows than this show their icon, to limit the memory.
const MAX_PICTURES: usize = 24;
/// The largest part of the screen that a card in the deck covers.
const PART: f32 = 0.6;
/// The size of the icon on a card without a picture, at 100% scaling.
const ICON: f32 = 96.0;

pub enum Loaded {
    Picture(usize, Picture),
    Icon(usize, Picture),
    Title(usize, Picture),
}

/// Starts to load everything, the nearest cards first. The threads end early if
/// the receiver is dropped.
pub fn start(
    windows: &[Window],
    has_first: bool,
    screen: (u32, u32),
    scale: f32,
    overlay: isize,
) -> Receiver<Loaded> {
    let (sender, receiver) = mpsc::channel();
    let order = nearest_first(windows.len());
    let queue: VecDeque<_> = order
        .iter()
        .filter(|&&i| !(windows[i].minimized || has_first && i == 0))
        .take(MAX_PICTURES)
        .map(|&i| (i, windows[i].clone()))
        .collect();
    let queue = Arc::new(Mutex::new(queue));
    let part = |length: u32| (length as f32 * PART) as u32;
    let limit = (part(screen.0), part(screen.1));

    for _ in 0..WORKERS {
        let (queue, sender) = (queue.clone(), sender.clone());
        thread::spawn(move || {
            loop {
                // The lock must not be held while the picture is taken.
                let next = queue.lock().ok().and_then(|mut queue| queue.pop_front());
                let Some((index, window)) = next else {
                    return;
                };
                if let Some(picture) = open::picture(&window, limit) {
                    if sender.send(Loaded::Picture(index, picture)).is_err() {
                        return;
                    }
                    wake(overlay);
                }
            }
        });
    }

    let windows: Vec<_> = order.iter().map(|&i| (i, windows[i].clone())).collect();
    thread::spawn(move || {
        for (index, window) in windows {
            let icon = open::icon(&window, (ICON * scale) as u32);
            let title = title::draw(&window.title, icon.as_ref(), screen.0, scale);
            if sender.send(Loaded::Title(index, title)).is_err() {
                return;
            }
            if let Some(icon) = icon {
                let _ = sender.send(Loaded::Icon(index, icon));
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
}
