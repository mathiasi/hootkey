// SPDX-License-Identifier: GPL-3.0-or-later
//! Caps Lock as the Mac's hotkey (D-072): the parts of the remap that need
//! no Mac, so that every platform tests them.
//!
//! macOS holds Caps Lock back and switches caps lock in
//! `IOHIDKeyboardFilter`, before any event tap sees the key (Spike I). The
//! same filter applies `UserKeyMapping` first (TN2450, what `hidutil
//! property --set` writes). So with Caps Lock mapped to F18, the tap gets a
//! plain F18 and caps lock never changes (Spike I's run 8). `machid` sets
//! the mapping; this module has the mapping itself, the form it's saved in,
//! and the decisions around it.

use hootkey_core::PhysicalKey;

use crate::Hotkey;

/// Usage page 7 (keyboard) in the high half, the usage in the low half.
pub const CAPS_LOCK_USAGE: i64 = 0x7_0000_0039;
pub const F18_USAGE: i64 = 0x7_0000_006D;
/// `kVK_F18`: the Mac key code a remapped Caps Lock arrives as.
pub const KVK_F18: u16 = 0x4F;
/// Caps Lock's scan code, which `grab.rs` gets for a remapped Caps Lock.
pub const CAPS_LOCK_SCAN: u32 = 0x3A;

pub(crate) const KEY: &str = "UserKeyMapping";
pub(crate) const SRC: &str = "HIDKeyboardModifierMappingSrc";
pub(crate) const DST: &str = "HIDKeyboardModifierMappingDst";

/// Whether the tap needs Caps Lock remapped for this hotkey.
pub fn needs_remap(hotkey: Hotkey) -> bool {
    hotkey.key == PhysicalKey::CapsLock
}

/// A `UserKeyMapping`: pairs of source and destination usages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mapping(pub Vec<(i64, i64)>);

impl Mapping {
    /// This mapping with Caps Lock going to F18, whatever it went to before.
    pub fn merged(&self) -> Self {
        let mut pairs = self.0.clone();
        pairs.retain(|(src, _)| *src != CAPS_LOCK_USAGE);
        pairs.push((CAPS_LOCK_USAGE, F18_USAGE));
        Self(pairs)
    }

    /// This mapping without Caps Lock going to F18.
    pub fn without_remap(&self) -> Self {
        Self(
            self.0
                .iter()
                .copied()
                .filter(|&pair| pair != (CAPS_LOCK_USAGE, F18_USAGE))
                .collect(),
        )
    }

    pub fn has_remap(&self) -> bool {
        self.0.contains(&(CAPS_LOCK_USAGE, F18_USAGE))
    }

    /// A key other than Caps Lock that this mapping sends to F18. While Caps
    /// Lock is F18 the tap takes every F18 for Caps Lock, so such a key would
    /// be the hotkey too.
    pub fn other_to_f18(&self) -> Option<i64> {
        self.0
            .iter()
            .find(|&&(src, dst)| dst == F18_USAGE && src != CAPS_LOCK_USAGE)
            .map(|&(src, _)| src)
    }

    /// The saved form: what `hidutil property --set` takes, in decimal, so
    /// that it can be put back by hand too.
    pub fn to_json(&self) -> String {
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(s, d)| format!("{{\"{SRC}\":{s},\"{DST}\":{d}}}"))
            .collect();
        format!("{{\"{KEY}\":[{}]}}", pairs.join(","))
    }

    /// Reads what [`Mapping::to_json`] wrote.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let numbers = |key: &str| -> Vec<i64> {
            let pattern = format!("\"{key}\":");
            text.match_indices(&pattern)
                .filter_map(|(at, m)| {
                    let rest = text[at + m.len()..].trim_start();
                    let end = rest
                        .find(|c: char| !c.is_ascii_digit())
                        .unwrap_or(rest.len());
                    rest[..end].parse().ok()
                })
                .collect()
        };
        let (sources, destinations) = (numbers(SRC), numbers(DST));
        // A file cut short ends before its closing brackets.
        if !text.contains(KEY)
            || !text.trim_end().ends_with("]}")
            || sources.len() != destinations.len()
        {
            return Err(format!("not a saved mapping: {text}"));
        }
        Ok(Self(sources.into_iter().zip(destinations).collect()))
    }
}

impl std::fmt::Display for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(s, d)| format!("0x{s:X} -> 0x{d:X}"))
            .collect();
        f.write_str(&pairs.join(", "))
    }
}

/// What a saved original asks for, when a remap ends or after a run that
/// ended without putting it back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leftover {
    /// Nothing was saved.
    Nothing,
    /// Caps Lock isn't F18 any more: a restart cleared the mapping, or
    /// something else replaced it. Nothing is put back, so nothing that
    /// isn't Hootkey's is undone; the saved file goes.
    Stale,
    /// Caps Lock is still F18: this original goes back.
    Restore(Mapping),
    /// Caps Lock is still F18, and the saved file can't be read: Caps Lock
    /// going to F18 comes out of what is there.
    Unreadable,
}

/// `saved` is the saved file's text, if there is one; `still_mapped`
/// whether any keyboard still maps Caps Lock to F18.
pub fn leftover(saved: Option<&str>, still_mapped: bool) -> Leftover {
    let Some(text) = saved else {
        return Leftover::Nothing;
    };
    if !still_mapped {
        return Leftover::Stale;
    }
    Mapping::from_json(text).map_or(Leftover::Unreadable, Leftover::Restore)
}

/// What the tap does with a remapped Caps Lock after `grab.rs` decided: it
/// never reaches an app as F18. The hotkey `grab.rs` swallows itself. Any
/// other press switches caps lock, as Caps Lock would have: Shift + Caps
/// Lock, for example. A key-up or a repeat doesn't, since a real Caps Lock
/// switches on the press only.
pub fn toggles_caps_lock(swallowed: bool, down: bool, repeat: bool) -> bool {
    !swallowed && down && !repeat
}

#[cfg(test)]
mod tests {
    use hootkey_core::Modifiers;

    use super::*;
    use crate::scancode;

    const A_TO_B: (i64, i64) = (0x7_0000_0004, 0x7_0000_0005);

    #[test]
    fn json_round_trips() {
        for m in [
            Mapping::default(),
            Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE)]),
            Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE)]),
        ] {
            assert_eq!(Mapping::from_json(&m.to_json()), Ok(m));
        }
        // What hidutil takes.
        assert_eq!(
            Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE)]).to_json(),
            r#"{"UserKeyMapping":[{"HIDKeyboardModifierMappingSrc":30064771129,"HIDKeyboardModifierMappingDst":30064771181}]}"#
        );
    }

    #[test]
    fn merging_replaces_caps_lock_and_keeps_the_rest() {
        let m = Mapping(vec![(CAPS_LOCK_USAGE, 0x7_0000_0029), A_TO_B]).merged();
        assert_eq!(m, Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE)]));
        assert!(m.has_remap());
        assert_eq!(m.without_remap(), Mapping(vec![A_TO_B]));
        assert_eq!(m.merged(), m);
    }

    #[test]
    fn a_stranger_file_is_refused() {
        assert!(Mapping::from_json("{\"Other\":[]}").is_err());
    }

    #[test]
    fn a_file_cut_short_is_refused() {
        let whole = Mapping(vec![A_TO_B, (CAPS_LOCK_USAGE, F18_USAGE)]).to_json();
        for end in 1..whole.len() {
            assert!(
                Mapping::from_json(&whole[..end]).is_err(),
                "{}",
                &whole[..end]
            );
        }
        assert!(Mapping::from_json(&whole).is_ok());
    }

    #[test]
    fn another_key_going_to_f18_is_found() {
        let right_ctrl = 0x7_0000_00E4;
        assert_eq!(
            Mapping(vec![(right_ctrl, F18_USAGE)]).other_to_f18(),
            Some(right_ctrl)
        );
        assert_eq!(
            Mapping(vec![(CAPS_LOCK_USAGE, F18_USAGE), A_TO_B]).other_to_f18(),
            None
        );
    }

    #[test]
    fn only_a_remap_still_set_is_undone() {
        let original = Mapping(vec![A_TO_B]);
        let saved = original.to_json();
        assert_eq!(leftover(None, true), Leftover::Nothing);
        assert_eq!(leftover(None, false), Leftover::Nothing);
        assert_eq!(leftover(Some(&saved), false), Leftover::Stale);
        assert_eq!(leftover(Some(&saved), true), Leftover::Restore(original));
        assert_eq!(leftover(Some("garbage"), true), Leftover::Unreadable);
        assert_eq!(leftover(Some("garbage"), false), Leftover::Stale);
    }

    #[test]
    fn only_caps_lock_alone_or_with_modifiers_needs_the_remap() {
        assert!(needs_remap(Hotkey::CAPS_LOCK));
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        assert!(needs_remap(Hotkey {
            modifiers: ctrl,
            key: PhysicalKey::CapsLock
        }));
        assert!(!needs_remap(Hotkey::CMD_SHIFT_SPACE));
    }

    #[test]
    fn a_remapped_caps_lock_is_caps_lock_to_the_grab() {
        assert_eq!(scancode::to_physical(CAPS_LOCK_SCAN), PhysicalKey::CapsLock);
    }

    #[test]
    fn caps_lock_switches_on_a_passed_press_only() {
        // The hotkey: swallowed by grab.rs, no switch.
        assert!(!toggles_caps_lock(true, true, false));
        // Shift + Caps Lock: passed by grab.rs.
        assert!(toggles_caps_lock(false, true, false));
        assert!(!toggles_caps_lock(false, true, true));
        assert!(!toggles_caps_lock(false, false, false));
        assert!(!toggles_caps_lock(true, false, false));
    }
}
