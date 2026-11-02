// SPDX-License-Identifier: GPL-3.0-or-later
//! Hint labels.
//!
//! [`assign`] is the M0 placeholder: every label has the same length, which is
//! enough to be prefix-free. M1 replaces it with mixed lengths ranked by gaze
//! monitor and cursor distance.

use std::fmt;

use crate::keys::PhysicalKey;

/// Up to [`Label::MAX_LEN`] physical keys.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Label {
    keys: [PhysicalKey; Label::MAX_LEN],
    len: u8,
}

impl Label {
    pub const MAX_LEN: usize = 3;

    /// `None` if `keys` is empty or longer than [`Label::MAX_LEN`].
    pub fn new(keys: &[PhysicalKey]) -> Option<Self> {
        let first = *keys.first()?;
        if keys.len() > Self::MAX_LEN {
            return None;
        }
        let mut buf = [first; Self::MAX_LEN];
        buf[..keys.len()].copy_from_slice(keys);
        Some(Self {
            keys: buf,
            len: keys.len() as u8,
        })
    }

    pub fn keys(&self) -> &[PhysicalKey] {
        &self.keys[..usize::from(self.len)]
    }

    /// True if what has been typed so far could still become this label.
    pub fn starts_with(&self, typed: &[PhysicalKey]) -> bool {
        self.keys().starts_with(typed)
    }
}

impl fmt::Debug for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.keys()).finish()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LabelError {
    #[error("the label alphabet needs at least 2 keys, got {0}")]
    AlphabetTooSmall(usize),
    #[error("the label alphabet lists {0:?} twice")]
    DuplicateKey(PhysicalKey),
    #[error("{count} hints need labels longer than {max} keys with a {alphabet}-key alphabet")]
    TooMany {
        count: usize,
        alphabet: usize,
        max: usize,
    },
}

/// `count` distinct labels of equal length, so none is a prefix of another.
pub fn assign(count: usize, alphabet: &[PhysicalKey]) -> Result<Vec<Label>, LabelError> {
    let k = alphabet.len();
    if k < 2 {
        return Err(LabelError::AlphabetTooSmall(k));
    }
    if let Some(dup) = alphabet
        .iter()
        .enumerate()
        .find_map(|(i, key)| alphabet[..i].contains(key).then_some(*key))
    {
        return Err(LabelError::DuplicateKey(dup));
    }
    if count == 0 {
        return Ok(Vec::new());
    }

    let too_many = LabelError::TooMany {
        count,
        alphabet: k,
        max: Label::MAX_LEN,
    };
    let len = (1..=Label::MAX_LEN)
        .find(|&len| {
            u32::try_from(len)
                .ok()
                .and_then(|l| k.checked_pow(l))
                .is_some_and(|n| n >= count)
        })
        .ok_or(too_many)?;

    let mut labels = Vec::with_capacity(count);
    let mut keys = [alphabet[0]; Label::MAX_LEN];
    for i in 0..count {
        // Digits of i in base k, most significant first.
        let mut rest = i;
        for slot in keys[..len].iter_mut().rev() {
            *slot = alphabet[rest % k];
            rest /= k;
        }
        labels.extend(Label::new(&keys[..len]));
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::HOME_ROW;
    use PhysicalKey::{KeyA, KeyS};

    #[test]
    fn small_counts_get_single_key_labels() {
        let labels = assign(3, &HOME_ROW).unwrap();
        assert!(labels.iter().all(|l| l.keys().len() == 1));
    }

    #[test]
    fn nine_hints_with_eight_keys_get_two_key_labels() {
        let labels = assign(9, &HOME_ROW).unwrap();
        assert!(labels.iter().all(|l| l.keys().len() == 2));
    }

    #[test]
    fn labels_are_distinct_and_prefix_free() {
        let labels = assign(300, &HOME_ROW).unwrap();
        for (i, a) in labels.iter().enumerate() {
            for b in &labels[i + 1..] {
                assert!(
                    !a.starts_with(b.keys()) && !b.starts_with(a.keys()),
                    "{a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn labels_count_in_alphabet_order() {
        let labels = assign(3, &[KeyA, KeyS]).unwrap();
        let keys: Vec<_> = labels.iter().map(|l| l.keys().to_vec()).collect();
        assert_eq!(
            keys,
            vec![vec![KeyA, KeyA], vec![KeyA, KeyS], vec![KeyS, KeyA]]
        );
    }

    #[test]
    fn zero_hints_get_no_labels() {
        assert_eq!(assign(0, &HOME_ROW), Ok(Vec::new()));
    }

    #[test]
    fn one_key_alphabet_is_rejected() {
        assert_eq!(assign(1, &[KeyA]), Err(LabelError::AlphabetTooSmall(1)));
    }

    #[test]
    fn duplicate_keys_are_rejected() {
        assert_eq!(
            assign(1, &[KeyA, KeyS, KeyA]),
            Err(LabelError::DuplicateKey(KeyA))
        );
    }

    #[test]
    fn more_hints_than_three_keys_can_label_are_rejected() {
        assert_eq!(
            assign(9, &[KeyA, KeyS]),
            Err(LabelError::TooMany {
                count: 9,
                alphabet: 2,
                max: 3
            })
        );
    }

    #[test]
    fn label_new_rejects_empty_and_too_long() {
        assert_eq!(Label::new(&[]), None);
        assert_eq!(Label::new(&[KeyA; 4]), None);
    }
}
