//! Keeps the chosen card moving while the deck is open, by taking new pictures of
//! its window on a worker thread. These come from the same thumbnails as the other
//! pictures, because a Direct3D device alone takes more memory than the whole deck
//! may.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use super::overlay::wake;
use super::render::Texture;
use super::thumbnail::Thumbnail;
use super::windows::{self as open, Dib, Window};

/// The rest between two pictures, which each take about 10 ms.
const PAUSE: Duration = Duration::from_millis(25);

/// The card to keep moving.
#[derive(Clone)]
pub struct Target {
    pub index: usize,
    pub window: Window,
    /// The size of its sharpest picture.
    pub limit: (u32, u32),
}

/// A picture of the window of one card.
pub struct Shot {
    pub index: usize,
    /// `None` for one that was kept from an earlier use. Any other is newer.
    pub taken: Option<Instant>,
    pub picture: Texture,
}

/// There is one thread, whatever card is chosen, so quick slides start no others.
/// Dropping this ends it.
pub struct Preview {
    desk: Arc<Mutex<Desk>>,
}

/// What the deck and the thread hand each other.
#[derive(Default)]
struct Desk {
    target: Option<Target>,
    /// The newest picture. The next one waits until this is taken, so only one is
    /// ever on its way.
    shot: Option<Shot>,
    closed: bool,
}

fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(|e| e.into_inner())
}

impl Desk {
    /// Moves on to another card, or to none. A picture of the last one goes.
    fn aim(&mut self, target: Option<Target>) {
        self.target = target;
        self.shot = None;
    }

    /// Hands over a picture, unless the choice has moved on since.
    fn put(&mut self, shot: Shot) -> bool {
        let wanted = self
            .target
            .as_ref()
            .is_some_and(|target| target.index == shot.index);
        if wanted && !self.closed {
            self.shot = Some(shot);
        }
        wanted
    }
}

impl Preview {
    pub fn start(overlay: isize) -> Self {
        let desk = Arc::new(Mutex::new(Desk::default()));
        let theirs = desk.clone();
        let _ = thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || follow(&theirs, overlay));
        Self { desk }
    }

    pub fn aim(&self, target: Option<Target>) {
        lock(&self.desk).aim(target);
    }

    pub fn take(&self) -> Option<Shot> {
        lock(&self.desk).shot.take()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        let mut desk = lock(&self.desk);
        desk.aim(None);
        desk.closed = true;
    }
}

/// The thumbnail of the card that is followed now.
struct Followed {
    index: usize,
    window: isize,
    thumbnail: Thumbnail,
    /// Tells whether the next picture differs from the last one.
    last: Option<u64>,
}

fn follow(desk: &Mutex<Desk>, overlay: isize) {
    let mut followed: Option<Followed> = None;
    loop {
        thread::sleep(PAUSE);
        // No thumbnail of a window that blocks capture is made or kept.
        followed = followed.filter(|followed| open::can_capture(followed.window));
        if let Some(followed) = &followed {
            followed.thumbnail.answer();
        }
        let target = {
            let desk = lock(desk);
            if desk.closed {
                return;
            }
            if desk.shot.is_some() {
                continue;
            }
            desk.target.clone()
        };
        let Some(Target {
            index,
            window,
            limit,
        }) = target
        else {
            followed = None;
            continue;
        };
        if !open::can_capture(window.handle) {
            followed = None;
            continue;
        }
        let same = |f: &Followed| f.index == index && f.thumbnail.fits();
        let mut now = match followed.take().filter(same) {
            Some(now) => now,
            None => {
                let Some(thumbnail) = Thumbnail::new(window.hwnd(), limit) else {
                    continue;
                };
                Followed {
                    index,
                    window: window.handle,
                    thumbnail,
                    last: None,
                }
            }
        };
        let taken = Some(Instant::now());
        let picture = now.thumbnail.picture();
        // It may have started to block capture meanwhile.
        if !open::can_capture(window.handle) {
            continue;
        }
        if let Some(picture) = picture
            && open::has_content(picture.pixels(), false)
        {
            let mark = mark(&picture);
            // A window that stands still costs no new frame of the deck.
            if now.last != Some(mark)
                && let Some(picture) = Texture::new(picture.size, picture.pixels(), 0)
            {
                now.last = Some(mark);
                let shot = Shot {
                    index,
                    taken,
                    picture,
                };
                if lock(desk).put(shot) {
                    wake(overlay);
                }
            }
        }
        followed = Some(now);
    }
}

/// A number that is almost certainly another one after any pixel changes.
fn mark(picture: &Dib) -> u64 {
    let mix = |mark: u64, &pixel: &u32| {
        (mark ^ u64::from(pixel))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(29)
    };
    picture.pixels().iter().fold(0, mix)
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::RECT;

    use super::*;

    fn target(index: usize) -> Option<Target> {
        let window = Window {
            handle: 0,
            title: String::new(),
            frame: RECT::default(),
            minimized: false,
        };
        Some(Target {
            index,
            window,
            limit: (2, 2),
        })
    }

    fn shot(index: usize) -> Shot {
        Shot {
            index,
            taken: Some(Instant::now()),
            picture: Texture::new((2, 2), &[0; 4], 0).unwrap(),
        }
    }

    #[test]
    fn a_late_picture_of_the_last_card_is_dropped() {
        let mut desk = Desk::default();
        assert!(!desk.put(shot(0)), "no card is chosen");
        desk.aim(target(1));
        assert!(desk.put(shot(1)));
        assert_eq!(desk.shot.as_ref().map(|shot| shot.index), Some(1));

        // One that waits when the choice moves on goes, and one that was being
        // taken does not arrive.
        desk.aim(target(2));
        assert!(desk.shot.is_none());
        assert!(!desk.put(shot(1)));
        assert!(desk.shot.is_none());
        assert!(desk.put(shot(2)));

        // The window blocks capture, or the deck closes.
        desk.aim(None);
        assert!(desk.shot.is_none());
        assert!(!desk.put(shot(2)));
    }
}
