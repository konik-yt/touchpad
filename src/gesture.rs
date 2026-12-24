//! Turns touch positions into edge slides. This module makes no Windows calls.

/// How far a finger moves before the touch becomes a slide or a normal touch.
const START_MM: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Bottom,
    Top,
}

impl Edge {
    pub fn is_level(self) -> bool {
        matches!(self, Edge::Top | Edge::Bottom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// A place that can be tapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spot {
    Edge(Edge),
    Corner(Corner),
}

/// The width of each edge strip in millimetres. An edge that is off has none.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Strips {
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub bottom: Option<f64>,
    pub top: Option<f64>,
}

/// One finger on the pad, in millimetres from the top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub id: u32,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Started(Edge),
    Moved {
        /// Distance along the edge since the last event. Up and right are positive.
        mm: f64,
        /// How far the finger is from the edge now, in millimetres.
        from_edge: f64,
    },
    /// Every finger lifted.
    Ended,
    /// The slide stopped for another reason, such as a second finger or a pause.
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
enum State {
    /// No finger is on the pad.
    Idle,
    /// A finger landed in a strip and has not moved far enough to decide.
    Pending {
        start: Contact,
    },
    Sliding {
        edge: Edge,
        last: Contact,
    },
    /// A normal touch. It lasts until every finger lifts.
    Ignored,
}

pub struct Recognizer {
    width: f64,
    height: f64,
    strips: Strips,
    state: State,
}

impl Recognizer {
    pub fn new(width: f64, height: f64, strips: Strips) -> Self {
        Self {
            width,
            height,
            strips,
            state: State::Idle,
        }
    }

    /// Whether the next contact begins a new touch.
    pub fn is_idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    /// The edges that a pending touch could still become.
    pub fn pending_edges(&self) -> [Option<Edge>; 2] {
        match self.state {
            State::Pending { start } => [self.edge_for(start, true), self.edge_for(start, false)],
            _ => [None, None],
        }
    }

    pub fn set_strips(&mut self, strips: Strips) {
        self.strips = strips;
    }

    /// Stops a slide in progress and ignores the touch until every finger lifts.
    pub fn cancel(&mut self) {
        if matches!(self.state, State::Sliding { .. }) {
            self.state = State::Ignored;
        }
    }

    /// Takes every finger currently on the pad. A blocked touch stays normal
    /// until every finger lifts.
    pub fn update(&mut self, contacts: &[Contact], blocked: bool) -> Option<Event> {
        let was_sliding = matches!(self.state, State::Sliding { .. });

        if contacts.is_empty() {
            self.state = State::Idle;
            return was_sliding.then_some(if blocked {
                Event::Cancelled
            } else {
                Event::Ended
            });
        }
        let cancelled = was_sliding.then_some(Event::Cancelled);
        let [contact] = *contacts else {
            self.state = State::Ignored;
            return cancelled;
        };
        if blocked {
            self.state = State::Ignored;
            return cancelled;
        }

        match self.state {
            State::Idle => {
                self.state = if self.in_strip(contact) {
                    State::Pending { start: contact }
                } else {
                    State::Ignored
                };
                None
            }
            State::Pending { start } if start.id == contact.id => {
                let dx = contact.x - start.x;
                let dy = contact.y - start.y;
                if dx.abs().max(dy.abs()) < START_MM {
                    return None;
                }
                match self.edge_for(start, dx.abs() > dy.abs()) {
                    Some(edge) => {
                        self.state = State::Sliding {
                            edge,
                            last: contact,
                        };
                        Some(Event::Started(edge))
                    }
                    None => {
                        self.state = State::Ignored;
                        None
                    }
                }
            }
            State::Sliding { edge, last } if last.id == contact.id => {
                let mm = if edge.is_level() {
                    contact.x - last.x
                } else {
                    last.y - contact.y
                };
                self.state = State::Sliding {
                    edge,
                    last: contact,
                };
                (mm != 0.0).then(|| Event::Moved {
                    mm,
                    from_edge: self.distance_from(edge, contact),
                })
            }
            // The finger was replaced by another one between two reports.
            State::Pending { .. } | State::Sliding { .. } => {
                self.state = State::Ignored;
                cancelled
            }
            State::Ignored => None,
        }
    }

    /// Never negative, because a report can lie just outside the pad.
    fn distance_from(&self, edge: Edge, c: Contact) -> f64 {
        let distance = match edge {
            Edge::Left => c.x,
            Edge::Right => self.width - c.x,
            Edge::Bottom => self.height - c.y,
            Edge::Top => c.y,
        };
        distance.max(0.0)
    }

    fn in_strip(&self, c: Contact) -> bool {
        self.edge_for(c, true).is_some() || self.edge_for(c, false).is_some()
    }

    /// The edge a touch at `start` controls when it moves in the given direction.
    fn edge_for(&self, start: Contact, horizontal: bool) -> Option<Edge> {
        let within = |strip: Option<f64>, distance: f64| strip.is_some_and(|mm| distance <= mm);
        if horizontal {
            let top = within(self.strips.top, start.y);
            let bottom = within(self.strips.bottom, self.height - start.y);
            match (top, bottom) {
                (true, true) => Some(if start.y <= self.height - start.y {
                    Edge::Top
                } else {
                    Edge::Bottom
                }),
                (true, false) => Some(Edge::Top),
                (false, true) => Some(Edge::Bottom),
                (false, false) => None,
            }
        } else if within(self.strips.left, start.x) {
            Some(Edge::Left)
        } else if within(self.strips.right, self.width - start.x) {
            Some(Edge::Right)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f64 = 117.0;
    const H: f64 = 72.0;
    const STRIPS: Strips = Strips {
        left: Some(8.0),
        right: Some(8.0),
        bottom: Some(8.0),
        top: Some(8.0),
    };

    fn at(x: f64, y: f64) -> Contact {
        Contact { id: 1, x, y }
    }

    fn moved(mm: f64, from_edge: f64) -> Event {
        Event::Moved { mm, from_edge }
    }

    /// Replays one finger along a path, then lifts it.
    fn replay(path: &[(f64, f64)]) -> Vec<Event> {
        let mut r = Recognizer::new(W, H, STRIPS);
        let mut events: Vec<_> = path
            .iter()
            .filter_map(|&(x, y)| r.update(&[at(x, y)], false))
            .collect();
        events.extend(r.update(&[], false));
        events
    }

    #[test]
    fn sliding_up_an_edge_is_positive() {
        assert_eq!(
            replay(&[(115.0, 50.0), (115.0, 47.0), (115.0, 42.0)]),
            [Event::Started(Edge::Right), moved(5.0, 2.0), Event::Ended]
        );
        assert_eq!(
            replay(&[(2.0, 20.0), (2.0, 23.0), (2.0, 28.0)]),
            [Event::Started(Edge::Left), moved(-5.0, 2.0), Event::Ended]
        );
    }

    #[test]
    fn sliding_right_along_the_bottom_is_positive() {
        assert_eq!(
            replay(&[(50.0, 70.0), (53.0, 70.0), (57.0, 70.0)]),
            [Event::Started(Edge::Bottom), moved(4.0, 2.0), Event::Ended]
        );
    }

    #[test]
    fn sliding_right_along_the_top_is_positive() {
        assert_eq!(
            replay(&[(50.0, 2.0), (53.0, 2.0), (57.0, 2.0)]),
            [Event::Started(Edge::Top), moved(4.0, 2.0), Event::Ended]
        );
    }

    #[test]
    fn a_movement_carries_the_distance_from_its_edge() {
        for (edge, path) in [
            (Edge::Left, [(2.0, 50.0), (2.0, 47.0), (30.0, 42.0)]),
            (Edge::Right, [(115.0, 50.0), (115.0, 47.0), (87.0, 42.0)]),
            (Edge::Bottom, [(50.0, 70.0), (53.0, 70.0), (58.0, 42.0)]),
            (Edge::Top, [(50.0, 2.0), (53.0, 2.0), (58.0, 30.0)]),
        ] {
            assert_eq!(
                replay(&path),
                [Event::Started(edge), moved(5.0, 30.0), Event::Ended]
            );
        }
    }

    #[test]
    fn the_distance_from_the_edge_is_never_negative() {
        assert_eq!(
            replay(&[(115.0, 50.0), (115.0, 47.0), (117.5, 42.0)])[1],
            moved(5.0, 0.0)
        );
    }

    #[test]
    fn moving_only_away_from_the_edge_sends_nothing() {
        assert_eq!(
            replay(&[(115.0, 50.0), (115.0, 47.0), (80.0, 47.0)]),
            [Event::Started(Edge::Right), Event::Ended]
        );
    }

    #[test]
    fn swiping_down_from_the_top_stays_a_normal_touch() {
        assert_eq!(replay(&[(50.0, 1.0), (50.0, 5.0), (60.0, 30.0)]), []);
    }

    #[test]
    fn the_nearer_edge_wins_where_top_and_bottom_overlap() {
        let strips = Strips {
            top: Some(30.0),
            bottom: Some(30.0),
            ..STRIPS
        };
        for (y, edge) in [(22.0, Edge::Top), (28.0, Edge::Bottom)] {
            let mut r = Recognizer::new(W, 50.0, strips);
            r.update(&[at(50.0, y)], false);
            assert_eq!(
                r.update(&[at(53.0, y)], false),
                Some(Event::Started(edge)),
                "{y}"
            );
        }
    }

    #[test]
    fn taps_do_nothing() {
        assert_eq!(replay(&[(115.0, 50.0), (115.5, 49.0)]), []);
    }

    #[test]
    fn a_finger_from_the_middle_never_starts_a_slide() {
        assert_eq!(replay(&[(60.0, 30.0), (115.0, 30.0), (115.0, 10.0)]), []);
    }

    #[test]
    fn moving_away_from_the_edge_stays_a_normal_touch() {
        assert_eq!(replay(&[(115.0, 30.0), (112.0, 30.0), (112.0, 10.0)]), []);
    }

    #[test]
    fn direction_picks_the_edge_in_a_corner() {
        assert_eq!(
            replay(&[(2.0, 70.0), (2.0, 67.0)])[0],
            Event::Started(Edge::Left)
        );
        assert_eq!(
            replay(&[(2.0, 70.0), (5.0, 70.0)])[0],
            Event::Started(Edge::Bottom)
        );
        assert_eq!(
            replay(&[(2.0, 2.0), (2.0, 5.0)])[0],
            Event::Started(Edge::Left)
        );
        assert_eq!(
            replay(&[(2.0, 2.0), (5.0, 2.0)])[0],
            Event::Started(Edge::Top)
        );
        assert_eq!(
            replay(&[(115.0, 2.0), (112.0, 2.0)])[0],
            Event::Started(Edge::Top)
        );
    }

    #[test]
    fn a_lift_ends_the_slide() {
        // Touchpads can repeat the last position before reporting the lift.
        assert_eq!(
            replay(&[(115.0, 50.0), (115.0, 47.0), (115.0, 42.0), (115.0, 42.0)]),
            [Event::Started(Edge::Right), moved(5.0, 2.0), Event::Ended]
        );
    }

    #[test]
    fn a_second_finger_cancels_until_every_finger_lifts() {
        let mut r = Recognizer::new(W, H, STRIPS);
        r.update(&[at(2.0, 50.0)], false);
        r.update(&[at(2.0, 45.0)], false);
        let second = Contact {
            id: 2,
            x: 60.0,
            y: 30.0,
        };
        assert_eq!(
            r.update(&[at(2.0, 44.0), second], false),
            Some(Event::Cancelled)
        );
        assert_eq!(r.update(&[at(2.0, 40.0), second], false), None);
        assert_eq!(r.update(&[at(2.0, 30.0)], false), None);
        assert_eq!(r.update(&[], false), None);
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
    }

    #[test]
    fn a_block_cancels_a_slide_once() {
        let mut r = Recognizer::new(W, H, STRIPS);
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
        assert_eq!(r.update(&[at(2.0, 44.0)], true), Some(Event::Cancelled));
        assert_eq!(r.update(&[at(2.0, 40.0)], true), None);
        assert_eq!(r.update(&[at(2.0, 35.0)], false), None);
        assert_eq!(r.update(&[], false), None);

        // Blocking on the lift report itself also cancels and returns to idle.
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
        assert_eq!(r.update(&[], true), Some(Event::Cancelled));
        assert!(r.is_idle());
        assert_eq!(r.update(&[], false), None);
    }

    #[test]
    fn a_replaced_finger_cancels_a_slide_once() {
        let mut r = Recognizer::new(W, H, STRIPS);
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
        let other = Contact {
            id: 2,
            x: 2.0,
            y: 44.0,
        };
        assert_eq!(r.update(&[other], false), Some(Event::Cancelled));
        assert_eq!(
            r.update(
                &[Contact {
                    id: 2,
                    x: 2.0,
                    y: 35.0
                }],
                false
            ),
            None
        );
        assert_eq!(r.update(&[], false), None);
        assert!(r.is_idle());
    }

    #[test]
    fn a_blocked_touch_never_starts_a_slide() {
        let mut r = Recognizer::new(W, H, STRIPS);
        r.update(&[at(2.0, 50.0)], true);
        assert_eq!(r.update(&[at(2.0, 40.0)], false), None);
    }

    #[test]
    fn strips_can_be_wider_or_off() {
        let strips = Strips {
            left: None,
            right: Some(20.0),
            bottom: None,
            top: None,
        };
        let mut r = Recognizer::new(W, H, strips);
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(r.update(&[at(2.0, 40.0)], false), None);
        r.update(&[], false);
        r.update(&[at(100.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(100.0, 40.0)], false),
            Some(Event::Started(Edge::Right))
        );
    }

    #[test]
    fn pending_edges_lists_what_a_touch_could_become() {
        let mut r = Recognizer::new(W, H, STRIPS);
        assert_eq!(r.pending_edges(), [None, None]);

        // Middle of the pad is ignored.
        r.update(&[at(60.0, 36.0)], false);
        assert_eq!(r.pending_edges(), [None, None]);
        r.update(&[], false);

        // One edge strip.
        r.update(&[at(2.0, 36.0)], false);
        assert_eq!(r.pending_edges(), [None, Some(Edge::Left)]);
        // Once the slide starts, it is no longer pending.
        r.update(&[at(2.0, 30.0)], false);
        assert_eq!(r.pending_edges(), [None, None]);
        r.update(&[], false);

        // A corner can become either edge.
        r.update(&[at(2.0, 70.0)], false);
        assert_eq!(r.pending_edges(), [Some(Edge::Bottom), Some(Edge::Left)]);
        r.update(&[], false);

        // A blocked landing is ignored, not pending.
        r.update(&[at(2.0, 70.0)], true);
        assert_eq!(r.pending_edges(), [None, None]);
        r.update(&[], false);

        // An edge that is off is not included.
        r.set_strips(Strips {
            bottom: None,
            ..STRIPS
        });
        r.update(&[at(2.0, 70.0)], false);
        assert_eq!(r.pending_edges(), [None, Some(Edge::Left)]);
    }

    #[test]
    fn cancel_ignores_the_rest_of_the_slide() {
        let mut r = Recognizer::new(W, H, STRIPS);
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
        r.cancel();
        assert_eq!(r.update(&[at(2.0, 35.0)], false), None);
        assert_eq!(r.update(&[], false), None);
        assert!(r.is_idle());

        // The next touch starts a slide again.
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
    }
}
