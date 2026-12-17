# Hootkey's brand

A little owl drawn in one line. It keeps its eyes open while Hootkey is on, fills in while hints are showing, and closes its eyes when Hootkey is off, including while you type a password. It watches the screen, never you.

Every file here is drawn by [`scripts/brand-icons.py`](../../scripts/brand-icons.py) from one set of shapes, and so are the images the app embeds in [`crates/hootkey/icons/`](../../crates/hootkey/icons/). Change a shape there and run the script; don't edit the files by hand. [D-055](../../docs/decisions/2026-12-08-D-055.md) records how the app uses them.

## The mark

| File | What it is |
| --- | --- |
| [`mark.svg`](mark.svg) | The logo: the outline owl with its eyes open. |
| [`mark-filled.svg`](mark-filled.svg) | The filled owl, eyes and beak cut out. Only for the app icon and the hints-showing state. |
| [`lockup.svg`](lockup.svg), [`lockup-on-dark.svg`](lockup-on-dark.svg) | The owl beside the wordmark. The SVGs use live Nunito text: convert it to outlines before print. The PNGs beside them are the reference. |

- **Grid:** 48 units, so 3 units are 1 px at 16 px. The line is 4.5 units, with round ends and joins.
- **What makes it an owl:** the ear tufts, the V the brow makes between them, the beak and the two feet. Keep all four; without them, a small owl reads as a cat.
- **Space:** keep a quarter of the owl's width clear on every side.
- **Smallest size:** 16 px, and at 1x use the hand-drawn pixel version (`crates/hootkey/icons/tray-*-16.png`).
- **Colours:** ink on light, owl yellow on dark. Not the other way round, and nothing outside the palette.

## Four states

For the menu bar, the tray and anything else that shows what Hootkey is doing. [`states/`](states/) has each one in black, for template images.

| State | Drawing | When |
| --- | --- | --- |
| On | Outline, eyes open | Ready for the hotkey. |
| Hints showing | Filled in, eyes and beak cut out | Labels are on screen. The Mac shows it; Windows doesn't yet (D-055). |
| Off | Eyes closed, half strength | Paused, or the hotkey can't work for now, such as during secure input on the Mac. |
| Attention | A dot in the bottom-right corner, with a gap cut around it | Something needs the user: a permission, or hints that couldn't start. |

Each state changes something large, so none depends on a detail a pixel or two wide: hints showing fills the whole owl, and off both closes the eyes and dims the owl.

## App icon

The filled owl in ink on owl yellow, its eyes showing the yellow through.

| File | For |
| --- | --- |
| [`app-icon/background.svg`](app-icon/background.svg), [`app-icon/foreground.svg`](app-icon/foreground.svg) | Icon Composer's two layers on macOS, which gives the default, dark, clear and tinted styles. |
| [`app-icon/background-dark.svg`](app-icon/background-dark.svg), [`app-icon/foreground-dark.svg`](app-icon/foreground-dark.svg) | The dark style's own colours: a yellow owl on near-black. |
| [`app-icon/Hootkey.icns`](app-icon/Hootkey.icns) | Hootkey.app today, from `scripts/mac-build.sh --bundle`. Drawn on macOS's icon grid, 824 of 1024. |
| [`app-icon/app-icon.svg`](app-icon/app-icon.svg), [`app-icon/app-icon-1024.png`](app-icon/app-icon-1024.png) | Everything else. |
| `crates/hootkey/icons/hootkey.ico` | `hootkey.exe`: 16 to 256 px, each drawn at its size. |
| [`linux/hootkey.svg`](linux/hootkey.svg) | The scalable icon on Linux. |
| [`linux/hootkey-symbolic.svg`](linux/hootkey-symbolic.svg) | The symbolic icon on Linux: the 16 px pixel drawing, filled shapes only, so the desktop can recolour it. |

## Colour

| Name | Hex | Use | Contrast |
| --- | --- | --- | --- |
| Owl yellow | `#FFD91A` | Hint labels, the app icon's ground, the mark on dark | Ink on it 12.6:1 |
| Ink | `#1A1A1A` | Letters, a label's edge, the mark | On paper 16.5:1 |
| Amber | `#8C6B00` | Typed letters | On yellow 3.6:1, on paper 4.7:1 |
| Paper | `#FBF9F3` | Light surfaces | Ink on it 16.5:1 |
| Night | `#141312` | Dark surfaces; `#1B1A18` behind the dark app icon | Yellow on it 13.4:1 |

The same five work in light and dark mode: yellow and ink swap roles, and amber stays the quiet third.

## Type

- **Wordmark and hint labels:** Nunito ExtraBold, SIL Open Font License 1.1. The app builds it in from [`crates/hootkey-overlay/fonts/`](../../crates/hootkey-overlay/fonts/), with its licence beside it (D-057).
- The app's own windows keep the system font.

## Hint labels

The labels are the part of Hootkey people see most, and they're soft to match the owl (D-057): ink letters in Nunito ExtraBold on owl yellow, with 8 px corners and a 1.5 px ink edge. Typed letters turn amber.

- The ink edge holds a label apart on yellow, amber and mid-grey content, where the yellow alone is lost: yellow on a yellow field is 1.10:1.
- For an edge that isn't ink, a 1 px ink keyline outside it does the same work (D-056). It's off by default; `keyline_width = 1.0` turns it on.
- `[style]` in `config.toml` sets all of this. `font = "system"` uses the system's bold instead of Nunito.

## Don't

- Give the owl glasses, a cap or a book.
- Add pupils or highlights to the eyes. Solid dots keep it friendly; pupils make it stare at you.
- Add gradients, shadows or a second colour to the mark.
- Use the filled owl as the logo, outside the app icon.
- Put the outline owl on a photo without a plain plate behind it.
