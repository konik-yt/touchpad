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
/// The spring that moves the deck to the chosen card. It is 95% there after 180 ms.
const STIFFNESS: f64 = 26.0;
/// How far the finger goes from the chosen card before the next one is chosen, in
/// cards. The deck stands still until then. More than half a card means that a
/// finger that trembles cannot go back and forth between two cards.
const HOLD: f64 = 0.6;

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
/// How dark the desktop is behind the open deck.
pub(super) const DIM: f32 = 0.86;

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
struct Mound {
    x: f32,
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
    /// The place of the window in front, if the deck starts there.
    front: Option<Place>,
    animate: bool,

    /// Where the finger is, in cards.
    finger: f64,
    /// The number of the chosen card.
    target: i64,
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

/// The length that most others are parts of.
fn unit(overlay: (f32, f32)) -> f32 {
    overlay.1.min(overlay.0 * 0.625)
}

/// The middle of the deck. It lies between two pixels, so a card with an even
/// height covers whole ones and its picture stays sharp.
fn deck_y(overlay: (f32, f32)) -> f32 {
    (overlay.1 * DECK_Y).round()
}

/// How many cards the choice moves when the finger is this far from the chosen
/// one. Zero until it is far enough, so a short slide goes to the next window.
fn cards_to_go(away: f64) -> i64 {
    if away.abs() <= HOLD {
        return 0;
    }
    ((away.abs() - HOLD).ceil() * away.signum()) as i64
}

/// The size of a card in the middle of the deck. Both sides are even.
pub fn card_size(overlay: (f32, f32), aspect: f32) -> (f32, f32) {
    let aspect = aspect.clamp(0.6, 2.2);
    let tallest = (overlay.1 * CARD_HEIGHT).min(unit(overlay) * 0.5);
    let width = (tallest * aspect).min(overlay.0 * CARD_WIDTH);
    let even = |length: f32| (length / 2.0).round().max(1.0) * 2.0;
    (even(width), even(width / aspect))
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
        let unit = unit(size);
        let count = cards.len();
        let front = cards.first().and_then(|card| card.place);
        let slots = cards.into_iter().enumerate().map(|(index, card)| {
            let number = if index > count / 2 {
                index as i64 - count as i64
            } else {
                index as i64
            };
            Slot {
                place: card.place,
                size: card_size(size, card.aspect),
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
            eye: (size.0 / 2.0, deck_y(size) - unit * EYE),
            slots: slots.collect(),
            front: front.filter(|_| from_front),
            animate,
            finger: 0.0,
            target: 0,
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

    /// Moves the finger by a number of cards. Positive goes to the next window.
    /// Returns whether another card is chosen now.
    pub fn drag(&mut self, cards: f32) -> bool {
        // A card that is alone stays, because there is no other window to go to.
        if self.leaving.is_some() || self.slots.len() == 1 {
            return false;
        }
        self.finger += f64::from(cards);
        let cards = cards_to_go(self.finger - self.target as f64);
        if cards == 0 {
            return false;
        }
        self.target += cards;
        if !self.animate {
            self.jump();
        }
        true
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
        self.index(self.target)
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
        if let Some(slot) = self.slots.get(self.hero)
            && self.target != slot.number
        {
            self.target = slot.number;
            self.speed = 0.0;
        }
    }

    /// The slide was cancelled. The first card goes back to its place.
    pub fn cancel(&mut self) {
        if self.leaving.is_none() {
            self.hero = 0;
            self.leaving = Some((Leave::Cancel, 0.0));
            // The deck does not go on to a card that nobody wants now.
            self.target = self.position.round() as i64;
        }
    }

    /// Moves time forward.
    pub fn step(&mut self, seconds: f32) {
        self.started = true;
        let seconds = seconds.min(LONGEST_STEP);
        if !self.animate {
            self.jump();
            if let Some((leave, time)) = &mut self.leaving {
                *time = length(*leave);
            }
            return;
        }
        self.follow(seconds);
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
        if self.target != self.last_chosen && self.leaving.is_none() {
            if self.ripples.len() == RIPPLES {
                self.ripples.remove(0);
            }
            self.ripples.push(0.0);
        }
        self.last_chosen = self.target;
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
            || self.position != self.target as f64
            || self.speed != 0.0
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
        self.position = self.target as f64;
        self.last_chosen = self.target;
        self.speed = 0.0;
        self.change_sides();
        for slot in &mut self.slots {
            slot.reveal = 1.0;
        }
    }

    /// Moves the deck towards the chosen card.
    fn follow(&mut self, seconds: f32) {
        // The exact motion of a critically damped spring, stable for any step.
        let (target, seconds) = (self.target as f64, f64::from(seconds));
        let away = self.position - target;
        let push = self.speed + STIFFNESS * away;
        let decay = (-STIFFNESS * seconds).exp();
        self.position = target + (away + push * seconds) * decay;
        self.speed = (self.speed - STIFFNESS * push * seconds) * decay;

        if (self.position - target).abs() < 0.0005 && self.speed.abs() < 0.02 {
            self.position = target;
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

        // A card is gone before it reaches the seam and changes sides. A card that
        // is alone never does that.
        let side = match self.slots.len() {
            1 => 1.0,
            count => fall(
                far,
                (count / 2) as f32,
                count as f32 / 2.0 + PAST_SEAM as f32,
            ),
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

    /// The pose while the deck opens and after that.
    fn open_pose(&self, index: usize) -> Pose {
        let deck = self.deck_pose(index);
        if self.opened >= OPEN {
            return deck;
        }
        // How far this card has come out. The nearest go first.
        let delay = self.slots[index].rank.min(STAGGERED) * STAGGER;
        let share = ease((self.opened - delay) / (OPEN - STAGGERED * STAGGER));
        let Some(front) = self.front else {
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
            return Pose {
                opacity: mix(1.0, deck.opacity, smooth(open * 5.0)),
                ..real.blend(deck, open)
            };
        }
        // The other cards start behind the first one, small enough to be hidden.
        // They come from the middle even if the first card is already leaving it.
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
        Pose {
            opacity: deck.opacity * smooth(share * 4.0),
            ..start.blend(deck, share)
        }
    }

    fn pose(&self, index: usize) -> Pose {
        let mut pose = self.open_pose(index);
        let Some((leave, time)) = self.leaving else {
            return pose;
        };
        let share = ease(time / travel(leave));
        let is_hero = index == self.hero;
        let goal = match leave {
            Leave::Switch => self.slots[self.hero].place,
            Leave::Cancel => self.front,
        };
        if let Some(place) = goal
            && is_hero
        {
            pose = pose.blend(self.real_pose(place), share);
            pose.opacity *= 1.0 - smooth((time - travel(leave)) / FADE);
            return pose;
        }
        pose.shadow *= 1.0 - share;
        pose.glow *= 1.0 - share;
        if is_hero && leave == Leave::Switch {
            // A window without a place comes closer and fades.
            let grow = 1.0 + 0.14 * share;
            pose.size = (pose.size.0 * grow, pose.size.1 * grow);
            pose.opacity *= fall(time / SWITCH, 0.25, 1.0);
        } else {
            pose.z += self.unit * 0.5 * share;
            pose.opacity *= 1.0 - smooth(share * 1.25);
        }
        pose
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
        let y = deck_y(self.size) + self.middle(|slot| slot.size.1) / 2.0 + self.unit * TITLE_GAP;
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
            // The mounds are a little in front of the middle.
            let along = (z + unit * 0.05) / (unit * 0.4);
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

    fn leave(scene: &mut Scene, cancel: bool) {
        if cancel {
            scene.cancel();
        } else {
            scene.switch();
        }
    }

    fn corners(card: &CardView) -> [(f32, f32); 4] {
        let (x, y) = (card.size.0 / 2.0, card.size.1 / 2.0);
        let m = &card.matrix;
        [(-x, -y), (x, -y), (x, y), (-x, y)].map(|(x, y)| {
            let at = |i: usize| x * m[0][i] + y * m[1][i] + m[3][i];
            (at(0) / at(3), at(1) / at(3))
        })
    }

    fn assert_covers(card: &CardView, place: Place) {
        let [top_left, _, bottom_right, _] = corners(card);
        for (seen, real) in [
            (top_left, (place.x, place.y)),
            (bottom_right, (place.x + place.w, place.y + place.h)),
        ] {
            let away = (seen.0 - real.0).hypot(seen.1 - real.1);
            assert!(away < 0.5, "{seen:?} {real:?}");
        }
        assert_eq!((card.shade, card.shadow, card.glow), (0.0, 0.0, 0.0));
    }

    /// The longest way that a corner of a card moves between two frames, if the
    /// card is visible in both.
    fn longest_move(before: &Frame, after: &Frame) -> f32 {
        let mut longest = 0.0f32;
        for a in before.cards.iter().filter(|c| c.opacity > 0.05) {
            let same = |c: &&CardView| c.index == a.index && c.opacity > 0.05;
            if let Some(b) = after.cards.iter().find(same) {
                for (p, q) in corners(a).into_iter().zip(corners(b)) {
                    let moved = (p.0 - q.0).hypot(p.1 - q.1);
                    assert!(moved.is_finite(), "{b:?}");
                    longest = longest.max(moved);
                }
            }
        }
        longest
    }

    #[test]
    fn the_chosen_card_has_its_title_and_green_dots() {
        let mut scene = scene(5);
        run(&mut scene, 0.5);
        scene.drag(1.0);
        run(&mut scene, 1.0);
        let frame = scene.frame();
        let titles: Vec<_> = frame.titles.iter().map(|title| title.index).collect();
        assert_eq!(titles, [1]);
        let lit = frame.dots.iter().filter(|dot| dot.lit > 0.5).count();
        assert!(lit > 0 && lit < frame.dots.len() / 2, "{lit}");
        assert!(
            frame
                .dots
                .iter()
                .all(|dot| dot.x.is_finite() && dot.y.is_finite())
        );
    }

    #[test]
    fn a_card_that_is_alone_stays() {
        let mut alone = scene(1);
        run(&mut alone, 0.5);
        assert!(!alone.drag(3.0) && !alone.is_moving());
        assert_eq!(alone.frame().cards.len(), 1);
    }

    #[test]
    fn a_small_movement_does_not_move_the_deck() {
        // The finger goes 4 cards on, stops everywhere on the way and trembles.
        let mut scene = scene(7);
        for _ in 0..80 {
            scene.drag(0.05);
            run(&mut scene, 0.6);
            let mut moves = 0;
            for tremble in [0.09, -0.18, 0.18, -0.18, 0.18, -0.09] {
                moves += usize::from(scene.drag(tremble));
                run(&mut scene, 0.6);
                assert_eq!(scene.position, scene.target as f64);
            }
            assert!(moves <= 1, "{}: {moves}", scene.finger);
        }
        assert_eq!(scene.chosen(), 4);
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
    fn the_finger_chooses_a_card_when_it_is_past_the_hold() {
        for (count, drags, expected) in [
            (1, &[3.4][..], 0),
            (2, &[0.4], 0),
            (2, &[0.7], 1),
            (2, &[2.0], 0),
            (3, &[-1.0], 2),
            (3, &[0.3, 0.3, 0.3], 1),
            (7, &[-0.4], 0),
            (7, &[2.0, -3.0], 6),
            (7, &[0.59], 0),
            (7, &[0.61], 1),
            // Going back takes a little more than the way that was too much.
            (7, &[0.61, -0.15], 1),
            (7, &[0.61, -0.25], 0),
            (7, &[1.7], 2),
        ] {
            let mut scene = scene(count);
            for &cards in drags {
                scene.drag(cards);
                scene.step(0.008);
            }
            assert_eq!(scene.chosen(), expected, "{count} {drags:?}");
        }
    }

    #[test]
    fn leaving_in_the_middle_of_a_glide_does_not_go_the_wrong_way() {
        let mut cancelled = scene(2);
        run(&mut cancelled, 0.5);
        cancelled.drag(2.0);
        run(&mut cancelled, 0.012);
        cancelled.cancel();
        run(&mut cancelled, CANCEL);
        assert!(cancelled.position < 0.5, "{}", cancelled.position);

        // The second card is still on the right when the finger lifts.
        let mut switched = scene(2);
        run(&mut switched, 0.5);
        switched.drag(-0.7);
        run(&mut switched, 0.028);
        let start = switched.position;
        switched.switch();
        run(&mut switched, 0.02);
        assert!(start < 0.0 && switched.position > start, "{start}");
    }

    #[test]
    fn no_card_jumps_during_a_whole_slide() {
        let slide = |count, direction: f32, cancel| {
            // The last lift comes in the middle of the opening.
            for browse in [400, 90, 25] {
                let mut scene = scene(count);
                let mut before = scene.frame();
                for i in 0..browse + 90 {
                    // About 8 cards per second, with two pauses.
                    if i < browse && i % 150 < 100 {
                        scene.drag(0.032 * direction);
                    }
                    if i == browse {
                        leave(&mut scene, cancel);
                    }
                    scene.step(0.004);
                    let after = scene.frame();
                    let moved = longest_move(&before, &after);
                    assert!(moved < 75.0, "{count} {direction} {browse} {i}: {moved}");
                    before = after;
                }
                assert!(scene.is_done());
            }
        };
        // Every slide runs on its own thread, as this is the slowest test.
        std::thread::scope(|scope| {
            for count in [1, 2, 3, 4, 5, 7, 12] {
                for direction in [1.0, -1.0] {
                    for cancel in [false, true] {
                        scope.spawn(move || slide(count, direction, cancel));
                    }
                }
            }
        });
    }

    #[test]
    fn a_card_fades_out_before_it_changes_sides() {
        let slide = |count| {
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
                    assert!(change.abs() < 0.25, "{count} {index}: {change}");
                }
                let moved = longest_move(&before, &after);
                assert!(moved < 40.0, "{count}: {moved}");
                before = after;
            }
        };
        std::thread::scope(|scope| {
            for count in [2, 3, 4, 5, 7] {
                scope.spawn(move || slide(count));
            }
        });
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
                        leave(&mut scene, cancel);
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
        for (count, drag) in [(7, 0.01), (7, -2.49), (7, 40.0), (2, -3.0)] {
            let mut scene = scene(count);
            assert!(scene.is_moving());
            scene.step(0.004);
            // A late picture fades in.
            scene.picture_arrived(1);
            assert_eq!(scene.slots[1].picture, 0.0);
            scene.drag(drag);
            run(&mut scene, 1.0);
            assert!(!scene.is_moving(), "{drag}");
            assert_eq!(scene.slots[1].picture, 1.0);
            assert_eq!(scene.position, scene.target as f64);
            let cards = scene.frame().cards;
            assert_eq!(cards.last().unwrap().index, scene.chosen());
            // The other one of two windows rests on the seam and stays visible.
            let visible = cards.iter().filter(|c| c.opacity > 0.99).count();
            assert!(visible >= 2, "{count} {drag}: {visible}");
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
        // One long step does not skip the opening.
        let mut scene = scene(3);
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
            leave(&mut scene, cancel);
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
            assert_eq!(scene.position, scene.target as f64);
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
}
