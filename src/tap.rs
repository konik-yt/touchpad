//! Decides which touches are taps, and which clicks belong to them. This module
//! makes no Windows calls, and time is passed in.

use std::time::{Duration, Instant};

use crate::gesture::{Contact, Corner, Edge, Spot};
use crate::touchpad::Touches;

/// A finger that lifts sooner than this can be a tap.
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
pub fn spot_at(x: f64, y: f64, width: f64, height: f64) -> Option<Spot> {
    let (left, right) = (x <= ZONE_MM, width - x <= ZONE_MM);
    let (top, bottom) = (y <= ZONE_MM, height - y <= ZONE_MM);
    let corner = match (left, right, top, bottom) {
        (true, _, true, _) => Corner::TopLeft,
        (_, true, true, _) => Corner::TopRight,
        (true, _, _, true) => Corner::BottomLeft,
        (_, true, _, true) => Corner::BottomRight,
        (true, ..) => return Some(Spot::Edge(Edge::Left)),
        (_, true, ..) => return Some(Spot::Edge(Edge::Right)),
        (_, _, true, _) => return Some(Spot::Edge(Edge::Top)),
        (_, _, _, true) => return Some(Spot::Edge(Edge::Bottom)),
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
    spot: Spot,
    /// Its click was blocked before the lift, so its action has to run.
    claimed: bool,
}

/// The last touch, if it was a tap.
struct Tap {
    lifted: Instant,
    /// Whether a press was blocked for it.
    claimed: bool,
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
                finger.id != candidate.landed.id || dx.hypot(dy) >= MOVE_MM
            }
            _ => false,
        };
        let late = now.duration_since(self.began) >= TAP;
        // A blocked click has to be made up for, so only a press, a second finger
        // or a palm take the tap away after that.
        if spoiled || (!candidate.claimed && (strayed || late || blocked)) {
            self.candidate = None;
        }
    }

    /// Whether it can still be a tap at this time.
    fn is_candidate(&self, now: Instant) -> bool {
        self.candidate
            .is_some_and(|c| c.claimed || now.duration_since(self.began) < TAP)
    }

    /// Takes a press that arrived while it can still be a tap, but only one.
    fn claim(&mut self, now: Instant) -> bool {
        if !self.is_candidate(now) {
            return false;
        }
        match &mut self.candidate {
            Some(candidate) if !candidate.claimed => {
                candidate.claimed = true;
                true
            }
            _ => false,
        }
    }
}

/// Follows the touches of the pads and the mouse buttons.
#[derive(Default)]
pub struct Taps {
    touch: Option<Touch>,
    last: Option<Tap>,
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
            owed: [0; 2],
            reported: None,
            emptied: None,
            typed: None,
        }
    }

    /// Forgets every touch, for when touch data stops. The user may still type.
    pub fn reset(&mut self) {
        *self = Self {
            typed: self.typed,
            ..Self::new()
        };
    }

    /// Call when a key of a real keyboard goes down or up. The touch on the pad
    /// loses its tap at once, because its click can arrive before the next report.
    pub fn on_key(&mut self, now: Instant) {
        self.typed = Some(now);
        if let Some(touch) = &mut self.touch {
            // A blocked click has to be made up for, as in `follow`.
            touch.candidate = touch.candidate.filter(|c| c.claimed);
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
            return None;
        }
        let blocked = blocked || self.is_typing(now);
        let candidate = match touches.fingers[..] {
            [landed] if !touches.palm && !touches.pressed && !blocked => {
                spot_at(landed.x, landed.y, width, height)
                    .filter(|&spot| action_at(spot))
                    .map(|spot| Candidate {
                        landed,
                        spot,
                        claimed: false,
                    })
            }
            _ => None,
        };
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
            !pressed && (c.claimed || in_time)
        });
        self.last = tap.map(|c| Tap {
            lifted: now,
            claimed: c.claimed,
        });
        tap.map(|c| c.spot)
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
                touch.claim(now)
            }
            // An empty pad, or a finger that just landed.
            _ => self.claim_last(now),
        };
        let owed = &mut self.owed[button as usize];
        // A press that passes must get its release, or the button stays down.
        *owed = if block { owed.saturating_add(1) } else { 0 };
        block
    }

    /// Takes a press for the tap before, but only one.
    fn claim_last(&mut self, now: Instant) -> bool {
        match &mut self.last {
            Some(tap) if !tap.claimed && now.duration_since(tap.lifted) <= CLICK_WAIT => {
                tap.claimed = true;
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
        candidate || tap || release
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
            let down = fingers(&[(1, place.0, place.1)]);
            run.report(
                120 + ms,
                Touches {
                    pressed: true,
                    ..down
                },
                false,
            );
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
