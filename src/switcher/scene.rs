//! The motion of the deck. This module makes no Windows calls.
//!
//! Every card has a pose in a small 3D world, seen by one camera that also sees the
//! floor. The deck gives each card a pose from its distance to the middle. Opening
//! and leaving blend that live pose with another one, so the finger can move or
//! lift at any time without a jump.

use super::{CardView, DotView, Frame, Place, TitleView};

/// How long each phase takes, in seconds.
const OPEN: f32 = 0.28;
const SWITCH: f32 = 0.22;
const CANCEL: f32 = 0.18;
/// How long the card that has arrived takes to fade into its real window.
const FADE: f32 = 0.08;
/// How much later each further card leaves the middle, and for how many cards.
const STAGGER: f32 = 0.02;
const STAGGERED: f32 = 4.0;
const PICTURE_FADE: f32 = 0.12;

const LONGEST_STEP: f32 = 0.05;
/// The spring is computed in pieces of this length, so that slow and fast
/// screens show the same motion.
const PIECE: f32 = 0.004;
/// The spring between the finger and the deck. It is 95% there after 68 ms.
const STIFFNESS: f32 = 70.0;
/// The same after the lift, when there is no finger to follow.
const CALM: f32 = 40.0;
/// After this time without movement, the nearest card is pulled to the middle.
const REST_AFTER: f32 = 0.08;
/// How quickly the pull grows, and how quickly the finger takes over again.
const PULL: f32 = 16.0;
const RELEASE: f32 = 30.0;
/// A finger that trembles by less than this many cards counts as resting.
const TREMBLE: f64 = 0.02;
/// How far a card that is alone can be pulled, in cards. There is no other window
/// to go to, so it comes back when the finger rests.
const ALONE: f64 = 0.2;

/// How far past the seam a card goes before it changes sides. Two windows need
/// this, because the other card rests exactly on the seam.
const PAST_SEAM: f64 = 0.2;
/// How long a card takes to appear after it changed sides.
const REVEAL: f32 = 0.1;

/// The part of the overlay's height where the middle of the deck is.
const DECK_Y: f32 = 0.43;
/// The largest middle card, as parts of the overlay's height and width.
const CARD_HEIGHT: f32 = 0.46;
const CARD_WIDTH: f32 = 0.5;

// The lengths below are parts of the unit from `Scene::new`.

/// The distance to the viewer. A smaller one makes the perspective stronger.
const DISTANCE: f32 = 1.5;
/// How high the eye is above the middle of the deck, and how deep the floor is
/// below it.
const EYE: f32 = 0.09;
const FLOOR: f32 = 0.4;
const TITLE_GAP: f32 = 0.044;
const TITLE_SLIDE: f32 = 0.06;
const DOT_SPACING: f32 = 0.079;
const DOT_RADIUS: f32 = 0.0042;
const RISE: f32 = 0.056;

/// The deck moves the floor by this many dots for each card. It is a whole
/// number, so the floor looks the same whenever a card is in the middle.
const SCROLL: f64 = 2.0;
const DIM: f32 = 0.86;

const RIPPLES: usize = 8;
const RIPPLE_LIFE: f32 = 0.75;

/// What the scene knows about a window.
#[derive(Debug, Clone, Copy)]
pub struct Card {
    /// The real place of the window on the overlay. `None` if it is minimized
    /// or on another monitor.
    pub place: Option<Place>,
    /// Width divided by height, for the shape of the card.
    pub aspect: f32,
}

/// A card and what changes about it over time.
struct Slot {
    place: Option<Place>,
    /// Its size in the middle of the deck.
    size: (f32, f32),
    /// Its number in an endless row of cards. It changes by the number of cards
    /// when the card goes to the other side of the deck.
    number: i64,
    /// How much of the card is back after it changed sides, from 0 to 1.
    reveal: f32,
    /// How many cards leave the middle before this one.
    rank: f32,
    has_picture: bool,
    picture: f32,
}

/// Where a card is in the world and how it looks. `x` and `y` are from the eye,
/// and `z` is the distance behind the glass, all in pixels.
#[derive(Clone, Copy)]
struct Pose {
    x: f32,
    y: f32,
    z: f32,
    /// How far it is turned around its vertical axis, in radians.
    turn: f32,
    size: (f32, f32),
    radius: f32,
    opacity: f32,
    shade: f32,
    shadow: f32,
    glow: f32,
}

impl Pose {
    fn blend(self, to: Pose, share: f32) -> Pose {
        let mix = |from: f32, to: f32| mix(from, to, share);
        Pose {
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            z: mix(self.z, to.z),
            turn: mix(self.turn, to.turn),
            size: (mix(self.size.0, to.size.0), mix(self.size.1, to.size.1)),
            radius: mix(self.radius, to.radius),
            opacity: mix(self.opacity, to.opacity),
            shade: mix(self.shade, to.shade),
            shadow: mix(self.shadow, to.shadow),
            glow: mix(self.glow, to.glow),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Leave {
    Switch,
    Cancel,
}

/// The dots that stand up under a card.
#[derive(Clone, Copy)]
struct Mound {
    x: f32,
    z: f32,
    width: f32,
    strength: f32,
}

pub struct Scene {
    size: (f32, f32),
    scale: f32,
    /// Most lengths are parts of this one. It is the height of the overlay, or
    /// less if the overlay is narrow.
    unit: f32,
    /// The point of the overlay that the eye looks at. The horizon is there.
    eye: (f32, f32),
    slots: Vec<Slot>,
    from_front: bool,
    animate: bool,

    /// Where the finger is, in cards.
    finger: f64,
    /// Where the finger was when it last moved more than a tremble.
    anchor: f64,
    resting: f32,
    /// How much of the way from the finger to the nearest card is taken.
    pull: f32,
    /// Where the deck is, in cards, and its speed in cards per second.
    position: f64,
    speed: f64,

    started: bool,
    opened: f32,
    leaving: Option<(Leave, f32)>,
    /// The card that grows into its window while the deck leaves.
    hero: usize,
    /// The number of the card that was chosen at the last step.
    last_chosen: i64,
    /// The ages of the ripples, the oldest first.
    ripples: Vec<f32>,
}

impl Scene {
    /// `size` is the overlay in physical pixels, and `scale` is 1 at 96 DPI. The
    /// first card is the window in front if `from_front` is true. If `animate` is
    /// false, everything jumps to where it would end.
    pub fn new(
        size: (f32, f32),
        scale: f32,
        cards: Vec<Card>,
        from_front: bool,
        animate: bool,
    ) -> Self {
        let unit = size.1.min(size.0 * 0.625);
        let tallest = (size.1 * CARD_HEIGHT).min(unit * 0.5);
        let count = cards.len();
        let slots = cards.into_iter().enumerate().map(|(index, card)| {
            let aspect = if card.aspect.is_finite() {
                card.aspect.clamp(0.6, 2.2)
            } else {
                1.6
            };
            let width = (tallest * aspect).min(size.0 * CARD_WIDTH);
            let number = if index > count / 2 {
                index as i64 - count as i64
            } else {
                index as i64
            };
            Slot {
                place: card.place,
                size: (width, width / aspect),
                number,
                reveal: 1.0,
                rank: number.unsigned_abs() as f32,
                has_picture: false,
                picture: 0.0,
            }
        });
        Self {
            size,
            scale,
            unit,
            eye: (size.0 / 2.0, size.1 * DECK_Y - unit * EYE),
            slots: slots.collect(),
            from_front,
            animate,
            finger: 0.0,
            anchor: 0.0,
            resting: REST_AFTER,
            pull: 1.0,
            position: 0.0,
            speed: 0.0,
            started: false,
            opened: if animate { 0.0 } else { OPEN },
            leaving: None,
            hero: 0,
            last_chosen: 0,
            ripples: Vec::with_capacity(RIPPLES),
        }
    }

    /// Moves the deck by a number of cards. Positive goes to the next window.
    pub fn drag(&mut self, cards: f32) {
        if self.leaving.is_some() || self.slots.is_empty() || !cards.is_finite() {
            return;
        }
        self.finger += f64::from(cards);
        if self.slots.len() == 1 {
            self.finger = self.finger.clamp(-ALONE, ALONE);
        }
        if (self.finger - self.anchor).abs() > TREMBLE {
            self.anchor = self.finger;
            self.resting = 0.0;
        }
        if !self.animate {
            self.jump();
        }
    }

    /// The picture of a window is ready and fades in.
    pub fn picture_arrived(&mut self, index: usize) {
        if let Some(slot) = self.slots.get_mut(index) {
            slot.has_picture = true;
            if !self.started || !self.animate {
                slot.picture = 1.0;
            }
        }
    }

    /// The chosen window.
    pub fn chosen(&self) -> usize {
        self.index(self.finger.round() as i64)
    }

    /// The finger lifted. The chosen card grows into its window.
    pub fn switch(&mut self) {
        if self.leaving.is_some() {
            return;
        }
        self.hero = self.chosen();
        self.leaving = Some((Leave::Switch, 0.0));
        // The card goes to the middle from the side where it is now, even if the
        // finger went around the deck to reach it.
        if let Some(slot) = self.slots.get(self.hero) {
            self.finger = slot.number as f64;
            self.resting = REST_AFTER;
        }
    }

    /// The slide was cancelled. The first card goes back to its place.
    pub fn cancel(&mut self) {
        if self.leaving.is_none() {
            self.hero = 0;
            self.leaving = Some((Leave::Cancel, 0.0));
            self.resting = REST_AFTER;
        }
    }

    /// Moves time forward.
    pub fn step(&mut self, seconds: f32) {
        self.started = true;
        let seconds = if seconds.is_nan() {
            0.0
        } else {
            seconds.clamp(0.0, LONGEST_STEP)
        };
        if !self.animate {
            self.jump();
            if let Some((leave, time)) = &mut self.leaving {
                *time = length(*leave);
            }
            return;
        }
        let pieces = (seconds / PIECE).ceil().max(1.0);
        for _ in 0..pieces as usize {
            self.follow(seconds / pieces);
        }
        self.change_sides();

        self.opened = (self.opened + seconds).min(OPEN);
        for slot in &mut self.slots {
            slot.reveal = (slot.reveal + seconds / REVEAL).min(1.0);
            if slot.has_picture {
                slot.picture = (slot.picture + seconds / PICTURE_FADE).min(1.0);
            }
        }
        for age in &mut self.ripples {
            *age += seconds;
        }
        self.ripples.retain(|age| *age < RIPPLE_LIFE);
        let chosen = self.finger.round() as i64;
        if chosen != self.last_chosen && self.leaving.is_none() {
            if self.ripples.len() == RIPPLES {
                self.ripples.remove(0);
            }
            self.ripples.push(0.0);
        }
        self.last_chosen = chosen;
        if let Some((leave, time)) = &mut self.leaving {
            *time = (*time + seconds).min(length(*leave));
        }
    }

    /// Whether the next frame differs from this one without new input.
    pub fn is_moving(&self) -> bool {
        if self.slots.is_empty() || self.is_done() {
            return false;
        }
        self.leaving.is_some()
            || self.opened < OPEN
            || self.resting < REST_AFTER
            || self.pull < 1.0
            || self.position != self.finger.round()
            || !self.ripples.is_empty()
            || self
                .slots
                .iter()
                .any(|slot| slot.reveal < 1.0 || slot.has_picture && slot.picture < 1.0)
    }

    /// Whether the overlay can go away, after `switch` or `cancel`.
    pub fn is_done(&self) -> bool {
        self.leaving
            .is_some_and(|(leave, time)| self.slots.is_empty() || time >= length(leave))
    }

    pub fn frame(&self) -> Frame {
        if self.slots.is_empty() {
            return Frame::default();
        }
        // Everything but the cards is there to this degree.
        let there = match self.leaving {
            Some((leave, time)) => 1.0 - smooth(time / travel(leave)),
            None => 1.0,
        };
        let open = ease(self.opened / OPEN);
        // The title makes way before the card grows over it.
        let left = self.leaving.map_or(0.0, |(_, time)| time);
        let titles = self.titles(smooth(open * 4.0 - 3.0) * fall(left, 0.0, 0.06));
        Frame {
            dim: DIM * open * there,
            dots: self.dots(open, there, titles.first()),
            cards: self.cards(),
            titles,
        }
    }

    fn index(&self, number: i64) -> usize {
        number.rem_euclid(self.slots.len().max(1) as i64) as usize
    }

    /// Goes to the chosen card at once.
    fn jump(&mut self) {
        self.position = self.finger.round();
        self.last_chosen = self.position as i64;
        self.speed = 0.0;
        self.pull = 1.0;
        self.resting = REST_AFTER;
        self.change_sides();
        for slot in &mut self.slots {
            slot.reveal = 1.0;
        }
    }

    /// Moves the deck towards the finger, or to the nearest card if it rests.
    fn follow(&mut self, seconds: f32) {
        self.resting += seconds;
        if self.resting >= REST_AFTER {
            self.pull = 1.0 - (1.0 - self.pull) * (-seconds * PULL).exp();
            if self.pull > 0.999 {
                self.pull = 1.0;
            }
        } else {
            self.pull *= (-seconds * RELEASE).exp();
        }
        let nearest = self.finger.round();
        let target = self.finger + (nearest - self.finger) * f64::from(self.pull);

        // The exact motion of a critically damped spring, stable for any step.
        let stiffness = match self.leaving {
            Some(_) => CALM,
            None => STIFFNESS,
        };
        let (stiffness, seconds) = (f64::from(stiffness), f64::from(seconds));
        let away = self.position - target;
        let push = self.speed + stiffness * away;
        let decay = (-stiffness * seconds).exp();
        self.position = target + (away + push * seconds) * decay;
        self.speed = (self.speed - stiffness * push * seconds) * decay;

        let close = (self.position - nearest).abs() < 0.0005 && self.speed.abs() < 0.02;
        if self.pull == 1.0 && close {
            self.position = nearest;
            self.speed = 0.0;
        }
    }

    /// Sends cards that went past the seam to the other side of the deck. They
    /// are invisible at that moment. The card that grows into its window is not,
    /// so it stays on its side.
    fn change_sides(&mut self) {
        let count = self.slots.len() as i64;
        let reach = count as f64 / 2.0 + PAST_SEAM;
        let hero = self.leaving.map(|_| self.hero);
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let offset = slot.number as f64 - self.position;
            if offset.abs() > reach && Some(index) != hero {
                let turns = ((offset.abs() - reach) / count as f64).ceil() as i64;
                slot.number -= turns * count * offset.signum() as i64;
                slot.reveal = 0.0;
            }
        }
    }

    /// How far a card is from the middle, in cards.
    fn offset(&self, index: usize) -> f32 {
        (self.slots[index].number as f64 - self.position) as f32
    }

    /// Something about the card in the middle. Between two cards it is a mix.
    fn middle(&self, pick: fn(&Slot) -> f32) -> f32 {
        let low = self.position.floor();
        let at = |number: i64| pick(&self.slots[self.index(number)]);
        let share = smooth((self.position - low) as f32);
        mix(at(low as i64), at(low as i64 + 1), share)
    }

    /// The place of a card in the open deck.
    fn deck_pose(&self, index: usize) -> Pose {
        let slot = &self.slots[index];
        let offset = self.offset(index);
        let far = offset.abs();
        // This is steep in the middle and flat at the sides, so a card makes room
        // for the next one and then joins the stack.
        let aside = bend(offset);
        let back = (1.0 + offset * offset).sqrt() - 1.0;
        // The outer sides of the cards are evenly spaced, whatever their widths.
        let room = self.middle(|slot| slot.size.0) * 0.55 + self.unit * 0.34 - slot.size.0 * 0.45;
        // Quick movement makes the cards swing behind like signs on hinges.
        let swing = 0.16 * (self.speed as f32 * 0.07).tanh();

        // A card is gone before it reaches the seam and changes sides.
        let count = self.slots.len();
        let last = (count / 2) as f32;
        let seam = count as f32 / 2.0 + PAST_SEAM as f32;
        // A card that is alone never changes sides, so it does not fade there.
        let side = if self.slots.len() == 1 {
            1.0
        } else {
            fall(far, last, seam)
        };
        let opacity = fall(far, 2.5, 4.5) * side * smooth(slot.reveal);
        Pose {
            x: aside * room + offset * self.unit * 0.19,
            y: self.unit * EYE,
            z: self.unit * DISTANCE * (0.52 * aside * aside + 0.12 * back),
            turn: -1.02 * bend(offset * 1.4) - swing,
            size: slot.size,
            radius: 14.0 * self.scale,
            opacity,
            shade: (0.46 * aside * aside + 0.07 * back).min(0.85),
            shadow: 1.0 - 0.35 * aside * aside,
            glow: fall(far, 0.0, 0.6),
        }
    }

    /// The pose in which a card covers its real window exactly.
    fn real_pose(&self, place: Place) -> Pose {
        // A maximized window has square corners.
        let radius = if place.w >= self.size.0 { 0.0 } else { 8.0 };
        Pose {
            x: place.x + place.w / 2.0 - self.eye.0,
            y: place.y + place.h / 2.0 - self.eye.1,
            z: 0.0,
            turn: 0.0,
            size: (place.w, place.h),
            radius: radius * self.scale,
            opacity: 1.0,
            shade: 0.0,
            shadow: 0.0,
            glow: 0.0,
        }
    }

    /// The place of the window in front, if the deck starts there.
    fn front(&self) -> Option<Place> {
        self.slots[0].place.filter(|_| self.from_front)
    }

    /// The pose while the deck opens and after that.
    fn open_pose(&self, index: usize) -> Pose {
        let deck = self.deck_pose(index);
        if self.opened >= OPEN {
            return deck;
        }
        let Some(front) = self.front() else {
            let share = self.fan_out(index);
            return Pose {
                y: deck.y + self.unit * 0.14 * (1.0 - share),
                z: deck.z + self.unit * 0.25 * (1.0 - share),
                opacity: deck.opacity * smooth(share * 1.4),
                ..deck
            };
        };
        let open = ease(self.opened / OPEN);
        let real = self.real_pose(front);
        if index == 0 {
            // The opacity goes first. The card can already change sides while the
            // deck opens, and has to be able to vanish for that.
            let pose = real.blend(deck, open);
            return Pose {
                opacity: mix(1.0, deck.opacity, smooth(open * 5.0)),
                ..pose
            };
        }
        // The other cards start behind the first one, small enough to be hidden.
        // They come from the middle even if the first card is already leaving it.
        let share = self.fan_out(index);
        let middle = Pose {
            x: 0.0,
            y: self.unit * EYE,
            size: self.slots[0].size,
            ..real
        };
        let hiding = real.blend(middle, open);
        let fit = (hiding.size.0 / deck.size.0)
            .min(hiding.size.1 / deck.size.1)
            .min(1.0)
            * 0.9;
        let start = Pose {
            x: hiding.x,
            y: hiding.y,
            z: hiding.z + self.unit * 0.2,
            turn: 0.0,
            size: (deck.size.0 * fit, deck.size.1 * fit),
            shade: 0.6,
            shadow: 0.0,
            glow: 0.0,
            ..deck
        };
        let pose = start.blend(deck, share);
        Pose {
            opacity: deck.opacity * smooth(share * 4.0),
            ..pose
        }
    }

    /// How far a card has come out while the deck opens. The nearest go first.
    fn fan_out(&self, index: usize) -> f32 {
        let delay = self.slots[index].rank.min(STAGGERED) * STAGGER;
        ease((self.opened - delay) / (OPEN - STAGGERED * STAGGER))
    }

    fn pose(&self, index: usize) -> Pose {
        let open = self.open_pose(index);
        let Some((leave, time)) = self.leaving else {
            return open;
        };
        let share = ease(time / travel(leave));
        let goal = match leave {
            Leave::Switch => self.slots[self.hero].place,
            Leave::Cancel => self.front(),
        };
        match goal {
            Some(place) if index == self.hero => {
                let pose = open.blend(self.real_pose(place), share);
                let after = (time - travel(leave)) / FADE;
                Pose {
                    opacity: pose.opacity * (1.0 - smooth(after)),
                    ..pose
                }
            }
            // A window without a place comes closer and fades.
            None if index == self.hero && leave == Leave::Switch => {
                let grow = 1.0 + 0.14 * share;
                Pose {
                    size: (open.size.0 * grow, open.size.1 * grow),
                    opacity: open.opacity * fall(time / SWITCH, 0.25, 1.0),
                    shadow: open.shadow * (1.0 - share),
                    glow: open.glow * (1.0 - share),
                    ..open
                }
            }
            _ => Pose {
                z: open.z + self.unit * 0.5 * share,
                opacity: open.opacity * (1.0 - smooth(share * 1.25)),
                shadow: open.shadow * (1.0 - share),
                glow: open.glow * (1.0 - share),
                ..open
            },
        }
    }

    fn cards(&self) -> Vec<CardView> {
        let mut cards = Vec::with_capacity(self.slots.len().min(12));
        for (index, slot) in self.slots.iter().enumerate() {
            let pose = self.pose(index);
            if pose.opacity > 0.002 {
                cards.push(CardView {
                    index,
                    size: pose.size,
                    matrix: self.matrix(&pose),
                    radius: pose.radius,
                    opacity: pose.opacity,
                    shade: pose.shade,
                    shadow: pose.shadow,
                    glow: pose.glow,
                    picture: smooth(slot.picture),
                });
            }
        }
        // The last number of a matrix is how far away the middle of the card is.
        // It is the same order as the distance from the middle of the deck.
        cards.sort_unstable_by(|a, b| {
            let depth = |card: &CardView| card.matrix[3][3];
            depth(b).total_cmp(&depth(a)).then(b.index.cmp(&a.index))
        });
        // The chosen card is on top a moment early, as the deck is a little behind
        // the finger. While the deck opens, the first card still covers it.
        let top = match self.leaving {
            Some((Leave::Switch, _)) => Some(self.hero),
            None if self.opened >= OPEN => {
                Some(self.chosen()).filter(|&index| self.offset(index).abs() < 0.75)
            }
            _ => None,
        };
        if let Some(at) = cards.iter().position(|card| Some(card.index) == top) {
            cards[at..].rotate_left(1);
        }
        cards
    }

    /// Turns a card, moves it to its place and looks at it from the eye.
    fn matrix(&self, pose: &Pose) -> [[f32; 4]; 4] {
        let (sin, cos) = pose.turn.sin_cos();
        let distance = self.unit * DISTANCE;
        let across = sin / distance;
        let away = 1.0 + pose.z / distance;
        let (x, y) = self.eye;
        // The depth divided by `w` is between 0 and 1 for everything that is
        // more than a tenth of the distance in front of the eye.
        [
            [cos + x * across, y * across, across, across],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [pose.x + x * away, pose.y + y * away, away - 0.1, away],
        ]
    }

    fn titles(&self, there: f32) -> Vec<TitleView> {
        let mut titles = Vec::with_capacity(2);
        let low = self.position.floor();
        let y =
            self.size.1 * DECK_Y + self.middle(|slot| slot.size.1) / 2.0 + self.unit * TITLE_GAP;
        for number in [low, low + 1.0] {
            let offset = (number - self.position) as f32;
            let opacity = fall(offset.abs(), 0.1, 0.6) * there;
            if opacity > 0.002 {
                titles.push(TitleView {
                    index: self.index(number as i64),
                    x: self.size.0 / 2.0 + offset * self.unit * TITLE_SLIDE,
                    y,
                    opacity,
                });
            }
        }
        titles
    }

    /// Each card near the middle carries its own mound along, so the dots sink on
    /// one side while they rise on the other.
    fn mounds(&self, open: f32) -> [Mound; 2] {
        let low = self.position.floor();
        [low, low + 1.0].map(|number| {
            let offset = (number - self.position) as f32;
            let width = self.slots[self.index(number as i64)].size.0;
            Mound {
                x: offset * self.unit * 0.6,
                z: self.unit * -0.05,
                width: width * 0.36 + self.unit * 0.12,
                strength: fall(offset.abs(), 0.05, 0.8) * open,
            }
        })
    }

    fn dots(&self, open: f32, there: f32, title: Option<&TitleView>) -> Vec<DotView> {
        let mut dots = Vec::with_capacity(900);
        if open * there <= 0.002 {
            return dots;
        }
        let unit = self.unit;
        let distance = unit * DISTANCE;
        let floor = unit * (EYE + FLOOR);
        // A wider overlay gets wider gaps, not more dots.
        let spacing = DOT_SPACING * (unit * self.size.0 / 1.78).sqrt();
        let half = self.size.0 / 2.0;
        let shift = (-self.position * SCROLL).rem_euclid(1.0) as f32;
        let mounds = self.mounds(open);
        // The floor appears from under the first card outwards.
        let shown = open * unit * 6.5;
        let title = title.map_or((self.eye.0, -unit), |title| (self.eye.0, title.y));

        let (near, far) = (0.72, 2.3);
        let row_of = |away: f32| ((away - 1.0) * distance / spacing) as i32;
        for row in (row_of(near)..=row_of(far)).rev() {
            let z = row as f32 * spacing;
            let away = 1.0 + z / distance;
            let row_opacity = fall(away, 1.15, far) * fall(-away, -0.88, -near);
            if row_opacity * there < 0.01 {
                continue;
            }
            let columns = (half * away / spacing) as i32 + 1;
            for column in -columns..=columns {
                let x = (column as f32 + shift) * spacing;
                let aside = (x / away / half).abs();
                let from_middle = x.hypot(z);
                let mut opacity = row_opacity
                    * fall(aside, 0.45, 1.0)
                    * smooth((shown - from_middle) / (unit * 1.5))
                    * there;
                if opacity < 0.01 {
                    continue;
                }
                let mut flat = 1.0;
                for mound in &mounds {
                    let across = (x - mound.x) / mound.width;
                    let along = (z - mound.z) / (unit * 0.4);
                    flat *= 1.0 - mound.strength * bell(across * across + along * along);
                }
                for &age in &self.ripples {
                    flat *= 1.0 - self.ripple(age, from_middle);
                }
                let lit = 1.0 - flat;
                let lifted = (floor - unit * RISE * lit) / away;
                let place = (self.eye.0 + x / away, self.eye.1 + lifted);
                // Keeps the title easy to read.
                let (dx, dy) = (place.0 - title.0, place.1 - title.1);
                let (dx, dy) = (dx / (unit * 0.4), dy / (unit * 0.05));
                opacity *= mix(0.5, 1.0, lit) * (1.0 - 0.7 * bell(dx * dx + dy * dy));
                if opacity < 0.01 {
                    continue;
                }
                dots.push(DotView {
                    x: place.0,
                    y: place.1,
                    radius: unit * DOT_RADIUS * (1.0 + 0.6 * lit) / away,
                    lit,
                    opacity,
                });
            }
        }
        dots
    }

    /// How much a ripple lifts a dot at this distance from the middle.
    fn ripple(&self, age: f32, from_middle: f32) -> f32 {
        let life = age / RIPPLE_LIFE;
        // It slows down and gets wider and weaker on its way.
        let radius = self.unit * 1.7 * life * (1.6 - 0.6 * life);
        let width = self.unit * (0.13 + 0.12 * life);
        let away = (from_middle - radius) / width;
        0.55 * smooth(life * 8.0) * (1.0 - life) * bell(away * away)
    }
}

/// How long the card takes to reach its window.
fn travel(leave: Leave) -> f32 {
    match leave {
        Leave::Switch => SWITCH,
        Leave::Cancel => CANCEL,
    }
}

/// How long the whole phase takes.
fn length(leave: Leave) -> f32 {
    match leave {
        Leave::Switch => SWITCH + FADE,
        Leave::Cancel => CANCEL,
    }
}

fn mix(from: f32, to: f32, share: f32) -> f32 {
    // This form is exact at both ends.
    from * (1.0 - share) + to * share
}

/// Goes from 0 to 1 and starts and ends without speed.
fn smooth(share: f32) -> f32 {
    let share = share.clamp(0.0, 1.0);
    share * share * (3.0 - 2.0 * share)
}

/// Like `smooth`, but most of the way is done early. The end is calm.
fn ease(share: f32) -> f32 {
    smooth(1.0 - (1.0 - share.clamp(0.0, 1.0)).powf(2.2))
}

/// Falls from 1 at `from` to 0 at `to`.
fn fall(value: f32, from: f32, to: f32) -> f32 {
    smooth((to - value) / (to - from))
}

/// Follows the offset near 0 and bends towards 1 or -1 further away.
fn bend(offset: f32) -> f32 {
    offset / (1.0 + offset.abs().powi(3)).cbrt()
}

/// A round hill, 1 in the middle and 0 from a distance of 1. It takes the square
/// of the distance.
fn bell(squared: f32) -> f32 {
    let rest = (1.0 - squared).max(0.0);
    rest * rest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{Canvas, Rect};

    const FULL_HD: (f32, f32) = (1920.0, 1080.0);
    const FRONT: Place = Place {
        x: 160.0,
        y: 90.0,
        w: 1300.0,
        h: 800.0,
    };

    fn cards(count: usize) -> Vec<Card> {
        (0..count)
            .map(|i| Card {
                place: (i % 4 != 3).then_some(Place {
                    x: FRONT.x + 40.0 * i as f32,
                    y: FRONT.y + 20.0 * i as f32,
                    w: FRONT.w - 130.0 * (i % 5) as f32,
                    h: FRONT.h - 30.0 * (i % 3) as f32,
                }),
                aspect: [1.625, 1.78, 0.7, 1.33, 2.6][i % 5],
            })
            .collect()
    }

    fn scene(count: usize) -> Scene {
        Scene::new(FULL_HD, 1.0, cards(count), true, true)
    }

    fn run(scene: &mut Scene, seconds: f32) {
        for _ in 0..(seconds / 0.004).round() as usize {
            scene.step(0.004);
        }
    }

    fn project(card: &CardView, x: f32, y: f32) -> (f32, f32) {
        let m = &card.matrix;
        let at = |i: usize| x * m[0][i] + y * m[1][i] + m[3][i];
        (at(0) / at(3), at(1) / at(3))
    }

    fn corners(card: &CardView) -> [(f32, f32); 4] {
        let (x, y) = (card.size.0 / 2.0, card.size.1 / 2.0);
        [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| project(card, x, y))
    }

    fn assert_covers(card: &CardView, place: Place) {
        let (right, bottom) = (place.x + place.w, place.y + place.h);
        let expected = [
            (place.x, place.y),
            (right, place.y),
            (right, bottom),
            (place.x, bottom),
        ];
        for (seen, real) in corners(card).into_iter().zip(expected) {
            let away = (seen.0 - real.0).hypot(seen.1 - real.1);
            assert!(away < 0.5, "{seen:?} {real:?}");
        }
        assert_eq!((card.shade, card.shadow, card.glow), (0.0, 0.0, 0.0));
    }

    fn assert_finite(frame: &Frame) {
        assert!(frame.dim.is_finite());
        for c in &frame.cards {
            let looks = [c.size.0, c.size.1, c.radius, c.opacity, c.shade];
            let more = [c.shadow, c.glow, c.picture];
            let mut all = c.matrix.iter().flatten().chain(&looks).chain(&more);
            assert!(all.all(|v| v.is_finite()), "{c:?}");
            for (x, y) in corners(c) {
                assert!(x.is_finite() && y.is_finite(), "{c:?}");
            }
        }
        for d in &frame.dots {
            let mut all = [d.x, d.y, d.radius, d.lit, d.opacity].into_iter();
            assert!(all.all(f32::is_finite), "{d:?}");
        }
        for t in &frame.titles {
            assert!([t.x, t.y, t.opacity].iter().all(|v| v.is_finite()));
        }
    }

    /// The longest way that a corner of a card moves between two frames, if the
    /// card is visible in both.
    fn longest_move(before: &Frame, after: &Frame) -> f32 {
        let mut longest = 0.0f32;
        for a in before.cards.iter().filter(|c| c.opacity > 0.05) {
            let same = |c: &&CardView| c.index == a.index && c.opacity > 0.05;
            if let Some(b) = after.cards.iter().find(same) {
                for (p, q) in corners(a).into_iter().zip(corners(b)) {
                    longest = longest.max((p.0 - q.0).hypot(p.1 - q.1));
                }
            }
        }
        longest
    }

    #[test]
    fn a_card_that_is_alone_comes_back() {
        let mut alone = scene(1);
        run(&mut alone, 0.5);
        for _ in 0..50 {
            alone.drag(0.1);
            alone.step(0.008);
            let cards = alone.frame().cards;
            assert_eq!(cards.len(), 1);
            assert!(cards[0].opacity > 0.9, "{}", cards[0].opacity);
        }
        assert_eq!(alone.chosen(), 0);
        run(&mut alone, 1.0);
        assert_eq!(alone.position, 0.0);
    }

    #[test]
    fn the_first_card_starts_exactly_at_its_window() {
        for size in [FULL_HD, (2560.0, 1600.0), (1080.0, 1920.0)] {
            let mut windows = cards(5);
            let place = Place {
                w: size.0 * 0.7,
                ..FRONT
            };
            windows[0].place = Some(place);
            let mut scene = Scene::new(size, 1.0, windows, true, true);
            scene.picture_arrived(0);
            let frame = scene.frame();
            let first = frame.cards.last().unwrap();
            assert_eq!((first.index, first.opacity, first.picture), (0, 1.0, 1.0));
            assert_eq!(first.radius, 8.0);
            assert_covers(first, place);
            assert_eq!(frame.dim, 0.0);
        }
    }

    #[test]
    fn the_chosen_card_ends_exactly_at_its_window() {
        for (drag, wait) in [(0.0, 0.5), (1.0, 0.5), (2.0, 0.02), (-2.0, 0.1), (5.0, 0.0)] {
            let mut scene = scene(7);
            scene.drag(drag);
            run(&mut scene, wait);
            scene.switch();
            run(&mut scene, SWITCH);
            assert!(!scene.is_done());
            let frame = scene.frame();
            let hero = frame.cards.last().unwrap();
            assert_eq!(hero.index, scene.chosen());
            assert_covers(hero, cards(7)[hero.index].place.unwrap());
            assert!(hero.opacity > 0.99);
            assert_eq!(frame.cards.len(), 1);
            assert!(frame.dots.is_empty() && frame.titles.is_empty());
        }
    }

    #[test]
    fn a_cancelled_slide_brings_the_first_card_back() {
        let mut scene = scene(7);
        scene.drag(2.0);
        run(&mut scene, 0.4);
        scene.cancel();
        run(&mut scene, CANCEL + 0.004);
        assert!(scene.is_done());
        let frame = scene.frame();
        assert_eq!((frame.cards.len(), frame.cards[0].index), (1, 0));
        assert_covers(&frame.cards[0], FRONT);
    }

    #[test]
    fn the_card_nearest_to_the_finger_is_chosen() {
        for (count, drags, expected) in [
            (1, &[3.4][..], 0),
            (2, &[0.4], 0),
            (2, &[0.6], 1),
            (2, &[-0.6], 1),
            (2, &[2.0], 0),
            (3, &[-1.0], 2),
            (3, &[0.3, 0.3, 0.3], 1),
            (3, &[4.0], 1),
            (7, &[-0.4], 0),
            (7, &[-8.0], 6),
            (7, &[2.0, -3.0], 6),
            (7, &[0.5], 1),
        ] {
            let mut scene = scene(count);
            for &cards in drags {
                scene.drag(cards);
                assert!(scene.chosen() < count);
                scene.step(0.008);
            }
            assert_eq!(scene.chosen(), expected, "{count} {drags:?}");
        }
    }

    #[test]
    fn a_resting_finger_keeps_its_place_between_two_cards() {
        let mut scene = scene(7);
        scene.drag(0.4);
        run(&mut scene, 1.0);
        assert_eq!((scene.chosen(), scene.position), (0, 0.0));
        scene.drag(0.2);
        assert_eq!(scene.chosen(), 1);
        run(&mut scene, 1.0);
        assert_eq!(scene.position, 1.0);
    }

    #[test]
    fn the_deck_stays_close_to_a_moving_finger() {
        let mut scene = scene(7);
        run(&mut scene, 0.3);
        for _ in 0..50 {
            scene.drag(0.02);
            scene.step(0.004);
        }
        // This is 30 ms behind at 5 cards per second.
        let behind = scene.finger - scene.position;
        assert!(behind > 0.0 && behind < 0.17, "{behind}");
    }

    #[test]
    fn no_card_jumps_during_a_whole_slide() {
        for count in [1, 2, 3, 4, 5, 7, 12] {
            for direction in [1.0, -1.0] {
                for cancel in [false, true] {
                    // The last lift comes in the middle of the opening.
                    for browse in [400, 90, 25] {
                        let mut scene = scene(count);
                        let mut before = scene.frame();
                        for i in 0..browse + 90 {
                            // About 8 cards per second, with two pauses.
                            if i < browse && i % 150 < 100 {
                                scene.drag(0.032 * direction);
                            }
                            if i == browse && cancel {
                                scene.cancel();
                            } else if i == browse {
                                scene.switch();
                            }
                            scene.step(0.004);
                            let after = scene.frame();
                            assert_finite(&after);
                            let moved = longest_move(&before, &after);
                            assert!(moved < 60.0, "{count} {direction} {browse} {i}: {moved}");
                            before = after;
                        }
                        assert!(scene.is_done());
                    }
                }
            }
        }
    }

    #[test]
    fn a_card_fades_out_before_it_changes_sides() {
        for count in [2, 3, 4, 5, 7] {
            let mut scene = scene(count);
            run(&mut scene, 0.3);
            let mut before = scene.frame();
            for _ in 0..1500 {
                scene.drag(0.008);
                scene.step(0.004);
                let after = scene.frame();
                let opacity = |frame: &Frame, index| {
                    let mut found = frame.cards.iter().filter(|c| c.index == index);
                    found.next().map_or(0.0, |c| c.opacity)
                };
                for index in 0..count {
                    let change = opacity(&before, index) - opacity(&after, index);
                    assert!(change.abs() < 0.12, "{count} {index}: {change}");
                }
                assert!(longest_move(&before, &after) < 20.0);
                before = after;
            }
        }
    }

    #[test]
    fn the_other_one_of_two_windows_stays_visible_at_rest() {
        for cards in [0, 1, 2, 3, -1, -2] {
            let mut scene = scene(2);
            scene.drag(cards as f32);
            run(&mut scene, 1.0);
            let frame = scene.frame();
            assert_eq!(frame.cards.len(), 2);
            assert!(frame.cards.iter().all(|c| c.opacity > 0.99), "{cards}");
        }
    }

    #[test]
    fn every_phase_ends() {
        for (count, from_front) in [(1, true), (4, true), (4, false)] {
            for cancel in [false, true] {
                for wait in [0.0, 0.1, 0.6] {
                    // The fourth window has no place.
                    for drag in [0.0, 1.0, 3.0] {
                        let mut scene = Scene::new(FULL_HD, 1.0, cards(count), from_front, true);
                        scene.drag(drag);
                        run(&mut scene, wait);
                        assert!(!scene.is_done());
                        if cancel {
                            scene.cancel()
                        } else {
                            scene.switch()
                        }
                        assert!(!scene.is_done() && scene.is_moving());
                        run(&mut scene, SWITCH + FADE + 0.008);
                        assert!(scene.is_done() && !scene.is_moving());
                        assert_eq!(scene.frame().dim, 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn the_deck_comes_to_rest_within_a_second() {
        for drag in [0.0, 0.01, 0.3, 0.5, 1.4, -2.49, 40.0] {
            let mut scene = scene(7);
            scene.picture_arrived(2);
            assert!(scene.is_moving());
            scene.step(0.004);
            scene.drag(drag);
            run(&mut scene, 1.0);
            assert!(!scene.is_moving(), "{drag}");
            assert_eq!(scene.position, scene.finger.round());
            let last = scene.frame().cards.last().unwrap().index;
            assert_eq!(last, scene.chosen());
        }
    }

    #[test]
    fn slow_and_fast_screens_show_the_same_motion() {
        let end = |rate: usize| {
            let mut scene = scene(7);
            for i in 0..rate / 2 {
                if i < rate / 4 {
                    scene.drag(8.0 / rate as f32);
                }
                scene.step(1.0 / rate as f32);
            }
            scene.position
        };
        assert!((end(60) - end(240)).abs() < 0.02);
    }

    #[test]
    fn uneven_steps_do_no_harm() {
        let mut scene = scene(3);
        for i in 0..200 {
            scene.drag(0.13);
            scene.step([0.0, 1.0, 0.003, 0.05, -1.0, f32::NAN][i % 6]);
            assert_finite(&scene.frame());
            assert!((scene.position - scene.finger).abs() < 1.5);
        }
        // One long step does not skip the opening.
        let mut scene = self::scene(3);
        scene.step(1.0);
        assert!(scene.opened < OPEN);
    }

    #[test]
    fn an_empty_deck_draws_nothing() {
        for cancel in [false, true] {
            let mut scene = scene(0);
            scene.drag(1.0);
            scene.picture_arrived(0);
            scene.step(0.004);
            assert_eq!(scene.chosen(), 0);
            assert!(!scene.is_done() && !scene.is_moving());
            if cancel {
                scene.cancel()
            } else {
                scene.switch()
            }
            scene.step(0.004);
            assert!(scene.is_done());
            let frame = scene.frame();
            assert!(frame.cards.is_empty() && frame.dots.is_empty());
            assert!(frame.titles.is_empty() && frame.dim == 0.0);
        }
    }

    #[test]
    fn without_animations_everything_jumps() {
        let mut scene = Scene::new(FULL_HD, 1.0, cards(5), true, false);
        assert_eq!(scene.frame().dim, DIM);
        for _ in 0..9 {
            scene.drag(0.3);
            assert_eq!(scene.position, scene.finger.round());
            scene.step(0.004);
            assert!(!scene.is_moving() && scene.ripples.is_empty());
            assert_eq!(scene.frame().titles.len(), 1);
        }
        scene.picture_arrived(1);
        assert_eq!(scene.slots[1].picture, 1.0);
        scene.switch();
        assert!(!scene.is_done() && scene.is_moving());
        scene.step(0.0);
        assert!(scene.is_done() && !scene.is_moving());
        assert!(scene.frame().cards.is_empty());
    }

    #[test]
    fn a_late_picture_fades_in() {
        let mut scene = scene(2);
        scene.step(0.004);
        scene.picture_arrived(1);
        scene.picture_arrived(9);
        assert_eq!(scene.slots[1].picture, 0.0);
        run(&mut scene, 0.06);
        assert!((scene.slots[1].picture - 0.5).abs() < 0.05);
        run(&mut scene, 0.07);
        assert_eq!(scene.slots[1].picture, 1.0);
        assert_eq!(scene.slots[0].picture, 0.0);
    }

    #[test]
    fn the_floor_has_enough_dots_and_not_too_many() {
        for size in [
            FULL_HD,
            (2560.0, 1600.0),
            (1080.0, 1920.0),
            (3440.0, 1440.0),
        ] {
            let mut scene = Scene::new(size, 1.0, cards(7), true, true);
            run(&mut scene, 1.0);
            let count = scene.frame().dots.len();
            assert!((400..=900).contains(&count), "{size:?} {count}");
        }
    }

    #[test]
    fn a_new_choice_sends_a_ripple_outwards() {
        let mut scene = scene(7);
        run(&mut scene, 0.4);
        // Beside the mounds, only a ripple lights a dot.
        let farthest = |scene: &Scene| {
            let dots = scene.frame().dots;
            let lit = dots.iter().filter(|d| d.lit > 0.05);
            lit.map(|d| (d.x - 960.0).abs()).fold(0.0, f32::max)
        };
        let still = farthest(&scene);
        scene.drag(1.0);
        run(&mut scene, 0.35);
        assert!(farthest(&scene) > still + 100.0);
        run(&mut scene, 0.65);
        assert!(scene.ripples.is_empty());
        for _ in 0..40 {
            scene.drag(1.0);
            scene.step(0.004);
            assert!(scene.ripples.len() <= RIPPLES);
        }
    }

    #[test]
    fn the_floor_does_not_jump_when_the_deck_goes_far() {
        let mut near = scene(7);
        let mut far = scene(7);
        far.finger = 7_000_000.0;
        far.jump();
        for scene in [&mut near, &mut far] {
            run(scene, 0.5);
            scene.drag(0.3);
            run(scene, 0.05);
        }
        let (near, far) = (near.frame().dots, far.frame().dots);
        assert_eq!(near.len(), far.len());
        for (a, b) in near.iter().zip(&far) {
            assert!((a.x - b.x).abs() < 0.1 && (a.y - b.y).abs() < 0.1);
        }
    }

    #[test]
    fn the_middle_card_fits_on_every_monitor() {
        for size in [FULL_HD, (2560.0, 1600.0), (1080.0, 1920.0)] {
            for aspect in [0.1, 0.6, 1.6, 2.2, 9.0, f32::NAN] {
                let card = Card {
                    place: None,
                    aspect,
                };
                let mut scene = Scene::new(size, 1.0, vec![card; 5], false, true);
                run(&mut scene, 1.0);
                let frame = scene.frame();
                let [a, _, c, _] = corners(frame.cards.last().unwrap());
                assert!(c.0 - a.0 <= size.0 * 0.501);
                assert!(c.1 - a.1 <= size.1 * 0.461);
                assert!(c.1 < frame.titles[0].y);
                assert!((a.0 + c.0 - size.0).abs() < 0.1);
            }
        }
    }

    /// Run with `cargo test --release frame_time -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures time"]
    fn frame_time() {
        let mut scene = Scene::new((2560.0, 1600.0), 1.5, cards(20), true, true);
        run(&mut scene, 0.3);
        let (mut worst, mut sum) = (0, 0);
        for _ in 0..5000 {
            scene.drag(0.05);
            scene.step(0.004);
            let start = std::time::Instant::now();
            std::hint::black_box(scene.frame());
            let time = start.elapsed().as_nanos();
            worst = worst.max(time);
            sum += time;
        }
        println!("mean {} us, worst {} us", sum / 5_000_000, worst / 1000);
    }

    /// Draws a frame roughly as the renderer does, to judge the motion.
    fn paint(frame: &Frame, size: (f32, f32), scale: f32) -> Canvas {
        let mut canvas = Canvas::new(size.0 as i32, size.1 as i32);
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            w: size.0,
            h: size.1,
        };
        let color = |opacity: f32, rgb: [f32; 3], shade: f32| {
            let part = |v: f32| (v * (1.0 - shade)) as u32;
            let [r, g, b] = rgb.map(part);
            ((opacity.clamp(0.0, 1.0) * 255.0) as u32) << 24 | r << 16 | g << 8 | b
        };
        canvas.fill(whole, 0.0, 0xFF5A7088);
        canvas.fill(whole, 0.0, color(frame.dim, [8.0, 10.0, 12.0], 0.0));
        for d in &frame.dots {
            let tint = |grey: f32, green: f32| mix(grey, green, d.lit);
            let rgb = [tint(150.0, 60.0), tint(158.0, 225.0), tint(165.0, 130.0)];
            let rect = Rect {
                x: d.x - d.radius,
                y: d.y - d.radius,
                w: d.radius * 2.0,
                h: d.radius * 2.0,
            };
            canvas.fill(rect, d.radius, color(d.opacity, rgb, 0.0));
        }
        for c in &frame.cards {
            // A rounded rectangle, from `grow` outside the card.
            let shape = |grow: f32, top: f32, bottom: f32, radius: f32| -> Vec<_> {
                let (x, y) = (c.size.0 / 2.0 + grow, c.size.1 / 2.0 + grow);
                let (top, bottom) = (-y + 2.0 * y * top, -y + 2.0 * y * bottom);
                let r = (radius + grow).max(0.0);
                let middles = [(x - r, bottom - r), (r - x, bottom - r)];
                let more = [(r - x, top + r), (x - r, top + r)];
                let middles = middles.into_iter().chain(more).enumerate();
                let points = middles.flat_map(|(i, (mx, my))| {
                    (0..=8).map(move |j| {
                        let angle = (i as f32 + j as f32 / 8.0) * std::f32::consts::FRAC_PI_2;
                        (mx + r * angle.cos(), my + r * angle.sin())
                    })
                });
                points.map(|(x, y)| project(c, x, y)).collect()
            };
            for i in 1..=10 {
                let dark = color(c.opacity * c.shadow * 0.05, [0.0; 3], 0.0);
                canvas.polygon(&shape(i as f32 * 4.0 * scale, 0.0, 1.0, c.radius), dark);
            }
            let green = color(c.opacity * c.glow, [60.0, 225.0, 130.0], 0.0);
            canvas.polygon(&shape(3.0 * scale, 0.0, 1.0, c.radius), green);
            let bodies = [
                [236.0, 238.0, 242.0],
                [40.0, 44.0, 60.0],
                [250.0, 226.0, 190.0],
                [190.0, 214.0, 250.0],
                [70.0, 40.0, 70.0],
            ];
            let body = bodies[c.index % bodies.len()];
            canvas.polygon(
                &shape(0.0, 0.0, 1.0, c.radius),
                color(c.opacity, body, c.shade),
            );
            let bar = body.map(|v| v * 0.75);
            let bar = color(c.opacity, bar, c.shade);
            canvas.polygon(&shape(0.0, 0.0, 0.09, c.radius.min(c.size.1 * 0.04)), bar);
            for i in 0..5 {
                let line = [0.2 + 0.14 * i as f32, 0.24 + 0.14 * i as f32];
                let grey = color(c.opacity * 0.5, body.map(|v| v * 0.6), c.shade);
                canvas.polygon(&shape(-c.size.1 * 0.07, line[0], line[1], 0.0), grey);
            }
        }
        for t in &frame.titles {
            let (w, h) = (150.0 * scale, 16.0 * scale);
            let rect = Rect {
                x: t.x - w / 2.0,
                y: t.y - h / 2.0,
                w,
                h,
            };
            canvas.fill(rect, h / 2.0, color(t.opacity, [240.0; 3], 0.0));
        }
        canvas
    }

    #[test]
    #[ignore = "writes files"]
    fn preview() {
        std::fs::create_dir_all("target/preview").unwrap();
        let save = |name: &str, scene: &Scene| {
            let canvas = paint(&scene.frame(), scene.size, scene.scale);
            let bytes: Vec<u8> = canvas
                .pixels()
                .iter()
                .flat_map(|p| p.to_le_bytes())
                .collect();
            let (w, h) = (canvas.width, canvas.height);
            std::fs::write(format!("target/preview/scene-{name}-{w}x{h}.bgra"), bytes).unwrap();
        };
        for (size, scale) in [
            (FULL_HD, 1.0),
            ((2560.0, 1600.0), 1.75),
            ((1080.0, 1920.0), 1.0),
        ] {
            let mut scene = Scene::new(size, scale, cards(9), true, true);
            run(&mut scene, 1.0);
            save("rest", &scene);
        }
        for count in [1, 2, 3] {
            let mut scene = scene(count);
            run(&mut scene, 1.0);
            save(&format!("few{count}"), &scene);
        }
        let mut scene = scene(9);
        for i in 0..12 {
            save(&format!("open{i:02}"), &scene);
            run(&mut scene, 0.024);
        }
        run(&mut scene, 0.5);
        for i in 0..12 {
            save(&format!("slide{i:02}"), &scene);
            for _ in 0..8 {
                if i < 5 {
                    scene.drag(0.025);
                }
                scene.step(0.004);
            }
        }
        run(&mut scene, 1.0);
        scene.switch();
        for i in 0..12 {
            save(&format!("switch{i:02}"), &scene);
            run(&mut scene, 0.024);
        }
        // A quick short slide lifts while the deck still opens.
        let mut scene = self::scene(9);
        for i in 0..12 {
            save(&format!("flick{i:02}"), &scene);
            for _ in 0..8 {
                if i < 3 {
                    scene.drag(0.04);
                }
                scene.step(0.004);
            }
            if i == 3 {
                scene.switch();
            }
        }
    }
}
