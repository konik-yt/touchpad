//! Moves through the video or song that is playing, scaled to its length.
//!
//! Players share their length and position with Windows, which also shows them
//! in its media popup. For a player that does not, the arrow keys are used.
//! Also skips to the next or previous track.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use windows::Foundation::DateTime;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_LEFT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PREV_TRACK, VK_RIGHT,
};
use windows::core::{Error, Result};

use crate::actions::{STEP_MM, Steps};
use crate::{foreground, keys};

/// The shortest time between two jumps. A video that has to jump again before
/// it has drawn a frame would look frozen during the slide.
const JUMP_INTERVAL: Duration = Duration::from_millis(100);
/// The shortest time between two checks for a video that is still loading.
const RETRY_INTERVAL: Duration = Duration::from_millis(100);
/// Browsers share every video that plays with sound. If one shares nothing, the
/// video is still loading, and key presses would act on the page instead.
const BROWSERS: [&str; 9] = [
    "arc.exe",
    "brave.exe",
    "chrome.exe",
    "chromium.exe",
    "firefox.exe",
    "msedge.exe",
    "opera.exe",
    "vivaldi.exe",
    "zen.exe",
];
/// Live streams can report an endless length.
const LONGEST_SECONDS: f64 = 24.0 * 3600.0;
/// How long repeated seeks build on the last position asked for before
/// reading the player's reported position again.
const SEEK_MEMORY: Duration = Duration::from_secs(1);
/// Windows counts time in units of 100 nanoseconds.
const TICKS: f64 = 10_000_000.0;

enum Command {
    /// Holds the movement in millimetres that covers the whole video.
    Begin(f64),
    Move {
        mm: f64,
        /// Scales the movement through a video, but not the arrow keys, because
        /// one press per step is already fine control.
        video_speed: f64,
    },
    /// Goes to the next track if true, or the previous one.
    Skip(bool),
    /// Moves the playback position by this many seconds. Negative goes back.
    Seek(i64),
}

/// Sends slides to a worker thread, so a slow player never delays touch input.
pub struct Media {
    commands: Sender<Command>,
}

impl Media {
    /// `show` receives the position and the length in seconds. `no_track` runs
    /// if the player has no next track (true) or no previous one (false).
    pub fn spawn(
        show: impl Fn(f64, f64) + Send + 'static,
        no_track: impl Fn(bool) + Send + 'static,
    ) -> Self {
        let (commands, receiver) = mpsc::channel();
        thread::spawn(move || run(&receiver, show, no_track));
        Self { commands }
    }

    pub fn begin(&self, full_mm: f64) {
        let _ = self.commands.send(Command::Begin(full_mm));
    }

    pub fn add(&self, mm: f64, video_speed: f64) {
        let _ = self.commands.send(Command::Move { mm, video_speed });
    }

    pub fn seek_forward(&self, seconds: u32) {
        let _ = self.commands.send(Command::Seek(i64::from(seconds)));
    }

    pub fn seek_backward(&self, seconds: u32) {
        let _ = self.commands.send(Command::Seek(-i64::from(seconds)));
    }

    pub fn skip(&self, forward: bool) {
        let _ = self.commands.send(Command::Skip(forward));
    }
}

enum Target {
    Video(Video),
    /// A browser is in front and its video is still loading.
    Loading {
        full_mm: f64,
        checked: Instant,
    },
    Keys(Steps),
}

struct Video {
    session: Session,
    timeline: Timeline,
    full_mm: f64,
    /// Whether the player still has to jump to the position.
    waiting: bool,
    last_jump: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq)]
struct Track {
    source: String,
    start: f64,
    length: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct LastSeek {
    track: Track,
    position: f64,
    at: Instant,
}

fn run(commands: &Receiver<Command>, show: impl Fn(f64, f64), no_track: impl Fn(bool)) {
    if let Err(e) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
        eprintln!("Media controls are not available: {e}");
    }
    let mut manager = None;
    let mut last_seek = None;
    let mut target = Target::Keys(Steps::new(STEP_MM));
    loop {
        let command = match &target {
            Target::Video(video) if video.waiting => commands.recv_timeout(video.next_jump()),
            _ => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match command {
            Ok(Command::Seek(seconds)) => {
                // A jump that still waits would undo the seek.
                if let Target::Video(video) = &mut target {
                    video.jump();
                    last_seek = newest(last_seek, video.jumped());
                }
                if let Err(e) = seek(&mut manager, &mut last_seek, seconds, &show) {
                    let direction = if seconds >= 0 { "forward" } else { "backward" };
                    eprintln!("The player did not seek {direction}: {e}");
                }
            }
            Ok(Command::Begin(full_mm)) => {
                if let Target::Video(video) = &mut target {
                    video.jump();
                    last_seek = newest(last_seek, video.jumped());
                }
                // Kept, because a slide that never jumps leaves the player there.
                target = choose(&mut manager, full_mm, last_seek.as_ref(), &show);
            }
            Ok(Command::Move { mm, video_speed }) => match &mut target {
                // The slide takes over from here once the video has loaded.
                Target::Loading { full_mm, checked } => {
                    if checked.elapsed() >= RETRY_INTERVAL {
                        target = choose(&mut manager, *full_mm, None, &show);
                    }
                }
                Target::Video(video) => {
                    let timeline = &mut video.timeline;
                    video.waiting |= timeline.advance(mm * video_speed / video.full_mm);
                    show(timeline.position, timeline.length);
                }
                Target::Keys(steps) => {
                    let steps = steps.take(mm);
                    let key = if steps > 0 { VK_RIGHT } else { VK_LEFT };
                    for _ in 0..steps.abs() {
                        keys::press(&[key]);
                    }
                }
            },
            Ok(Command::Skip(forward)) => {
                last_seek = None;
                // A jump that still waits belongs to the track before.
                if let Target::Video(video) = &mut target {
                    video.jump();
                    // A seek in the next track must not build on it.
                    video.last_jump = None;
                }
                // Checked first, because the key can change the answer. The key
                // is always pressed, in case the player reports it wrongly.
                let offered = has_track(&mut manager, forward);
                keys::press(&[if forward {
                    VK_MEDIA_NEXT_TRACK
                } else {
                    VK_MEDIA_PREV_TRACK
                }]);
                if !offered {
                    no_track(forward);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Target::Video(video) = &mut target
            && video.next_jump().is_zero()
        {
            video.jump();
        }
    }
}

fn seek(
    manager: &mut Option<Manager>,
    last_seek: &mut Option<LastSeek>,
    seconds: i64,
    show: &impl Fn(f64, f64),
) -> Result<()> {
    let session = player(manager)?;
    let mut timeline = read(&session)?;
    let track = track(&session, &timeline);
    let now = Instant::now();
    timeline.position = seek_position(
        timeline.position,
        timeline.length,
        seconds as f64,
        last_seek.as_ref(),
        track.as_ref(),
        now,
    );
    session.TryChangePlaybackPositionAsync(timeline.ticks())?;
    *last_seek = track.map(|track| LastSeek {
        track,
        position: timeline.position,
        at: now,
    });
    show(timeline.position, timeline.length);
    Ok(())
}

/// The jump that a seek builds on. A slide's last jump counts if it came after
/// the last seek, because the player may not report it yet.
fn newest(seek: Option<LastSeek>, slide: Option<LastSeek>) -> Option<LastSeek> {
    match slide {
        Some(slide) if seek.as_ref().is_none_or(|seek| seek.at < slide.at) => Some(slide),
        _ => seek,
    }
}

/// What a player is playing, as far as a remembered position cares.
fn track(session: &Session, timeline: &Timeline) -> Option<Track> {
    session.SourceAppUserModelId().ok().map(|id| Track {
        source: id.to_string_lossy(),
        start: timeline.start,
        length: timeline.length,
    })
}

fn seek_position(
    reported: f64,
    length: f64,
    delta: f64,
    last: Option<&LastSeek>,
    track: Option<&Track>,
    now: Instant,
) -> f64 {
    let base = match (last, track) {
        (Some(last), Some(track))
            if last.track == *track && now.saturating_duration_since(last.at) <= SEEK_MEMORY =>
        {
            last.position
        }
        _ => reported,
    };
    (base + delta).clamp(0.0, length)
}

/// Picks what the slide controls. `last` is where the seek or slide before it
/// went.
fn choose(
    manager: &mut Option<Manager>,
    full_mm: f64,
    last: Option<&LastSeek>,
    show: &impl Fn(f64, f64),
) -> Target {
    let session = match player(manager) {
        Ok(session) => session,
        Err(_) if foreground::program().is_some_and(|p| is_browser(&p.name())) => {
            return Target::Loading {
                full_mm,
                checked: Instant::now(),
            };
        }
        Err(_) => return Target::Keys(Steps::new(STEP_MM)),
    };
    match read(&session) {
        Ok(mut timeline) => {
            let track = track(&session, &timeline);
            timeline.catch_up(last, track.as_ref(), Instant::now());
            show(timeline.position, timeline.length);
            Target::Video(Video {
                session,
                timeline,
                full_mm,
                waiting: false,
                last_jump: None,
            })
        }
        Err(e) => {
            println!("Using the arrow keys: {e}");
            Target::Keys(Steps::new(STEP_MM))
        }
    }
}

fn is_browser(program: &str) -> bool {
    BROWSERS.iter().any(|b| b.eq_ignore_ascii_case(program))
}

impl Video {
    /// How long to wait before the player may jump again.
    fn next_jump(&self) -> Duration {
        self.last_jump.map_or(Duration::ZERO, |last| {
            JUMP_INTERVAL.saturating_sub(last.elapsed())
        })
    }

    /// Where the slide sent the player last.
    fn jumped(&self) -> Option<LastSeek> {
        let at = self.last_jump?;
        Some(LastSeek {
            track: track(&self.session, &self.timeline)?,
            position: self.timeline.position,
            at,
        })
    }

    fn jump(&mut self) {
        if !self.waiting {
            return;
        }
        self.waiting = false;
        self.last_jump = Some(Instant::now());
        // The answer is not awaited, because a player can take long to give it.
        let ticks = self.timeline.ticks();
        if let Err(e) = self.session.TryChangePlaybackPositionAsync(ticks) {
            eprintln!("The player did not jump: {e}");
        }
    }
}

/// Whether the player that receives the media keys has a next or previous
/// track. A player that shares nothing with Windows gets the benefit of the
/// doubt, unless a browser is in front.
fn has_track(manager: &mut Option<Manager>, forward: bool) -> bool {
    let Ok(manager) = connect(manager) else {
        return true;
    };
    let Ok(session) = manager.GetCurrentSession() else {
        return !foreground::program().is_some_and(|p| is_browser(&p.name()));
    };
    session
        .GetPlaybackInfo()
        .and_then(|info| info.Controls())
        .and_then(|controls| {
            if forward {
                controls.IsNextEnabled()
            } else {
                controls.IsPreviousEnabled()
            }
        })
        .unwrap_or(true)
}

fn connect(manager: &mut Option<Manager>) -> Result<&Manager> {
    Ok(match manager {
        Some(manager) => manager,
        None => manager.insert(Manager::RequestAsync()?.join()?),
    })
}

/// Finds the player to control. Fails if no player is open.
fn player(manager: &mut Option<Manager>) -> Result<Session> {
    let manager = connect(manager)?;
    let current = manager.GetCurrentSession()?;
    // Windows can still point at a paused player while another one plays.
    if is_playing(&current) {
        return Ok(current);
    }
    let playing = manager.GetSessions()?.into_iter().find(is_playing);
    Ok(playing.unwrap_or(current))
}

fn is_playing(session: &Session) -> bool {
    session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .is_ok_and(|status| status == Status::Playing)
}

/// Where a player is, in seconds.
#[derive(Debug, PartialEq)]
struct Timeline {
    start: f64,
    length: f64,
    /// Counted from the start.
    position: f64,
}

impl Timeline {
    fn ticks(&self) -> i64 {
        ((self.start + self.position) * TICKS) as i64
    }

    /// Returns `None` if there is no length to scale a slide to.
    fn new(start: f64, end: f64, position: f64) -> Option<Self> {
        let length = end - start;
        (length > 0.0 && length < LONGEST_SECONDS).then(|| Self {
            start,
            length,
            position: (position - start).clamp(0.0, length),
        })
    }

    /// Moves to where a recent seek or slide went, which the player may not
    /// report yet.
    fn catch_up(&mut self, last: Option<&LastSeek>, track: Option<&Track>, now: Instant) {
        self.position = seek_position(self.position, self.length, 0.0, last, track, now);
    }

    /// Moves by a share of the length. Returns whether the position changed.
    fn advance(&mut self, share: f64) -> bool {
        let next = (self.position + share * self.length).clamp(0.0, self.length);
        let changed = next != self.position;
        self.position = next;
        changed
    }
}

fn read(session: &Session) -> Result<Timeline> {
    let info = session.GetPlaybackInfo()?;
    if !info.Controls()?.IsPlaybackPositionEnabled()? {
        return Err(Error::new(E_NOTIMPL, "the player does not allow jumps"));
    }
    let timeline = session.GetTimelineProperties()?;
    let seconds = |ticks: i64| ticks as f64 / TICKS;
    let mut position = seconds(timeline.Position()?.duration);
    if info.PlaybackStatus()? == Status::Playing {
        // Players report the position only now and then.
        let age = DateTime::now()
            .checked_duration_since(timeline.LastUpdatedTime()?)
            .map_or(0.0, |age| seconds(age.duration));
        let rate = info.PlaybackRate().and_then(|r| r.Value()).unwrap_or(1.0);
        position += age.max(0.0) * rate;
    }
    Timeline::new(
        seconds(timeline.StartTime()?.duration),
        seconds(timeline.EndTime()?.duration),
        position,
    )
    .ok_or_else(|| Error::new(E_NOTIMPL, "the player reports no length"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slide_is_scaled_to_the_length() {
        let mut timeline = Timeline::new(0.0, 600.0, 60.0).unwrap();
        assert!(timeline.advance(0.5));
        assert_eq!(timeline.position, 360.0);
        assert!(timeline.advance(2.0));
        assert_eq!(timeline.position, 600.0);
        assert!(!timeline.advance(0.1));
        // Sliding back from the end responds at once.
        assert!(timeline.advance(-0.25));
        assert_eq!(timeline.position, 450.0);
    }

    /// Slides through a playing video of exactly 10 minutes. Run it with `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a playing video"]
    fn a_playing_video_follows_the_slide() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
        let mut manager = None;
        let begin = Instant::now();
        let session = player(&mut manager).unwrap();
        let length = read(&session).unwrap().length;
        println!("first search {:?}", begin.elapsed());
        // Keeps the test away from a video that someone is watching.
        assert!(is_playing(&session), "play a video first");
        assert_eq!(length, 600.0, "the test needs a 10 minute video");
        let begin = Instant::now();
        player(&mut manager).unwrap();
        println!("next search {:?}", begin.elapsed());

        let media = Media::spawn(|_, _| {}, |_| {});
        // Two slides in a row, so the second starts from a fresh jump.
        for mm in [0.25, 0.25, -0.25] {
            let from = read(&session).unwrap().position;
            media.begin(100.0);
            for _ in 0..50 {
                media.add(mm, 1.0);
                thread::sleep(Duration::from_millis(8));
            }
            thread::sleep(Duration::from_millis(300));
            let to = read(&session).unwrap();
            let expected = from + mm * 0.5 * to.length;
            println!(
                "{from:.1} s to {:.1} s, expected {expected:.1} s",
                to.position
            );
            assert!((to.position - expected).abs() < 2.0);
        }
    }

    /// Prints what the open player offers. It presses nothing.
    #[test]
    #[ignore = "needs an open player"]
    fn track_lookup() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
        let mut manager = None;
        let session = connect(&mut manager).and_then(|m| m.GetCurrentSession());
        let name = session.and_then(|s| s.SourceAppUserModelId());
        println!("player: {name:?}");
        for forward in [true, false] {
            let begin = Instant::now();
            let offered = has_track(&mut manager, forward);
            println!("forward {forward}: {offered}, {:?}", begin.elapsed());
        }
    }

    #[test]
    fn quick_repeated_seeks_add_up_and_clamp() {
        let track = Track {
            source: "player.exe".into(),
            start: 0.0,
            length: 100.0,
        };
        let other_source = Track {
            source: "browser.exe".into(),
            ..track.clone()
        };
        let other_length = Track {
            length: 200.0,
            ..track.clone()
        };
        let start = Instant::now();

        let first = seek_position(30.0, track.length, 10.0, None, Some(&track), start);
        assert_eq!(first, 40.0);
        let last = LastSeek {
            track: track.clone(),
            position: first,
            at: start,
        };

        // A slow player still reports 30 s, so the second quick seek builds on 40 s.
        let soon = start + Duration::from_millis(300);
        assert_eq!(
            seek_position(30.0, track.length, 10.0, Some(&last), Some(&track), soon),
            50.0
        );
        assert_eq!(
            seek_position(30.0, track.length, -5.0, Some(&last), Some(&track), soon),
            35.0
        );

        // After the memory window, the reported position is used again.
        let later = start + SEEK_MEMORY + Duration::from_millis(1);
        assert_eq!(
            seek_position(52.0, track.length, 10.0, Some(&last), Some(&track), later),
            62.0
        );

        // A changed session or track ignores the old target.
        for changed in [&other_source, &other_length] {
            assert_eq!(
                seek_position(5.0, changed.length, 10.0, Some(&last), Some(changed), soon),
                15.0
            );
        }
        assert_eq!(
            seek_position(5.0, track.length, 10.0, Some(&last), None, soon),
            15.0
        );

        // Both ends clamp.
        assert_eq!(
            seek_position(30.0, track.length, 80.0, Some(&last), Some(&track), soon),
            100.0
        );
        let at_start = LastSeek {
            track: track.clone(),
            position: 4.0,
            at: start,
        };
        assert_eq!(
            seek_position(
                30.0,
                track.length,
                -10.0,
                Some(&at_start),
                Some(&track),
                soon
            ),
            0.0
        );
    }

    #[test]
    fn a_seek_starts_where_the_slide_ended() {
        let track = Track {
            source: "player.exe".into(),
            start: 0.0,
            length: 100.0,
        };
        let start = Instant::now();
        let jump = |position, ms| {
            Some(LastSeek {
                track: track.clone(),
                position,
                at: start + Duration::from_millis(ms),
            })
        };
        let (seek, slide) = (jump(40.0, 0), jump(70.0, 500));
        let now = start + Duration::from_millis(600);

        // The player still reports 30 s, although the slide ended at 70 s.
        for before in [None, seek] {
            let last = newest(before, slide.clone());
            let to = seek_position(30.0, 100.0, 10.0, last.as_ref(), Some(&track), now);
            assert_eq!(to, 80.0);
        }
        // A seek after the slide counts, not the slide before it.
        assert_eq!(newest(jump(80.0, 600), slide.clone()), jump(80.0, 600));
        assert_eq!(newest(jump(40.0, 0), None), jump(40.0, 0));
    }

    #[test]
    fn a_slide_starts_where_the_last_seek_or_slide_went() {
        let track = Track {
            source: "player.exe".into(),
            start: 0.0,
            length: 100.0,
        };
        let other = Track {
            source: "browser.exe".into(),
            ..track.clone()
        };
        let start = Instant::now();
        let jump = |position, ms| {
            Some(LastSeek {
                track: track.clone(),
                position,
                at: start + Duration::from_millis(ms),
            })
        };
        // The player still reports 30 s.
        let begins = |last: Option<LastSeek>, track: &Track, ms| {
            let mut timeline = Timeline::new(0.0, 100.0, 30.0).unwrap();
            let now = start + Duration::from_millis(ms);
            timeline.catch_up(last.as_ref(), Some(track), now);
            timeline.position
        };
        // After a seek, after a slide, and after a slide that followed a seek.
        assert_eq!(begins(newest(jump(40.0, 0), None), &track, 300), 40.0);
        assert_eq!(begins(newest(None, jump(70.0, 0)), &track, 300), 70.0);
        let both = newest(jump(40.0, 0), jump(70.0, 200));
        assert_eq!(begins(both, &track, 300), 70.0);
        // Long after it, or on another track, the reported position counts.
        assert_eq!(begins(jump(40.0, 0), &track, 1001), 30.0);
        assert_eq!(begins(jump(40.0, 0), &other, 300), 30.0);
        assert_eq!(begins(None, &track, 300), 30.0);
    }

    #[test]
    fn a_player_without_a_usable_length_is_refused() {
        assert_eq!(Timeline::new(0.0, 0.0, 0.0), None);
        assert_eq!(Timeline::new(0.0, 1e11, 5.0), None);
    }
}
