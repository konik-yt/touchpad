//! Applies slides to a level such as volume, on a separate thread.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

use windows::core::Result;

/// A level that Windows controls, from 0.0 to 1.0.
pub trait Level {
    fn get(&mut self) -> Result<f64>;
    fn set(&mut self, level: f64) -> Result<()>;
}

/// Movement the worker has not applied yet.
#[derive(Default)]
struct Pending {
    begin: bool,
    delta: f64,
    since: Option<Instant>,
}

/// Sends slides to a worker thread, so a slow device never delays touch input.
/// Movement adds up while the device is busy, and the worker applies the total.
pub struct Slider {
    shared: Arc<(Mutex<Pending>, Condvar)>,
}

impl Slider {
    pub fn spawn<L: Level>(
        name: &'static str,
        open: impl FnOnce() -> Result<L> + Send + 'static,
    ) -> Self {
        let shared = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
        let worker = shared.clone();
        thread::spawn(move || match open() {
            Ok(device) => run(name, device, &worker),
            Err(e) => eprintln!("{name} is not available: {e}"),
        });
        Self { shared }
    }

    /// Starts a slide from the device's current level.
    pub fn begin(&self) {
        self.shared.0.lock().unwrap().begin = true;
        self.shared.1.notify_one();
    }

    pub fn add(&self, delta: f64, received: Instant) {
        let mut pending = self.shared.0.lock().unwrap();
        pending.delta += delta;
        pending.since.get_or_insert(received);
        self.shared.1.notify_one();
    }
}

fn run(name: &str, mut device: impl Level, shared: &(Mutex<Pending>, Condvar)) {
    let mut level = 0.0;
    loop {
        let pending = {
            let guard = shared.0.lock().unwrap();
            let mut guard = shared
                .1
                .wait_while(guard, |p| !p.begin && p.since.is_none())
                .unwrap();
            std::mem::take(&mut *guard)
        };
        match apply(&mut device, &mut level, &pending) {
            Ok(true) => {
                let ms = pending
                    .since
                    .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
                println!("{name} {:.0}% ({ms:.1} ms)", level * 100.0);
            }
            Ok(false) => {}
            Err(e) => eprintln!("{name} failed: {e}"),
        }
    }
}

/// Returns whether the level changed.
fn apply(device: &mut impl Level, level: &mut f64, pending: &Pending) -> Result<bool> {
    if pending.begin {
        *level = device.get()?;
    }
    let next = (*level + pending.delta).clamp(0.0, 1.0);
    if next == *level {
        return Ok(false);
    }
    device.set(next)?;
    *level = next;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(f64);

    impl Level for Fake {
        fn get(&mut self) -> Result<f64> {
            Ok(self.0)
        }
        fn set(&mut self, level: f64) -> Result<()> {
            self.0 = level;
            Ok(())
        }
    }

    fn movement(begin: bool, delta: f64) -> Pending {
        Pending {
            begin,
            delta,
            since: None,
        }
    }

    #[test]
    fn a_slide_continues_from_the_current_level() {
        let mut device = Fake(0.5);
        let mut level = 0.0;
        assert!(!apply(&mut device, &mut level, &movement(true, 0.0)).unwrap());
        assert_eq!(device.0, 0.5);
        assert!(apply(&mut device, &mut level, &movement(false, 0.25)).unwrap());
        assert_eq!(device.0, 0.75);
    }

    #[test]
    fn sliding_back_from_a_limit_responds_at_once() {
        let mut device = Fake(0.9);
        let mut level = 0.0;
        apply(&mut device, &mut level, &movement(true, 0.5)).unwrap();
        assert_eq!(device.0, 1.0);
        apply(&mut device, &mut level, &movement(false, -0.25)).unwrap();
        assert_eq!(device.0, 0.75);
    }
}
