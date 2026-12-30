//! Gets the icons, titles and pictures of the windows on worker threads, because
//! some programs take long to answer.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

use super::overlay::wake;
use super::preview::Shot;
use super::render::Texture;
use super::windows::{self as open, Window};
use super::{Picture, title};

/// More windows than this show their icon, to keep memory bounded.
const MAX_PICTURES: usize = 16;
/// The size of the icon on a card without a picture, at 100% scaling.
const ICON: f32 = 96.0;
/// The pixels of all pictures together. Each takes about 4 bytes.
const TOTAL_PIXELS: u32 = 2_400_000;
/// The pixels of one picture. Only the cards on a 4K screen are larger.
const MOST_PIXELS: u32 = 1_100_000;

/// How often the sides of a picture are halved, from the size of the card in the
/// middle of the deck.
type Detail = u8;
/// The smallest pictures, for cards far from the middle.
pub const COARSEST: Detail = 2;
pub const NO_PICTURE: Detail = Detail::MAX;

pub enum Loaded {
    Picture(Shot),
    Icon(usize, Picture),
    Title(usize, Picture),
}

/// Loads the pictures. The cards near the chosen one are as sharp as the screen,
/// and the others are smaller to save memory. Dropping it ends the threads.
pub struct Loader {
    pub loaded: Receiver<Loaded>,
    queue: Arc<Queue>,
}

struct Queue {
    pictures: Mutex<Pictures>,
    changed: Condvar,
}

struct Pictures {
    /// The size of a picture without a reduction, which is that of its card.
    sizes: Vec<(u32, u32)>,
    /// The nearest cards first.
    order: Vec<usize>,
    wanted: Vec<Detail>,
    /// What was loaded and not made smaller since.
    here: Vec<Detail>,
    /// The best that each window can give. This is less than wanted after it gave
    /// no picture, so it is not asked for the same again.
    best: Vec<Detail>,
    closed: bool,
}

impl Queue {
    fn pictures(&self) -> MutexGuard<'_, Pictures> {
        self.pictures.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Pictures {
    /// Decides again how sharp each picture has to be.
    fn choose(&mut self, chosen: usize, forward: bool) {
        self.order = nearest_first(self.sizes.len(), chosen, forward);
        self.wanted = details(&self.sizes, &self.order);
        for (here, &wanted) in self.here.iter_mut().zip(&self.wanted) {
            // The renderer makes the pictures smaller that need less detail now.
            if *here != NO_PICTURE {
                *here = (*here).max(wanted);
            }
        }
    }

    /// The next picture to load. The chosen card comes first. Then every card
    /// gets a picture before any other gets a better one.
    fn next(&self) -> Option<usize> {
        let missing = |&&i: &&usize| self.here[i] > self.possible(i);
        let first = self.order.first().filter(missing);
        first
            .or_else(|| {
                let empty = |i: &&usize| missing(i) && self.here[**i] == NO_PICTURE;
                self.order.iter().find(empty)
            })
            .or_else(|| self.order.iter().find(missing))
            .copied()
    }

    fn possible(&self, index: usize) -> Detail {
        self.wanted[index].max(self.best[index])
    }

    /// A window gave no picture. Its card keeps the one that it had `before`, or
    /// gets the one `kept` from an earlier use, or stays without.
    fn failed(&mut self, index: usize, before: Detail, kept: bool) {
        let has = if kept { COARSEST } else { before };
        self.best[index] = has;
        // It may have been made smaller or dropped since the window was asked.
        self.here[index] = self.here[index].max(has);
    }
}

/// Gives the nearest cards as much detail as the memory allows.
fn details(sizes: &[(u32, u32)], order: &[usize]) -> Vec<Detail> {
    let cost = |index: usize, detail: Detail| {
        let (w, h) = reduced(sizes[index], detail);
        w * h
    };
    let mut wanted = vec![NO_PICTURE; sizes.len()];
    let shown = &order[..order.len().min(MAX_PICTURES)];
    let least: u32 = shown.iter().map(|&i| cost(i, COARSEST)).sum();
    let mut left = TOTAL_PIXELS.saturating_sub(least);
    for &index in shown {
        let more = |detail| cost(index, detail) - cost(index, COARSEST);
        let detail = (0..COARSEST).find(|&detail| more(detail) <= left);
        let detail = detail.unwrap_or(COARSEST);
        left -= more(detail);
        wanted[index] = detail;
    }
    wanted
}

fn reduced((w, h): (u32, u32), detail: Detail) -> (u32, u32) {
    ((w >> detail).max(1), (h >> detail).max(1))
}

/// The size of the sharpest picture for a card.
pub fn picture_size((w, h): (f32, f32)) -> (u32, u32) {
    let scale = (MOST_PIXELS as f32 / (w * h).max(1.0)).sqrt().min(1.0);
    let side = |length: f32| ((length * scale).round() as u32).max(1);
    (side(w), side(h))
}

impl Loader {
    /// Starts to load everything, the nearest cards first. `sizes` are those of
    /// the cards in the middle of the deck. `has_first` says that the first card
    /// has its sharpest picture. `saved` are from an earlier use, for windows that
    /// give no picture now.
    pub fn start(
        saved: Vec<Option<Texture>>,
        windows: &[Window],
        sizes: Vec<(u32, u32)>,
        has_first: bool,
        screen: u32,
        scale: f32,
        overlay: isize,
    ) -> Self {
        let mut pictures = Pictures {
            here: vec![NO_PICTURE; sizes.len()],
            best: vec![0; sizes.len()],
            sizes,
            order: Vec::new(),
            wanted: Vec::new(),
            closed: false,
        };
        if has_first {
            pictures.here[0] = 0;
        }
        pictures.choose(0, true);
        let order = pictures.order.clone();
        let queue = Arc::new(Queue {
            pictures: Mutex::new(pictures),
            changed: Condvar::new(),
        });

        // A bounded channel and a single picture at a time keep the peak low.
        let (sender, loaded) = mpsc::sync_channel(1);
        let (all, next) = (windows.to_vec(), queue.clone());
        let picture_sender = sender.clone();
        let _ = thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || load_pictures(&all[..], saved, &next, &picture_sender, overlay));

        let windows: Vec<_> = order.iter().map(|&i| (i, windows[i].clone())).collect();
        let _ = thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                for (index, window) in windows {
                    let icon = open::icon(&window, (ICON * scale) as u32);
                    let title = title::draw(&window.title, icon.as_ref(), screen, scale);
                    let icon = icon.map(|icon| Loaded::Icon(index, icon));
                    for loaded in [Some(Loaded::Title(index, title)), icon] {
                        if let Some(loaded) = loaded
                            && sender.send(loaded).is_err()
                        {
                            return;
                        }
                        wake(overlay);
                    }
                }
            });
        Self { loaded, queue }
    }

    /// Another card was chosen. `forward` is the direction of the finger.
    /// Returns how much detail each picture may keep.
    pub fn choose(&self, chosen: usize, forward: bool) -> Vec<Detail> {
        let mut pictures = self.queue.pictures();
        pictures.choose(chosen, forward);
        self.queue.changed.notify_one();
        pictures.wanted.clone()
    }

    /// How much detail a picture may keep. It can be less than when it was asked
    /// for.
    pub fn wanted(&self, index: usize) -> Detail {
        self.queue.pictures().wanted[index]
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.queue.pictures().closed = true;
        self.queue.changed.notify_one();
    }
}

/// Where the pictures come from, so that tests need no windows.
trait Source {
    fn picture(&self, index: usize, size: (u32, u32), detail: Detail) -> Option<Texture>;
    fn can_capture(&self, index: usize) -> bool;
}

impl Source for [Window] {
    fn picture(&self, index: usize, size: (u32, u32), detail: Detail) -> Option<Texture> {
        open::picture(&self[index], size, |w, h, pixels| {
            Texture::new((w, h), pixels, detail)
        })
        .flatten()
    }

    fn can_capture(&self, index: usize) -> bool {
        open::can_capture(self[index].handle)
    }
}

fn load_pictures(
    windows: &(impl Source + ?Sized),
    mut saved: Vec<Option<Texture>>,
    queue: &Queue,
    sender: &SyncSender<Loaded>,
    overlay: isize,
) {
    let mut pictures = queue.pictures();
    while !pictures.closed {
        let Some(index) = pictures.next() else {
            let woken = queue.changed.wait(pictures);
            pictures = woken.unwrap_or_else(|e| e.into_inner());
            continue;
        };
        let detail = pictures.possible(index);
        let size = reduced(pictures.sizes[index], detail);
        // It counts from now on, so a change while it loads is not missed.
        let before = std::mem::replace(&mut pictures.here[index], detail);
        drop(pictures);
        let mut taken = Some(Instant::now());
        let mut loaded = windows.picture(index, size, detail);
        let failed = loaded.is_none();
        if !failed {
            // From now on the kept one is older than what the card has shown.
            saved[index] = None;
        } else if before == NO_PICTURE && windows.can_capture(index) {
            taken = None;
            loaded = saved[index].clone();
        }
        let kept = failed && loaded.is_some();
        if let Some(picture) = loaded {
            let shot = Shot {
                index,
                taken,
                picture,
            };
            if sender.send(Loaded::Picture(shot)).is_err() {
                return;
            }
            wake(overlay);
        }
        pictures = queue.pictures();
        if failed {
            pictures.failed(index, before, kept);
        }
    }
}

/// The chosen card, then the ones beside it, and so on. Of two that are equally
/// near, the one that the finger moves to comes first.
fn nearest_first(count: usize, chosen: usize, forward: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|&index| {
        let after = (index + count - chosen) % count;
        let before = (count - after) % count;
        (after.min(before), (after < before) != forward)
    });
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: (u32, u32) = (1178, 662);

    fn pictures(count: usize) -> Pictures {
        let mut pictures = Pictures {
            sizes: vec![CARD; count],
            order: Vec::new(),
            wanted: Vec::new(),
            here: vec![NO_PICTURE; count],
            best: vec![0; count],
            closed: false,
        };
        pictures.choose(0, true);
        pictures
    }

    #[test]
    fn the_cards_beside_the_chosen_one_are_loaded_next() {
        assert_eq!(nearest_first(0, 0, true), []);
        assert_eq!(nearest_first(1, 0, true), [0]);
        assert_eq!(nearest_first(5, 0, true), [0, 1, 4, 2, 3]);
        assert_eq!(nearest_first(5, 0, false), [0, 4, 1, 3, 2]);
        assert_eq!(nearest_first(6, 4, true), [4, 5, 3, 0, 2, 1]);
    }

    #[test]
    fn the_chosen_card_is_sharp_and_the_memory_is_bounded() {
        let sizes = [CARD, (1766, 993), (700, 1200), (1, 1)];
        for size in sizes.map(|(w, h)| picture_size((w as f32, h as f32))) {
            for count in [1, 2, 4, 12, 30] {
                let sizes = vec![size; count];
                for chosen in [0, count - 1] {
                    let wanted = details(&sizes, &nearest_first(count, chosen, true));
                    assert_eq!(wanted[chosen], 0, "{size:?} {count}");
                    let pixels = |&detail: &Detail| {
                        let (w, h) = reduced(size, detail);
                        w * h
                    };
                    let shown = wanted.iter().filter(|&&detail| detail != NO_PICTURE);
                    assert_eq!(shown.clone().count(), count.min(MAX_PICTURES));
                    assert!(shown.map(pixels).sum::<u32>() <= TOTAL_PIXELS);
                }
            }
        }
        // A card on a 1440p screen gets every pixel.
        assert_eq!(picture_size((1178.0, 662.0)), CARD);
    }

    #[test]
    fn a_newly_chosen_card_is_loaded_before_the_rest() {
        let mut all = pictures(12);
        assert_eq!(all.next(), Some(0));
        all.here[0] = 0;
        assert_eq!(all.next(), Some(1));
        for index in 0..12 {
            all.here[index] = all.wanted[index];
        }
        assert_eq!(all.next(), None);

        all.choose(6, true);
        assert_eq!(all.next(), Some(6));
        // The first card gave its detail away and has to be loaded again later.
        assert_eq!(all.here[0], COARSEST);
        // The loader notes what it loads before it asks the window.
        all.here[6] = all.wanted[6];
        all.failed(6, COARSEST, false);
        assert_eq!(all.next(), Some(7));
    }

    /// Windows that give pictures up to some detail, or none.
    struct Fake {
        gives: Vec<Option<Detail>>,
        allows: bool,
        asked: Mutex<Vec<(usize, Detail)>>,
    }

    impl Source for Fake {
        fn picture(&self, index: usize, _: (u32, u32), detail: Detail) -> Option<Texture> {
            self.asked.lock().unwrap().push((index, detail));
            let gives = self.gives[index].is_some_and(|best| best <= detail);
            gives.then(|| texture(2, detail))
        }

        fn can_capture(&self, _: usize) -> bool {
            self.allows
        }
    }

    fn texture(side: u32, detail: Detail) -> Texture {
        let pixels = vec![0; (side * side) as usize];
        Texture::new((side, side), &pixels, detail).unwrap()
    }

    #[derive(Debug, PartialEq)]
    struct Outcome {
        /// The cards that got a picture, each with whether it has a time.
        came: Vec<(usize, bool)>,
        asked: Vec<(usize, Detail)>,
        /// What the loader believes is there.
        here: Vec<Detail>,
    }

    /// Loads until nothing is left to do.
    fn load(fake: Fake, saved: Vec<Option<Texture>>, pictures: Pictures) -> Outcome {
        let queue = Queue {
            pictures: Mutex::new(pictures),
            changed: Condvar::new(),
        };
        let (sender, loaded) = mpsc::sync_channel(100);
        thread::scope(|scope| {
            scope.spawn(|| load_pictures(&fake, saved, &queue, &sender, 0));
            let limit = Instant::now() + std::time::Duration::from_secs(5);
            // Endless retries fill the channel, and then this gives up.
            while queue.pictures().next().is_some() && Instant::now() < limit {
                thread::yield_now();
            }
            thread::sleep(std::time::Duration::from_millis(20));
            queue.pictures().closed = true;
            queue.changed.notify_one();
            let came = loaded.try_iter().filter_map(|loaded| match loaded {
                Loaded::Picture(shot) => Some((shot.index, shot.taken.is_some())),
                _ => None,
            });
            let came = came.collect();
            drop(loaded);
            let here = queue.pictures().here.clone();
            let asked = fake.asked.lock().unwrap().clone();
            Outcome { came, asked, here }
        })
    }

    #[test]
    fn a_kept_picture_fills_an_empty_card_once_and_has_no_time() {
        let fake = |allows| Fake {
            gives: vec![None],
            allows,
            asked: Mutex::default(),
        };
        let saved = || vec![Some(texture(2, COARSEST))];
        let Outcome { came, asked, here } = load(fake(true), saved(), pictures(1));
        assert_eq!(came, [(0, false)]);
        assert_eq!(asked, [(0, 0)], "it was asked again");
        assert_eq!(here, [COARSEST], "it counts as sharper than it is");

        // The window blocks capture now.
        let Outcome { came, asked, here } = load(fake(false), saved(), pictures(1));
        assert_eq!(came, []);
        assert_eq!((asked, here), (vec![(0, 0)], vec![NO_PICTURE]));
    }

    #[test]
    fn a_card_keeps_its_coarse_picture_if_a_sharper_one_fails() {
        let mut all = pictures(12);
        all.choose(6, true);
        // The windows give only the smallest pictures. All cards have one, and
        // the first ones should get sharper.
        all.here = vec![COARSEST; 12];
        let wanted = all.wanted.iter().filter(|&&wanted| wanted < COARSEST);
        let sharper = wanted.count();
        assert!(sharper > 0);
        let fake = Fake {
            gives: vec![Some(COARSEST); 12],
            allows: true,
            asked: Mutex::default(),
        };
        let saved = vec![Some(texture(2, COARSEST)); 12];
        let Outcome { came, asked, here } = load(fake, saved, all);
        assert_eq!(came, [], "an older picture came");
        assert_eq!(asked.len(), sharper, "it was asked again");
        assert_eq!(here, [COARSEST; 12]);
    }

    #[test]
    fn a_card_that_came_near_again_is_loaded_as_sharp_as_it_can_be() {
        let mut all = pictures(1);
        all.here[0] = 0;
        all.failed(0, NO_PICTURE, true);
        assert_eq!((all.next(), all.here[0]), (None, COARSEST));
        // It was far away, so the renderer has dropped the picture.
        all.here[0] = NO_PICTURE;
        assert_eq!((all.next(), all.possible(0)), (Some(0), COARSEST));
        all.failed(0, NO_PICTURE, false);
        assert_eq!(all.next(), None);
    }

    #[test]
    fn a_card_that_lost_its_picture_during_a_failed_load_gets_one_again() {
        let mut all = pictures(40);
        all.here[0] = 0;
        // The user slides far away and back while a sharper picture loads.
        all.choose(20, true);
        assert_eq!(all.here[0], NO_PICTURE);
        all.choose(0, true);
        all.failed(0, COARSEST, false);
        assert_eq!((all.next(), all.possible(0)), (Some(0), COARSEST));
    }
}
