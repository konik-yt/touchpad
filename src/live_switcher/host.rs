//! The app's side of View 2. A thread runs its process and passes it the slide,
//! and gives the slide to View 1 if View 2 cannot show it.
//!
//! View 2 has a process of its own because Direct3D and its driver keep tens of
//! megabytes after the device is released. Ending the process gives them back.

use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

use super::child::ARGUMENT;
use super::job::Job;
use super::route::{Effect, Input, One, Route};
use super::wire::{Ask, Kept, Say};
use crate::switcher::previews::{self, Previews, Shared};
use crate::switcher::{self, windows as open};

/// How often closed windows leave the kept pictures, while there are some.
const PRUNE: Duration = Duration::from_millis(500);
/// A process that was asked to end is ended if it is still there this long.
const GRACE: Duration = Duration::from_secs(2);

enum Note {
    Slide(Input),
    /// What a process said, and which one it was.
    Heard(u32, Say),
    Gone(u32),
    Stop,
}

/// Sends the slide to View 2. Dropping it ends the process, after View 2 has
/// brought a picked window forward.
pub struct Switcher {
    notes: Sender<Note>,
}

impl Switcher {
    /// `view_1` takes over when View 2 cannot. With a point, only the screen
    /// that has it is shown.
    pub fn start(view_1: switcher::Switcher, previews: Shared, point: Option<(i32, i32)>) -> Self {
        let (notes, inbox) = channel();
        let host = Host {
            program: program(),
            point,
            previews,
            view_1,
            notes: notes.clone(),
            process: None,
            started: 0,
        };
        thread::spawn(move || host.run(&inbox));
        Self { notes }
    }

    /// A finger landed where a slide could open the switcher.
    pub fn prepare(&self) {
        self.send(Input::Prepare);
    }

    pub fn begin(&self) {
        self.send(Input::Begin);
    }

    /// Moves by a number of cards. Positive goes to the next window.
    pub fn add(&self, cards: f32) {
        self.send(Input::Add(cards));
    }

    /// The finger lifted, so the chosen window comes to the front.
    pub fn end(&self) {
        self.send(Input::End);
    }

    pub fn cancel(&self) {
        self.send(Input::Cancel);
    }

    fn send(&self, input: Input) {
        let _ = self.notes.send(Note::Slide(input));
    }
}

impl Drop for Switcher {
    fn drop(&mut self) {
        let _ = self.notes.send(Note::Stop);
    }
}

/// The program that runs View 2. A test binary cannot, so tests use the app.
pub fn program() -> PathBuf {
    if !cfg!(test) {
        return std::env::current_exe().unwrap_or_default();
    }
    let built = concat!(env!("CARGO_MANIFEST_DIR"), r"\target\release\touchpad.exe");
    std::env::var_os("TOUCHPAD_EXE").map_or_else(|| built.into(), PathBuf::from)
}

struct Process {
    number: u32,
    child: Child,
    /// A thread writes these, so a process that stops reading cannot stop this one.
    input: Sender<Vec<u8>>,
}

struct Host {
    program: PathBuf,
    point: Option<(i32, i32)>,
    previews: Shared,
    view_1: switcher::Switcher,
    notes: Sender<Note>,
    process: Option<Process>,
    started: u32,
}

impl Host {
    fn run(mut self, inbox: &Receiver<Note>) {
        let mut route = Route::default();
        let mut left = false;
        while !route.ended() {
            let prune =
                (!previews::lock(&self.previews).is_empty()).then(|| Instant::now() + PRUNE);
            let input = match wait(inbox, route.deadline(), prune) {
                Ok(Note::Slide(input)) => input,
                Ok(Note::Heard(number, say)) => match say {
                    // The store was cleared, so nothing from View 2 goes in.
                    Say::Keep(_) if left => continue,
                    Say::Keep(kept) => {
                        let owner = open::owner(kept.window);
                        let capturable = open::can_capture(kept.window);
                        keep_taken(&mut previews::lock(&self.previews), kept, owner, capturable);
                        continue;
                    }
                    Say::Forget(window) => {
                        previews::lock(&self.previews).forget(window);
                        continue;
                    }
                    // What an ended process still had to say does not count.
                    _ if !self.runs(number) => continue,
                    Say::Shown(gesture) => Input::Shown(gesture),
                    Say::Failed(gesture) => Input::Failed(gesture),
                    Say::Closed(gesture) => Input::Closed(gesture),
                    Say::Picked { gesture, window } => Input::Picked(gesture, window),
                },
                Ok(Note::Gone(number)) => {
                    if !self.runs(number) {
                        continue;
                    }
                    self.kill();
                    Input::Gone
                }
                Err(RecvTimeoutError::Timeout) => {
                    previews::lock(&self.previews).prune(open::owner, open::can_capture);
                    Input::Tick
                }
                Ok(Note::Stop) => {
                    left = true;
                    previews::lock(&self.previews).clear();
                    Input::Stop
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let mut effects = route.on(input, Instant::now());
            while !effects.is_empty() {
                let mut more = Vec::new();
                for effect in effects {
                    if !self.carry_out(effect) {
                        more = route.on(Input::Gone, Instant::now());
                        break;
                    }
                }
                effects = more;
            }
        }
        self.kill();
    }

    /// Returns false if View 2 could not start.
    fn carry_out(&mut self, effect: Effect) -> bool {
        match effect {
            Effect::Start => return self.start(),
            Effect::Open(gesture) => {
                let kept = self.kept();
                self.tell(Ask::Open { gesture, kept });
            }
            Effect::Step(cards) => self.tell(Ask::Step(cards)),
            Effect::Pick => self.tell(Ask::Pick),
            Effect::Cancel => self.tell(Ask::Cancel),
            Effect::Quit => self.quit(),
            Effect::Kill => self.kill(),
            // Another thread, because Windows can take a moment.
            Effect::Activate(window) => {
                thread::spawn(move || {
                    if !open::activate(window) {
                        eprintln!("The chosen window did not come to the front.");
                    }
                });
            }
            Effect::One(One::Begin) => self.view_1.begin(),
            Effect::One(One::Add(cards)) => self.view_1.add(cards),
            Effect::One(One::End) => self.view_1.end(),
            Effect::One(One::Cancel) => self.view_1.cancel(),
        }
        true
    }

    fn runs(&self, number: u32) -> bool {
        self.process.as_ref().is_some_and(|p| p.number == number)
    }

    fn start(&mut self) -> bool {
        self.kill();
        self.started = self.started.wrapping_add(1);
        self.process = spawn(&self.program, self.point, self.started, &self.notes)
            .inspect_err(|e| eprintln!("View 2 could not start: {e}"))
            .ok();
        self.process.is_some()
    }

    fn tell(&self, ask: Ask) {
        if let Some(process) = &self.process {
            let _ = process.input.send(ask.bytes());
        }
    }

    fn kept(&self) -> Vec<Kept> {
        to_send(
            &mut previews::lock(&self.previews),
            open::owner,
            open::can_capture,
            |window| unsafe { IsIconic(HWND(window as _)) }.as_bool(),
        )
    }

    /// Closing its input is how the process learns to end.
    fn quit(&mut self) {
        if let Some(Process {
            mut child, input, ..
        }) = self.process.take()
        {
            drop(input);
            thread::spawn(move || {
                let until = Instant::now() + GRACE;
                while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                    thread::sleep(Duration::from_millis(50));
                }
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }

    fn kill(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }
}

/// Keeps a picture that View 2 took, if its window is still the one in it.
fn keep_taken(previews: &mut Previews, kept: Kept, owner: Option<(u32, u32)>, capturable: bool) {
    if owner == Some(kept.owner) {
        previews.keep(kept.window, owner, capturable, kept.picture);
    }
}

/// The kept pictures of minimized windows, which View 2 cannot take itself.
/// Closed windows and those that block capture leave the store first.
fn to_send(
    previews: &mut Previews,
    owner: impl Fn(isize) -> Option<(u32, u32)>,
    capturable: impl Fn(isize) -> bool,
    minimized: impl Fn(isize) -> bool,
) -> Vec<Kept> {
    previews.prune(owner, capturable);
    previews
        .all()
        .filter(|&(window, ..)| minimized(window))
        .map(|(window, owner, picture)| Kept {
            window,
            owner,
            picture: picture.clone(),
        })
        .collect()
}

/// The next note, or a timeout when `due` or `prune` has passed. A moving finger
/// sends a note every few milliseconds, so `due` is not left to a silent spell.
fn wait(
    inbox: &Receiver<Note>,
    due: Option<Instant>,
    prune: Option<Instant>,
) -> Result<Note, RecvTimeoutError> {
    let now = Instant::now();
    if due.is_some_and(|at| at <= now) {
        return Err(RecvTimeoutError::Timeout);
    }
    match [due, prune].into_iter().flatten().min() {
        Some(at) => inbox.recv_timeout(at.saturating_duration_since(now)),
        None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
    }
}

fn spawn(
    program: &PathBuf,
    point: Option<(i32, i32)>,
    number: u32,
    notes: &Sender<Note>,
) -> std::io::Result<Process> {
    let mut command = Command::new(program);
    command.arg(ARGUMENT);
    if let Some((x, y)) = point {
        command.arg(format!("{x},{y}"));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    tie(&child);
    let (Some(mut to), Some(from)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(std::io::ErrorKind::BrokenPipe.into());
    };
    let (input, messages) = channel::<Vec<u8>>();
    thread::spawn(move || {
        for message in messages {
            if to.write_all(&message).and_then(|()| to.flush()).is_err() {
                break;
            }
        }
    });
    let notes = notes.clone();
    thread::spawn(move || {
        let mut from = BufReader::new(from);
        while let Ok(Some(say)) = Say::read(&mut from) {
            if notes.send(Note::Heard(number, say)).is_err() {
                return;
            }
        }
        let _ = notes.send(Note::Gone(number));
    });
    Ok(Process {
        number,
        child,
        input,
    })
}

/// Ties a process to the life of the app. View 2 works without this, but a
/// process that hangs could then stay behind.
fn tie(child: &Child) {
    // One job for as long as the app runs, so it also holds a process that a
    // thread still waits for.
    static JOB: LazyLock<Option<Job>> = LazyLock::new(|| {
        Job::new()
            .inspect_err(|e| eprintln!("View 2 has no job object: {e}"))
            .ok()
    });
    if let Some(job) = &*JOB
        && let Err(e) = job.add(child)
    {
        eprintln!("View 2 could not be added to the job object: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::switcher::previews::Small;

    fn small() -> Small {
        Small {
            width: 1,
            height: 1,
            bgr: vec![1, 2, 3],
        }
    }

    #[test]
    fn a_picture_of_a_window_whose_handle_went_to_another_is_not_kept() {
        let mut previews = Previews::default();
        let taken = |window| Kept {
            window,
            owner: (12, 14),
            picture: small(),
        };
        keep_taken(&mut previews, taken(1), Some((12, 14)), true);
        // The window closed after its picture was taken, and Windows gave the
        // handle to another one.
        keep_taken(&mut previews, taken(2), Some((5, 6)), true);
        keep_taken(&mut previews, taken(3), None, true);
        let kept: Vec<_> = previews.all().map(|(window, ..)| window).collect();
        assert_eq!(kept, [1]);
    }

    #[test]
    fn a_window_that_blocks_capture_sends_no_picture_and_keeps_none() {
        let owner = Some((12, 14));
        let mut previews = Previews::default();
        for window in [1, 2, 3, 4] {
            previews.keep(window, owner, true, small());
        }
        // The second window blocks capture now, the third closed and another
        // got its handle, and only the fourth is not minimized.
        let owner_now = |window| if window == 3 { Some((5, 6)) } else { owner };
        let sent = |previews: &mut Previews, capturable: &dyn Fn(isize) -> bool| {
            to_send(previews, owner_now, capturable, |window| window != 4)
                .iter()
                .map(|kept| kept.window)
                .collect::<Vec<_>>()
        };
        assert_eq!(sent(&mut previews, &|window| window != 2), [1]);
        // With the protection switched off, the old picture does not come back.
        assert_eq!(sent(&mut previews, &|_| true), [1]);
        assert_eq!(previews.all().count(), 2);
    }

    #[test]
    fn a_moving_finger_does_not_put_off_the_time_limit() {
        let (notes, inbox) = channel();
        notes.send(Note::Slide(Input::Add(0.1))).unwrap();
        let passed = Some(Instant::now());
        assert!(matches!(
            wait(&inbox, passed, None),
            Err(RecvTimeoutError::Timeout)
        ));
        // Before it has passed, the note comes first.
        let later = Some(Instant::now() + Duration::from_secs(5));
        assert!(matches!(wait(&inbox, later, None), Ok(Note::Slide(_))));
    }
}
