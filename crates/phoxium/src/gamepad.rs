//! Gamepad control, for a PC with no keyboard or mouse (an HTPC on a TV, RetroArch or RetroBat in front).
//!
//! The pad is read with XInput (any Xbox-compatible pad, wired or wireless), whatever window has the focus: the
//! game keeps the focus and keeps receiving the same presses, Windows gives no way to swallow them and Phoxium
//! injects nothing. So the controls are a **chord** that a game rarely presses by itself, not single buttons:
//!
//! - **Hold the chord** (default L3 + R3, both stick clicks; `[global.gamepad] chord`) a quarter of a second and let
//!   go with nothing else pressed: the settings menu opens (or closes). While the menu is open the pad drives it
//!   (Dear ImGui's gamepad navigation, or the window list), and Start closes it.
//! - **Hold the chord and press**: D-pad right or left, the next or the previous preset; up, the A/B bypass; down,
//!   the stats overlay; A, a snapshot; B, fullscreen or windowed; Start, quit.
//!
//! Everything here is pure (a [`Pad`] in, [`Action`]s and keys out, the clock passed in), except [`XInput`], the
//! reader of the real pad, and [`Script`], a scripted pad for live checks (`--gamepad-script`). `live` runs
//! [`Input::poll`] each loop iteration and dispatches the actions as it does the registered hotkeys; `ui` takes the
//! pad state for the menu and the picker.

use std::time::{Duration, Instant};

use crate::hotkeys::Action;

/// `XINPUT_GAMEPAD_*` button bits (the values of the API: a [`Pad`] is the same whatever reads it).
pub mod btn {
    pub const UP: u16 = 0x0001;
    pub const DOWN: u16 = 0x0002;
    pub const LEFT: u16 = 0x0004;
    pub const RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const L3: u16 = 0x0040;
    pub const R3: u16 = 0x0080;
    pub const LB: u16 = 0x0100;
    pub const RB: u16 = 0x0200;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

/// The button names of the chord setting and of the script, with their bits.
const NAMES: [(&str, u16); 14] = [
    ("UP", btn::UP),
    ("DOWN", btn::DOWN),
    ("LEFT", btn::LEFT),
    ("RIGHT", btn::RIGHT),
    ("START", btn::START),
    ("BACK", btn::BACK),
    ("L3", btn::L3),
    ("R3", btn::R3),
    ("LB", btn::LB),
    ("RB", btn::RB),
    ("A", btn::A),
    ("B", btn::B),
    ("X", btn::X),
    ("Y", btn::Y),
];

/// The default chord: both stick clicks.
pub const DEFAULT_CHORD: &str = "L3+R3";

/// How long the chord is held, at least, to open or close the menu on its release (a brief press of both sticks
/// in a game does nothing).
pub const MENU_HOLD: Duration = Duration::from_millis(250);

/// A stick leaning less than this (a fraction of full travel) counts as centred.
const DEAD_ZONE: f32 = 0.28;

/// One reading of a pad: the buttons ([`btn`]), the triggers (0 to 255) and the sticks (-32768 to 32767, up and
/// right positive, as XInput).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub buttons: u16,
    pub lt: u8,
    pub rt: u8,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

impl Pad {
    /// A pad with only these buttons down.
    pub fn with(buttons: u16) -> Pad {
        Pad {
            buttons,
            ..Pad::default()
        }
    }

    /// Whether every button of `mask` is down.
    pub fn all(&self, mask: u16) -> bool {
        mask != 0 && self.buttons & mask == mask
    }
}

/// Parses a chord ("L3+R3", "LB+RB+BACK", case and spaces free) into its button bits. At least two buttons, and not
/// Start (Start closes the menu and quits within the chord, so it cannot be part of it).
pub fn parse_chord(text: &str) -> Result<u16, String> {
    let mut mask = 0u16;
    let mut count = 0;
    for part in text.split('+') {
        let name = part.trim().to_ascii_uppercase();
        let Some(&(_, bit)) = NAMES.iter().find(|(n, _)| *n == name) else {
            return Err(format!(
                "`{}` is not a gamepad button (one of {})",
                part.trim(),
                names_list()
            ));
        };
        if bit == btn::START {
            return Err("Start cannot be part of the chord (it closes the menu and quits within it)".into());
        }
        if mask & bit == 0 {
            count += 1;
        }
        mask |= bit;
    }
    if count < 2 {
        return Err("a chord needs at least two different buttons".into());
    }
    Ok(mask)
}

fn names_list() -> String {
    NAMES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}

/// The chord as text, in the order of [`NAMES`].
pub fn chord_text(mask: u16) -> String {
    NAMES
        .iter()
        .filter(|(_, b)| mask & b != 0)
        .map(|(n, _)| *n)
        .collect::<Vec<_>>()
        .join("+")
}

/// The chord to use for a setting: the parsed text, or the default (and a note) when it is not one.
pub fn chord_or_default(text: &str) -> (u16, Option<String>) {
    match parse_chord(text) {
        Ok(m) => (m, None),
        Err(e) => (
            parse_chord(DEFAULT_CHORD).expect("the default chord is valid"),
            Some(format!("gamepad chord `{text}`: {e}; {DEFAULT_CHORD} is used")),
        ),
    }
}

/// The shortcuts while the chord is held: a button pressed, the action it runs.
pub const SHORTCUTS: [(u16, Action); 9] = [
    (btn::RIGHT, Action::NextPreset),
    (btn::LEFT, Action::PreviousPreset),
    (btn::UP, Action::ToggleBypass),
    (btn::DOWN, Action::ToggleOverlay),
    (btn::A, Action::Snapshot),
    (btn::B, Action::ToggleFullscreen),
    (btn::X, Action::ToggleCompare),
    (btn::Y, Action::ToggleSlot),
    (btn::START, Action::Quit),
];

/// Turns the readings of a pad into actions: the chord's states and the shortcuts.
#[derive(Debug)]
pub struct Tracker {
    chord: u16,
    prev: u16,
    /// The chord went down at this time (it is held now).
    since: Option<Instant>,
    /// Something else was pressed while the chord was held: its release does not toggle the menu.
    used: bool,
}

impl Tracker {
    pub fn new(chord: u16) -> Tracker {
        Tracker {
            chord,
            prev: 0,
            since: None,
            used: false,
        }
    }

    pub fn chord(&self) -> u16 {
        self.chord
    }

    pub fn set_chord(&mut self, chord: u16) {
        if chord != self.chord {
            *self = Tracker::new(chord);
        }
    }

    /// The chord is held down now (a shortcut may follow, the UI is not given those buttons).
    pub fn chord_held(&self) -> bool {
        self.since.is_some()
    }

    /// One reading: the actions to run, in order. `menu_open`: the settings or the picker are shown (the shortcuts
    /// are off then, the pad belongs to the menu; Start closes it).
    pub fn update(&mut self, pad: &Pad, now: Instant, menu_open: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        let down = pad.buttons;
        let pressed = down & !self.prev;
        let held = pad.all(self.chord);
        match (self.since, held) {
            (None, true) => {
                self.since = Some(now);
                self.used = false;
            }
            (Some(t0), false) => {
                self.since = None;
                if !self.used && now.duration_since(t0) >= MENU_HOLD {
                    actions.push(Action::ToggleMenu);
                }
            }
            _ => {}
        }
        if self.since.is_some() {
            // What is pressed with the chord held (the chord's own buttons come down first, or with it).
            let other = pressed & !self.chord;
            if other != 0 {
                self.used = true;
                if !menu_open {
                    for (bit, action) in SHORTCUTS {
                        if other & bit != 0 {
                            actions.push(action);
                        }
                    }
                } else if other & btn::START != 0 {
                    actions.push(Action::Quit);
                }
            }
        } else if menu_open && pressed & btn::START != 0 {
            actions.push(Action::ToggleMenu);
        }
        self.prev = down;
        actions
    }

    /// What the menu is given: the pad without the chord's buttons and Start while the chord is held (they belong
    /// to the chord).
    pub fn for_ui(&self, pad: &Pad) -> Pad {
        if self.since.is_some() {
            Pad {
                buttons: pad.buttons & !(self.chord | btn::START),
                ..*pad
            }
        } else {
            *pad
        }
    }
}

/// The stick as a direction: -1, 0 or 1 by axis, past the dead zone.
fn lean(v: i16) -> i32 {
    let f = f32::from(v) / 32767.0;
    if f > DEAD_ZONE {
        1
    } else if f < -DEAD_ZONE {
        -1
    } else {
        0
    }
}

/// The keys the window list takes from the pad (`ui::picker`: virtual-key codes), with the repeat of a held
/// direction. A is Enter, B is Escape, X is Backspace, the D-pad or the left stick up and down, the shoulders page
/// up and down.
#[derive(Debug, Default)]
pub struct PickerKeys {
    prev: u16,
    dir: i32,
    next_repeat: Option<Instant>,
}

/// The delay before a held direction repeats, and the interval after.
const REPEAT_FIRST: Duration = Duration::from_millis(420);
const REPEAT_EVERY: Duration = Duration::from_millis(90);

impl PickerKeys {
    pub fn keys(&mut self, pad: &Pad, now: Instant) -> Vec<usize> {
        use crate::ui::picker::{VK_BACK, VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_RETURN, VK_UP};
        let mut keys = Vec::new();
        let pressed = pad.buttons & !self.prev;
        for (bit, vk) in [
            (btn::A, VK_RETURN),
            (btn::B, VK_ESCAPE),
            (btn::X, VK_BACK),
            (btn::LB, VK_PRIOR),
            (btn::RB, VK_NEXT),
        ] {
            if pressed & bit != 0 {
                keys.push(vk);
            }
        }
        let mut dir = 0;
        if pad.buttons & btn::UP != 0 || lean(pad.ly) > 0 {
            dir = -1;
        }
        if pad.buttons & btn::DOWN != 0 || lean(pad.ly) < 0 {
            dir = 1;
        }
        if dir == 0 {
            self.next_repeat = None;
        } else if dir != self.dir || self.next_repeat.is_none() {
            keys.push(if dir < 0 { VK_UP } else { VK_DOWN });
            self.next_repeat = Some(now + REPEAT_FIRST);
        } else if self.next_repeat.is_some_and(|t| now >= t) {
            keys.push(if dir < 0 { VK_UP } else { VK_DOWN });
            self.next_repeat = Some(now + REPEAT_EVERY);
        }
        self.dir = dir;
        self.prev = pad.buttons;
        keys
    }
}

/// The ImGui gamepad keys of a pad reading: (key, down, analog value 0 to 1).
pub fn imgui_keys(pad: &Pad) -> Vec<(dear_imgui_rs::Key, bool, f32)> {
    use dear_imgui_rs::Key as K;
    let b = |bit: u16| (pad.buttons & bit != 0) as u8 as f32;
    let mut keys = vec![
        (K::GamepadDpadUp, b(btn::UP)),
        (K::GamepadDpadDown, b(btn::DOWN)),
        (K::GamepadDpadLeft, b(btn::LEFT)),
        (K::GamepadDpadRight, b(btn::RIGHT)),
        (K::GamepadFaceDown, b(btn::A)),
        (K::GamepadFaceRight, b(btn::B)),
        (K::GamepadFaceLeft, b(btn::X)),
        (K::GamepadFaceUp, b(btn::Y)),
        (K::GamepadL1, b(btn::LB)),
        (K::GamepadR1, b(btn::RB)),
        (K::GamepadL3, b(btn::L3)),
        (K::GamepadR3, b(btn::R3)),
        (K::GamepadStart, b(btn::START)),
        (K::GamepadBack, b(btn::BACK)),
        (K::GamepadL2, f32::from(pad.lt) / 255.0),
        (K::GamepadR2, f32::from(pad.rt) / 255.0),
    ];
    // The sticks, one key per direction with the travel past the dead zone as its value.
    for (axis, neg, pos) in [
        (pad.lx, K::GamepadLStickLeft, K::GamepadLStickRight),
        (pad.ly, K::GamepadLStickDown, K::GamepadLStickUp),
        (pad.rx, K::GamepadRStickLeft, K::GamepadRStickRight),
        (pad.ry, K::GamepadRStickDown, K::GamepadRStickUp),
    ] {
        let f = f32::from(axis) / 32767.0;
        let travel = |v: f32| ((v.abs() - DEAD_ZONE) / (1.0 - DEAD_ZONE)).clamp(0.0, 1.0);
        keys.push((pos, if f > 0.0 { travel(f) } else { 0.0 }));
        keys.push((neg, if f < 0.0 { travel(f) } else { 0.0 }));
    }
    keys.into_iter().map(|(k, v)| (k, v > 0.0, v.clamp(0.0, 1.0))).collect()
}

/// Where the readings come from: the real pad ([`XInput`]) or a script ([`Script`]).
pub trait PadSource {
    /// The pad now, `None` when no pad is connected.
    fn read(&mut self, now: Instant) -> Option<Pad>;
}

/// The first connected XInput pad (users 0 to 3). A pad that is not connected is looked for about once a second:
/// asking for an empty slot costs time on some drivers.
#[derive(Debug, Default)]
pub struct XInput {
    slot: Option<u32>,
    next_probe: Option<Instant>,
    /// The last "pad connected" state announced, for the console line.
    announced: bool,
}

impl PadSource for XInput {
    fn read(&mut self, now: Instant) -> Option<Pad> {
        if let Some(slot) = self.slot {
            if let Some(p) = read_slot(slot) {
                return Some(p);
            }
            self.slot = None;
            self.next_probe = Some(now + Duration::from_secs(1));
            if self.announced {
                println!("gamepad: disconnected");
                self.announced = false;
            }
            return None;
        }
        if self.next_probe.is_some_and(|t| now < t) {
            return None;
        }
        self.next_probe = Some(now + Duration::from_secs(1));
        for slot in 0..4 {
            if let Some(p) = read_slot(slot) {
                self.slot = Some(slot);
                if !self.announced {
                    println!("gamepad: connected (XInput user {slot})");
                    self.announced = true;
                }
                return Some(p);
            }
        }
        None
    }
}

fn read_slot(slot: u32) -> Option<Pad> {
    use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
    let mut state = XINPUT_STATE::default();
    // SAFETY: `state` is a valid out parameter for the call; a slot with no pad answers an error code.
    let rc = unsafe { XInputGetState(slot, &mut state) };
    (rc == 0).then(|| {
        let g = state.Gamepad;
        Pad {
            buttons: g.wButtons.0,
            lt: g.bLeftTrigger,
            rt: g.bRightTrigger,
            lx: g.sThumbLX,
            ly: g.sThumbLY,
            rx: g.sThumbRX,
            ry: g.sThumbRY,
        }
    })
}

/// A scripted pad for live checks (`--gamepad-script "500=L3+R3;900=;1500=DOWN"`): from `n` milliseconds after
/// the first reading, the buttons are those listed (`=` alone: none), until the next step. Triggers and sticks stay
/// at rest. With a script, the real pad is not read.
#[derive(Debug, Clone)]
pub struct Script {
    steps: Vec<(Duration, u16)>,
    start: Option<Instant>,
}

impl Script {
    pub fn parse(text: &str) -> Result<Script, String> {
        let mut steps = Vec::new();
        for step in text.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (at, buttons) = step
                .split_once('=')
                .ok_or_else(|| format!("script step `{step}`: expected `<milliseconds>=<buttons>`"))?;
            let ms: u64 = at
                .trim()
                .parse()
                .map_err(|_| format!("script step `{step}`: `{}` is not a number of milliseconds", at.trim()))?;
            let mut mask = 0u16;
            for name in buttons.split('+').map(str::trim).filter(|n| !n.is_empty()) {
                let name = name.to_ascii_uppercase();
                let &(_, bit) = NAMES
                    .iter()
                    .find(|(n, _)| *n == name)
                    .ok_or_else(|| format!("script step `{step}`: `{name}` is not a button ({})", names_list()))?;
                mask |= bit;
            }
            if steps.last().is_some_and(|&(t, _)| Duration::from_millis(ms) < t) {
                return Err(format!("script step `{step}`: times must not go back"));
            }
            steps.push((Duration::from_millis(ms), mask));
        }
        if steps.is_empty() {
            return Err("the gamepad script is empty".into());
        }
        Ok(Script { steps, start: None })
    }
}

impl PadSource for Script {
    fn read(&mut self, now: Instant) -> Option<Pad> {
        let t = now.duration_since(*self.start.get_or_insert(now));
        let buttons = self.steps.iter().rev().find(|(at, _)| *at <= t).map_or(0, |&(_, b)| b);
        Some(Pad::with(buttons))
    }
}

/// What a poll produced.
#[derive(Debug, Default)]
pub struct Poll {
    /// The actions to run, as if their hotkeys were pressed.
    pub actions: Vec<Action>,
    /// What the UI is given, `None` when no pad is connected.
    pub ui: Option<Pad>,
}

/// The pad of the running application: the reader, the chord tracker and the switch.
pub struct Input {
    source: Box<dyn PadSource>,
    tracker: Tracker,
    /// The chord text the tracker was built from (a change of the setting rebuilds it).
    chord_text: String,
    enabled: bool,
    /// A pad was seen last time (one neutral reading follows its loss, so that no key stays down).
    present: bool,
}

impl Input {
    /// The real pad, or the scripted one.
    pub fn new(script: Option<Script>) -> Input {
        let source: Box<dyn PadSource> = match script {
            Some(s) => Box::new(s),
            None => Box::new(XInput::default()),
        };
        Input::with_source(source)
    }

    pub fn with_source(source: Box<dyn PadSource>) -> Input {
        Input {
            source,
            tracker: Tracker::new(parse_chord(DEFAULT_CHORD).expect("the default chord is valid")),
            chord_text: DEFAULT_CHORD.to_string(),
            enabled: true,
            present: false,
        }
    }

    /// One reading, with the settings in force. Disabled: nothing is read (and the UI is given one neutral pad
    /// if it had one).
    pub fn poll(&mut self, enabled: bool, chord: &str, now: Instant, menu_open: bool) -> Poll {
        if chord != self.chord_text {
            let (mask, note) = chord_or_default(chord);
            if let Some(n) = note {
                eprintln!("warning: {n}");
            }
            self.chord_text = chord.to_string();
            self.tracker.set_chord(mask);
        }
        let pad = if enabled { self.source.read(now) } else { None };
        if !enabled && self.enabled {
            self.tracker = Tracker::new(self.tracker.chord());
        }
        self.enabled = enabled;
        match pad {
            Some(p) => {
                self.present = true;
                let actions = self.tracker.update(&p, now, menu_open);
                Poll {
                    actions,
                    ui: Some(self.tracker.for_ui(&p)),
                }
            }
            None if self.present => {
                self.present = false;
                self.tracker = Tracker::new(self.tracker.chord());
                Poll {
                    actions: Vec::new(),
                    ui: Some(Pad::default()),
                }
            }
            None => Poll::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: u64, base: Instant) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn tracker() -> Tracker {
        Tracker::new(parse_chord(DEFAULT_CHORD).unwrap())
    }

    const CHORD: u16 = btn::L3 | btn::R3;

    /// The chord parses by name, case and spaces free; Start and a single button are refused.
    #[test]
    fn chords_parse() {
        assert_eq!(parse_chord("L3+R3"), Ok(btn::L3 | btn::R3));
        assert_eq!(parse_chord(" lb + rb + back "), Ok(btn::LB | btn::RB | btn::BACK));
        assert_eq!(chord_text(btn::RB | btn::LB | btn::BACK), "BACK+LB+RB");
        for bad in ["L3", "L3+L3", "L3+START", "L3+Z", "", "+"] {
            assert!(parse_chord(bad).is_err(), "{bad}");
        }
        // A bad setting falls back to the default with a note.
        let (m, note) = chord_or_default("nonsense");
        assert_eq!(m, CHORD);
        assert!(note.unwrap().contains("nonsense"));
        assert_eq!(chord_or_default("LB+RB"), (btn::LB | btn::RB, None));
    }

    /// Holding the chord a quarter of a second and letting go opens the menu; a brief press does nothing.
    #[test]
    fn a_held_chord_toggles_the_menu_on_release() {
        let base = Instant::now();
        let mut tr = tracker();
        assert!(
            tr.update(&Pad::with(btn::L3), t(0, base), false).is_empty(),
            "one stick alone"
        );
        assert!(tr.update(&Pad::with(CHORD), t(100, base), false).is_empty());
        assert!(tr.chord_held());
        assert_eq!(
            tr.update(&Pad::default(), t(500, base), false),
            vec![Action::ToggleMenu]
        );
        assert!(!tr.chord_held());
        // Brief.
        let mut tr = tracker();
        tr.update(&Pad::with(CHORD), t(0, base), false);
        assert!(
            tr.update(&Pad::default(), t(100, base), false).is_empty(),
            "under the hold time"
        );
        // The same toggle closes the menu.
        let mut tr = tracker();
        tr.update(&Pad::with(CHORD), t(0, base), true);
        assert_eq!(tr.update(&Pad::default(), t(400, base), true), vec![Action::ToggleMenu]);
    }

    /// With the chord held, the shortcut buttons run their actions and the release no longer toggles the menu.
    #[test]
    fn shortcuts_run_with_the_chord_held() {
        let base = Instant::now();
        let mut tr = tracker();
        tr.update(&Pad::with(CHORD), t(0, base), false);
        for (i, (bit, action)) in SHORTCUTS.iter().enumerate() {
            let at = 100 + i as u64 * 100;
            assert_eq!(
                tr.update(&Pad::with(CHORD | bit), t(at, base), false),
                vec![*action],
                "{action:?}"
            );
            tr.update(&Pad::with(CHORD), t(at + 50, base), false);
        }
        assert!(
            tr.update(&Pad::default(), t(2000, base), false).is_empty(),
            "something was pressed: no menu"
        );
        // A button held when the chord comes down is not a press.
        let mut tr = tracker();
        tr.update(&Pad::with(btn::RIGHT), t(0, base), false);
        assert!(tr
            .update(&Pad::with(CHORD | btn::RIGHT), t(100, base), false)
            .is_empty());
        // Without the chord the same buttons do nothing (the game gets them).
        let mut tr = tracker();
        for bit in [btn::RIGHT, btn::A, btn::B, btn::START] {
            assert!(tr.update(&Pad::with(bit), t(0, base), false).is_empty());
            assert!(tr.update(&Pad::default(), t(10, base), false).is_empty());
        }
    }

    /// With the menu open the shortcuts are off (the pad navigates), Start closes it, and Start within the chord
    /// still quits.
    #[test]
    fn the_open_menu_owns_the_pad() {
        let base = Instant::now();
        let mut tr = tracker();
        assert!(tr.update(&Pad::with(btn::RIGHT), t(0, base), true).is_empty());
        tr.update(&Pad::default(), t(10, base), true);
        assert_eq!(
            tr.update(&Pad::with(btn::START), t(20, base), true),
            vec![Action::ToggleMenu]
        );
        tr.update(&Pad::default(), t(30, base), true);
        tr.update(&Pad::with(CHORD), t(40, base), true);
        assert!(tr.update(&Pad::with(CHORD | btn::RIGHT), t(50, base), true).is_empty());
        assert_eq!(
            tr.update(&Pad::with(CHORD | btn::START), t(60, base), true),
            vec![Action::Quit]
        );
    }

    /// The menu is not given the chord's buttons nor Start while the chord is held, everything else as it is.
    #[test]
    fn the_ui_does_not_see_the_chord() {
        let base = Instant::now();
        let mut tr = tracker();
        let pad = Pad::with(CHORD | btn::DOWN | btn::START);
        tr.update(&pad, t(0, base), true);
        assert_eq!(tr.for_ui(&pad).buttons, btn::DOWN);
        tr.update(&Pad::default(), t(10, base), true);
        let pad = Pad::with(btn::L3 | btn::A);
        tr.update(&pad, t(20, base), true);
        assert_eq!(tr.for_ui(&pad), pad, "a stick click alone is the menu's");
    }

    /// A different chord works the same way.
    #[test]
    fn another_chord_works() {
        let base = Instant::now();
        let mask = parse_chord("LB+RB+BACK").unwrap();
        let mut tr = Tracker::new(mask);
        tr.update(&Pad::with(mask), t(0, base), false);
        assert!(tr
            .update(&Pad::with(mask | btn::A), t(10, base), false)
            .contains(&Action::Snapshot));
        // The default chord means nothing to it.
        let mut tr = Tracker::new(mask);
        tr.update(&Pad::with(CHORD), t(0, base), false);
        assert!(tr.update(&Pad::default(), t(500, base), false).is_empty());
    }

    /// The window list: A, B, X and the shoulders are keys once; a held direction repeats after a delay.
    #[test]
    fn the_picker_keys_follow_the_pad() {
        use crate::ui::picker::{VK_BACK, VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_RETURN, VK_UP};
        let base = Instant::now();
        let mut k = PickerKeys::default();
        assert_eq!(k.keys(&Pad::with(btn::A), t(0, base)), vec![VK_RETURN]);
        assert!(k.keys(&Pad::with(btn::A), t(10, base)).is_empty(), "held, not repeated");
        assert_eq!(
            k.keys(&Pad::with(btn::B | btn::X), t(20, base)),
            vec![VK_ESCAPE, VK_BACK]
        );
        assert_eq!(
            k.keys(&Pad::with(btn::LB | btn::RB), t(30, base)),
            vec![VK_PRIOR, VK_NEXT]
        );
        k.keys(&Pad::default(), t(40, base));
        // A direction: once, then after the delay, then at the interval.
        assert_eq!(k.keys(&Pad::with(btn::DOWN), t(100, base)), vec![VK_DOWN]);
        assert!(k.keys(&Pad::with(btn::DOWN), t(300, base)).is_empty());
        assert_eq!(k.keys(&Pad::with(btn::DOWN), t(530, base)), vec![VK_DOWN]);
        assert!(k.keys(&Pad::with(btn::DOWN), t(560, base)).is_empty());
        assert_eq!(k.keys(&Pad::with(btn::DOWN), t(630, base)), vec![VK_DOWN]);
        // Released, then the stick up (past the dead zone) is a key at once.
        k.keys(&Pad::default(), t(700, base));
        let up = Pad {
            ly: 30000,
            ..Pad::default()
        };
        assert_eq!(k.keys(&up, t(710, base)), vec![VK_UP]);
        let small = Pad {
            ly: 3000,
            ..Pad::default()
        };
        k.keys(&Pad::default(), t(800, base));
        assert!(k.keys(&small, t(810, base)).is_empty(), "inside the dead zone");
    }

    /// The ImGui keys: buttons are 0 or 1, triggers and sticks carry their travel past the dead zone.
    #[test]
    fn the_imgui_keys_carry_the_travel() {
        use dear_imgui_rs::Key as K;
        let pad = Pad {
            buttons: btn::A | btn::LB,
            lt: 255,
            rt: 0,
            lx: -32767,
            ly: 32767,
            rx: 3000,
            ry: 0,
        };
        let keys = imgui_keys(&pad);
        let get = |k: K| {
            keys.iter()
                .find(|(key, _, _)| *key == k)
                .map(|&(_, d, v)| (d, v))
                .unwrap()
        };
        assert_eq!(get(K::GamepadFaceDown), (true, 1.0));
        assert_eq!(get(K::GamepadFaceRight), (false, 0.0));
        assert_eq!(get(K::GamepadL1), (true, 1.0));
        assert_eq!(get(K::GamepadL2), (true, 1.0));
        assert_eq!(get(K::GamepadLStickLeft), (true, 1.0));
        assert_eq!(get(K::GamepadLStickRight), (false, 0.0));
        assert_eq!(get(K::GamepadLStickUp), (true, 1.0));
        assert!(!get(K::GamepadRStickRight).0, "inside the dead zone");
        let half = imgui_keys(&Pad {
            lx: 23000,
            ..Pad::default()
        });
        let v = half
            .iter()
            .find(|(k, _, _)| *k == K::GamepadLStickRight)
            .map(|&(_, _, v)| v)
            .unwrap();
        assert!(v > 0.3 && v < 0.7, "{v}");
    }

    /// The script: steps by time, the last one holds; bad scripts are refused.
    #[test]
    fn a_script_replays_buttons_by_time() {
        let base = Instant::now();
        let mut s = Script::parse("500=L3+R3; 900= ;1500=down").unwrap();
        assert_eq!(s.read(base).unwrap().buttons, 0, "before the first step");
        assert_eq!(s.read(t(500, base)).unwrap().buttons, CHORD);
        assert_eq!(s.read(t(899, base)).unwrap().buttons, CHORD);
        assert_eq!(s.read(t(900, base)).unwrap().buttons, 0);
        assert_eq!(s.read(t(5000, base)).unwrap().buttons, btn::DOWN);
        for bad in ["", "500", "x=A", "500=Q", "900=A;100=B"] {
            assert!(Script::parse(bad).is_err(), "{bad}");
        }
    }

    /// `Input`: a scripted pad opens the menu with the chord; a disabled pad is not read; a lost pad leaves one neutral
    /// reading for the UI.
    #[test]
    fn the_input_follows_the_settings_and_the_pad() {
        let base = Instant::now();
        let script = Script::parse("0=L3+R3;400=").unwrap();
        let mut input = Input::new(Some(script));
        let first = input.poll(true, DEFAULT_CHORD, base, false);
        assert!(first.actions.is_empty() && first.ui.is_some());
        let second = input.poll(true, DEFAULT_CHORD, t(450, base), false);
        assert_eq!(second.actions, vec![Action::ToggleMenu]);
        // Disabled: nothing is read, nothing is run, and the pad that was there is let go once.
        let off = input.poll(false, DEFAULT_CHORD, t(500, base), false);
        assert!(off.actions.is_empty());
        assert_eq!(off.ui, Some(Pad::default()));
        assert!(input.poll(false, DEFAULT_CHORD, t(600, base), false).ui.is_none());
        // A chord changed in the settings is in force at the next poll (and a bad one is the default).
        let script = Script::parse("0=LB+RB;400=").unwrap();
        let mut input = Input::new(Some(script));
        input.poll(true, "LB+RB", base, false);
        assert_eq!(
            input.poll(true, "LB+RB", t(450, base), false).actions,
            vec![Action::ToggleMenu]
        );
        let script = Script::parse("0=LB+RB;400=").unwrap();
        let mut input = Input::new(Some(script));
        input.poll(true, "garbage", base, false);
        assert!(
            input.poll(true, "garbage", t(450, base), false).actions.is_empty(),
            "the default chord is L3+R3"
        );
    }
}
