//! Turns touch positions into edge slides. This module makes no Windows calls.

/// Width of each edge strip.
const STRIP_MM: f64 = 8.0;
/// How far a finger moves before the touch becomes a slide or a normal touch.
const START_MM: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Bottom,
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
    /// Distance since the last event. Up and right are positive.
    Moved(Edge, f64),
    Ended,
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
    state: State,
}

impl Recognizer {
    pub fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            state: State::Idle,
        }
    }

    /// Takes every finger currently on the pad.
    pub fn update(&mut self, contacts: &[Contact], button_held: bool) -> Option<Event> {
        let was_sliding = matches!(self.state, State::Sliding { .. });
        let ended = was_sliding.then_some(Event::Ended);

        if contacts.is_empty() {
            self.state = State::Idle;
            return ended;
        }
        let [contact] = *contacts else {
            self.state = State::Ignored;
            return ended;
        };
        if button_held {
            self.state = State::Ignored;
            return ended;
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
                let distance = match edge {
                    Edge::Left | Edge::Right => last.y - contact.y,
                    Edge::Bottom => contact.x - last.x,
                };
                self.state = State::Sliding {
                    edge,
                    last: contact,
                };
                (distance != 0.0).then_some(Event::Moved(edge, distance))
            }
            // The finger was replaced by another one between two reports.
            State::Pending { .. } | State::Sliding { .. } => {
                self.state = State::Ignored;
                ended
            }
            State::Ignored => None,
        }
    }

    fn in_strip(&self, c: Contact) -> bool {
        self.edge_for(c, true).is_some() || self.edge_for(c, false).is_some()
    }

    /// The edge a touch at `start` controls when it moves in the given direction.
    fn edge_for(&self, start: Contact, horizontal: bool) -> Option<Edge> {
        if horizontal {
            (start.y >= self.height - STRIP_MM).then_some(Edge::Bottom)
        } else if start.x <= STRIP_MM {
            Some(Edge::Left)
        } else if start.x >= self.width - STRIP_MM {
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

    fn at(x: f64, y: f64) -> Contact {
        Contact { id: 1, x, y }
    }

    /// Replays one finger along a path, then lifts it.
    fn replay(path: &[(f64, f64)]) -> Vec<Event> {
        let mut r = Recognizer::new(W, H);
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
            [
                Event::Started(Edge::Right),
                Event::Moved(Edge::Right, 5.0),
                Event::Ended
            ]
        );
        assert_eq!(
            replay(&[(2.0, 20.0), (2.0, 23.0), (2.0, 28.0)]),
            [
                Event::Started(Edge::Left),
                Event::Moved(Edge::Left, -5.0),
                Event::Ended
            ]
        );
    }

    #[test]
    fn sliding_right_along_the_bottom_is_positive() {
        assert_eq!(
            replay(&[(50.0, 70.0), (53.0, 70.0), (57.0, 70.0)]),
            [
                Event::Started(Edge::Bottom),
                Event::Moved(Edge::Bottom, 4.0),
                Event::Ended
            ]
        );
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
    }

    #[test]
    fn a_second_finger_cancels_until_every_finger_lifts() {
        let mut r = Recognizer::new(W, H);
        r.update(&[at(2.0, 50.0)], false);
        r.update(&[at(2.0, 45.0)], false);
        let second = Contact {
            id: 2,
            x: 60.0,
            y: 30.0,
        };
        assert_eq!(
            r.update(&[at(2.0, 44.0), second], false),
            Some(Event::Ended)
        );
        assert_eq!(r.update(&[at(2.0, 30.0)], false), None);
        r.update(&[], false);
        r.update(&[at(2.0, 50.0)], false);
        assert_eq!(
            r.update(&[at(2.0, 45.0)], false),
            Some(Event::Started(Edge::Left))
        );
    }

    #[test]
    fn a_held_button_prevents_a_slide() {
        let mut r = Recognizer::new(W, H);
        r.update(&[at(2.0, 50.0)], true);
        assert_eq!(r.update(&[at(2.0, 40.0)], false), None);
    }
}
