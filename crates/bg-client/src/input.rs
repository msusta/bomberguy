//! Device-independent input mapping. The macroquad/gilrs layer fills `KeyboardSnapshot`
//! and `PadSnapshot` once per render frame; everything here is plain Rust.

use bg_sim::Input;
use macroquad::input::KeyCode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// An input device a local player can be bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Device {
    KeyboardA,
    KeyboardB,
    /// gilrs gamepad id (`usize::from(GamepadId)`).
    Gamepad(usize),
}

impl Device {
    pub fn label(self) -> String {
        match self {
            Device::KeyboardA => "Keyboard A".into(),
            Device::KeyboardB => "Keyboard B".into(),
            Device::Gamepad(n) => format!("Gamepad {}", n + 1),
        }
    }
}

/// Logical game actions that can be rebound on keyboards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Bind {
    Up,
    Down,
    Left,
    Right,
    Bomb,
    Action,
}

impl Bind {
    pub const ALL: [Bind; 6] = [
        Bind::Up,
        Bind::Down,
        Bind::Left,
        Bind::Right,
        Bind::Bomb,
        Bind::Action,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Bind::Up => "Up",
            Bind::Down => "Down",
            Bind::Left => "Left",
            Bind::Right => "Right",
            Bind::Bomb => "Bomb",
            Bind::Action => "Action",
        }
    }
}

/// One keyboard layout. Keys are stored as names (`KeyCode` debug names) in settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyLayout {
    #[serde(with = "key_serde")]
    pub up: KeyCode,
    #[serde(with = "key_serde")]
    pub down: KeyCode,
    #[serde(with = "key_serde")]
    pub left: KeyCode,
    #[serde(with = "key_serde")]
    pub right: KeyCode,
    #[serde(with = "key_serde")]
    pub bomb: KeyCode,
    #[serde(with = "key_serde")]
    pub action: KeyCode,
}

impl KeyLayout {
    pub fn default_a() -> KeyLayout {
        KeyLayout {
            up: KeyCode::W,
            down: KeyCode::S,
            left: KeyCode::A,
            right: KeyCode::D,
            bomb: KeyCode::Space,
            action: KeyCode::LeftShift,
        }
    }
    pub fn default_b() -> KeyLayout {
        KeyLayout {
            up: KeyCode::Up,
            down: KeyCode::Down,
            left: KeyCode::Left,
            right: KeyCode::Right,
            bomb: KeyCode::RightControl,
            action: KeyCode::RightShift,
        }
    }
    pub fn get(&self, a: Bind) -> KeyCode {
        match a {
            Bind::Up => self.up,
            Bind::Down => self.down,
            Bind::Left => self.left,
            Bind::Right => self.right,
            Bind::Bomb => self.bomb,
            Bind::Action => self.action,
        }
    }
    pub fn set(&mut self, a: Bind, k: KeyCode) {
        match a {
            Bind::Up => self.up = k,
            Bind::Down => self.down = k,
            Bind::Left => self.left = k,
            Bind::Right => self.right = k,
            Bind::Bomb => self.bomb = k,
            Bind::Action => self.action = k,
        }
    }
}

/// Keys that are never bindable (reserved for menus/debug).
pub fn is_reserved_key(k: KeyCode) -> bool {
    matches!(
        k,
        KeyCode::Escape | KeyCode::Enter | KeyCode::F3 | KeyCode::F11 | KeyCode::Unknown
    )
}

/// Keyboard state for one render frame.
#[derive(Clone, Debug, Default)]
pub struct KeyboardSnapshot {
    pub down: BTreeSet<KeyCodeOrd>,
    /// Pressed since the last frame (includes taps released within the same frame).
    pub pressed: BTreeSet<KeyCodeOrd>,
    pub chars: Vec<char>,
}

/// `KeyCode` wrapper with an ordering, so snapshots can use `BTreeSet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyCodeOrd(pub KeyCode);
impl PartialOrd for KeyCodeOrd {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for KeyCodeOrd {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.0 as u32).cmp(&(o.0 as u32))
    }
}

impl KeyboardSnapshot {
    pub fn is_down(&self, k: KeyCode) -> bool {
        self.down.contains(&KeyCodeOrd(k))
    }
    pub fn was_pressed(&self, k: KeyCode) -> bool {
        self.pressed.contains(&KeyCodeOrd(k))
    }
    #[cfg(test)]
    pub fn with_down(mut self, keys: &[KeyCode]) -> Self {
        self.down.extend(keys.iter().map(|k| KeyCodeOrd(*k)));
        self
    }
    #[cfg(test)]
    pub fn with_pressed(mut self, keys: &[KeyCode]) -> Self {
        self.pressed.extend(keys.iter().map(|k| KeyCodeOrd(*k)));
        self
    }
}

/// Gamepad buttons relevant to the game, for one pad and one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadButtons {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub south: bool,
    pub east: bool,
    pub start: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PadSnapshot {
    pub id: usize,
    /// D-pad held.
    pub dpad: PadButtons,
    /// Left stick, -1..1, y up positive (gilrs convention).
    pub stick: (f32, f32),
    pub held: PadButtons,
    /// Pressed since last frame.
    pub pressed: PadButtons,
}

pub const STICK_DEADZONE: f32 = 0.45;

impl PadSnapshot {
    /// Directions from d-pad or stick. The stick picks its dominant axis only when
    /// clearly diagonal, so slight drift does not add a second direction.
    pub fn dirs(&self) -> (bool, bool, bool, bool) {
        let (x, y) = self.stick;
        let mut up = self.dpad.up;
        let mut down = self.dpad.down;
        let mut left = self.dpad.left;
        let mut right = self.dpad.right;
        if x.abs() > STICK_DEADZONE || y.abs() > STICK_DEADZONE {
            let diag = (x.abs() - y.abs()).abs() < 0.25;
            if x.abs() >= y.abs() || diag {
                left |= x < -STICK_DEADZONE;
                right |= x > STICK_DEADZONE;
            }
            if y.abs() > x.abs() || diag {
                up |= y > STICK_DEADZONE;
                down |= y < -STICK_DEADZONE;
            }
        }
        (up, down, left, right)
    }
}

fn input_from(up: bool, down: bool, left: bool, right: bool, bomb: bool, action: bool) -> Input {
    Input::NONE
        .with(Input::UP, up)
        .with(Input::DOWN, down)
        .with(Input::LEFT, left)
        .with(Input::RIGHT, right)
        .with(Input::BOMB, bomb)
        .with(Input::ACTION, action)
}

/// Controller state for a keyboard layout. BOMB/ACTION are set if held *or* pressed
/// this frame, so a tap shorter than a render frame still reaches `Client::set_input`,
/// which latches it until the next sim tick consumes it.
pub fn keyboard_input(kb: &KeyboardSnapshot, l: &KeyLayout) -> Input {
    let hit = |k: KeyCode| kb.is_down(k) || kb.was_pressed(k);
    input_from(
        kb.is_down(l.up),
        kb.is_down(l.down),
        kb.is_down(l.left),
        kb.is_down(l.right),
        hit(l.bomb),
        hit(l.action),
    )
}

pub fn pad_input(p: &PadSnapshot) -> Input {
    let (u, d, l, r) = p.dirs();
    input_from(
        u,
        d,
        l,
        r,
        p.held.south || p.pressed.south,
        p.held.east || p.pressed.east,
    )
}

/// All input sources for one frame.
#[derive(Clone, Debug, Default)]
pub struct InputFrame {
    pub keyboard: KeyboardSnapshot,
    pub pads: Vec<PadSnapshot>,
}

impl InputFrame {
    pub fn device_input(&self, dev: Device, a: &KeyLayout, b: &KeyLayout) -> Input {
        match dev {
            Device::KeyboardA => keyboard_input(&self.keyboard, a),
            Device::KeyboardB => keyboard_input(&self.keyboard, b),
            Device::Gamepad(id) => self
                .pads
                .iter()
                .find(|p| p.id == id)
                .map(pad_input)
                .unwrap_or(Input::NONE),
        }
    }

    /// Devices that pressed their bomb button this frame (for "press bomb to join").
    pub fn bomb_pressed_devices(&self, a: &KeyLayout, b: &KeyLayout) -> Vec<Device> {
        let mut v = Vec::new();
        if self.keyboard.was_pressed(a.bomb) {
            v.push(Device::KeyboardA);
        }
        if self.keyboard.was_pressed(b.bomb) {
            v.push(Device::KeyboardB);
        }
        for p in &self.pads {
            if p.pressed.south {
                v.push(Device::Gamepad(p.id));
            }
        }
        v
    }

    pub fn action_pressed(&self, dev: Device, a: &KeyLayout, b: &KeyLayout) -> bool {
        match dev {
            Device::KeyboardA => self.keyboard.was_pressed(a.action),
            Device::KeyboardB => self.keyboard.was_pressed(b.action),
            Device::Gamepad(id) => self.pads.iter().any(|p| p.id == id && p.pressed.east),
        }
    }

    /// Menu navigation, merged from all devices. When `text_focus` is set, letter keys
    /// type instead of navigating.
    pub fn nav(&self, text_focus: bool) -> Nav {
        let k = &self.keyboard;
        let p = |c: KeyCode| k.was_pressed(c);
        let mut n = Nav {
            up: p(KeyCode::Up),
            down: p(KeyCode::Down),
            left: p(KeyCode::Left),
            right: p(KeyCode::Right),
            confirm: p(KeyCode::Enter) || p(KeyCode::KpEnter),
            back: p(KeyCode::Escape),
            backspace: p(KeyCode::Backspace),
            tab: p(KeyCode::Tab),
            toggle_stats: p(KeyCode::F3),
            toggle_fullscreen: p(KeyCode::F11),
            chars: Vec::new(),
            page_up: p(KeyCode::PageUp),
            page_down: p(KeyCode::PageDown),
            menu: p(KeyCode::Escape),
            chat: p(KeyCode::Enter) || p(KeyCode::KpEnter),
            projector: p(KeyCode::F2),
        };
        if text_focus {
            n.chars = k
                .chars
                .iter()
                .copied()
                .filter(|c| !c.is_control())
                .collect();
        } else {
            n.up |= p(KeyCode::W);
            n.down |= p(KeyCode::S);
            n.left |= p(KeyCode::A);
            n.right |= p(KeyCode::D);
            n.confirm |= p(KeyCode::Space);
        }
        for pad in &self.pads {
            n.up |= pad.pressed.up;
            n.down |= pad.pressed.down;
            n.left |= pad.pressed.left;
            n.right |= pad.pressed.right;
            n.confirm |= pad.pressed.south || pad.pressed.start;
            n.back |= pad.pressed.east;
            n.menu |= pad.pressed.start;
        }
        n
    }
}

/// One frame of menu navigation intents.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nav {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub confirm: bool,
    pub back: bool,
    pub backspace: bool,
    pub tab: bool,
    pub toggle_stats: bool,
    pub toggle_fullscreen: bool,
    pub page_up: bool,
    pub page_down: bool,
    /// In-game pause menu: Escape or gamepad Start (East is a game button there).
    pub menu: bool,
    /// In-game: open chat (Enter).
    pub chat: bool,
    /// In-game: toggle projector layout (F2).
    pub projector: bool,
    pub chars: Vec<char>,
}

/// Edge detector that turns a held stick/d-pad into menu "pressed" pulses.
#[derive(Clone, Copy, Debug, Default)]
pub struct EdgeDetector {
    prev: PadButtons,
}

impl EdgeDetector {
    pub fn update(&mut self, now: PadButtons) -> PadButtons {
        let e = PadButtons {
            up: now.up && !self.prev.up,
            down: now.down && !self.prev.down,
            left: now.left && !self.prev.left,
            right: now.right && !self.prev.right,
            south: now.south && !self.prev.south,
            east: now.east && !self.prev.east,
            start: now.start && !self.prev.start,
        };
        self.prev = now;
        e
    }
}

// ---------------------------------------------------------------------------
// Key names
// ---------------------------------------------------------------------------

macro_rules! keys {
    ($($k:ident),* $(,)?) => {
        /// Every key we can bind or name.
        pub const ALL_KEYS: &[KeyCode] = &[$(KeyCode::$k),*];
        pub fn key_name(k: KeyCode) -> &'static str {
            match k { $(KeyCode::$k => stringify!($k),)* _ => "Unknown" }
        }
    };
}

keys!(
    Space,
    Apostrophe,
    Comma,
    Minus,
    Period,
    Slash,
    Key0,
    Key1,
    Key2,
    Key3,
    Key4,
    Key5,
    Key6,
    Key7,
    Key8,
    Key9,
    Semicolon,
    Equal,
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    LeftBracket,
    Backslash,
    RightBracket,
    GraveAccent,
    Escape,
    Enter,
    Tab,
    Backspace,
    Insert,
    Delete,
    Right,
    Left,
    Down,
    Up,
    PageUp,
    PageDown,
    Home,
    End,
    CapsLock,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Kp0,
    Kp1,
    Kp2,
    Kp3,
    Kp4,
    Kp5,
    Kp6,
    Kp7,
    Kp8,
    Kp9,
    KpDecimal,
    KpDivide,
    KpMultiply,
    KpSubtract,
    KpAdd,
    KpEnter,
    LeftShift,
    LeftControl,
    LeftAlt,
    RightShift,
    RightControl,
    RightAlt,
    Menu,
);

pub fn key_from_name(s: &str) -> Option<KeyCode> {
    ALL_KEYS.iter().copied().find(|k| key_name(*k) == s)
}

mod key_serde {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(k: &KeyCode, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(key_name(*k))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<KeyCode, D::Error> {
        let s = String::deserialize(d)?;
        key_from_name(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown key {s:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_a_maps_wasd() {
        let kb = KeyboardSnapshot::default().with_down(&[KeyCode::W, KeyCode::D]);
        let i = keyboard_input(&kb, &KeyLayout::default_a());
        assert!(i.has(Input::UP) && i.has(Input::RIGHT));
        assert!(!i.has(Input::DOWN) && !i.has(Input::BOMB));
        // Layout B ignores WASD.
        assert_eq!(keyboard_input(&kb, &KeyLayout::default_b()), Input::NONE);
    }

    #[test]
    fn tap_within_one_frame_is_delivered() {
        // Space pressed and released between two render frames: not down, but pressed.
        let kb = KeyboardSnapshot::default().with_pressed(&[KeyCode::Space]);
        let i = keyboard_input(&kb, &KeyLayout::default_a());
        assert!(i.has(Input::BOMB));
        // Directions are never latched from presses (only held state counts).
        let kb = KeyboardSnapshot::default().with_pressed(&[KeyCode::W]);
        assert!(!keyboard_input(&kb, &KeyLayout::default_a()).has(Input::UP));
    }

    #[test]
    fn layout_b_bomb_and_action() {
        let kb = KeyboardSnapshot::default()
            .with_down(&[KeyCode::RightShift])
            .with_pressed(&[KeyCode::RightControl]);
        let i = keyboard_input(&kb, &KeyLayout::default_b());
        assert!(i.has(Input::BOMB) && i.has(Input::ACTION));
    }

    #[test]
    fn pad_mapping_and_deadzone() {
        let mut p = PadSnapshot {
            id: 3,
            stick: (0.2, -0.1),
            ..Default::default()
        };
        assert_eq!(pad_input(&p), Input::NONE);
        p.stick = (0.9, 0.2);
        let i = pad_input(&p);
        assert!(i.has(Input::RIGHT) && !i.has(Input::UP));
        p.stick = (0.7, 0.7);
        let i = pad_input(&p);
        assert!(i.has(Input::RIGHT) && i.has(Input::UP));
        p.stick = (0.0, 0.0);
        p.dpad.down = true;
        p.pressed.south = true;
        let i = pad_input(&p);
        assert!(i.has(Input::DOWN) && i.has(Input::BOMB));
    }

    #[test]
    fn device_routing() {
        let f = InputFrame {
            keyboard: KeyboardSnapshot::default().with_down(&[KeyCode::Up, KeyCode::A]),
            pads: vec![PadSnapshot {
                id: 1,
                held: PadButtons {
                    east: true,
                    ..Default::default()
                },
                ..Default::default()
            }],
        };
        let (a, b) = (KeyLayout::default_a(), KeyLayout::default_b());
        assert_eq!(
            f.device_input(Device::KeyboardA, &a, &b),
            Input(Input::LEFT)
        );
        assert_eq!(f.device_input(Device::KeyboardB, &a, &b), Input(Input::UP));
        assert_eq!(
            f.device_input(Device::Gamepad(1), &a, &b),
            Input(Input::ACTION)
        );
        assert_eq!(f.device_input(Device::Gamepad(7), &a, &b), Input::NONE);
    }

    #[test]
    fn join_presses() {
        let f = InputFrame {
            keyboard: KeyboardSnapshot::default().with_pressed(&[KeyCode::RightControl]),
            pads: vec![PadSnapshot {
                id: 0,
                pressed: PadButtons {
                    south: true,
                    ..Default::default()
                },
                ..Default::default()
            }],
        };
        let (a, b) = (KeyLayout::default_a(), KeyLayout::default_b());
        assert_eq!(
            f.bomb_pressed_devices(&a, &b),
            vec![Device::KeyboardB, Device::Gamepad(0)]
        );
    }

    #[test]
    fn nav_text_focus_types_letters() {
        let f = InputFrame {
            keyboard: KeyboardSnapshot {
                chars: vec!['w', '\u{8}'],
                ..Default::default()
            }
            .with_pressed(&[KeyCode::W]),
            pads: vec![],
        };
        let n = f.nav(true);
        assert!(!n.up);
        assert_eq!(n.chars, vec!['w']);
        let n = f.nav(false);
        assert!(n.up && n.chars.is_empty());
    }

    #[test]
    fn edge_detector() {
        let mut e = EdgeDetector::default();
        let held = PadButtons {
            up: true,
            ..Default::default()
        };
        assert!(e.update(held).up);
        assert!(!e.update(held).up);
        assert!(!e.update(PadButtons::default()).up);
        assert!(e.update(held).up);
    }

    #[test]
    fn key_names_roundtrip() {
        for k in ALL_KEYS {
            assert_eq!(key_from_name(key_name(*k)), Some(*k));
        }
        assert_eq!(key_from_name("Bogus"), None);
    }
}
