//! The process of View 2. The app starts it with pipes for its input and output,
//! and it ends when the app closes its input.

use std::collections::VecDeque;
use std::io;
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

use super::draw::Painter;
use super::show::{likely_screen, show};
use super::wire::{Ask, Say};
use crate::switcher::previews::{self, Shared};

/// Shows View 2 for the app instead of running it.
pub const ARGUMENT: &str = "live-switcher";

/// `3000,0` keeps the switcher on the screen that has this point.
pub fn run(options: &[String]) {
    let point = options.iter().find_map(|option| {
        let (x, y) = option.split_once(',')?;
        Some((x.parse().ok()?, y.parse().ok()?))
    });
    // Live frames come from WinRT.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let asks = listen();
    // Made ahead, so that the first gesture shows at once. It is most often on
    // the screen of the window in front.
    let mut painter = Painter::new(likely_screen(point))
        .inspect_err(|e| eprintln!("switcher: {e}"))
        .ok();
    let previews = Shared::default();
    let mut pending = VecDeque::new();
    let mut output = io::stdout();
    let mut say = |message: Say| {
        // Without the app there is nobody to tell.
        let _ = message.write(&mut output);
    };
    while let Some(ask) = pending.pop_front().or_else(|| asks.recv().ok()) {
        let Ask::Open { gesture, kept } = ask else {
            continue; // came just after the switcher closed
        };
        // The app holds the pictures, so only what it sent now counts.
        let mut store = previews::lock(&previews);
        store.clear();
        for kept in kept {
            store.keep(kept.window, Some(kept.owner), true, kept.picture);
        }
        drop(store);
        let shown = show(
            &mut painter,
            &asks,
            &mut pending,
            point,
            &previews,
            gesture,
            &mut say,
        );
        match shown {
            Ok(()) => {
                say(Say::Closed(gesture));
                if let Some(painter) = &painter {
                    painter.idle();
                }
            }
            Err(e) => {
                eprintln!("switcher: {e}");
                painter = None; // the graphics driver may have restarted
                say(Say::Failed(gesture));
            }
        }
    }
}

/// Reads what the app says on another thread, so the drawing never waits.
fn listen() -> Receiver<Ask> {
    let (send, asks) = channel();
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(Some(ask)) = Ask::read(&mut input) {
            if send.send(ask).is_err() {
                break;
            }
        }
    });
    asks
}
