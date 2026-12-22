// SPDX-License-Identifier: GPL-3.0-or-later
//! The owl in the menu bar and the tray (D-055). `scripts/brand-icons.py`
//! draws the images in `crates/hootkey/icons/` from the brand's shapes; each
//! is the owl's coverage, black with alpha, and the platform colours it.

#![forbid(unsafe_code)]

use std::io::Cursor;

/// What the owl shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Ready for the hotkey: an outline with its eyes open.
    On,
    /// Hints are up: the owl filled in, with its eyes and beak cut out.
    #[cfg_attr(
        windows,
        allow(dead_code, reason = "not shown in the tray yet (D-055)")
    )]
    Hints,
    /// Paused, or the hotkey can't work for now: eyes closed, at half
    /// strength.
    Off,
    /// Something needs the user, such as a permission or hints that
    /// couldn't start: a dot in the corner.
    Attention,
}

/// The Mac's menu bar image: 22 points at 2×, with the owl's box 18
/// points across.
#[cfg_attr(windows, allow(dead_code, reason = "only the Mac has a menu bar"))]
pub const MENU_BAR_SIDE: u32 = 44;

#[cfg_attr(windows, allow(dead_code, reason = "only the Mac has a menu bar"))]
fn menu_bar_png(look: Look) -> &'static [u8] {
    match look {
        Look::On => include_bytes!("../icons/menubar-on.png"),
        Look::Hints => include_bytes!("../icons/menubar-hints.png"),
        Look::Off => include_bytes!("../icons/menubar-off.png"),
        Look::Attention => include_bytes!("../icons/menubar-attention.png"),
    }
}

/// The sizes Windows asks for in the tray, from 100% to 300% scaling. 16
/// is drawn pixel by pixel; the rest are the curves.
#[cfg_attr(
    target_os = "macos",
    allow(dead_code, reason = "only Windows has a tray")
)]
pub const TRAY_SIDES: [u32; 7] = [16, 20, 24, 28, 32, 40, 48];

macro_rules! tray_pngs {
    ($look:literal) => {
        [
            include_bytes!(concat!("../icons/tray-", $look, "-16.png")).as_slice(),
            include_bytes!(concat!("../icons/tray-", $look, "-20.png")).as_slice(),
            include_bytes!(concat!("../icons/tray-", $look, "-24.png")).as_slice(),
            include_bytes!(concat!("../icons/tray-", $look, "-28.png")).as_slice(),
            include_bytes!(concat!("../icons/tray-", $look, "-32.png")).as_slice(),
            include_bytes!(concat!("../icons/tray-", $look, "-40.png")).as_slice(),
            include_bytes!(concat!("../icons/tray-", $look, "-48.png")).as_slice(),
        ]
    };
}

/// The tray has no image for hints that are up: Windows doesn't show that
/// state yet (D-055), so it is drawn as on.
#[cfg_attr(
    target_os = "macos",
    allow(dead_code, reason = "only Windows has a tray")
)]
fn tray_png(look: Look, index: usize) -> &'static [u8] {
    let pngs: [&'static [u8]; 7] = match look {
        Look::On | Look::Hints => tray_pngs!("on"),
        Look::Off => tray_pngs!("off"),
        Look::Attention => tray_pngs!("attention"),
    };
    pngs[index]
}

/// The menu bar's image, black with alpha, as RGBA rows of
/// [`MENU_BAR_SIDE`].
#[cfg_attr(windows, allow(dead_code, reason = "only the Mac has a menu bar"))]
pub fn menu_bar(look: Look) -> Result<Vec<u8>, String> {
    let (alpha, side) = coverage(menu_bar_png(look))?;
    if side != MENU_BAR_SIDE {
        return Err(format!(
            "the menu bar image is {side} px, not {MENU_BAR_SIDE}"
        ));
    }
    Ok(coloured(&alpha, [0, 0, 0]))
}

/// The tray's image for a taskbar that shows `side` px icons, in `ink`, as
/// RGBA and its side: the smallest drawn size that is at least `side`, or
/// the largest.
#[cfg_attr(
    target_os = "macos",
    allow(dead_code, reason = "only Windows has a tray")
)]
pub fn tray(look: Look, side: u32, ink: [u8; 3]) -> Result<(Vec<u8>, u32), String> {
    let index = TRAY_SIDES
        .iter()
        .position(|&s| s >= side)
        .unwrap_or(TRAY_SIDES.len() - 1);
    let (alpha, drawn) = coverage(tray_png(look, index))?;
    Ok((coloured(&alpha, ink), drawn))
}

/// A square 8-bit PNG's alpha, grey and alpha or RGBA, and its side.
fn coverage(png: &[u8]) -> Result<(Vec<u8>, u32), String> {
    let err = |e: &dyn std::fmt::Display| format!("an embedded icon: {e}");
    let mut reader = png::Decoder::new(Cursor::new(png))
        .read_info()
        .map_err(|e| err(&e))?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| err(&"too large"))?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| err(&e))?;
    if info.bit_depth != png::BitDepth::Eight || info.width != info.height {
        return Err(err(&"not a square at 8 bits per channel"));
    }
    buf.truncate(info.buffer_size());
    let alpha = match info.color_type {
        png::ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().map(|p| p[1]).collect(),
        png::ColorType::Rgba => buf.as_chunks::<4>().0.iter().map(|p| p[3]).collect(),
        other => return Err(err(&format!("{other:?}, not grey and alpha or RGBA"))),
    };
    Ok((alpha, info.width))
}

fn coloured(alpha: &[u8], ink: [u8; 3]) -> Vec<u8> {
    alpha
        .iter()
        .flat_map(|&a| [ink[0], ink[1], ink[2], a])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOKS: [Look; 4] = [Look::On, Look::Hints, Look::Off, Look::Attention];

    /// Alpha at a point on the owl's 48-unit grid, in the menu bar's
    /// image: the 48 units are 36 px, 4 px in.
    fn menu_bar_alpha(look: Look, x: f32, y: f32) -> u8 {
        let rgba = menu_bar(look).unwrap();
        let (px, py) = ((4.0 + x * 0.75) as usize, (4.0 + y * 0.75) as usize);
        rgba[(py * MENU_BAR_SIDE as usize + px) * 4 + 3]
    }

    #[test]
    fn every_image_decodes_at_its_size() {
        for look in LOOKS {
            assert_eq!(
                menu_bar(look).unwrap().len(),
                (MENU_BAR_SIDE * MENU_BAR_SIDE * 4) as usize
            );
            for side in TRAY_SIDES {
                let (rgba, drawn) = tray(look, side, [1, 2, 3]).unwrap();
                assert_eq!(drawn, side, "{look:?}");
                assert_eq!(rgba.len(), (side * side * 4) as usize);
                assert!(rgba.chunks(4).all(|p| p[..3] == [1, 2, 3]), "one ink");
                // Off is drawn at half strength.
                assert!(
                    rgba.chunks(4).any(|p| p[3] >= 120),
                    "{look:?} at {side} has ink"
                );
            }
        }
    }

    #[test]
    fn the_tray_takes_the_size_at_or_above_the_taskbars() {
        assert_eq!(tray(Look::On, 16, [0; 3]).unwrap().1, 16);
        assert_eq!(tray(Look::On, 18, [0; 3]).unwrap().1, 20);
        assert_eq!(tray(Look::On, 36, [0; 3]).unwrap().1, 40);
        assert_eq!(tray(Look::On, 64, [0; 3]).unwrap().1, 48);
    }

    #[test]
    fn the_states_differ_where_they_should() {
        // The left eye's middle, the belly under the beak, and the dot's
        // middle.
        let eye = (17.0, 23.5);
        let belly = (24.0, 37.0);
        let dot = (40.0, 40.0);
        assert_eq!(menu_bar_alpha(Look::On, eye.0, eye.1), 255, "eyes open");
        assert_eq!(menu_bar_alpha(Look::On, belly.0, belly.1), 0, "an outline");
        assert_eq!(menu_bar_alpha(Look::On, dot.0, dot.1), 0, "no dot");
        assert_eq!(menu_bar_alpha(Look::Hints, eye.0, eye.1), 0, "eyes cut out");
        assert_eq!(
            menu_bar_alpha(Look::Hints, belly.0, belly.1),
            255,
            "filled in"
        );
        assert_eq!(
            menu_bar_alpha(Look::Off, eye.0, eye.1 - 3.0),
            0,
            "eyes closed"
        );
        assert_eq!(
            menu_bar_alpha(Look::Attention, dot.0, dot.1),
            255,
            "the dot"
        );
        let off = menu_bar(Look::Off).unwrap();
        assert!(
            // Chrome draws half of black on white as 126.
            off.chunks(4).all(|p| p[3] <= 130),
            "off is at half strength"
        );
    }

    #[test]
    fn sixteen_pixels_are_drawn_on_the_grid() {
        // Hand-drawn: every pixel is clear, ink, or off's half.
        for look in [Look::On, Look::Off, Look::Attention] {
            let (rgba, _) = tray(look, 16, [0; 3]).unwrap();
            assert!(
                rgba.chunks(4).all(|p| [0, 128, 255].contains(&p[3])),
                "{look:?}"
            );
        }
        let (on, _) = tray(Look::On, 16, [0; 3]).unwrap();
        let alpha = |x: usize, y: usize| on[(y * 16 + x) * 4 + 3];
        assert_eq!(alpha(5, 7), 255, "a 3 × 3 eye");
        assert_eq!(alpha(7, 7), 0, "the gap between the eyes");
        assert_eq!(alpha(7, 10), 255, "the beak");
    }
}
