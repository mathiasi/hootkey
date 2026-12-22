// SPDX-License-Identifier: GPL-3.0-or-later
//! Hint labels: prefix-free key sequences, shortest first.
//!
//! [`assign`] makes the labels for a ranked list of elements, so the
//! highest-ranked ones get the shortest labels (see `rank`), up to the
//! alphabet's [`capacity`], and [`narrow`] matches what has been typed so
//! far.

use std::fmt;

use crate::keys::PhysicalKey;

/// Up to [`Label::MAX_LEN`] physical keys.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Label {
    keys: [PhysicalKey; Label::MAX_LEN],
    len: u8,
}

impl Label {
    /// Four keys: 10,000 labels with the default ten-key alphabet.
    pub const MAX_LEN: usize = 4;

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

/// How many elements `alphabet` can label at once: one per sequence of
/// [`Label::MAX_LEN`] keys, so 16 with two keys, 256 with four and 10,000
/// with ten.
pub fn capacity(alphabet: &[PhysicalKey]) -> usize {
    (0..Label::MAX_LEN).fold(1, |n: usize, _| n.saturating_mul(alphabet.len()))
}

/// `count` prefix-free labels, shortest first, using as many short labels
/// as possible. More than the alphabet's [`capacity`] is an error.
///
/// It starts with one single-key label per alphabet key, and while there are
/// too few, replaces the least preferred of the shortest labels with one
/// label per key that extends it. Keys earlier in `alphabet` are preferred,
/// so they stay short longest. Label `i` belongs to the element ranked `i`.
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
    if count > capacity(alphabet) {
        return Err(too_many);
    }

    // Leaves of the key tree as indices into `alphabet`, sorted by length,
    // then by key preference. Splitting the last of the shortest leaves in
    // place keeps that order: every longer leaf so far comes from a later
    // leaf of the same length, so they all sort after the new children.
    let mut leaves: Vec<Vec<usize>> = (0..k).map(|i| vec![i]).collect();
    while leaves.len() < count {
        let shortest = leaves.first().map_or(0, Vec::len);
        if shortest >= Label::MAX_LEN {
            return Err(too_many);
        }
        let Some(at) = leaves.iter().rposition(|l| l.len() == shortest) else {
            return Err(too_many);
        };
        let parent = leaves[at].clone();
        leaves.splice(
            at..=at,
            (0..k).map(|i| {
                let mut child = parent.clone();
                child.push(i);
                child
            }),
        );
    }

    let mut out = Vec::with_capacity(count);
    let mut keys = [alphabet[0]; Label::MAX_LEN];
    for leaf in leaves.iter().take(count) {
        for (slot, &i) in keys.iter_mut().zip(leaf) {
            *slot = alphabet[i];
        }
        out.extend(Label::new(&keys[..leaf.len()]));
    }
    Ok(out)
}

/// What the keys typed so far select.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Narrowed {
    /// The typed keys are exactly label `i`. The labels are prefix-free, so
    /// no other label can still match.
    Exact(usize),
    /// This many labels start with the typed keys.
    Candidates(usize),
    /// No label starts with them.
    Nothing,
}

pub fn narrow<'a>(labels: impl IntoIterator<Item = &'a Label>, typed: &[PhysicalKey]) -> Narrowed {
    let mut candidates = 0;
    for (i, label) in labels.into_iter().enumerate() {
        if label.keys() == typed {
            return Narrowed::Exact(i);
        }
        candidates += usize::from(label.starts_with(typed));
    }
    match candidates {
        0 => Narrowed::Nothing,
        n => Narrowed::Candidates(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{DEFAULT_ALPHABET, HOME_ROW};
    use PhysicalKey::{KeyA, KeyD, KeyH, KeyS};

    fn assert_prefix_free(labels: &[Label]) {
        for (i, a) in labels.iter().enumerate() {
            for b in &labels[i + 1..] {
                assert!(
                    !a.starts_with(b.keys()) && !b.starts_with(a.keys()),
                    "{a:?} vs {b:?}"
                );
            }
        }
    }

    fn lengths(labels: &[Label]) -> Vec<usize> {
        labels.iter().map(|l| l.keys().len()).collect()
    }

    #[test]
    fn up_to_one_per_key_all_labels_are_single_keys() {
        let labels = assign(10, &DEFAULT_ALPHABET).unwrap();
        assert_eq!(lengths(&labels), vec![1; 10]);
        let keys: Vec<_> = labels.iter().map(|l| l.keys()[0]).collect();
        assert_eq!(keys, DEFAULT_ALPHABET.to_vec());
    }

    #[test]
    fn labels_are_prefix_free_and_distinct_at_every_count() {
        let big = [399, 512, 640, 999, 1000, 1001, 1200];
        for count in (0..=150).chain(big) {
            let labels = assign(count, &DEFAULT_ALPHABET).unwrap();
            assert_eq!(labels.len(), count);
            assert_prefix_free(&labels);
        }
    }

    #[test]
    fn labels_stay_sorted_by_length_then_key_order() {
        let order = |l: &Label| -> (usize, Vec<usize>) {
            let pos = |k: &PhysicalKey| DEFAULT_ALPHABET.iter().position(|a| a == k);
            (l.keys().len(), l.keys().iter().filter_map(pos).collect())
        };
        for count in [11, 100, 101, 640, 1001] {
            let labels = assign(count, &DEFAULT_ALPHABET).unwrap();
            let keys: Vec<_> = labels.iter().map(order).collect();
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "count {count}");
        }
    }

    #[test]
    fn shortest_labels_come_first() {
        for count in [1, 9, 11, 50, 101, 640, 1001] {
            let l = lengths(&assign(count, &DEFAULT_ALPHABET).unwrap());
            assert!(l.windows(2).all(|w| w[0] <= w[1]), "count {count}: {l:?}");
        }
    }

    #[test]
    fn as_many_single_keys_as_possible() {
        // With labels of at most two keys, s single keys and k - s prefixes
        // give s + k(k - s) labels, so the most single keys for n labels is
        // floor((k² - n) / (k - 1)).
        let k = DEFAULT_ALPHABET.len();
        for count in k + 1..=k * k {
            let singles = lengths(&assign(count, &DEFAULT_ALPHABET).unwrap())
                .iter()
                .filter(|&&l| l == 1)
                .count();
            assert_eq!(singles, (k * k - count) / (k - 1), "count {count}");
        }
    }

    #[test]
    fn the_least_preferred_key_becomes_a_prefix_first() {
        // 11 labels with ten keys: H (last in the alphabet) turns into HA and HS.
        let labels = assign(11, &DEFAULT_ALPHABET).unwrap();
        assert_eq!(labels[9].keys(), &[KeyH, KeyA]);
        assert_eq!(labels[10].keys(), &[KeyH, KeyS]);
    }

    #[test]
    fn spike_c_count_fits_in_three_keys_with_ten_keys_but_not_eight() {
        let ten = assign(640, &DEFAULT_ALPHABET).unwrap();
        assert!(ten.iter().all(|l| l.keys().len() <= 3));
        let eight = assign(640, &HOME_ROW).unwrap();
        assert!(eight.iter().any(|l| l.keys().len() == 4));
    }

    #[test]
    fn more_than_four_keys_can_label_is_rejected() {
        assert_eq!(
            assign(17, &[KeyA, KeyS]),
            Err(LabelError::TooMany {
                count: 17,
                alphabet: 2,
                max: 4
            })
        );
        assert_eq!(assign(16, &[KeyA, KeyS]).map(|l| l.len()), Ok(16));
    }

    #[test]
    fn an_alphabet_can_label_exactly_its_capacity() {
        for (k, labels) in [(2, 16), (3, 81), (4, 256), (5, 625), (10, 10_000)] {
            let alphabet = &DEFAULT_ALPHABET[..k];
            assert_eq!(capacity(alphabet), labels, "{k} keys");
            let all = assign(labels, alphabet).map(|l| l.len());
            assert_eq!(all, Ok(labels), "{k} keys");
            let more = assign(labels + 1, alphabet);
            assert!(matches!(more, Err(LabelError::TooMany { .. })), "{k} keys");
        }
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
    fn label_new_rejects_empty_and_too_long() {
        assert_eq!(Label::new(&[]), None);
        assert_eq!(Label::new(&[KeyA; 5]), None);
    }

    #[test]
    fn narrowing_follows_typed_keys() {
        // 12 labels: A S D F J K L ; G, then HA HS HD.
        let labels = assign(12, &DEFAULT_ALPHABET).unwrap();
        assert_eq!(narrow(&labels, &[]), Narrowed::Candidates(12));
        assert_eq!(narrow(&labels, &[KeyA]), Narrowed::Exact(0));
        assert_eq!(narrow(&labels, &[KeyH]), Narrowed::Candidates(3));
        assert_eq!(narrow(&labels, &[KeyH, KeyD]), Narrowed::Exact(11));
        assert_eq!(narrow(&labels, &[KeyH, KeyH]), Narrowed::Nothing);
        assert_eq!(narrow(&labels, &[KeyA, KeyS]), Narrowed::Nothing);
    }
}
