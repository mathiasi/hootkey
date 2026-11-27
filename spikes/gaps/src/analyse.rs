// SPDX-License-Identifier: GPL-3.0-or-later
//! One run's numbers: per window and per monitor, under each rule.

use hootkey_a11y::geom::ScreenRect;

use crate::cover::{Cover, Masks, MonitorCover};
use crate::model::{Run, rect};
use crate::rules::{self, N, Prepared};

pub struct WindowResult {
    /// Summed over the monitors it shows on.
    pub cover: Cover,
    pub elements: usize,
    pub clickable: usize,
}

pub struct Analysis {
    /// Per window, its elements clipped to it.
    pub prepared: Vec<Vec<Prepared>>,
    pub windows: Vec<WindowResult>,
    pub monitors: Vec<MonitorCover>,
    /// Per monitor, kept for `collect`'s pictures and annotations.
    pub masks: Vec<Masks>,
}

pub fn analyse(run: &Run) -> Analysis {
    let rects: Vec<ScreenRect> = run.windows.iter().map(|w| rect(w.rect)).collect();
    let prepared: Vec<Vec<Prepared>> = run
        .windows
        .iter()
        .zip(&rects)
        .map(|(w, r)| {
            let raw: Vec<_> = w.elements.iter().map(|e| e.raw()).collect();
            rules::prepare(&raw, *r)
        })
        .collect();
    let known: Vec<[Vec<ScreenRect>; N]> = prepared.iter().map(|p| rules::known(p)).collect();

    let mut windows: Vec<WindowResult> = prepared
        .iter()
        .map(|p| WindowResult {
            cover: Cover::default(),
            elements: p.len(),
            clickable: p.iter().filter(|e| e.clickable).count(),
        })
        .collect();
    let mut monitors = Vec::new();
    let mut masks = Vec::new();
    for m in &run.monitors {
        let mask = Masks::new(rect(m.rect), m.scale(), &rects, &known);
        let (per, mon) = mask.count(rects.len());
        for (w, c) in windows.iter_mut().zip(&per) {
            w.cover.add(c);
        }
        monitors.push(mon);
        masks.push(mask);
    }
    Analysis {
        prepared,
        windows,
        monitors,
        masks,
    }
}
