//! Decides which view shows each gesture, and when the process of View 2 starts
//! and ends. It only says what to do, so tests need no screen or process.

use std::time::{Duration, Instant};

use crate::switcher::cards_to_go;

/// How long View 2 may take to appear before View 1 takes the gesture.
const SHOW_LIMIT: Duration = Duration::from_millis(1500);
/// How long View 2 may take to leave the screen after the finger lifted.
const CLOSE_LIMIT: Duration = Duration::from_secs(3);
/// The process of View 2 ends this long after its last use. That gives back the
/// memory that the graphics card's driver takes.
const IDLE: Duration = Duration::from_secs(5);

/// What happened.
#[derive(Debug, Clone, Copy)]
pub enum Input {
    Prepare,
    Begin,
    /// The finger moved by this many cards.
    Add(f32),
    End,
    Cancel,
    Shown(u32),
    /// View 2 chose this gesture's window, unless there is none to bring
    /// forward.
    Picked(u32, Option<isize>),
    Failed(u32),
    Closed(u32),
    /// The process of View 2 could not start, or ended by itself.
    Gone,
    /// The time from `deadline` may have come.
    Tick,
    /// The app is done with View 2.
    Stop,
}

/// What to do about it.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// Start the process of View 2.
    Start,
    /// Ask it to show the switcher for this gesture.
    Open(u32),
    Step(i32),
    Pick,
    Cancel,
    /// Let the process end.
    Quit,
    /// End it now, and take whatever it shows off the screen.
    Kill,
    /// Bring this window to the front.
    Activate(isize),
    One(One),
}

/// What View 1 gets.
#[derive(Debug, PartialEq)]
pub enum One {
    Begin,
    Add(f32),
    End,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Lift {
    Pick,
    Cancel,
}

struct Gesture {
    number: u32,
    /// Where the finger is and which card is chosen, in cards from the first.
    finger: f64,
    chosen: i64,
    began: Instant,
    lifted: Option<(Lift, Instant)>,
    shown: bool,
}

#[derive(Default)]
pub struct Route {
    /// Whether the process of View 2 runs.
    running: bool,
    used: Option<Instant>,
    /// The number of the last gesture that View 2 got.
    number: u32,
    gesture: Option<Gesture>,
    /// View 1 has the slide, because View 2 could not show it.
    fallen_back: bool,
    stopping: bool,
}

impl Route {
    /// Whether nothing is left to do after `Stop`.
    pub fn ended(&self) -> bool {
        self.stopping && self.gesture.is_none() && !self.running
    }

    /// When to send `Tick`.
    pub fn deadline(&self) -> Option<Instant> {
        match &self.gesture {
            Some(gesture) if !gesture.shown => Some(gesture.began + SHOW_LIMIT),
            Some(gesture) => gesture.lifted.map(|(_, at)| at + CLOSE_LIMIT),
            None => self.used.filter(|_| self.running).map(|at| at + IDLE),
        }
    }

    pub fn on(&mut self, input: Input, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        match input {
            Input::Prepare => {
                if self.gesture.is_none() && !self.fallen_back {
                    self.start(&mut effects);
                    self.used = Some(now);
                }
            }
            Input::Begin => {
                self.fallen_back = false;
                self.number = self.number.wrapping_add(1);
                self.gesture = Some(Gesture {
                    number: self.number,
                    finger: 0.0,
                    chosen: 0,
                    began: now,
                    lifted: None,
                    shown: false,
                });
                self.start(&mut effects);
                effects.push(Effect::Open(self.number));
            }
            Input::Add(cards) => {
                if self.fallen_back {
                    effects.push(Effect::One(One::Add(cards)));
                } else if let Some(gesture) = self.held() {
                    gesture.finger += f64::from(cards);
                    let cards = cards_to_go(gesture.finger - gesture.chosen as f64);
                    gesture.chosen += cards;
                    if cards != 0 {
                        effects.push(Effect::Step(cards as i32));
                    }
                }
            }
            Input::End => self.lift(Lift::Pick, now, &mut effects),
            Input::Cancel => self.lift(Lift::Cancel, now, &mut effects),
            Input::Shown(number) => {
                if let Some(gesture) = self.current(number) {
                    gesture.shown = true;
                }
            }
            Input::Picked(number, window) => {
                // A process that was ended, as View 1 has its gesture, may still
                // be heard. It moves nothing.
                if self.running {
                    effects.extend(window.map(Effect::Activate));
                    // The choice is made, so no other view may take the gesture.
                    if let Some(gesture) = self.current(number) {
                        gesture.shown = true;
                    }
                }
            }
            Input::Closed(number) => {
                if self.current(number).is_some() {
                    self.gesture = None;
                    self.used = Some(now);
                }
            }
            Input::Failed(number) => {
                if self.current(number).is_some() {
                    self.stop(&mut effects);
                    self.fall_back(&mut effects);
                }
            }
            Input::Gone => {
                self.running = false;
                self.fall_back(&mut effects);
            }
            Input::Tick => {
                if self.deadline().is_some_and(|at| now >= at) {
                    if self.gesture.is_some() {
                        // It is stuck, and must not stay on the screen.
                        self.stop(&mut effects);
                        self.fall_back(&mut effects);
                    } else {
                        self.running = false;
                        effects.push(Effect::Quit);
                    }
                }
            }
            Input::Stop => {
                self.stopping = true;
                // View 1 would keep the deck on the screen for a lift that
                // cannot reach it any more.
                if std::mem::take(&mut self.fallen_back) {
                    effects.push(Effect::One(One::Cancel));
                }
                // View 2 still has to bring a picked window forward.
                let picking = self
                    .gesture
                    .as_ref()
                    .is_some_and(|g| matches!(g.lifted, Some((Lift::Pick, _))));
                if !picking {
                    self.gesture = None;
                    self.stop(&mut effects);
                }
            }
        }
        if self.stopping && self.gesture.is_none() && self.running {
            self.running = false;
            effects.push(Effect::Quit);
        }
        effects
    }

    fn start(&mut self, effects: &mut Vec<Effect>) {
        if !self.running {
            self.running = true;
            effects.push(Effect::Start);
        }
    }

    fn stop(&mut self, effects: &mut Vec<Effect>) {
        if self.running {
            self.running = false;
            effects.push(Effect::Kill);
        }
    }

    fn current(&mut self, number: u32) -> Option<&mut Gesture> {
        self.gesture
            .as_mut()
            .filter(|gesture| gesture.number == number)
    }

    /// The gesture whose finger is still on the pad.
    fn held(&mut self) -> Option<&mut Gesture> {
        self.gesture
            .as_mut()
            .filter(|gesture| gesture.lifted.is_none())
    }

    fn lift(&mut self, lift: Lift, now: Instant, effects: &mut Vec<Effect>) {
        if self.fallen_back {
            self.fallen_back = false;
            effects.push(Effect::One(match lift {
                Lift::Pick => One::End,
                Lift::Cancel => One::Cancel,
            }));
        } else if let Some(gesture) = self.held() {
            gesture.lifted = Some((lift, now));
            effects.push(match lift {
                Lift::Pick => Effect::Pick,
                Lift::Cancel => Effect::Cancel,
            });
        }
    }

    /// Gives the gesture to View 1, with what the finger did so far.
    fn fall_back(&mut self, effects: &mut Vec<Effect>) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        let lift = gesture.lifted.map(|(lift, _)| lift);
        // There is nothing to show for a cancelled slide, and after View 2 showed
        // the choice, another view would only come late.
        if lift == Some(Lift::Cancel) || gesture.shown && lift.is_some() {
            return;
        }
        effects.push(Effect::One(One::Begin));
        // To the same card, and then the rest of the finger's way, which is too
        // short to move on. The limit keeps rounding from saying otherwise.
        effects.push(Effect::One(One::Add(gesture.chosen as f32)));
        let rest = (gesture.finger - gesture.chosen as f64) as f32;
        effects.push(Effect::One(One::Add(rest.clamp(-0.59, 0.59))));
        if lift == Some(Lift::Pick) {
            effects.push(Effect::One(One::End));
        } else {
            self.fallen_back = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(route: &mut Route, inputs: &[Input], now: Instant) -> Vec<Effect> {
        inputs
            .iter()
            .flat_map(|&input| route.on(input, now))
            .collect()
    }

    fn one(effects: impl IntoIterator<Item = One>) -> Vec<Effect> {
        effects.into_iter().map(Effect::One).collect()
    }

    #[test]
    fn view_2_takes_a_slide_and_its_process_ends_after_a_while() {
        let (mut route, now) = (Route::default(), Instant::now());
        let effects = all(
            &mut route,
            &[
                Input::Prepare,
                Input::Begin,
                // A quick short slide goes to the next window.
                Input::Add(0.7),
                Input::Add(0.1),
                Input::Shown(1),
                Input::Add(1.0),
                Input::End,
                Input::Closed(1),
            ],
            now,
        );
        assert_eq!(
            effects,
            [
                Effect::Start,
                Effect::Open(1),
                Effect::Step(1),
                Effect::Step(1),
                Effect::Pick
            ]
        );
        assert_eq!(route.deadline(), Some(now + IDLE));
        assert_eq!(route.on(Input::Tick, now + IDLE / 2), []);
        assert_eq!(route.on(Input::Tick, now + IDLE), [Effect::Quit]);
        assert_eq!(route.deadline(), None);
    }

    #[test]
    fn a_touch_without_a_slide_ends_the_process_too() {
        let (mut route, now) = (Route::default(), Instant::now());
        assert_eq!(route.on(Input::Prepare, now), [Effect::Start]);
        assert_eq!(route.on(Input::Tick, now + IDLE), [Effect::Quit]);
    }

    #[test]
    fn view_1_takes_the_gesture_that_the_graphics_card_cannot_show() {
        let (mut route, now) = (Route::default(), Instant::now());
        all(&mut route, &[Input::Begin, Input::Add(2.0)], now);
        let mut effects = vec![Effect::Kill];
        effects.extend(one([One::Begin, One::Add(2.0), One::Add(0.0)]));
        assert_eq!(route.on(Input::Failed(1), now), effects);
        // The rest of the slide goes there, and nothing waits or tries again.
        assert_eq!(route.deadline(), None);
        assert_eq!(
            all(&mut route, &[Input::Add(0.5), Input::End], now),
            one([One::Add(0.5), One::End])
        );
        // The next slide tries View 2 again.
        assert_eq!(
            route.on(Input::Begin, now),
            [Effect::Start, Effect::Open(2)]
        );
    }

    #[test]
    fn a_slide_that_ended_before_the_failure_still_switches() {
        let (mut route, now) = (Route::default(), Instant::now());
        all(
            &mut route,
            &[Input::Begin, Input::Add(0.7), Input::End],
            now,
        );
        let mut effects = vec![Effect::Kill];
        effects.extend(one([One::Begin, One::Add(1.0)]));
        effects.extend([Effect::One(One::Add(-0.3)), Effect::One(One::End)]);
        let given = route.on(Input::Failed(1), now);
        assert_eq!(given.len(), effects.len());
        for (given, expected) in given.iter().zip(&effects) {
            match (given, expected) {
                (Effect::One(One::Add(a)), Effect::One(One::Add(b))) => {
                    assert!((a - b).abs() < 1e-6, "{a} {b}");
                }
                _ => assert_eq!(given, expected),
            }
        }
        // A cancelled one needs no view at all.
        all(&mut route, &[Input::Begin, Input::Cancel], now);
        assert_eq!(route.on(Input::Failed(2), now), [Effect::Kill]);
    }

    #[test]
    fn a_view_that_is_late_or_gone_gives_way_and_leaves_the_screen() {
        let (mut route, now) = (Route::default(), Instant::now());
        route.on(Input::Begin, now);
        assert_eq!(route.on(Input::Tick, now + SHOW_LIMIT / 2), []);
        let given = route.on(Input::Tick, now + SHOW_LIMIT);
        assert_eq!(given[..2], [Effect::Kill, Effect::One(One::Begin)]);
        assert_eq!(route.on(Input::End, now), one([One::End]));

        all(&mut route, &[Input::Begin], now);
        assert_eq!(route.on(Input::Gone, now)[0], Effect::One(One::Begin));

        // Stuck after the finger lifted: it goes, and no other view comes.
        all(&mut route, &[Input::Cancel, Input::Begin], now);
        all(&mut route, &[Input::Shown(3), Input::End], now);
        assert_eq!(route.deadline(), Some(now + CLOSE_LIMIT));
        assert_eq!(route.on(Input::Tick, now + CLOSE_LIMIT), [Effect::Kill]);
    }

    #[test]
    fn a_window_picked_in_view_2_never_goes_to_view_1() {
        let (mut route, now) = (Route::default(), Instant::now());
        // The finger lifts before the first picture is on the screen, and the
        // limit for that passes right after View 2 chose the window.
        all(
            &mut route,
            &[Input::Begin, Input::Add(1.0), Input::End],
            now,
        );
        assert_eq!(
            route.on(Input::Picked(1, Some(7)), now),
            [Effect::Activate(7)]
        );
        assert_eq!(route.on(Input::Tick, now + SHOW_LIMIT), []);
        assert_eq!(route.on(Input::Failed(1), now), [Effect::Kill]);
    }

    #[test]
    fn a_pick_that_comes_after_view_1_took_the_gesture_moves_nothing() {
        let (mut route, now) = (Route::default(), Instant::now());
        all(
            &mut route,
            &[Input::Begin, Input::Add(1.0), Input::End],
            now,
        );
        let given = route.on(Input::Tick, now + SHOW_LIMIT);
        assert_eq!(given.last(), Some(&Effect::One(One::End)));
        assert_eq!(route.on(Input::Picked(1, Some(7)), now), []);
    }

    #[test]
    fn a_host_that_stops_cancels_the_gesture_it_gave_view_1() {
        let (mut route, now) = (Route::default(), Instant::now());
        all(
            &mut route,
            &[Input::Begin, Input::Add(1.0), Input::Failed(1)],
            now,
        );
        assert_eq!(route.on(Input::Stop, now), one([One::Cancel]));
        assert!(route.ended());
    }

    #[test]
    fn a_host_that_stops_takes_view_2_off_the_screen_but_lets_a_pick_finish() {
        let (mut route, now) = (Route::default(), Instant::now());
        all(&mut route, &[Input::Begin, Input::Shown(1)], now);
        assert_eq!(route.on(Input::Stop, now), [Effect::Kill]);
        assert!(route.ended());

        let mut route = Route::default();
        all(
            &mut route,
            &[Input::Begin, Input::Shown(1), Input::End],
            now,
        );
        assert_eq!(route.on(Input::Stop, now), []);
        assert!(!route.ended());
        assert_eq!(route.on(Input::Closed(1), now), [Effect::Quit]);
        assert!(route.ended());
    }

    #[test]
    fn a_new_gesture_does_not_wait_for_the_last_to_close() {
        let (mut route, now) = (Route::default(), Instant::now());
        all(
            &mut route,
            &[Input::Begin, Input::Shown(1), Input::End],
            now,
        );
        assert_eq!(route.on(Input::Begin, now), [Effect::Open(2)]);
        // The news of the old one changes nothing.
        all(&mut route, &[Input::Closed(1), Input::Failed(1)], now);
        assert_eq!(route.on(Input::Add(1.0), now), [Effect::Step(1)]);
    }
}
