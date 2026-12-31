//! Keys and mouse on the menu: what `bindings.ini` says, each as an [`Item`], and what a change does to it (the input's own functions write the file
//! and go by it from the next frame on). Their words are VODKA's, as in [`super::catalog`].
use hustler_input::AutoCenterMode;
use hustler_input::mnk::{self, ControlMeta, PromptMode, SprintMode};

use super::menu::{Is, Item, Look, NEXT_START};

/// Radians for one step of the mouse, and how fast the mouse moves the stick it stands for.
const AIM: [f32; 13] = [0.0004, 0.0006, 0.0008, 0.0010, 0.0012, 0.0015, 0.0018, 0.0022, 0.0026, 0.0030, 0.0040, 0.0050, 0.0060];
const STICK: [f32; 8] = [0.045, 0.075, 0.100, 0.135, 0.175, 0.220, 0.280, 0.350];
const CENTRE: [AutoCenterMode; 3] = [AutoCenterMode::Off, AutoCenterMode::Auto, AutoCenterMode::On];
pub(super) const RESET: &str = "ResetDefaults";
const PROMPTS: &str = "Prompts";

enum Of {
    /// Numbers with so many places, as the file may have any.
    Slider { steps: &'static [f32], places: usize, now: fn() -> f32, set: fn(f32) -> Result<(), String> },
    Switch { now: fn() -> bool, set: fn(bool) -> Result<(), String> },
    Steps { names: &'static [&'static str], now: fn() -> usize, set: fn(usize) -> Result<(), String> },
}

/// What one of them is; `usual`: which of its values it has in the beginning.
struct Control {
    key: &'static str,
    label: &'static str,
    about: &'static str,
    usual: usize,
    of: Of,
}

/// The one of them that is nearest to what is set.
fn nearest(of: &[f32], now: f32) -> usize {
    let far = |i: &usize| (of[*i] - now).abs();
    (0..of.len()).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(0)
}

fn place<T: PartialEq>(of: &[T], now: &T) -> usize {
    of.iter().position(|m| m == now).unwrap_or(0)
}

fn done<T>(written: Result<T, String>) -> Result<(), String> {
    written.map(|_| ())
}

const CONTROLS: [Control; 10] = [
    Control {
        key: "AimSensitivity",
        label: "Aim sensitivity",
        about: "The [ and ] keys also change this while you play.",
        usual: 5,
        of: Of::Slider { steps: &AIM, places: 4, now: mnk::aim_sensitivity, set: |to| done(mnk::set_aim_sensitivity(to)) },
    },
    Control {
        key: "StickSensitivity",
        label: "Weapon wheel sensitivity",
        about: "Mouse speed in the weapon wheel and while the mouse moves the right stick.",
        usual: 3,
        of: Of::Slider { steps: &STICK, places: 3, now: mnk::stick_sensitivity, set: |to| done(mnk::set_stick_sensitivity(to)) },
    },
    Control {
        key: "InvertY",
        label: "Invert Y axis",
        about: "Moving the mouse up looks down.",
        usual: 0,
        of: Of::Switch { now: mnk::invert_y, set: |to| done(mnk::set_invert_y(to)) },
    },
    Control {
        key: "WheelWeaponSwitch",
        label: "Scroll wheel switches weapons",
        about: "Also changes items inside the weapon wheel. Requires Extra PC keys.",
        usual: 1,
        of: Of::Switch { now: mnk::wheel_weapon_switch_enabled, set: |to| done(mnk::set_wheel_weapon_switch_enabled(to)) },
    },
    Control {
        key: "SprintMode",
        label: "Sprint input",
        about: "How the optional Auto-sprint key works while you move. Match your controller layout in the game.",
        usual: 0,
        of: Of::Steps {
            names: &["Tap", "Hold A", "Click", "Hold"],
            now: || place(&SprintMode::ALL, &mnk::sprint_mode()),
            set: |to| done(mnk::set_sprint_mode(SprintMode::ALL[to])),
        },
    },
    Control {
        key: "NativeActions",
        label: "Extra PC keys",
        about: "Separate keys for actions that share one controller button, such as headlights, diving and quick throw.",
        usual: 1,
        of: Of::Switch { now: mnk::native_actions_enabled, set: |to| done(mnk::set_native_actions_enabled(to)) },
    },
    Control {
        key: "AutoPadLayout",
        label: "Match controller layout",
        about: "Keeps on-foot controls in step with the controller layout chosen in the game.",
        usual: 1,
        of: Of::Switch { now: mnk::auto_pad_layout_enabled, set: |to| done(mnk::set_auto_pad_layout(to)) },
    },
    Control {
        key: PROMPTS,
        label: "Button icons",
        about: "Which button icons the game shows.",
        usual: 0,
        of: Of::Steps {
            names: &["Auto", "Keys", "Xbox", "PlayStation"],
            now: || place(&PromptMode::ALL, &mnk::prompt_mode()),
            set: |to| done(mnk::set_prompt_mode(PromptMode::ALL[to])),
        },
    },
    Control {
        key: "KeyboardDriving",
        label: "Keyboard vehicle controls",
        about: "PC-style controls for driving and flying. Press F5 to temporarily use on-foot controls.",
        usual: 1,
        of: Of::Switch { now: mnk::keyboard_driving_setting, set: |to| done(mnk::set_keyboard_driving(to)) },
    },
    Control {
        key: "VehicleAutoCenter",
        label: "Camera auto-center",
        about: "When the vehicle camera moves back behind you. Auto waits 1.5 seconds after you move the mouse. Press F8 to switch modes.",
        usual: 1,
        of: Of::Steps {
            names: &["Off", "Auto", "Original"],
            now: || place(&CENTRE, &mnk::vehicle_auto_center_mode()),
            set: |to| done(mnk::set_vehicle_auto_center_mode(CENTRE[to])),
        },
    },
];

impl Control {
    fn set(&self, to: usize) -> Result<(), String> {
        let none = || format!("`{}` has no value {to}", self.key);
        match &self.of {
            Of::Slider { steps, set, .. } => set(*steps.get(to).ok_or_else(none)?),
            Of::Switch { set, .. } if to < 2 => set(to == 1),
            Of::Steps { names, set, .. } if to < names.len() => set(to),
            _ => Err(none()),
        }
    }

    fn item(&self) -> Item {
        let (names, at, look, value) = match &self.of {
            Of::Slider { steps, places, now, .. } => {
                let now = now();
                let at = nearest(steps, now);
                // (The file and the keys that change it while one plays have values between the steps.)
                let exact = if now == steps[at] { format!("{now:.places$}") } else { format!("{now:.6}").trim_end_matches('0').to_owned() };
                (steps.iter().map(|v| format!("{v:.places$}")).collect(), at, Look::Slider, Some(exact))
            }
            Of::Switch { now, .. } => (vec!["Off".to_owned(), "On".to_owned()], usize::from(now()), Look::Switch, None),
            Of::Steps { names, now, .. } => (names.iter().map(|&name| name.to_owned()).collect::<Vec<_>>(), now(), Look::Steps, None),
        };
        let (value, usual) = (value.unwrap_or_else(|| names[at].clone()), names[self.usual].clone());
        Item {
            key: self.key,
            label: self.label,
            about: self.about.into(),
            changed: value != usual,
            is: Is::One { of: names.into_iter().enumerate().collect(), at: Some(at), look },
            value,
            usual,
            applies: if self.key == PROMPTS { NEXT_START } else { "Now" },
            tag: None,
            note: None,
        }
    }
}

/// What a key is for.
fn words(meta: &ControlMeta) -> (&'static str, &'static str) {
    match meta.key {
        "MoveUp" => ("Move forward", "Also accelerates with keyboard vehicle controls."),
        "MoveDown" => ("Move backward", "Also brakes with keyboard vehicle controls."),
        "MoveLeft" => ("Move left", "Also steers."),
        "MoveRight" => ("Move right", "Also steers."),
        "Sprint" => ("Auto-sprint", "Hold while moving to use the selected sprint input."),
        "A" => ("Sprint / Confirm", ""),
        "X" => ("Jump / Climb", ""),
        "LS" => ("Crouch", ""),
        "RS" => ("Look behind", ""),
        "Dive" => ("Dive underwater", "Requires Extra PC keys."),
        "RT" => ("Fire", ""),
        "LT" => ("Aim", ""),
        "B" => ("Reload / Cancel", ""),
        "LB" => ("Weapon wheel", "Hold it, then pick with the mouse."),
        "RB" => ("Take cover", "Also fires from a car."),
        "QuickThrow" => ("Quick throw / Detonate", "Requires Extra PC keys."),
        "SwitchShoulder" => ("Switch shoulder", "While aiming on foot. Requires Extra PC keys."),
        "Focus" => ("Special ability", "Press both sticks at once with one key."),
        "Y" => ("Enter / Exit vehicle", ""),
        "Handbrake" => ("Handbrake", "For land vehicles with keyboard vehicle controls."),
        "Horn" => ("Horn", ""),
        "Headlights" => ("Headlights", "Requires Extra PC keys."),
        "VehicleAim" => ("Aim from vehicle", "Requires Extra PC keys."),
        "AircraftYawLeft" => ("Turn left", ""),
        "AircraftYawRight" => ("Turn right", ""),
        "AircraftPitchForward" => ("Pitch forward", "Lower the nose. Bind both pitch directions to use them."),
        "AircraftPitchBack" => ("Pitch back", "Raise the nose. Bind both pitch directions to use them."),
        "AircraftGear" => ("Landing gear", "Takes priority over quick throw while flying."),
        "DpadRight" => ("Interact", ""),
        "DpadUp" => ("Phone", ""),
        "DpadLeft" => ("D-pad left", "Also moves left in menus."),
        "View" => ("Map", ""),
        "Menu" => ("Pause menu", ""),
        "DpadDown" => ("Quick navigation", "Hold it and press the Jump / Climb key to change the camera."),
        "RightStickMouse" => ("Mouse as right stick", "Hold to move the right stick with the mouse."),
        "LookUp" => ("Right stick up", ""),
        "LookDown" => ("Right stick down", ""),
        "LookLeft" => ("Right stick left", ""),
        "LookRight" => ("Right stick right", ""),
        _ => (meta.label, meta.about),
    }
}

fn binding(meta: &ControlMeta) -> Item {
    let (label, about) = words(meta);
    let about = format!("{about} Click the key, then press the new one. Esc cancels.").trim_start().to_owned();
    let value = mnk::format_binding(meta.key);
    let usual = if meta.default_text == "none" { "(unbound)" } else { meta.default_text }.to_owned();
    Item { key: meta.key, label, about, is: Is::Key, changed: value != usual, value, usual, applies: "Now", tag: None, note: None }
}

/// One of them as it is now.
pub(super) fn item(key: &str) -> Option<Item> {
    if key == RESET {
        let about = "Restores every mouse and keyboard setting and every key binding.".into();
        let (value, usual) = (String::new(), String::new());
        let label = "Reset mouse and keyboard";
        return Some(Item { key: RESET, label, about, is: Is::Does("Reset"), value, usual, changed: false, applies: "Now", tag: None, note: None });
    }
    let control = CONTROLS.iter().find(|c| c.key == key).map(Control::item);
    control.or_else(|| mnk::CONTROLS.iter().find(|m| m.key == key).map(binding))
}

/// Whether `key` is one of these.
pub(super) fn has(key: &str) -> bool {
    CONTROLS.iter().any(|c| c.key == key) || mnk::CONTROLS.iter().any(|m| m.key == key)
}

pub(super) fn set(key: &str, to: usize) -> Result<(), String> {
    CONTROLS.iter().find(|c| c.key == key).ok_or_else(|| format!("there is no `{key}`"))?.set(to)
}

/// As it was in the beginning.
pub(super) fn reset(key: &str) -> Result<(), String> {
    match (CONTROLS.iter().find(|c| c.key == key), mnk::CONTROLS.iter().find(|m| m.key == key)) {
        (Some(control), _) => control.set(control.usual),
        (None, Some(meta)) => done(mnk::reset_binding(meta)),
        (None, None) => Err(format!("there is no `{key}`")),
    }
}

pub(super) fn bind(key: &str, to: Option<u8>) -> Result<(), String> {
    done(mnk::set_binding(key, to))
}

pub(super) fn told(key: &str) -> Result<(), String> {
    if key == RESET { done(mnk::reset_defaults()) } else { Err(format!("there is no `{key}`")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::catalog;

    #[test]
    fn the_nearest_of_the_steps_is_what_is_set() {
        assert_eq!([0.0, 0.0022, 0.0023, 1.0].map(|v| nearest(&AIM, v)), [0, 7, 7, 12]);
        assert!(AIM.is_sorted() && STICK.is_sorted());
    }

    /// (Without a file there is what the program begins with.)
    #[test]
    fn each_is_on_the_menu_once_and_begins_as_it_says() {
        let on_it: Vec<_> = catalog::TABS.iter().flat_map(|tab| tab.groups).flat_map(|group| group.controls).copied().collect();
        let all: Vec<_> = CONTROLS.iter().map(|c| c.key).chain(mnk::CONTROLS.iter().map(|m| m.key)).chain([RESET]).collect();
        let sorted = |mut keys: Vec<&'static str>| (keys.sort_unstable(), keys).1;
        assert_eq!(sorted(on_it), sorted(all.clone()));
        for key in all {
            let item = item(key).unwrap();
            assert!((1..=34).contains(&item.label.len()) && (1..=200).contains(&item.about.len()), "{key}: {}", item.about);
        }
        for control in &CONTROLS {
            let item = control.item();
            assert!(!item.changed, "{}: {} and not {}", item.key, item.value, item.usual);
        }
        assert!(has("InvertY") && has("LT") && !has("LARP") && item("LARP").is_none());
        assert!(set("LT", 0).is_err() && set("InvertY", 2).is_err() && told("InvertY").is_err() && reset("LARP").is_err());
    }
}
