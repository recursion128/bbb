//! Resolved key bindings from the generated `KeyMapping` catalog.
//!
//! The catalog carries `category` and `sort_order` as data, but the vanilla
//! consumers of `KeyMapping.compareTo`, `same`, `Category.label` and the
//! `Category` sort registry are all key-binds-screen concerns — conflict
//! highlighting and list ordering in an options UI this client declares a
//! non-goal — so no runtime consumer exists for them here.

use super::key_mappings_26_1::{
    VanillaKeyMapping, VanillaKeyType, VANILLA_KEYSYM_KEY_CODES, VANILLA_KEY_MAPPINGS,
    VANILLA_MOUSE_BUTTONS, VANILLA_NAMED_KEYS,
};
use super::ClientOptions;
use winit::{
    event::MouseButton,
    keyboard::{KeyCode, NativeKeyCode, PhysicalKey},
};

/// `InputConstants.Type` (`InputConstants.java:299-312`), including hardware
/// scan codes that are parsed dynamically from `scancode.<n>` lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundKeyType {
    Keysym,
    Scancode,
    Mouse,
}

impl From<VanillaKeyType> for BoundKeyType {
    fn from(value: VanillaKeyType) -> Self {
        match value {
            VanillaKeyType::Keysym => Self::Keysym,
            VanillaKeyType::Mouse => Self::Mouse,
        }
    }
}

/// The key one binding currently resolves to, either from an `options.txt`
/// `key_<name>` line or from the mapping's own default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundKey {
    pub(crate) key_type: BoundKeyType,
    pub(crate) value: i32,
}

/// What the window actually has to deliver for one binding to count as held.
/// A binding whose key winit cannot report — an unbound mapping, or a device
/// key with no physical equivalent — stays `Unbound` and never fires.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BoundInput {
    #[default]
    Unbound,
    Key(KeyCode),
    Mouse(MouseButton),
}

/// Full runtime input identity, extending [`BoundInput`] with native hardware
/// scan codes from `scancode.<n>` bindings (`InputConstants.java:168-187`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum ResolvedBinding {
    #[default]
    Unbound,
    Key(KeyCode),
    Scancode(i32),
    Mouse(MouseButton),
}

impl ResolvedBinding {
    pub(crate) fn from_physical_key(key: PhysicalKey) -> Self {
        match key {
            PhysicalKey::Code(code) => Self::Key(code),
            PhysicalKey::Unidentified(native) => {
                native_scancode(native).map_or(Self::Unbound, Self::Scancode)
            }
        }
    }

    pub(crate) fn from_mouse_button(button: MouseButton) -> Self {
        Self::Mouse(normalize_mouse_button(button))
    }

    pub(crate) fn bound_input(self) -> BoundInput {
        match self {
            Self::Unbound | Self::Scancode(_) => BoundInput::Unbound,
            Self::Key(code) => BoundInput::Key(code),
            Self::Mouse(button) => BoundInput::Mouse(button),
        }
    }
}

pub(crate) fn native_scancode(native: NativeKeyCode) -> Option<i32> {
    match native {
        NativeKeyCode::Windows(code) | NativeKeyCode::MacOS(code) => Some(i32::from(code)),
        NativeKeyCode::Xkb(code) | NativeKeyCode::Android(code) => i32::try_from(code).ok(),
        NativeKeyCode::Unidentified => None,
    }
}

/// Normalizes winit's platform-specific extra mouse button ids onto the
/// GLFW zero-based numbering (`MouseButton::Back` = 3, `Forward` = 4,
/// `Other(5..=7)` = `key.mouse.6..=8`).
pub(crate) fn normalize_mouse_button(button: MouseButton) -> MouseButton {
    match button {
        MouseButton::Other(other) => {
            #[cfg(target_os = "linux")]
            {
                if (10..=12).contains(&other) {
                    return MouseButton::Other(other - 5);
                }
                if (0x117..=0x119).contains(&other) {
                    return MouseButton::Other(5 + (other - 0x117));
                }
            }
            MouseButton::Other(other)
        }
        other => other,
    }
}

fn mouse_button_for_glfw(value: i32) -> Option<MouseButton> {
    if let Some((_, button)) = VANILLA_MOUSE_BUTTONS
        .iter()
        .find(|(glfw, _)| *glfw == value)
    {
        return Some(*button);
    }
    match value {
        3 => Some(MouseButton::Back),
        4 => Some(MouseButton::Forward),
        5..=65535 => Some(MouseButton::Other(value as u16)),
        _ => None,
    }
}

impl BoundKey {
    #[cfg(test)]
    pub(crate) fn is_unbound(self) -> bool {
        self.key_type == BoundKeyType::Keysym && self.value == -1
    }

    pub(crate) fn resolved(self) -> ResolvedBinding {
        match self.key_type {
            BoundKeyType::Keysym => VANILLA_KEYSYM_KEY_CODES
                .iter()
                .find(|(value, _)| *value == self.value)
                .map(|(_, code)| ResolvedBinding::Key(*code))
                .unwrap_or_default(),
            BoundKeyType::Scancode => ResolvedBinding::Scancode(self.value),
            BoundKeyType::Mouse => mouse_button_for_glfw(self.value)
                .map(ResolvedBinding::Mouse)
                .unwrap_or_default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn input(self) -> BoundInput {
        self.resolved().bound_input()
    }
}

/// Every binding resolved once against the stored options, so the input owner
/// asks for `key.forward` rather than hard-coding the key it happens to sit on.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyBindings {
    resolved: [ResolvedBinding; VANILLA_KEY_MAPPINGS.len()],
}

impl Default for KeyBindings {
    fn default() -> Self {
        let mut resolved = [ResolvedBinding::Unbound; VANILLA_KEY_MAPPINGS.len()];
        for (slot, mapping) in resolved.iter_mut().zip(VANILLA_KEY_MAPPINGS.iter()) {
            *slot = BoundKey {
                key_type: mapping.default_type.into(),
                value: mapping.default_value,
            }
            .resolved();
        }
        Self { resolved }
    }
}

impl KeyBindings {
    pub fn from_options(options: &ClientOptions) -> Self {
        let mut resolved = [ResolvedBinding::Unbound; VANILLA_KEY_MAPPINGS.len()];
        for (slot, mapping) in resolved.iter_mut().zip(VANILLA_KEY_MAPPINGS.iter()) {
            *slot = bound_key(options, mapping).resolved();
        }
        Self { resolved }
    }

    pub fn input(&self, name: &str) -> BoundInput {
        self.resolved(name).bound_input()
    }

    pub(crate) fn resolved(&self, name: &str) -> ResolvedBinding {
        VANILLA_KEY_MAPPINGS
            .iter()
            .position(|mapping| mapping.name == name)
            .map(|index| self.resolved[index])
            .unwrap_or_default()
    }

    pub(crate) fn is_key_bound(&self, code: KeyCode) -> bool {
        self.resolved.contains(&ResolvedBinding::Key(code))
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn vanilla_key_mapping(name: &str) -> Option<&'static VanillaKeyMapping> {
    VANILLA_KEY_MAPPINGS
        .iter()
        .find(|mapping| mapping.name == name)
}

/// `InputConstants.getKey(String)` (`InputConstants.java:172-190`): checks the
/// static name table first, then falls back to numeric `scancode.<n>`,
/// `key.keyboard.<n>`, and `key.mouse.<n>` entries.
pub(crate) fn named_key(name: &str) -> Option<BoundKey> {
    if let Some(key) = VANILLA_NAMED_KEYS.iter().find(|key| key.name == name) {
        return Some(BoundKey {
            key_type: key.key_type.into(),
            value: key.value,
        });
    }
    if let Some(suffix) = name.strip_prefix("scancode.") {
        let value = suffix.parse::<i32>().ok()?;
        return Some(BoundKey {
            key_type: BoundKeyType::Scancode,
            value,
        });
    }
    if let Some(suffix) = name.strip_prefix("key.keyboard.") {
        let value = suffix.parse::<i32>().ok()?;
        return Some(BoundKey {
            key_type: BoundKeyType::Keysym,
            value,
        });
    }
    if let Some(suffix) = name.strip_prefix("key.mouse.") {
        let value = suffix.parse::<i32>().ok()?.checked_sub(1)?;
        if value >= 0 {
            return Some(BoundKey {
                key_type: BoundKeyType::Mouse,
                value,
            });
        }
    }
    None
}

/// Every binding whose stored key differs from the mapping's own default.
/// `KeyMapping.createNameSupplier`: a keybind component for a registered
/// mapping shows the mapping's *currently bound* key, not the mapping's own
/// name. Bindings resolve once from `options.txt` at startup (there is no
/// key-binds screen), so the id→bound-key-name table is process-immutable.
/// The display text is the bound key's `key.keyboard.*`/`key.mouse.*`
/// language entry — vanilla's non-printable fallback path; the
/// `glfwGetKeyName` layout query has no winit equivalent.
static BOUND_KEY_DISPLAY_KEYS: std::sync::OnceLock<
    std::collections::HashMap<bbb_protocol::JavaString, &'static str>,
> = std::sync::OnceLock::new();

pub fn install_bound_key_display_keys(options: &ClientOptions) {
    let _ = BOUND_KEY_DISPLAY_KEYS.set(bound_key_display_keys(options));
}

pub fn bound_key_display_key(mapping_name: &str) -> Option<&'static str> {
    bbb_protocol::JavaString::with_utf16(mapping_name, bound_key_display_key_units)
}

pub fn bound_key_display_key_units(mapping_name: &[u16]) -> Option<&'static str> {
    BOUND_KEY_DISPLAY_KEYS.get()?.get(mapping_name).copied()
}

pub fn bound_key_display_keys(
    options: &ClientOptions,
) -> std::collections::HashMap<bbb_protocol::JavaString, &'static str> {
    VANILLA_KEY_MAPPINGS
        .iter()
        .map(|mapping| {
            let bound = bound_key(options, mapping);
            let name = VANILLA_NAMED_KEYS
                .iter()
                .find(|named| {
                    BoundKeyType::from(named.key_type) == bound.key_type
                        && named.value == bound.value
                })
                .map(|named| named.name)
                .unwrap_or("key.keyboard.unknown");
            (mapping.name.into(), name)
        })
        .collect()
}

#[cfg(any(not(target_arch = "wasm32"), test))]
pub fn rebound_keys(options: &ClientOptions) -> Vec<(&'static str, BoundKey)> {
    VANILLA_KEY_MAPPINGS
        .iter()
        .filter_map(|mapping| {
            let bound = bound_key(options, mapping);
            (bound
                != BoundKey {
                    key_type: mapping.default_type.into(),
                    value: mapping.default_value,
                })
            .then_some((mapping.name, bound))
        })
        .collect()
}

pub(crate) fn bound_key(options: &ClientOptions, mapping: &VanillaKeyMapping) -> BoundKey {
    let default = BoundKey {
        key_type: mapping.default_type.into(),
        value: mapping.default_value,
    };
    options
        .dynamic_raw(&format!("key_{}", mapping.name))
        .and_then(named_key)
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::ClientOptionHost;

    #[test]
    fn the_catalog_covers_every_binding_default_with_a_named_key() {
        assert_eq!(VANILLA_KEY_MAPPINGS.len(), 60);
        for mapping in &VANILLA_KEY_MAPPINGS {
            let default = BoundKey {
                key_type: mapping.default_type.into(),
                value: mapping.default_value,
            };
            assert!(
                VANILLA_NAMED_KEYS.iter().any(|key| {
                    BoundKeyType::from(key.key_type) == default.key_type
                        && key.value == default.value
                }),
                "{} defaults to an unnamed key",
                mapping.name
            );
        }
        let attack = vanilla_key_mapping("key.attack").expect("key.attack is catalogued");
        assert_eq!(attack.default_type, VanillaKeyType::Mouse);
        assert_eq!(attack.default_value, 0);
        assert!(attack.toggle);
        let smooth_camera =
            vanilla_key_mapping("key.smoothCamera").expect("key.smoothCamera is catalogued");
        assert!(BoundKey {
            key_type: smooth_camera.default_type.into(),
            value: smooth_camera.default_value,
        }
        .is_unbound());
    }

    #[test]
    fn every_binding_resolves_to_a_key_the_window_can_report() {
        let bindings = KeyBindings::default();
        assert_eq!(
            bindings.input("key.forward"),
            BoundInput::Key(KeyCode::KeyW)
        );
        assert_eq!(
            bindings.input("key.sneak"),
            BoundInput::Key(KeyCode::ShiftLeft)
        );
        assert_eq!(
            bindings.input("key.hotbar.9"),
            BoundInput::Key(KeyCode::Digit9)
        );
        assert_eq!(
            bindings.input("key.attack"),
            BoundInput::Mouse(MouseButton::Left)
        );
        assert_eq!(
            bindings.input("key.use"),
            BoundInput::Mouse(MouseButton::Right)
        );
        assert_eq!(
            bindings.input("key.pickItem"),
            BoundInput::Mouse(MouseButton::Middle)
        );
        assert_eq!(bindings.input("key.smoothCamera"), BoundInput::Unbound);
        assert_eq!(bindings.input("key.nonexistent"), BoundInput::Unbound);

        for mapping in &VANILLA_KEY_MAPPINGS {
            let bound = BoundKey {
                key_type: mapping.default_type.into(),
                value: mapping.default_value,
            };
            assert_eq!(
                bound.input() == BoundInput::Unbound,
                bound.is_unbound(),
                "{} resolves inconsistently",
                mapping.name
            );
        }
    }

    #[test]
    fn a_rebound_key_moves_the_resolved_input() {
        let mut options = ClientOptions::defaults(ClientOptionHost::default());
        options.set_dynamic_raw_for_test("key_key.forward", "key.keyboard.up");
        options.set_dynamic_raw_for_test("key_key.attack", "key.keyboard.z");
        options.set_dynamic_raw_for_test("key_key.jump", "key.mouse.middle");

        let bindings = KeyBindings::from_options(&options);
        assert_eq!(
            bindings.input("key.forward"),
            BoundInput::Key(KeyCode::ArrowUp)
        );
        assert_eq!(bindings.input("key.attack"), BoundInput::Key(KeyCode::KeyZ));
        assert_eq!(
            bindings.input("key.jump"),
            BoundInput::Mouse(MouseButton::Middle)
        );
        assert_eq!(bindings.input("key.back"), BoundInput::Key(KeyCode::KeyS));
    }

    #[test]
    fn extra_mouse_buttons_4_through_8_resolve_to_mouse_inputs() {
        let mut options = ClientOptions::defaults(ClientOptionHost::default());
        options.set_dynamic_raw_for_test("key_key.attack", "key.mouse.4");
        options.set_dynamic_raw_for_test("key_key.use", "key.mouse.5");
        options.set_dynamic_raw_for_test("key_key.pickItem", "key.mouse.6");
        options.set_dynamic_raw_for_test("key_key.jump", "key.mouse.7");
        options.set_dynamic_raw_for_test("key_key.drop", "key.mouse.8");

        let bindings = KeyBindings::from_options(&options);
        assert_eq!(
            bindings.input("key.attack"),
            BoundInput::Mouse(MouseButton::Back)
        );
        assert_eq!(
            bindings.input("key.use"),
            BoundInput::Mouse(MouseButton::Forward)
        );
        assert_eq!(
            bindings.input("key.pickItem"),
            BoundInput::Mouse(MouseButton::Other(5))
        );
        assert_eq!(
            bindings.input("key.jump"),
            BoundInput::Mouse(MouseButton::Other(6))
        );
        assert_eq!(
            bindings.input("key.drop"),
            BoundInput::Mouse(MouseButton::Other(7))
        );
    }

    #[test]
    fn scancode_bindings_preserve_native_scan_code_without_reverting_to_default() {
        let mut options = ClientOptions::defaults(ClientOptionHost::default());
        options.set_dynamic_raw_for_test("key_key.jump", "scancode.105");
        let jump = vanilla_key_mapping("key.jump").expect("key.jump is catalogued");
        assert_eq!(
            bound_key(&options, jump),
            BoundKey {
                key_type: BoundKeyType::Scancode,
                value: 105,
            }
        );

        let bindings = KeyBindings::from_options(&options);
        assert_eq!(bindings.resolved("key.jump"), ResolvedBinding::Scancode(105));
        assert_ne!(
            bindings.resolved("key.jump"),
            ResolvedBinding::Key(KeyCode::Space)
        );
        assert_eq!(
            ResolvedBinding::from_physical_key(PhysicalKey::Unidentified(
                NativeKeyCode::Windows(105)
            )),
            ResolvedBinding::Scancode(105)
        );
        assert_eq!(
            ResolvedBinding::from_physical_key(PhysicalKey::Unidentified(NativeKeyCode::Xkb(105))),
            ResolvedBinding::Scancode(105)
        );
    }

    #[test]
    fn rebound_keys_lists_only_bindings_that_left_their_default() {
        let mut options = ClientOptions::defaults(ClientOptionHost::default());
        assert!(rebound_keys(&options).is_empty());

        options.set_dynamic_raw_for_test("key_key.forward", "key.keyboard.up");
        options.set_dynamic_raw_for_test("key_key.jump", "key.keyboard.space");
        options.set_dynamic_raw_for_test("key_key.sneak", "key.keyboard.bogus");
        let rebound = rebound_keys(&options);
        assert_eq!(
            rebound,
            vec![(
                "key.forward",
                BoundKey {
                    key_type: BoundKeyType::Keysym,
                    value: 265,
                }
            )]
        );
    }

    #[test]
    fn a_stored_binding_overrides_the_default_and_a_bad_name_does_not() {
        let mut options = ClientOptions::defaults(ClientOptionHost::default());
        let forward = vanilla_key_mapping("key.forward").expect("key.forward is catalogued");
        assert_eq!(
            bound_key(&options, forward),
            BoundKey {
                key_type: BoundKeyType::Keysym,
                value: 87,
            }
        );

        options.set_dynamic_raw_for_test("key_key.forward", "key.keyboard.up");
        assert_eq!(
            bound_key(&options, forward),
            BoundKey {
                key_type: BoundKeyType::Keysym,
                value: 265,
            }
        );

        options.set_dynamic_raw_for_test("key_key.forward", "key.keyboard.nonsense");
        assert_eq!(
            bound_key(&options, forward),
            BoundKey {
                key_type: BoundKeyType::Keysym,
                value: 87,
            }
        );

        let use_item = vanilla_key_mapping("key.use").expect("key.use is catalogued");
        options.set_dynamic_raw_for_test("key_key.use", "key.mouse.middle");
        assert_eq!(
            bound_key(&options, use_item),
            BoundKey {
                key_type: BoundKeyType::Mouse,
                value: 2,
            }
        );
    }
}
