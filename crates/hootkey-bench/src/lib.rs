// SPDX-License-Identifier: GPL-3.0-or-later
//! The detector bench (docs/PLAN.md, "Bench and fixtures"):
//! - [`run`]: every image of the fixtures or the local corpus through
//!   Hootkey's pipeline (downscale, hash, search, seams, merge), each
//!   stage's p50 and p95, and per image and app the recall and extras
//!   ([`score`]).
//! - [`boxes`] and [`labels`]: boxes that something else found, scored in
//!   the detector's place, and hand labels for blind windows.
//! - [`gate`]: the base commit's bench and this one in turns, for CI.
//! - [`collect`]: on Windows and the Mac, the local corpus, only when the
//!   user runs it.
//! - [`fixtures`]: the committed fixtures' annotations, from our own pages.
//! - [`capture`]: on the Mac, Hootkey's own capture on the real screen:
//!   frames, reads and opening, and the fixtures as it delivers them.
//!
//! Corpus pictures stay in the git-ignored `corpus/local/`; nothing here
//! logs a title, an element's name or text.

#![deny(unsafe_code)]

pub mod boxes;
pub mod capture;
pub mod coco;
pub mod collect;
pub mod draw;
pub mod fixtures;
pub mod gate;
pub mod image;
pub mod labels;
pub mod masks;
pub mod pipeline;
pub mod report;
pub mod rules;
pub mod run;
pub mod score;
