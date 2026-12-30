//! Decides which touches are taps, and which clicks belong to them. This module
//! makes no Windows calls, and time is passed in.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::config::Gesture;
use crate::gesture::{Contact, Corner, Edge, Spot};
use crate::touchpad::Touches;

const DOUBLE: Duration = Duration::from_millis(350);
pub const TAP: Duration = Duration::from_millis(250);
/// It stays closer than this to where it landed, in millimetres.
pub const MOVE_MM: f64 = 2.0;
/// How far from an edge a tap can land, in millimetres.
pub const ZONE_MM: f64 = 12.0;
/// A click this long after the lift can still come from the tap.
const CLICK_WAIT: Duration = Duration::from_millis(150);
/// Windows can hold a tap's click until the next finger lands. A click this soon
/// after a landing belongs to the touch before.
const LANDING: Duration = Duration::from_millis(30);
/// A release that did not come is forgotten this long after the pad is empty.
const GIVE_UP: Duration = Duration::from_millis(500);
/// A touch without a report for this long is over, although its lift was never
/// reported. A finger on the pad sends one every few milliseconds.
const SILENCE: Duration = Duration::from_millis(500);
/// Windows releases the button of a tap's click up to this long after the lift.
/// A finger that lands before that keeps it down until it lifts.
const HELD_CLICK: Duration = Duration::from_millis(250);
/// A finger that lands sooner than this after a key is probably a palm or thumb
/// of someone who types, so it makes no tap.
const TYPING: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

/// The place that a finger landing at this point taps. A corner wins over the
/// edges, so it never falls to one of them.
#[cfg(test)]
pub fn spot_at(x: f64, y: f64, width: f64, height: f64) -> Option<Spot> {
    spot_with_widths(x, y, width, height, [12; 4])
}

fn spot_with_widths(x: f64, y: f64, width: f64, height: f64, widths: [u8; 4]) -> Option<Spot> {
    let (left, right) = (x <= ZONE_MM, width - x <= ZONE_MM);
    let (top, bottom) = (y <= ZONE_MM, height - y <= ZONE_MM);
    let row = if top { 0 } else { 2 };
    let corner = match (
        x <= f64::from(widths[row]) && x <= width / 2.0,
        width - x <= f64::from(widths[row + 1]) && x > width / 2.0,
        top,
        bottom,
    ) {
        (true, _, true, _) => Corner::TopLeft,
        (_, true, true, _) => Corner::TopRight,
        (true, _, _, true) => Corner::BottomLeft,
        (_, true, _, true) => Corner::BottomRight,
        (_, _, true, _) => return Some(Spot::Edge(Edge::Top)),
        (_, _, _, true) => return Some(Spot::Edge(Edge::Bottom)),
        _ if left => return Some(Spot::Edge(Edge::Left)),
        _ if right => return Some(Spot::Edge(Edge::Right)),
        _ => return None,
    };
    Some(Spot::Corner(corner))
}

/// The touch on the pad, from the first contact until the pad is empty.
struct Touch {
    began: Instant,
    /// Whether it landed while Windows may still hold the click before.
    soon_after: bool,
    /// Set while the touch can still be a tap.
    candidate: Option<Candidate>,
    /// Whether the pad was pressed at any time during it.
    pressed: bool,
}

#[derive(Clone, Copy)]
struct Candidate {
    /// The finger where it landed.
    landed: Contact,
    move_limit: f64,
    spot: Spot,
    /// Its click was blocked before the lift, so its action has to run.
    claimed: Option<Button>,
    hold: bool,
    hold_only: bool,
    double: bool,
}

/// The last touch, if it was a tap.
#[derive(Clone, Copy)]
struct Tap {
    spot: Spot,
    replay: bool,
    lifted: Instant,
    /// Whether a press was blocked for its own click.
    claimed: Option<Button>,
    /// How many presses are still to be blocked: its own, and those of the
    /// taps just before it that have not arrived yet.
    clicks: u8,
}

#[derive(Debug, PartialEq)]
pub enum Single {
    Action(Spot),
    Click(Button),
}

impl Touch {
    /// Takes away the candidate if this report shows that the touch is no tap.
    fn follow(&mut self, touches: &Touches, now: Instant, blocked: bool) {
        let Some(candidate) = self.candidate else {
            return;
        };
        let spoiled = self.pressed || touches.palm || touches.fingers.len() > 1;
        let strayed = match touches.fingers[..] {
            [finger] => {
                let (dx, dy) = (finger.x - candidate.landed.x, finger.y - candidate.landed.y);
                finger.id != candidate.landed.id || dx.hypot(dy) >= candidate.move_limit
            }
            _ => false,
        };
        let late = !candidate.hold && now.duration_since(self.began) >= TAP;
        // A blocked click has to be made up for, so only a press, a second finger
        // or a palm take the tap away after that.
        if (strayed || blocked) && candidate.claimed.is_some() {
            // A claimed tap still needs its action, but it can no longer become a hold.
            self.candidate = Some(Candidate {
                hold: false,
                ..candidate
            });
        }
        let cancelled = (strayed || blocked) && candidate.claimed.is_none();
        if spoiled || cancelled || (late && candidate.claimed.is_none()) {
            self.candidate = None;
        }
    }

    /// Whether it can still be a tap at this time.
    fn is_candidate(&self, now: Instant) -> bool {
        self.candidate.is_some_and(|c| {
            !c.hold_only && (c.claimed.is_some() || now.duration_since(self.began) < TAP)
        })
    }
}

/// Follows the touches of the pads and the mouse buttons.
#[derive(Default)]
pub struct Taps {
    touch: Option<Touch>,
    last: Option<Tap>,
    pending: Option<Tap>,
    ready: VecDeque<Single>,
    pub double_only: [bool; 4],
    pub widths: [u8; 4],
    pub hold_tenths: [u8; 4],
    pub holds: [bool; 4],
    pub hold_only: [bool; 4],
    pub doubles: [bool; 4],
    pub gesture: Gesture,

    /// How many releases belong to blocked presses, for each button.
    owed: [u8; 2],
    /// When the last report came.
    reported: Option<Instant>,
    /// When the pad last became empty.
    emptied: Option<Instant>,
    /// When a key last went down or up.
    typed: Option<Instant>,
}

impl Taps {
    pub const fn new() -> Self {
        Self {
            touch: None,
            last: None,
            pending: None,
            ready: VecDeque::new(),
            double_only: [false; 4],
            widths: [12; 4],
            hold_tenths: [30; 4],
            holds: [false; 4],
            hold_only: [false; 4],
            doubles: [false; 4],
            gesture: Gesture::Tap,

            owed: [0; 2],
            reported: None,
            emptied: None,
            typed: None,
        }
    }

    /// Forgets every touch, for when touch data stops. The user may still type.
    /// A tap that waits for its pair is over too, so it has to run now, or its
    /// blocked click is lost.
    pub fn reset(&mut self) {
        self.finish_single();
        *self = Self {
            ready: std::mem::take(&mut self.ready),
            widths: self.widths,
            hold_tenths: self.hold_tenths,
            doubles: self.doubles,
            double_only: self.double_only,
            holds: self.holds,
            hold_only: self.hold_only,
            typed: self.typed,
            ..Self::new()
        };
    }

    /// Call when a key of a real keyboard goes down or up. The touch on the pad
    /// loses its tap at once, because its click can arrive before the next report.
    pub fn on_key(&mut self, now: Instant) {
        self.typed = Some(now);
        self.finish_single();
        if let Some(touch) = &mut self.touch {
            // A blocked click has to be made up for, as in `follow`.
            touch.candidate = touch
                .candidate
                .filter(|c| c.claimed.is_some())
                .map(|c| Candidate { hold: false, ..c });
        }
    }

    fn is_typing(&self, now: Instant) -> bool {
        let since = self.typed.map(|at| now.duration_since(at));
        since.is_some_and(|time| time < TYPING)
    }

    /// Call for every report. `action_at` says whether a tap at a spot has an
    /// action, and is asked once, when a finger lands. `blocked` leaves the
    /// touch alone for as long as it lasts. Returns the spot whose action has
    /// to run.
    pub fn update(
        &mut self,
        touches: &Touches,
        now: Instant,
        blocked: bool,
        (width, height): (f64, f64),
        action_at: impl FnOnce(Spot) -> bool,
    ) -> Option<Spot> {
        self.gesture = Gesture::Tap;
        let silent = self.reported.map(|at| now.duration_since(at));
        if self.touch.is_some() && silent.is_some_and(|time| time >= SILENCE) {
            self.reset();
        }
        self.reported = Some(now);
        self.give_up(now);
        if touches.fingers.is_empty() && !touches.palm {
            return self.lift(touches.pressed, now, blocked);
        }
        if let Some(touch) = &mut self.touch {
            touch.pressed |= touches.pressed;
            touch.follow(touches, now, blocked);
            if touch.candidate.is_none() {
                self.finish_single();
            }
            return self.check_hold(now);
        }
        let blocked = blocked || self.is_typing(now);
        let candidate = match touches.fingers[..] {
            [landed] if !touches.palm && !touches.pressed && !blocked => {
                spot_with_widths(landed.x, landed.y, width, height, self.widths)
                    .filter(|&spot| action_at(spot))
                    .map(|spot| Candidate {
                        landed,
                        // At the rim the reported contact center can shift inward
                        // as more of the fingertip lands on the sensor.
                        move_limit: if matches!(spot, Spot::Corner(_))
                            && (landed.x.min(width - landed.x) <= MOVE_MM
                                || landed.y.min(height - landed.y) <= MOVE_MM)
                        {
                            4.0
                        } else {
                            MOVE_MM
                        },
                        spot,
                        claimed: None,
                        hold_only: matches!(spot, Spot::Corner(c) if self.hold_only[c as usize]),
                        hold: matches!(spot, Spot::Corner(c) if self.holds[c as usize]),
                        double: matches!(spot, Spot::Corner(c) if self.doubles[c as usize]),
                    })
            }
            _ => None,
        };
        if let Some(pending) = self.pending
            && !candidate.is_some_and(|c| c.double && c.spot == pending.spot)
        {
            self.finish_single();
        }
        self.touch = Some(Touch {
            began: now,
            soon_after: self.is_soon_after(now),
            candidate,
            pressed: touches.pressed,
        });
        None
    }

    /// The pad is empty now.
    fn lift(&mut self, pressed: bool, now: Instant, blocked: bool) -> Option<Spot> {
        let touch = self.touch.take()?;
        self.emptied = Some(now);
        let tap = touch.candidate.filter(|c| {
            let in_time = now.duration_since(touch.began) < TAP && !blocked;
            !c.hold_only && !pressed && (c.claimed.is_some() || in_time)
        });
        // After a fast double tap, the click of the first tap can arrive only
        // now.
        let before = self
            .last
            .filter(|t| now.duration_since(t.lifted) <= CLICK_WAIT)
            .map_or(0, |t| t.clicks);
        self.last = tap.map(|c| Tap {
            spot: c.spot,
            replay: false,
            lifted: now,
            claimed: c.claimed,
            clicks: before.saturating_add(u8::from(c.claimed.is_none())),
        });
        let Some(tap) = tap else {
            self.finish_single();
            return None;
        };
        let Spot::Corner(corner) = tap.spot else {
            return Some(tap.spot);
        };
        if !tap.double {
            return Some(tap.spot);
        }
        if self
            .pending
            .is_some_and(|first| now.duration_since(first.lifted) <= DOUBLE)
        {
            self.pending = None;
            self.gesture = Gesture::DoubleTap;
            return Some(tap.spot);
        }
        self.finish_single();
        self.pending = self.last.map(|last| Tap {
            replay: self.double_only[corner as usize],
            ..last
        });
        None
    }

    fn check_hold(&mut self, now: Instant) -> Option<Spot> {
        let touch = self.touch.as_mut()?;
        let candidate = touch.candidate?;
        let Spot::Corner(corner) = candidate.spot else {
            return None;
        };
        let duration = Duration::from_millis(u64::from(self.hold_tenths[corner as usize]) * 100);
        if candidate.hold && now.duration_since(touch.began) >= duration {
            touch.candidate = None;
            self.gesture = Gesture::Hold;
            self.finish_single();
            return Some(candidate.spot);
        }
        None
    }

    /// Whether the touch on the pad has a blocked click, which its lift makes up
    /// for.
    pub fn holds_click(&self) -> bool {
        let candidate = self.touch.as_ref().and_then(|t| t.candidate);
        candidate.is_some_and(|c| c.claimed.is_some())
    }

    /// A slide owns this touch, even inside the larger rim tolerance.
    pub fn slide_started(&mut self) {
        self.finish_single();
        let candidate = self.touch.as_mut().and_then(|t| t.candidate.take());
        // With no tap to replace it, a click blocked for this touch is given back.
        if let Some(button) = candidate.and_then(|c| c.claimed) {
            self.ready.push_back(Single::Click(button));
        }
    }

    fn finish_single(&mut self) {
        let Some(tap) = self.pending.take() else {
            return;
        };
        if !tap.replay {
            self.ready.push_back(Single::Action(tap.spot));
        } else if let Some(button) = tap.claimed {
            self.ready.push_back(Single::Click(button));
        } else if let Some(last) = &mut self.last
            && last.lifted == tap.lifted
        {
            // Its click arriving after an early interruption must pass through.
            // Those of the taps before it are still blocked.
            last.clicks = last.clicks.saturating_sub(1);
        }
    }

    /// The next tap that is over and has to run. It ends the wait of a tap that
    /// can get no pair at `now`, or of any waiting tap without it. Without
    /// `clicks`, a click stays queued until it can be replayed.
    pub fn pending_single(&mut self, now: Option<Instant>, clicks: bool) -> Option<Single> {
        if self
            .pending
            .is_some_and(|tap| now.is_none_or(|now| now.duration_since(tap.lifted) > DOUBLE))
        {
            self.finish_single();
        }
        let runs = |single: &Single| clicks || !matches!(single, Single::Click(_));
        let at = self.ready.iter().position(runs)?;
        self.ready.remove(at)
    }

    /// Whether a button that is down now may be held by the click of the touch
    /// before, instead of by the user. Ask before `update`.
    pub fn may_hold_click(&self, now: Instant) -> bool {
        match &self.touch {
            Some(touch) => touch.soon_after,
            None => self.is_soon_after(now),
        }
    }

    fn is_soon_after(&self, now: Instant) -> bool {
        let empty_for = self.emptied.map(|at| now.duration_since(at));
        empty_for.is_some_and(|time| time < HELD_CLICK)
    }

    /// Whether to keep a button press from Windows. Call from the hook.
    pub fn on_press(&mut self, button: Button, now: Instant) -> bool {
        self.give_up(now);
        let emptied = self.emptied;
        let block = match &mut self.touch {
            // The click of the touch before arrives within `CLICK_WAIT`. After
            // that, even a finger that just landed made this one.
            Some(touch)
                if touch.pressed
                    || now.duration_since(touch.began) >= LANDING
                    || emptied.is_none_or(|at| touch.began.duration_since(at) > CLICK_WAIT) =>
            {
                self.claim_touch(button, now)
            }
            // An empty pad, or a finger that just landed.
            _ => self.claim_last(button, now),
        };
        let owed = &mut self.owed[button as usize];
        // A press that passes must get its release, or the button stays down.
        *owed = if block { owed.saturating_add(1) } else { 0 };
        block
    }

    /// Takes a press that arrived while the finger on the pad can still be a tap.
    fn claim_touch(&mut self, button: Button, now: Instant) -> bool {
        if !self.touch.as_ref().is_some_and(|t| t.is_candidate(now)) {
            return false;
        }
        // Clicks come in the order of their taps, so a tap before that still
        // waits gets this one.
        if self.claim_last(button, now) {
            return true;
        }
        match self.touch.as_mut().and_then(|t| t.candidate.as_mut()) {
            Some(candidate) if candidate.claimed.is_none() => {
                candidate.claimed = Some(button);
                true
            }
            _ => false,
        }
    }

    /// Takes a press for the tap before, but only one for each tap.
    fn claim_last(&mut self, button: Button, now: Instant) -> bool {
        match &mut self.last {
            Some(tap) if tap.clicks > 0 && now.duration_since(tap.lifted) <= CLICK_WAIT => {
                tap.clicks -= 1;
                // Clicks come in the order of their taps, so only the last one
                // is the waiting tap's own.
                if tap.clicks == 0
                    && let Some(pending) = &mut self.pending
                    && pending.lifted == tap.lifted
                {
                    pending.claimed = Some(button);
                }
                true
            }
            _ => false,
        }
    }

    /// Whether to keep a button release from Windows.
    pub fn on_release(&mut self, button: Button) -> bool {
        let owed = &mut self.owed[button as usize];
        let block = *owed > 0;
        *owed = owed.saturating_sub(1);
        block
    }

    /// Whether the hook has to be installed.
    pub fn needs_hook(&self, now: Instant) -> bool {
        let candidate = self.touch.as_ref().is_some_and(|t| t.is_candidate(now));
        let tap = self
            .last
            .as_ref()
            .is_some_and(|t| now.duration_since(t.lifted) <= CLICK_WAIT);
        let release = self.owed != [0; 2] && !self.is_given_up(now);
        candidate || tap || release || self.pending.is_some() || !self.ready.is_empty()
    }

    fn is_given_up(&self, now: Instant) -> bool {
        let empty_for = self.emptied.map(|at| now.duration_since(at));
        self.touch.is_none() && empty_for.is_some_and(|time| time >= GIVE_UP)
    }

    fn give_up(&mut self, now: Instant) {
        if self.is_given_up(now) {
            self.owed = [0; 2];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f64, f64) = (117.0, 72.0);
    /// A place in the left edge zone, away from the corners.
    const LEFT: (f64, f64) = (3.0, 36.0);
    const MIDDLE: (f64, f64) = (58.0, 36.0);
    const LEFT_EDGE: Option<Spot> = Some(Spot::Edge(Edge::Left));

    /// Made-up touches on one pad. Times are in milliseconds since the start.
    struct Run {
        taps: Taps,
        start: Instant,
        /// The places that have an action.
        on: fn(Spot) -> bool,
    }

    impl Run {
        fn new() -> Self {
            Self {
                taps: Taps::new(),
                start: Instant::now(),
                on: |_| true,
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        fn report(&mut self, ms: u64, touches: Touches, blocked: bool) -> Option<Spot> {
            let (now, on) = (self.at(ms), self.on);
            self.taps.update(&touches, now, blocked, SIZE, on)
        }

        /// One finger on the pad.
        fn finger(&mut self, ms: u64, (x, y): (f64, f64)) -> Option<Spot> {
            self.report(ms, fingers(&[(1, x, y)]), false)
        }

        fn lift(&mut self, ms: u64) -> Option<Spot> {
            self.report(ms, Touches::default(), false)
        }

        /// A finger that lands and lifts 100 ms later.
        fn tap(&mut self, ms: u64, place: (f64, f64)) -> Option<Spot> {
            assert_eq!(self.finger(ms, place), None);
            self.lift(ms + 100)
        }

        fn key(&mut self, ms: u64) {
            let now = self.at(ms);
            self.taps.on_key(now);
        }

        fn press(&mut self, ms: u64) -> bool {
            let now = self.at(ms);
            self.taps.on_press(Button::Left, now)
        }

        fn release(&mut self) -> bool {
            self.taps.on_release(Button::Left)
        }

        fn needs_hook(&self, ms: u64) -> bool {
            self.taps.needs_hook(self.at(ms))
        }

        fn may_hold_click(&self, ms: u64) -> bool {
            self.taps.may_hold_click(self.at(ms))
        }
    }

    fn fingers(list: &[(u32, f64, f64)]) -> Touches {
        Touches {
            fingers: list
                .iter()
                .map(|&(id, x, y)| Contact { id, x, y })
                .collect(),
            ..Default::default()
        }
    }

    fn with_palm(list: &[(u32, f64, f64)]) -> Touches {
        Touches {
            palm: true,
            ..fingers(list)
        }
    }

    fn pressing(list: &[(u32, f64, f64)]) -> Touches {
        Touches {
            pressed: true,
            ..fingers(list)
        }
    }

    #[test]
    fn a_spot_is_within_12_mm_of_the_edges() {
        let at = |x, y| spot_at(x, y, SIZE.0, SIZE.1);
        let corner = |c| Some(Spot::Corner(c));
        let edge = |e| Some(Spot::Edge(e));
        assert_eq!(at(12.0, 12.0), corner(Corner::TopLeft));
        assert_eq!(at(105.0, 12.0), corner(Corner::TopRight));
        assert_eq!(at(12.0, 60.0), corner(Corner::BottomLeft));
        assert_eq!(at(105.0, 60.0), corner(Corner::BottomRight));
        assert_eq!(at(0.0, 0.0), corner(Corner::TopLeft));
        assert_eq!(at(117.0, 72.0), corner(Corner::BottomRight));
        // Just outside a corner is one edge or the other.
        assert_eq!(at(12.1, 12.0), edge(Edge::Top));
        assert_eq!(at(12.0, 12.1), edge(Edge::Left));
        assert_eq!(at(104.9, 3.0), edge(Edge::Top));
        assert_eq!(at(110.0, 59.9), edge(Edge::Right));
        assert_eq!(at(50.0, 60.0), edge(Edge::Bottom));
        assert_eq!(at(50.0, 59.9), None);
        assert_eq!(at(12.1, 12.1), None);
        assert_eq!(at(58.0, 36.0), None);
    }

    #[test]
    fn a_tap_at_an_edge_or_a_corner_runs_when_the_finger_lifts() {
        let mut run = Run::new();
        assert_eq!(run.tap(0, LEFT), LEFT_EDGE);
        assert_eq!(run.lift(150), None);
        assert_eq!(
            run.tap(1000, (110.0, 5.0)),
            Some(Spot::Corner(Corner::TopRight))
        );
        assert_eq!(run.tap(2000, MIDDLE), None);
    }

    #[test]
    fn a_tap_lifts_within_250_ms() {
        for (lift, spot) in [(249, LEFT_EDGE), (250, None), (900, None)] {
            let mut run = Run::new();
            run.finger(0, LEFT);
            assert_eq!(run.lift(lift), spot, "{lift}");
        }
        // Once late, it stays late, whatever the reports say.
        let mut run = Run::new();
        run.finger(0, LEFT);
        run.finger(250, LEFT);
        assert_eq!(run.lift(100), None);
    }

    #[test]
    fn a_tap_moves_less_than_2_mm() {
        for (dx, dy, spot) in [
            (1.9, 0.0, LEFT_EDGE),
            (2.0, 0.0, None),
            (0.0, -1.9, LEFT_EDGE),
            (0.0, -2.0, None),
            (1.2, 1.5, LEFT_EDGE),
            (1.2, 1.6, None),
        ] {
            let mut run = Run::new();
            run.finger(0, LEFT);
            run.finger(10, (LEFT.0 + dx, LEFT.1 + dy));
            assert_eq!(run.lift(20), spot, "{dx} {dy}");
        }
        // Coming back does not make it a tap again.
        let mut run = Run::new();
        run.finger(0, LEFT);
        run.finger(10, (LEFT.0 + 3.0, LEFT.1));
        run.finger(20, LEFT);
        assert_eq!(run.lift(30), None);
    }

    #[test]
    fn a_corner_that_is_off_never_falls_to_an_edge() {
        let mut run = Run::new();
        run.on = |spot| spot != Spot::Corner(Corner::TopRight);
        assert_eq!(run.tap(0, (110.0, 5.0)), None);
        assert!(!run.press(101));
        assert!(!run.needs_hook(101));
        // The edges beside it still work.
        assert_eq!(run.tap(1000, (110.0, 30.0)), Some(Spot::Edge(Edge::Right)));
        assert_eq!(run.tap(2000, (80.0, 5.0)), Some(Spot::Edge(Edge::Top)));
    }

    #[test]
    fn a_palm_makes_it_no_tap() {
        let (x, y) = LEFT;
        // Before the finger. The finger that stays is no tap either.
        let mut run = Run::new();
        run.report(0, with_palm(&[]), false);
        run.report(10, with_palm(&[(1, x, y)]), false);
        run.finger(20, LEFT);
        assert_eq!(run.lift(30), None);
        // During the touch, which also covers a finger that turns into a palm.
        for touches in [with_palm(&[(1, x, y)]), with_palm(&[])] {
            let mut run = Run::new();
            run.finger(0, LEFT);
            run.report(10, touches, false);
            run.finger(20, LEFT);
            assert_eq!(run.lift(30), None);
        }
        // After it. The touch ends only when the palm lifts too.
        let mut run = Run::new();
        run.finger(0, LEFT);
        run.report(10, with_palm(&[(1, x, y)]), false);
        run.report(20, with_palm(&[]), false);
        assert_eq!(run.lift(30), None);
        assert!(!run.needs_hook(30));
    }

    #[test]
    fn a_second_finger_a_press_or_a_blocked_touch_makes_it_no_tap() {
        let (x, y) = LEFT;
        for touches in [
            fingers(&[(1, x, y), (2, 60.0, 30.0)]),
            // Another finger took its place between two reports.
            fingers(&[(2, x, y)]),
            pressing(&[(1, x, y)]),
        ] {
            let mut run = Run::new();
            run.finger(0, LEFT);
            run.report(10, touches, false);
            run.finger(20, LEFT);
            assert_eq!(run.lift(30), None);
        }
        // Two fingers that land together, or a pad that is pressed already.
        for touches in [
            fingers(&[(1, x, y), (2, 60.0, 30.0)]),
            pressing(&[(1, x, y)]),
        ] {
            let mut run = Run::new();
            run.report(0, touches, false);
            run.finger(10, LEFT);
            assert_eq!(run.lift(20), None);
        }
        // Pause, a program with gestures off or a held button, at any time.
        for at in [0, 10, 20] {
            let mut run = Run::new();
            run.report(0, fingers(&[(1, x, y)]), at == 0);
            run.report(10, fingers(&[(1, x, y)]), at == 10);
            assert_eq!(run.report(20, Touches::default(), at == 20), None, "{at}");
            assert!(!run.press(21));
        }
    }

    #[test]
    fn a_finger_that_lands_within_500_ms_of_a_key_makes_no_tap() {
        for (landing, spot) in [(0, None), (499, None), (500, LEFT_EDGE)] {
            let mut run = Run::new();
            run.key(1000);
            assert_eq!(run.tap(1000 + landing, LEFT), spot, "{landing}");
        }
        // The last key counts, not the first.
        let mut run = Run::new();
        run.key(0);
        run.key(400);
        assert_eq!(run.tap(600, LEFT), None);
    }

    #[test]
    fn a_key_during_a_touch_makes_it_no_tap() {
        let mut run = Run::new();
        run.finger(0, LEFT);
        run.key(50);
        // Its click passes even if no report came since the key.
        assert!(!run.needs_hook(51));
        assert!(!run.press(51));
        assert!(!run.release());
        run.finger(60, LEFT);
        assert_eq!(run.lift(100), None);
    }

    #[test]
    fn the_click_of_a_tap_right_after_a_key_passes() {
        let mut run = Run::new();
        run.key(0);
        run.finger(100, LEFT);
        assert!(!run.needs_hook(100));
        assert_eq!(run.lift(200), None);
        assert!(!run.needs_hook(201));
        assert!(!run.press(210));
        assert!(!run.release());
    }

    #[test]
    fn a_key_spoils_only_the_touch_near_it() {
        let mut run = Run::new();
        run.key(0);
        assert_eq!(run.tap(300, LEFT), None);
        assert_eq!(run.tap(600, LEFT), LEFT_EDGE);
        assert!(run.press(710));
        assert!(run.release());
        // A key after the lift leaves the click of that tap blocked.
        assert_eq!(run.tap(2000, LEFT), LEFT_EDGE);
        run.key(2105);
        assert!(run.press(2110));
        assert!(run.release());
    }

    #[test]
    fn a_blocked_click_keeps_its_tap_when_a_key_goes_down() {
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(run.press(90));
        run.key(95);
        assert_eq!(run.lift(100), LEFT_EDGE);
        assert!(run.release());
    }

    #[test]
    fn a_key_is_remembered_when_touches_are_forgotten() {
        let mut run = Run::new();
        run.finger(0, MIDDLE);
        run.key(900);
        // The lift was never reported, so this landing forgets the old touch.
        assert_eq!(run.tap(1000, LEFT), None);
        run.key(2000);
        run.taps.reset();
        assert_eq!(run.tap(2100, LEFT), None);
    }

    #[test]
    fn a_blocked_touch_never_asks_about_its_spot() {
        let mut taps = Taps::new();
        let now = Instant::now();
        let finger = fingers(&[(1, LEFT.0, LEFT.1)]);
        taps.update(&finger, now, true, SIZE, |_| unreachable!("blocked"));
        taps.update(&finger, now, false, SIZE, |_| unreachable!("asked once"));
    }

    #[test]
    fn the_click_after_a_tap_is_blocked_with_its_release() {
        for after in [100, 100 + 77, 100 + 150] {
            let mut run = Run::new();
            run.tap(0, LEFT);
            assert!(run.press(after), "{after}");
            assert!(run.release(), "{after}");
        }
        // Too late to come from the tap.
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(!run.press(251));
        assert!(!run.release());
    }

    #[test]
    fn one_press_is_blocked_for_each_tap() {
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(run.press(110));
        assert!(run.release());
        assert!(!run.press(120));
        assert!(!run.release());
    }

    /// A real click between a blocked press and its release must not lose its
    /// own release, or the button would stay down.
    #[test]
    fn a_press_that_passes_gets_its_release() {
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(run.press(101));
        assert!(!run.press(130));
        assert!(!run.release());
        assert!(!run.release());
        // Two blocked presses still have two blocked releases.
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(run.press(101));
        run.finger(120, LEFT);
        assert!(run.press(200));
        assert!(run.release());
        assert!(run.release());
        assert!(!run.release());
    }

    #[test]
    fn a_very_short_tap_blocks_a_click_just_before_its_lift() {
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(run.press(9));
        assert_eq!(run.lift(10), LEFT_EDGE);
        assert!(run.release());
        // The click can still come from a touch that lifted a moment ago.
        for (since, blocked) in [(150, false), (151, true)] {
            let mut run = Run::new();
            run.tap(0, MIDDLE);
            run.finger(100 + since, LEFT);
            assert_eq!(run.press(100 + since + 9), blocked, "{since}");
        }
    }

    /// The report of a lift can be lost, for example when the laptop sleeps.
    #[test]
    fn a_touch_without_reports_is_forgotten() {
        let mut run = Run::new();
        run.finger(0, MIDDLE);
        assert_eq!(run.tap(5000, LEFT), LEFT_EDGE);
        // A blocked click from before runs nothing later.
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(run.press(90));
        assert_eq!(run.tap(5000, MIDDLE), None);
        assert!(!run.release());
    }

    #[test]
    fn a_click_without_a_tap_passes() {
        let mut run = Run::new();
        assert!(!run.press(0));
        assert!(!run.release());
        run.tap(100, MIDDLE);
        assert!(!run.press(201));
        assert!(!run.release());
        // A release without a press is never blocked.
        run.tap(1000, LEFT);
        assert!(!run.release());
    }

    #[test]
    fn a_right_click_is_blocked_with_its_own_release() {
        let mut run = Run::new();
        run.tap(0, LEFT);
        let now = run.at(110);
        assert!(run.taps.on_press(Button::Right, now));
        assert!(!run.taps.on_release(Button::Left));
        assert!(run.taps.on_release(Button::Right));
        assert!(!run.taps.on_release(Button::Right));
    }

    #[test]
    fn a_slide_cancels_the_rim_tap_and_hold() {
        use crate::gesture::{Event, Recognizer, Strips};
        let mut run = Run::new();
        run.taps.holds[0] = true;
        run.taps.hold_tenths[0] = 5;
        let mut slide = Recognizer::new(
            SIZE.0,
            SIZE.1,
            Strips {
                left: Some(8.0),
                ..Strips::default()
            },
        );
        for (ms, y) in [(0, 1.0), (50, 4.0)] {
            let report = fingers(&[(1, 1.0, y)]);
            if let Some(Event::Started(Edge::Left)) = slide.update(&report.fingers, false) {
                run.taps.slide_started();
            }
            assert_eq!(run.report(ms, report, false), None);
        }
        assert!(!run.press(90));
        assert_eq!(run.lift(100), None);
        run.finger(200, (1.0, 1.0));
        run.taps.slide_started();
        for ms in [250, 450, 700] {
            assert_eq!(run.finger(ms, (1.0, 4.0)), None);
        }
        assert_eq!(run.lift(750), None);
    }

    #[test]
    fn a_slide_gives_back_the_click_blocked_for_its_touch() {
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(run.press(90));
        run.taps.slide_started();
        let click = Some(Single::Click(Button::Left));
        assert_eq!(run.taps.pending_single(None, true), click);
        assert_eq!(run.taps.pending_single(None, true), None);
        assert!(run.release());
        assert_eq!(run.lift(200), None);
        assert!(!run.press(210));
        // A click of the tap before, which ran its action, stays blocked.
        let mut run = Run::new();
        run.tap(0, LEFT);
        run.finger(120, LEFT);
        assert!(run.press(155));
        run.taps.slide_started();
        assert_eq!(run.taps.pending_single(None, true), None);
    }

    #[test]
    fn double_only_restores_one_blocked_click_and_consumes_a_pair() {
        for (button, ms) in [(Button::Left, 90), (Button::Right, 101)] {
            let mut run = Run::new();
            run.taps.doubles[0] = true;
            run.taps.double_only[0] = true;
            let p = (3.0, 3.0);
            run.finger(0, p);
            if ms > 100 {
                run.lift(100);
            }
            assert!(run.taps.on_press(button, run.at(ms)));
            assert!(run.taps.on_release(button));
            if ms < 100 {
                run.lift(100);
            }
            assert_eq!(run.taps.pending_single(Some(run.at(450)), true), None);
            assert_eq!(
                run.taps.pending_single(Some(run.at(451)), true),
                Some(Single::Click(button))
            );
            assert_eq!(run.taps.pending_single(None, true), None);
            assert_eq!(run.tap(600, p), None);
            assert!(run.press(701));
            assert!(run.release());
            assert_eq!(run.tap(800, p), Some(Spot::Corner(Corner::TopLeft)));
            assert!(run.press(901));
            assert!(run.release());
            assert_eq!(run.taps.gesture, Gesture::DoubleTap);
            assert_eq!(run.taps.pending_single(None, true), None);
            run.tap(1000, p);
            assert_eq!(run.taps.pending_single(None, true), None);
        }
    }

    #[test]
    fn a_key_finishes_a_waiting_single_and_movement_preserves_a_claimed_tap() {
        let mut run = Run::new();
        let p = (3.0, 3.0);
        let corner = Spot::Corner(Corner::TopLeft);
        run.taps.doubles[0] = true;
        run.tap(0, p);
        assert!(run.press(101));
        run.key(120);
        assert_eq!(
            run.taps.pending_single(Some(run.at(121)), true),
            Some(Single::Action(corner))
        );
        assert!(run.release());
        run.taps.doubles[0] = false;
        run.taps.holds[0] = true;
        run.finger(700, p);
        assert!(run.press(770));
        run.finger(790, (5.0, 3.0));
        assert_eq!(run.lift(800), Some(corner));
        assert!(run.release());
    }

    #[test]
    fn narrow_corners_leave_the_horizontal_edges_available() {
        for (x, y, edge) in [(8.0, 1.0, Edge::Top), (109.0, 71.0, Edge::Bottom)] {
            assert_eq!(
                spot_with_widths(x, y, SIZE.0, SIZE.1, [6; 4]),
                Some(Spot::Edge(edge))
            );
        }
    }

    #[test]
    fn an_intervening_touch_breaks_the_pair_inside_the_double_window() {
        for middle in [LEFT, MIDDLE, (114.0, 3.0)] {
            let mut run = Run::new();
            run.taps.doubles = [true; 4];
            let p = (3.0, 3.0);
            run.tap(0, p);
            run.tap(120, middle);
            assert_eq!(run.tap(240, p), None);
            assert_eq!(
                run.taps.pending_single(Some(run.at(340)), true),
                Some(Single::Action(Spot::Corner(Corner::TopLeft)))
            );
        }
    }

    #[test]
    fn double_tap_requires_a_matching_corner_and_consumes_the_pair() {
        let mut run = Run::new();
        run.taps.doubles = [true; 4];
        let corner = (3.0, 3.0);
        assert_eq!(run.tap(0, corner), None);
        assert!(run.press(101));
        assert!(run.release());
        assert_eq!(run.tap(200, corner), Some(Spot::Corner(Corner::TopLeft)));
        assert!(run.press(301));
        assert!(run.release());
        assert_eq!(run.tap(400, corner), None);
        assert_eq!(run.tap(600, (114.0, 3.0)), None);
        assert_eq!(run.tap(1000, (114.0, 3.0)), None);
        assert_eq!(run.tap(1200, LEFT), LEFT_EDGE);
        assert_eq!(run.tap(1400, (114.0, 3.0)), None);
    }

    #[test]
    fn corner_gestures_are_exclusive_and_use_the_configured_width() {
        let mut run = Run::new();
        run.taps.widths[0] = 24;
        run.taps.doubles[0] = true;
        run.taps.holds[0] = true;
        let point = (20.0, 3.0);
        let corner = Some(Spot::Corner(Corner::TopLeft));
        assert_eq!(run.tap(0, point), None);
        assert_eq!(run.taps.pending_single(Some(run.at(450)), true), None);
        assert_eq!(
            run.taps.pending_single(Some(run.at(451)), true),
            corner.map(Single::Action)
        );
        assert_eq!(run.tap(600, point), None);
        assert_eq!(run.tap(800, point), corner);
        assert_eq!(run.taps.gesture, Gesture::DoubleTap);
        assert_eq!(run.taps.pending_single(Some(run.at(1300)), true), None);
        for ms in (1400..4400).step_by(100) {
            assert_eq!(run.finger(ms, point), None);
        }
        assert_eq!(run.finger(4400, point), corner);
        assert_eq!(run.taps.gesture, Gesture::Hold);
        assert_eq!(run.finger(4500, point), None);
        assert_eq!(run.lift(4600), None);
    }

    #[test]
    fn rim_taps_allow_a_small_inward_shift_at_all_four_corners() {
        for (x, y, corner) in [
            (0.0, 0.0, Corner::TopLeft),
            (117.0, 0.0, Corner::TopRight),
            (0.0, 72.0, Corner::BottomLeft),
            (117.0, 72.0, Corner::BottomRight),
        ] {
            let mut run = Run::new();
            run.finger(0, (x, y));
            run.finger(
                30,
                (
                    x + if x == 0.0 { 2.5 } else { -2.5 },
                    y + if y == 0.0 { 2.0 } else { -2.0 },
                ),
            );
            assert_eq!(run.lift(90), Some(Spot::Corner(corner)));
        }
    }

    #[test]
    fn a_half_second_hold_fires_once_at_the_configured_time() {
        let mut run = Run::new();
        run.taps.hold_tenths[0] = 5;
        run.taps.holds[0] = true;
        let point = (0.0, 0.0);
        for ms in [0, 200, 499] {
            assert_eq!(run.finger(ms, point), None);
        }
        assert_eq!(run.finger(500, point), Some(Spot::Corner(Corner::TopLeft)));
        assert_eq!(run.taps.gesture, Gesture::Hold);
        assert_eq!(run.lift(550), None);
    }

    #[test]
    fn hold_only_preserves_clicks_and_movement_cancels_the_hold() {
        let mut run = Run::new();
        run.taps.holds[0] = true;
        run.taps.hold_only[0] = true;
        assert_eq!(run.tap(0, (3.0, 3.0)), None);
        assert!(!run.press(101));
        assert!(!run.release());
        run.finger(500, (3.0, 3.0));
        run.finger(600, (6.0, 3.0));
        for ms in (700..=3500).step_by(100) {
            assert_eq!(run.finger(ms, (3.0, 3.0)), None);
        }
        assert_eq!(run.lift(3600), None);
    }

    #[test]
    fn a_double_tap_blocks_both_clicks() {
        let mut run = Run::new();
        assert_eq!(run.tap(0, LEFT), LEFT_EDGE);
        assert!(run.press(101));
        // Windows holds the first release until the second finger lifts.
        assert_eq!(run.tap(208, LEFT), LEFT_EDGE);
        assert!(run.release());
        assert!(run.press(378));
        assert!(run.release());
        assert!(!run.needs_hook(600));
    }

    /// The second tap lifts before the click of the first one arrives.
    #[test]
    fn a_fast_double_tap_blocks_both_clicks() {
        for (place, double) in [(LEFT, false), ((3.0, 3.0), true)] {
            // The first release can arrive before the second press, or after it.
            for release_first in [true, false] {
                let mut run = Run::new();
                run.taps.doubles[0] = double;
                run.finger(0, place);
                run.lift(80);
                run.finger(120, place);
                run.lift(150);
                assert!(run.press(155), "{double}");
                if release_first {
                    assert!(run.release(), "{double}");
                }
                assert!(run.press(210), "{double}");
                assert!(run.release(), "{double}");
                if !release_first {
                    assert!(run.release(), "{double}");
                }
                assert!(!run.release(), "{double}");
                // A real click after them passes, with its release.
                assert!(!run.press(230), "{double}");
                assert!(!run.release(), "{double}");
            }
        }
    }

    /// The first click can come late enough to count for the second finger.
    #[test]
    fn a_fast_double_tap_blocks_both_clicks_that_come_during_the_second() {
        // The second click comes before the second lift, or after it.
        for second in [149, 210] {
            let mut run = Run::new();
            run.tap(0, LEFT);
            run.finger(120, LEFT);
            assert!(run.press(152), "{second}");
            if second < 160 {
                assert!(run.press(159), "{second}");
            }
            assert_eq!(run.lift(160), LEFT_EDGE);
            if second > 160 {
                assert!(run.press(second), "{second}");
            }
            assert!(run.release());
            assert!(run.release());
            assert!(!run.press(230), "{second}");
            assert!(!run.release());
        }
    }

    #[test]
    fn only_a_click_that_can_still_come_is_waited_for() {
        // The click of the first tap is too late by the second lift.
        let mut run = Run::new();
        run.finger(0, LEFT);
        run.lift(80);
        run.finger(200, LEFT);
        run.lift(300);
        assert!(run.press(305));
        assert!(!run.press(320));
        // A tap that turns out to need its own click back waits for that of the
        // tap before it, and for no other.
        let mut run = Run::new();
        run.taps.doubles[0] = true;
        run.taps.double_only[0] = true;
        run.finger(0, LEFT);
        run.lift(80);
        run.finger(120, (3.0, 3.0));
        run.lift(150);
        run.key(152);
        assert!(run.press(155));
        assert!(!run.press(210));
        assert_eq!(run.taps.pending_single(None, true), None);
    }

    /// A left edge tap with an action, then a tap on a double-tap-only corner
    /// that lifts before the click of the edge tap arrives.
    fn edge_then_corner() -> Run {
        let mut run = Run::new();
        run.taps.doubles[0] = true;
        run.taps.double_only[0] = true;
        run.finger(0, LEFT);
        run.lift(80);
        run.finger(110, (3.0, 3.0));
        run.lift(140);
        assert!(run.press(145));
        assert!(run.release());
        run
    }

    #[test]
    fn a_waiting_tap_takes_no_click_of_the_tap_before() {
        // A touch ends the wait before the click of the corner tap arrives, so
        // that click passes, and no other one is made.
        let mut run = edge_then_corner();
        run.finger(155, MIDDLE);
        run.lift(190);
        assert_eq!(run.taps.pending_single(None, true), None);
        assert!(!run.press(210));
        // That click never comes.
        let mut run = edge_then_corner();
        assert_eq!(run.taps.pending_single(Some(run.at(491)), true), None);
        // It comes, here as a right click after the left one, and comes back.
        let mut run = edge_then_corner();
        let now = run.at(150);
        assert!(run.taps.on_press(Button::Right, now));
        assert!(run.taps.on_release(Button::Right));
        let click = Some(Single::Click(Button::Right));
        assert_eq!(run.taps.pending_single(Some(run.at(491)), true), click);
        assert_eq!(run.taps.pending_single(None, true), None);
    }

    #[test]
    fn a_click_the_corner_finger_takes_for_the_tap_before_is_not_replayed() {
        // The corner tap can be quick, or lift long after the tap before.
        for (lift, own) in [(160, false), (160, true), (300, false), (300, true)] {
            let mut run = Run::new();
            run.taps.doubles[0] = true;
            run.taps.double_only[0] = true;
            run.finger(0, LEFT);
            run.lift(80);
            run.finger(110, (3.0, 3.0));
            assert!(run.press(145));
            assert!(run.release());
            run.lift(lift);
            if own {
                assert!(run.press(lift + 5), "{lift}");
                assert!(run.release());
            }
            run.finger(lift + 10, MIDDLE);
            run.lift(lift + 40);
            let click = own.then_some(Single::Click(Button::Left));
            assert_eq!(run.taps.pending_single(None, true), click, "{lift}");
            assert_eq!(run.taps.pending_single(None, true), None);
            assert!(!run.press(lift + 50), "{lift} {own}");
        }
    }

    /// The finger that is down when the click of the tap before arrives did not
    /// tap yet, so moving on, waiting or a key still end its tap.
    #[test]
    fn a_click_of_the_tap_before_does_not_make_the_next_touch_a_tap() {
        let start = |place| {
            let mut run = Run::new();
            run.taps.doubles[0] = true;
            run.taps.double_only[0] = true;
            run.finger(0, place);
            run.lift(80);
            run.finger(110, place);
            assert!(run.press(145));
            assert!(run.release());
            run
        };
        // The finger moves the cursor away from the edge.
        let mut run = start(LEFT);
        run.finger(160, (23.0, 36.0));
        assert!(!run.press(400), "a separate mouse");
        assert!(!run.release());
        assert_eq!(run.lift(600), None);
        assert!(!run.press(650));
        // It rests for longer than a tap.
        let mut run = start(LEFT);
        run.finger(500, LEFT);
        assert_eq!(run.lift(600), None);
        assert!(!run.press(650));
        // A key comes while it is down.
        let mut run = start(LEFT);
        run.key(160);
        assert_eq!(run.lift(200), None);
        // From a corner with only a double tap, the first tap gets its click back.
        let mut run = start((3.0, 3.0));
        run.finger(160, (23.0, 23.0));
        assert_eq!(run.lift(300), None);
        let click = Some(Single::Click(Button::Left));
        assert_eq!(run.taps.pending_single(None, true), click);
        assert_eq!(run.taps.pending_single(None, true), None);
        assert!(!run.press(350));
    }

    /// The first two taps are a pair, and the third one waits for its own.
    #[test]
    fn a_fast_triple_tap_replays_only_the_click_of_the_third_tap() {
        for clicks in [2, 3] {
            let mut run = Run::new();
            run.taps.doubles[0] = true;
            run.taps.double_only[0] = true;
            let p = (3.0, 3.0);
            run.finger(0, p);
            run.lift(80);
            run.finger(110, p);
            assert_eq!(run.lift(140), Some(Spot::Corner(Corner::TopLeft)));
            run.finger(170, p);
            run.lift(200);
            for click in 0..clicks {
                assert!(run.press(205 + 10 * click), "{click}");
                assert!(run.release(), "{click}");
            }
            // A touch ends the wait of the third tap.
            run.finger(240, MIDDLE);
            run.lift(270);
            let third = (clicks == 3).then_some(Single::Click(Button::Left));
            assert_eq!(run.taps.pending_single(None, true), third, "{clicks}");
            assert_eq!(run.taps.pending_single(None, true), None);
            // The click of the third tap passes if it has not come yet.
            assert!(!run.press(280), "{clicks}");
        }
    }

    /// The click of the edge tap arrives before the next finger lands, or right
    /// after it. The click of the middle tap passes either way.
    #[test]
    fn a_tap_in_the_middle_right_after_one_at_the_edge_clicks() {
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(run.press(101));
        run.finger(160, MIDDLE);
        run.lift(260);
        assert!(run.release());
        assert!(!run.press(330));
        assert!(!run.release());

        // Windows held the first click until the next finger landed.
        let mut run = Run::new();
        run.tap(0, LEFT);
        run.finger(120, MIDDLE);
        assert!(run.press(149));
        assert_eq!(run.lift(220), None);
        assert!(run.release());
        assert!(!run.press(290));
        assert!(!run.release());

        // Its own click can arrive just before the report of its lift.
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(run.press(101));
        assert!(run.release());
        run.finger(300, MIDDLE);
        assert!(!run.press(399));
        run.lift(400);
        assert!(!run.release());
    }

    #[test]
    fn a_click_30_ms_after_a_landing_belongs_to_the_touch_that_landed() {
        for (ms, blocked) in [(120 + 29, true), (120 + 30, false)] {
            let mut run = Run::new();
            run.tap(0, LEFT);
            run.finger(120, MIDDLE);
            assert_eq!(run.press(ms), blocked, "{ms}");
        }
        // A tap with no action before it leaves the click alone.
        let mut run = Run::new();
        run.tap(0, MIDDLE);
        run.finger(120, LEFT);
        assert!(!run.press(130));
    }

    #[test]
    fn a_press_of_the_pad_right_after_a_tap_passes() {
        let (x, y) = LEFT;
        for (ms, place) in [(5, MIDDLE), (29, MIDDLE), (80, MIDDLE), (80, LEFT)] {
            let mut run = Run::new();
            run.tap(0, LEFT);
            run.finger(120, place);
            run.report(120 + ms, pressing(&[(1, place.0, place.1)]), false);
            assert!(!run.press(120 + ms), "{ms}");
            assert!(!run.release());
        }
        // Already pressed when the finger lands.
        let mut run = Run::new();
        run.tap(0, LEFT);
        run.report(120, pressing(&[(1, x, y)]), false);
        assert!(!run.press(121));
    }

    #[test]
    fn a_click_just_before_the_lift_is_blocked_and_the_tap_runs() {
        for lift in [100, 250, 2000] {
            let mut run = Run::new();
            run.finger(0, LEFT);
            let just_before = run.at(100) - Duration::from_micros(600);
            assert!(run.taps.on_press(Button::Left, just_before));
            for ms in (200..lift).step_by(100) {
                run.finger(ms, LEFT);
            }
            assert_eq!(run.lift(lift), LEFT_EDGE, "{lift}");
            assert!(run.release());
            // It blocks no other press.
            assert!(!run.press(lift + 10));
        }
    }

    #[test]
    fn a_blocked_click_keeps_its_tap_when_the_finger_strays() {
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(run.press(90));
        run.finger(100, (LEFT.0 + 5.0, LEFT.1));
        assert!(run.needs_hook(100));
        let lifted = run.report(400, Touches::default(), true);
        assert_eq!(lifted, LEFT_EDGE);
    }

    #[test]
    fn a_blocked_click_loses_its_tap_to_a_press_a_finger_or_a_palm() {
        let (x, y) = LEFT;
        for touches in [
            pressing(&[(1, x, y)]),
            fingers(&[(1, x, y), (2, 60.0, 30.0)]),
            with_palm(&[(1, x, y)]),
        ] {
            let mut run = Run::new();
            run.finger(0, LEFT);
            assert!(run.press(90));
            run.report(95, touches, false);
            assert_eq!(run.lift(100), None);
            // The release of the blocked press still never arrives.
            assert!(run.release());
        }
    }

    #[test]
    fn a_click_during_a_finger_that_is_no_tap_passes() {
        // Held too long, although no report says so yet.
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(!run.press(250));
        // Away from where it landed.
        let mut run = Run::new();
        run.finger(0, LEFT);
        run.finger(50, (LEFT.0 + 2.0, LEFT.1));
        assert!(!run.press(60));
        // Not an edge.
        let mut run = Run::new();
        run.finger(0, MIDDLE);
        assert!(!run.press(60));
    }

    #[test]
    fn the_hook_is_needed_only_around_a_tap() {
        let mut run = Run::new();
        assert!(!run.needs_hook(0));
        run.finger(0, MIDDLE);
        assert!(!run.needs_hook(10));
        run.lift(20);
        assert!(!run.needs_hook(21));

        run.finger(1000, LEFT);
        assert!(run.needs_hook(1000));
        assert!(!run.needs_hook(1250), "too long to be a tap");
        run.lift(1100);
        assert!(run.needs_hook(1100));
        assert!(run.needs_hook(1250));
        assert!(!run.needs_hook(1251));

        // A release that is owed keeps it, until 500 ms after the pad is empty.
        run.tap(2000, LEFT);
        assert!(run.press(2101));
        assert!(run.needs_hook(2400));
        assert!(run.needs_hook(2599));
        assert!(!run.needs_hook(2600));
    }

    #[test]
    fn an_owed_release_waits_while_the_pad_is_touched() {
        let mut run = Run::new();
        run.tap(0, LEFT);
        assert!(run.press(101));
        // A drag after the tap. Windows releases the button when it ends.
        for ms in (200..5000).step_by(100) {
            run.finger(ms, MIDDLE);
        }
        assert!(run.needs_hook(5000));
        run.lift(5000);
        assert!(run.needs_hook(5499));
        assert!(run.release());
        assert!(!run.needs_hook(5499));
    }

    #[test]
    fn a_release_that_never_came_is_forgotten() {
        // The next report or press after 500 ms clears it, so a later click keeps
        // its release.
        for by_report in [true, false] {
            let mut run = Run::new();
            run.tap(0, LEFT);
            assert!(run.press(101));
            if by_report {
                run.finger(700, MIDDLE);
            } else {
                assert!(!run.press(700));
            }
            assert!(!run.release(), "{by_report}");
        }
    }

    #[test]
    fn a_button_that_the_click_of_the_touch_before_holds_is_not_the_users() {
        let mut run = Run::new();
        assert!(!run.may_hold_click(0));
        run.tap(0, MIDDLE);
        // The release of that click comes later, so a finger that lands soon
        // finds the button down, and it stays down until that finger lifts.
        assert!(run.may_hold_click(100));
        assert!(run.may_hold_click(349));
        assert!(!run.may_hold_click(350));
        run.finger(349, LEFT);
        assert!(run.may_hold_click(2000));
        run.lift(2000);

        run.finger(3000, LEFT);
        assert!(!run.may_hold_click(3000));
        assert!(!run.may_hold_click(3100));
    }

    #[test]
    fn touch_data_that_stops_leaves_nothing_behind() {
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(run.press(50));
        assert!(run.needs_hook(600));
        run.taps.reset();
        assert!(!run.needs_hook(600));
        assert!(!run.release());
        assert!(!run.may_hold_click(600));
        // The next finger is a new touch.
        assert_eq!(run.tap(700, LEFT), LEFT_EDGE);
    }

    #[test]
    fn a_waiting_tap_is_made_up_for_when_touches_are_forgotten() {
        let p = (3.0, 3.0);
        let corner = Spot::Corner(Corner::TopLeft);
        for (double_only, single) in [
            (false, Single::Action(corner)),
            (true, Single::Click(Button::Left)),
        ] {
            let mut run = Run::new();
            run.taps.doubles[0] = true;
            run.taps.double_only[0] = double_only;
            run.tap(0, p);
            assert!(run.press(101));
            run.taps.reset();
            assert!(run.needs_hook(600), "{double_only}");
            assert_eq!(
                run.taps.pending_single(Some(run.at(600)), true),
                Some(single)
            );
            assert_eq!(run.taps.pending_single(None, true), None);
            assert!(!run.needs_hook(600));
        }
        // A click that the touch on the pad took is not waiting yet.
        let mut run = Run::new();
        run.finger(0, LEFT);
        assert!(!run.taps.holds_click());
        assert!(run.press(90));
        assert!(run.taps.holds_click());
        run.lift(100);
        assert!(!run.taps.holds_click());
        // It is also kept when the next report finds that a touch went silent.
        let mut run = Run::new();
        run.taps.doubles[0] = true;
        run.tap(0, p);
        assert!(run.press(101));
        run.finger(200, p);
        assert_eq!(run.tap(5000, MIDDLE), None);
        assert_eq!(
            run.taps.pending_single(Some(run.at(5100)), true),
            Some(Single::Action(corner))
        );
    }

    #[test]
    fn a_click_waits_while_it_cannot_be_replayed() {
        let mut run = Run::new();
        run.taps.doubles = [true; 4];
        run.taps.double_only[0] = true;
        run.tap(0, (3.0, 3.0));
        assert!(run.press(101));
        // A tap on another corner ends the wait of the first one, and a key then
        // ends the wait of the second one.
        run.tap(200, (114.0, 3.0));
        run.key(310);
        // The action behind the click does not wait for it.
        let action = Single::Action(Spot::Corner(Corner::TopRight));
        assert_eq!(run.taps.pending_single(None, false), Some(action));
        assert_eq!(run.taps.pending_single(None, false), None);
        assert!(run.needs_hook(900));
        let click = Single::Click(Button::Left);
        assert_eq!(run.taps.pending_single(None, true), Some(click));
    }

    /// Replays the recording of one person's touches, which stays out of the
    /// repository. Run it with `cargo test --locked replay -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads target/recording.txt"]
    fn replay() {
        replay::run("target/recording.txt");
    }

    mod replay {
        use std::collections::HashMap;

        use super::*;

        enum Event {
            Touch {
                at: u64,
                pad: usize,
                touches: Touches,
            },
            Button {
                at: u64,
                button: Button,
                down: bool,
            },
        }

        struct Step {
            name: String,
            events: Vec<Event>,
        }

        /// One touch as `tools/read_recording.py` sees it.
        struct Touched {
            step: usize,
            down: u64,
            up: u64,
            start: Option<(f64, f64)>,
            /// From where it landed, in millimetres.
            travel: f64,
            fingers: usize,
            pressed: bool,
            palm: bool,
            size: (f64, f64),
            ran: u32,
            passed: u32,
        }

        #[derive(Default)]
        struct Counts {
            touches: u32,
            taps: u32,
            blocked: u32,
            passed: u32,
        }

        fn read(path: &str) -> (HashMap<usize, (f64, f64)>, Vec<Step>) {
            let text = std::fs::read_to_string(path).expect("the recording");
            let mut sizes = HashMap::new();
            let mut steps: Vec<Step> = Vec::new();
            for line in text.lines() {
                let mut words = line.split_whitespace();
                let kind = words.next().unwrap_or_default();
                let rest: Vec<_> = words.collect();
                let number = |i: usize| rest[i].parse::<f64>().unwrap();
                match kind {
                    "pad" => {
                        let index = rest[0].parse().unwrap();
                        sizes.insert(index, (number(1), number(2)));
                    }
                    "step" => steps.push(Step {
                        name: rest[1].to_string(),
                        events: Vec::new(),
                    }),
                    "touch" => {
                        let mut touches = Touches {
                            pressed: rest[4] == "1",
                            ..Default::default()
                        };
                        for contact in &rest[5..] {
                            let parts: Vec<_> = contact.split(',').collect();
                            if parts[3] == "1" {
                                touches.fingers.push(Contact {
                                    id: parts[0].parse().unwrap(),
                                    x: parts[1].parse().unwrap(),
                                    y: parts[2].parse().unwrap(),
                                });
                            } else {
                                touches.palm = true;
                            }
                        }
                        let event = Event::Touch {
                            at: rest[0].parse().unwrap(),
                            pad: rest[2].parse().unwrap(),
                            touches,
                        };
                        steps.last_mut().unwrap().events.push(event);
                    }
                    "mouse" => {
                        let (button, down) = match rest[2] {
                            "left-down" => (Button::Left, true),
                            "left-up" => (Button::Left, false),
                            "right-down" => (Button::Right, true),
                            "right-up" => (Button::Right, false),
                            _ => continue,
                        };
                        let at = rest[0].parse().unwrap();
                        let event = Event::Button { at, button, down };
                        steps.last_mut().unwrap().events.push(event);
                    }
                    _ => {}
                }
            }
            (sizes, steps)
        }

        /// The touch that made a click, like `owner_of` in the Python script.
        fn owner(touched: &[Touched], current: Option<usize>, at: u64) -> Option<usize> {
            let mut before = touched.len();
            if let Some(i) = current
                && !touched[i].pressed
                && at - touched[i].down < 30_000
            {
                before = i;
            }
            let last = before.checked_sub(1)?;
            (at.saturating_sub(touched[last].up) < 1_000_000).then_some(last)
        }

        /// Whether `is_tap` in the Python script accepts the touch, and it took
        /// less than 250 ms and landed within 12 mm of an edge.
        fn must_run(t: &Touched) -> bool {
            let Some((x, y)) = t.start else {
                return false;
            };
            let (w, h) = t.size;
            t.up - t.down < 250_000
                && t.travel < 2.0
                && t.fingers == 1
                && !t.pressed
                && !t.palm
                && x.min(w - x).min(y).min(h - y) <= ZONE_MM
        }

        pub fn run(path: &str) {
            let (sizes, steps) = read(path);
            let base = Instant::now();
            let time = |at: u64| base + Duration::from_micros(at);

            let mut taps = Taps::new();
            let mut touched: Vec<Touched> = Vec::new();
            let mut current: Option<usize> = None;
            let mut counts: Vec<Counts> = Vec::new();
            // Buttons that Windows has down, which the app sees as held.
            let mut held = [false; 2];
            let mut owed = [false; 2];
            // Blocked presses with the touch that they came from.
            let mut blocked: Vec<(usize, u64)> = Vec::new();
            let mut problems: Vec<String> = Vec::new();

            for (s, step) in steps.iter().enumerate() {
                counts.push(Counts::default());
                for event in &step.events {
                    match event {
                        Event::Touch { at, pad, touches } => {
                            let size = sizes[pad];
                            let on_pad = !touches.fingers.is_empty() || touches.palm;
                            if on_pad && current.is_none() {
                                current = Some(touched.len());
                                counts[s].touches += 1;
                                touched.push(Touched {
                                    step: s,
                                    down: *at,
                                    up: *at,
                                    start: touches.fingers.first().map(|c| (c.x, c.y)),
                                    travel: 0.0,
                                    fingers: 0,
                                    pressed: false,
                                    palm: false,
                                    size,
                                    ran: 0,
                                    passed: 0,
                                });
                            }
                            if let Some(i) = current {
                                let t = &mut touched[i];
                                t.up = *at;
                                t.pressed |= touches.pressed;
                                t.palm |= touches.palm;
                                t.fingers = t.fingers.max(touches.fingers.len());
                                if let ([c], Some((x, y))) = (&touches.fingers[..], t.start) {
                                    t.travel = t.travel.max((c.x - x).hypot(c.y - y));
                                }
                            }
                            // What the app passes for a held button.
                            let any_held = (held[0] || held[1]) && !taps.may_hold_click(time(*at));
                            let ran = taps.update(touches, time(*at), any_held, size, |_| true);
                            if let Some(i) = current {
                                if ran.is_some() {
                                    touched[i].ran += 1;
                                    counts[s].taps += 1;
                                }
                                if !on_pad {
                                    current = None;
                                }
                            }
                        }
                        Event::Button { at, button, down } => {
                            let now = time(*at);
                            let b = *button as usize;
                            let hooked = taps.needs_hook(now);
                            let kept = if *down {
                                taps.on_press(*button, now)
                            } else {
                                taps.on_release(*button)
                            };
                            if kept && !hooked {
                                problems.push(format!(
                                    "{}: blocked without the hook at {at}",
                                    step.name
                                ));
                            }
                            let from = owner(&touched, current, *at);
                            if *down {
                                if kept {
                                    counts[s].blocked += 1;
                                    owed[b] = true;
                                    match from {
                                        Some(i) => blocked.push((i, *at)),
                                        None => problems.push(format!(
                                            "{}: blocked a click of no touch at {at}",
                                            step.name
                                        )),
                                    }
                                } else {
                                    counts[s].passed += 1;
                                    held[b] = true;
                                    if let Some(i) = from {
                                        touched[i].passed += 1;
                                    }
                                }
                            } else if kept {
                                owed[b] = false;
                            } else {
                                if owed[b] {
                                    problems.push(format!(
                                        "{}: the release of a blocked press passed at {at}",
                                        step.name
                                    ));
                                    owed[b] = false;
                                }
                                held[b] = false;
                            }
                        }
                    }
                }
            }
            if owed != [false; 2] {
                problems.push("a release of a blocked press never came".into());
            }

            println!("step                  touches  taps  blocked  passed  must run");
            for (s, step) in steps.iter().enumerate() {
                let c = &counts[s];
                let wanted = touched
                    .iter()
                    .filter(|t| t.step == s && must_run(t))
                    .count();
                println!(
                    "{:20} {:8} {:5} {:8} {:7} {wanted:9}",
                    step.name, c.touches, c.taps, c.blocked, c.passed
                );
            }

            for t in &touched {
                let name = &steps[t.step].name;
                let checked = ["tap-", "double-", "block-"];
                if checked.iter().any(|p| name.starts_with(p)) && must_run(t) {
                    if t.ran != 1 {
                        problems.push(format!("{name}: a tap at {} ran {} times", t.down, t.ran));
                    }
                    if t.passed > 0 {
                        problems.push(format!("{name}: the click of a tap at {} passed", t.down));
                    }
                }
            }
            for &(i, at) in &blocked {
                let t = &touched[i];
                if t.ran == 0 {
                    let name = &steps[t.step].name;
                    problems.push(format!("{name}: a click at {at} disappeared"));
                }
            }
            let mut quiet = 0;
            for (s, step) in steps.iter().enumerate() {
                let name = step.name.as_str();
                if name.starts_with("press-") && counts[s].blocked > 0 {
                    problems.push(format!("{name}: a press was blocked"));
                }
                if name.ends_with("-middle") && !name.starts_with("press-") {
                    let outside = touched.iter().filter(|t| t.step == s).any(|t| {
                        let zone = t.start.and_then(|(x, y)| spot_at(x, y, t.size.0, t.size.1));
                        zone.is_none() && t.ran > 0
                    });
                    if outside {
                        problems.push(format!("{name}: a touch outside the zones ran"));
                    }
                }
                if ["pointer", "scroll", "palm", "typing"].contains(&name) {
                    quiet += counts[s].taps;
                }
            }
            println!("taps in the pointer, scroll, palm and typing steps: {quiet}");
            if quiet > 1 {
                problems.push(format!("{quiet} taps in normal use"));
            }
            assert!(problems.is_empty(), "{problems:#?}");
        }
    }
}
