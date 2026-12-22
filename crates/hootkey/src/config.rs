// SPDX-License-Identifier: GPL-3.0-or-later
//! `config.toml`: what can be set, the defaults, and turning the file into
//! the engine's settings. A value of the wrong type or that Hootkey can't
//! use is reported and its default used, and a name Hootkey doesn't know is
//! reported and ignored, so a typo never stops the app or costs another
//! value. Only text that isn't TOML gives every default.

use std::fs;
use std::path::Path;

use hootkey_core::whole_file::{Flush, Staged};
use hootkey_core::{DEFAULT_ALPHABET, Modifiers, PhysicalKey};
use hootkey_engine::power::VisionMode;
use hootkey_engine::{ActionModifier, Actions};
use hootkey_input::Hotkey;
use hootkey_overlay::{LabelFont, Style};
use tracing_subscriber::filter::{LevelFilter, Targets};

/// What the default file says differently on the Mac: what Caps Lock does
/// there (D-072), its menu, and the Mac's names for the modifiers.
#[cfg(target_os = "macos")]
macro_rules! by_platform {
    (title) => {
        "# Hootkey settings. After editing, choose \"Reload config\" in the menu of\n\
         # Hootkey's icon in the menu bar."
    };
    (hotkey_help) => {
        "# The hotkey: a key, with modifiers (Cmd, Ctrl, Option, Shift) joined by \"+\"\n\
         # if you want them, such as \"Ctrl+Option+Space\". Keys go by their W3C names:\n\
         # KeyA, Digit1, Semicolon, Space, F1 to F20 and so on. With CapsLock, Hootkey\n\
         # maps Caps Lock to F18 while it runs, and Shift + Caps Lock switches caps lock."
    };
    (modifiers_help) => {
        "# The modifier held on a label's last key: \"Shift\", \"Ctrl\", \"Option\", \"Cmd\",\n\
         # or \"\" to turn the action off. If two have the same one, only one\n\
         # works: a right click before a double click, and either before a move."
    };
    (alt) => {
        "Option"
    };
    (gaze) => {
        r##"
# The camera: the display you face gets the shortest labels (M4). "off",
# the default, doesn't use it for labels: only "Calibrate camera" in the menu
# opens it then, while its dots are up. "on" reads it 5 times a second while
# you work, once that has run. Frames stay in memory and are never saved.
# The menu's "Camera" switches this and writes it here.
gaze = "off"

# Which camera: "built-in" for the Mac's own, or a part of its name, or its
# device ID.
camera = "built-in"
"##
    };
}

#[cfg(not(target_os = "macos"))]
macro_rules! by_platform {
    (title) => {
        "# Hootkey settings. After editing, choose \"Reload config\" in the tray menu."
    };
    (hotkey_help) => {
        "# The hotkey: a key, with modifiers joined by \"+\" if you want them, such as\n\
         # \"Ctrl+Alt+Space\". Keys go by their W3C names: KeyA, Digit1, Semicolon,\n\
         # Space, F1 to F24 and so on."
    };
    (modifiers_help) => {
        "# The modifier held on a label's last key: \"Shift\", \"Ctrl\", \"Alt\", \"Win\",\n\
         # or \"\" to turn the action off. If two have the same one, only one\n\
         # works: a right click before a double click, and either before a move."
    };
    (alt) => {
        "Alt"
    };
    (gaze) => {
        r##"
# The camera: the monitor you face gets the shortest labels (M4). "off",
# the default, doesn't use it for labels: only "Calibrate camera" in the tray
# menu opens it then, while its dots are up. "on" reads it 5 times a second
# while you work, once that has run. Frames stay in memory and are never
# saved. The tray menu's "Camera" switches this and writes it here.
gaze = "off"

# Which camera: "auto" lets Hootkey pick it as you calibrate, an external
# webcam before the computer's own, and then keeps to that one until you
# calibrate again. For another, a part of its name, as Windows lists it, or
# its device ID.
camera = "auto"
"##
    };
}

/// Written on first start. Its values are the defaults (a test checks).
pub const DEFAULT_FILE: &str = concat!(
    by_platform!(title),
    "\n\n",
    by_platform!(hotkey_help),
    "\nhotkey = \"CapsLock\"\n",
    r##"
# The label keys, by position: "Semicolon" is the key right of L on any
# layout (Æ on a Danish keyboard). The first keys go to the elements nearest
# the cursor. A label has up to four keys, so 4 label keys make 256 labels, 5
# make 625 and 6 make 1296. With more than that to click, some get none. The
# monitor you face, with the camera on, or else the cursor's is labelled
# before the others, and on each the elements nearest the cursor first.
alphabet = ["KeyA", "KeyS", "KeyD", "KeyF", "KeyJ", "KeyK", "KeyL", "Semicolon", "KeyG", "KeyH"]

# How long an invoke may wait, in ms, for a walk of the window in front
# that is under way.
snapshot_budget_ms = 5

# Reading the screen, for what accessibility misses: "on" reads changed
# parts of the screen in the background once they are still, "on-demand"
# reads only at the hotkey, and "off" doesn't look at the screen at all.
# The tray menu's "Pause vision" is "off" until you turn it on again.
vision = "on"

# At the hotkey, how long vision may read what changed, in ms from the
# hotkey. Parts it hasn't read by then show what it found there before.
vision_budget_ms = 10
"##,
    by_platform!(gaze),
    r##"
# How much goes into hootkey.log: "info", or for example
# "info,hootkey_a11y=debug".
log = "info"

[actions]
"##,
    by_platform!(modifiers_help),
    "\nright_click = \"Shift\"\ndouble_click = \"Ctrl\"\nmove_only = \"",
    by_platform!(alt),
    "\"\n",
    r##"# Move the cursor back to where it was after a click.
restore_cursor = false

[style]
# The labels' letters: "Nunito" (ExtraBold, built in) or "system" (the
# system's own font, in bold).
font = "Nunito"
# Sizes in logical pixels. Colours as "#RRGGBB" or "#RRGGBBAA".
font_size = 12.5
padding_x = 6.0
padding_y = 1.0
radius = 8.0
border_width = 1.5
fill = "#FFD91A"
border = "#1A1A1A"
ink = "#1A1A1A"
typed_ink = "#8C6B00"
# A line just outside the border, so labels hold on yellow, amber and grey
# (D-056). The ink border above does its work, so a width of 0 leaves it off;
# 1.0 turns it on, for a border that isn't ink.
keyline = "#1A1A1A"
keyline_width = 0.0
# A soft shadow under each label; its alpha is its strength, so "#00000066"
# is a light one. "#00000000" turns it off.
shadow = "#00000000"
"##,
);

/// The file as written, as [`read`] reads it: a missing key, or one of the
/// wrong type, takes its default.
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub hotkey: String,
    pub alphabet: Vec<String>,
    pub snapshot_budget_ms: u64,
    pub vision: String,
    pub vision_budget_ms: u64,
    pub gaze: String,
    pub camera: String,
    pub log: String,
    pub actions: ActionsFile,
    pub style: StyleFile,
}

impl Default for File {
    fn default() -> Self {
        Self {
            hotkey: "CapsLock".into(),
            alphabet: [
                "KeyA",
                "KeyS",
                "KeyD",
                "KeyF",
                "KeyJ",
                "KeyK",
                "KeyL",
                "Semicolon",
                "KeyG",
                "KeyH",
            ]
            .map(String::from)
            .to_vec(),
            snapshot_budget_ms: 5,
            vision: "on".into(),
            vision_budget_ms: 10,
            gaze: "off".into(),
            camera: DEFAULT_CAMERA.into(),
            log: "info".into(),
            actions: ActionsFile::default(),
            style: StyleFile::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionsFile {
    pub right_click: String,
    pub double_click: String,
    pub move_only: String,
    pub restore_cursor: bool,
}

impl Default for ActionsFile {
    fn default() -> Self {
        Self {
            right_click: "Shift".into(),
            double_click: "Ctrl".into(),
            move_only: by_platform!(alt).into(),
            restore_cursor: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleFile {
    pub font: String,
    pub font_size: f32,
    pub padding_x: f32,
    pub padding_y: f32,
    pub radius: f32,
    pub border_width: f32,
    pub fill: String,
    pub border: String,
    pub ink: String,
    pub typed_ink: String,
    pub keyline: String,
    pub keyline_width: f32,
    pub shadow: String,
}

impl Default for StyleFile {
    fn default() -> Self {
        Self {
            font: "Nunito".into(),
            font_size: 12.5,
            padding_x: 6.0,
            padding_y: 1.0,
            radius: 8.0,
            border_width: 1.5,
            fill: "#FFD91A".into(),
            border: "#1A1A1A".into(),
            ink: "#1A1A1A".into(),
            typed_ink: "#8C6B00".into(),
            keyline: "#1A1A1A".into(),
            keyline_width: 0.0,
            shadow: "#00000000".into(),
        }
    }
}

/// The labels' typeface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintFont {
    /// Nunito ExtraBold, built into the app (D-057).
    Nunito,
    /// The system's own, in bold.
    System,
}

/// How hints look, platform-free. Colours are straight RGBA, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HintStyle {
    pub font: HintFont,
    pub font_size: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub radius: f32,
    pub border_width: f32,
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub ink: [f32; 4],
    pub typed_ink: [f32; 4],
    pub keyline: [f32; 4],
    pub keyline_width: f32,
    pub shadow: [f32; 4],
}

/// As the overlay takes it.
impl From<&HintStyle> for Style {
    fn from(s: &HintStyle) -> Self {
        Self {
            font: match s.font {
                HintFont::Nunito => LabelFont::Nunito,
                HintFont::System => LabelFont::System,
            },
            font_size: s.font_size,
            pad_x: s.pad_x,
            pad_y: s.pad_y,
            radius: s.radius,
            border_width: s.border_width,
            fill: s.fill,
            border: s.border,
            ink: s.ink,
            typed_ink: s.typed_ink,
            keyline: s.keyline,
            keyline_width: s.keyline_width,
            shadow: s.shadow,
        }
    }
}

/// The settings the app runs with.
#[derive(Clone, Debug)]
pub struct Settings {
    pub hotkey: Hotkey,
    pub engine: hootkey_engine::Config,
    pub style: HintStyle,
    pub vision: VisionMode,
    /// The camera's switch (M4): off by default.
    #[cfg_attr(
        not(any(windows, target_os = "macos")),
        allow(dead_code, reason = "only Windows and the Mac read a camera")
    )]
    pub gaze: bool,
    /// Which camera gaze reads: a part of its name, or its device ID, or
    /// "auto" on Windows and "built-in" on the Mac.
    #[cfg_attr(
        not(any(windows, target_os = "macos")),
        allow(dead_code, reason = "only Windows and the Mac read a camera")
    )]
    pub camera: String,
    /// A `tracing` filter, such as `info,hootkey_a11y=debug`.
    pub log: String,
}

/// Hootkey picks it (D-rfmhg): `hootkey_gaze::GazeConfig`'s default, which
/// this crate can't name everywhere. Until then it was "C920", which configs
/// written by an older Hootkey still say; hootkey-gaze reads that as "auto",
/// with a C920 first.
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_CAMERA: &str = "auto";
/// The Mac's own camera, `hootkey_gaze::mac::BUILT_IN`: every Mac but the
/// mini, Studio and Pro has one.
#[cfg(target_os = "macos")]
pub const DEFAULT_CAMERA: &str = "built-in";

impl Default for Settings {
    fn default() -> Self {
        resolve(&File::default()).0
    }
}

/// `Ctrl+Alt+Space`, `Cmd+Shift+Space`, `CapsLock`, ...
pub fn parse_hotkey(s: &str) -> Result<Hotkey, String> {
    let mut parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let key_name = parts.pop().unwrap_or_default();
    let key =
        PhysicalKey::from_name(key_name).ok_or_else(|| format!("unknown key {key_name:?}"))?;
    usable_here(key)?;
    let mut modifiers = Modifiers::NONE;
    for m in parts {
        match parse_modifier(m)? {
            Some(ActionModifier::Ctrl) => modifiers.ctrl = true,
            Some(ActionModifier::Alt) => modifiers.alt = true,
            Some(ActionModifier::Shift) => modifiers.shift = true,
            Some(ActionModifier::Meta) => modifiers.meta = true,
            None => return Err(format!("an empty modifier in {s:?}")),
        }
    }
    Ok(Hotkey { modifiers, key })
}

/// Whether this platform's keyboards have `key`.
fn usable_here(key: PhysicalKey) -> Result<(), String> {
    usable_on(key, cfg!(target_os = "macos"))
}

/// The Mac has no F21 to F24: macOS has no key codes for them.
fn usable_on(key: PhysicalKey, mac: bool) -> Result<(), String> {
    use hootkey_input::mackeys::{KeyboardKind, code_of};
    let on_a_mac = || code_of(key, KeyboardKind::Iso).or(code_of(key, KeyboardKind::Ansi));
    if mac && on_a_mac().is_none() {
        let name = key.name().unwrap_or("that key");
        return Err(format!("{name} has no key on the Mac"));
    }
    Ok(())
}

/// A modifier's name, ignoring case. The Mac's names are taken on every
/// platform: Option is Alt, and Cmd or Command is the Windows key.
fn parse_modifier(s: &str) -> Result<Option<ActionModifier>, String> {
    Ok(Some(match s.trim().to_ascii_lowercase().as_str() {
        "" => return Ok(None),
        "shift" => ActionModifier::Shift,
        "ctrl" | "control" => ActionModifier::Ctrl,
        "alt" | "option" | "opt" => ActionModifier::Alt,
        "win" | "meta" | "super" | "cmd" | "command" => ActionModifier::Meta,
        other => return Err(format!("unknown modifier {other:?}")),
    }))
}

/// `#RRGGBB` or `#RRGGBBAA`, as straight RGBA from 0 to 1.
pub fn parse_colour(s: &str) -> Result<[f32; 4], String> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if !(hex.len() == 6 || hex.len() == 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("{s:?} is not #RRGGBB or #RRGGBBAA"));
    }
    let byte = |i: usize| {
        hex.get(i..i + 2)
            .and_then(|b| u8::from_str_radix(b, 16).ok())
            .map_or(1.0, |b| f32::from(b) / 255.0)
    };
    Ok([
        byte(0),
        byte(2),
        byte(4),
        if hex.len() == 8 { byte(6) } else { 1.0 },
    ])
}

fn parse_font(s: &str) -> Result<HintFont, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "nunito" => Ok(HintFont::Nunito),
        "system" => Ok(HintFont::System),
        _ => Err(format!("{s:?} is not \"Nunito\" or \"system\"")),
    }
}

fn parse_vision(s: &str) -> Result<VisionMode, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "on" => Ok(VisionMode::On),
        "on-demand" => Ok(VisionMode::OnDemand),
        "off" => Ok(VisionMode::Off),
        _ => Err(format!("{s:?} is not \"on\", \"on-demand\" or \"off\"")),
    }
}

/// `gaze`: "on" or "off".
fn parse_gaze(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{s:?} is not \"on\" or \"off\"")),
    }
}

fn parse_camera(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("it is empty".into());
    }
    Ok(s.to_owned())
}

/// A `tracing` filter, checked as the log reads it, so a bad one gets a
/// note at every reload and not only at the start that falls back.
fn parse_log(s: &str) -> Result<String, String> {
    s.parse::<Targets>()
        .map(|_| s.to_string())
        .map_err(|e| e.to_string())
}

fn parse_alphabet(names: &[String], hotkey: &Hotkey) -> Result<Vec<PhysicalKey>, String> {
    let mut keys = Vec::new();
    for name in names {
        let key = PhysicalKey::from_name(name).ok_or_else(|| format!("unknown key {name:?}"))?;
        usable_here(key)?;
        if matches!(key, PhysicalKey::Escape | PhysicalKey::Backspace) {
            return Err(format!("{name} is needed to cancel and to take back a key"));
        }
        // Every label on one would read "?", so labels couldn't be told apart.
        if key.is_function_key() {
            return Err(format!("{name} prints nothing, so it can't be on a label"));
        }
        if key == hotkey.key {
            return Err(format!("{name} is the hotkey"));
        }
        if keys.contains(&key) {
            return Err(format!("{name} is in it twice"));
        }
        keys.push(key);
    }
    if keys.len() < 2 {
        return Err("it needs at least two keys".into());
    }
    Ok(keys)
}

fn or_default<T>(notes: &mut Vec<String>, what: &str, r: Result<T, String>, default: T) -> T {
    r.unwrap_or_else(|e| {
        notes.push(format!("{what}: {e}; using the default"));
        default
    })
}

fn in_range(v: f32, lo: f32, hi: f32) -> Result<f32, String> {
    if v.is_finite() && (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        Err(format!("{v} is outside {lo} to {hi}"))
    }
}

/// Turns off each action whose modifier an action before it has, as
/// [`Actions::pick`] would never do it, and notes which.
fn one_action_each(notes: &mut Vec<String>, actions: &mut Actions) {
    let mut taken: Vec<(ActionModifier, &str)> = Vec::new();
    for (name, modifier) in [
        ("actions.right_click", &mut actions.right_click),
        ("actions.double_click", &mut actions.double_click),
        ("actions.move_only", &mut actions.move_only),
    ] {
        let Some(m) = *modifier else {
            continue;
        };
        if let Some((_, first)) = taken.iter().find(|(t, _)| *t == m) {
            notes.push(format!("{name}: {first} has the same key, so this is off"));
            *modifier = None;
        } else {
            taken.push((m, name));
        }
    }
}

/// The settings for `file`, and a note for every value that was bad and
/// replaced by its default, or turned off.
pub fn resolve(file: &File) -> (Settings, Vec<String>) {
    let d = File::default();
    let mut notes = Vec::new();
    let n = &mut notes;

    let hotkey = or_default(n, "hotkey", parse_hotkey(&file.hotkey), Hotkey::DEFAULT);
    // The default, less the hotkey's key if it is one of them, such as A in
    // Ctrl+A: a label key can't be the hotkey too.
    let fallback: Vec<PhysicalKey> = DEFAULT_ALPHABET
        .into_iter()
        .filter(|&k| k != hotkey.key)
        .collect();
    let alphabet = or_default(
        n,
        "alphabet",
        parse_alphabet(&file.alphabet, &hotkey),
        fallback,
    );

    let ad = Actions::default();
    let a = &file.actions;
    let mut actions = Actions {
        right_click: or_default(
            n,
            "actions.right_click",
            parse_modifier(&a.right_click),
            ad.right_click,
        ),
        double_click: or_default(
            n,
            "actions.double_click",
            parse_modifier(&a.double_click),
            ad.double_click,
        ),
        move_only: or_default(
            n,
            "actions.move_only",
            parse_modifier(&a.move_only),
            ad.move_only,
        ),
        restore_cursor: a.restore_cursor,
    };
    one_action_each(n, &mut actions);

    let (f, ds) = (&file.style, &d.style);
    let colour = |n: &mut Vec<String>, what: &str, s: &str, default: &str| {
        let fallback = parse_colour(default).unwrap_or([1.0; 4]);
        or_default(n, what, parse_colour(s), fallback)
    };
    let style = HintStyle {
        font: or_default(n, "style.font", parse_font(&f.font), HintFont::Nunito),
        font_size: or_default(
            n,
            "style.font_size",
            in_range(f.font_size, 6.0, 72.0),
            ds.font_size,
        ),
        pad_x: or_default(
            n,
            "style.padding_x",
            in_range(f.padding_x, 0.0, 32.0),
            ds.padding_x,
        ),
        pad_y: or_default(
            n,
            "style.padding_y",
            in_range(f.padding_y, 0.0, 32.0),
            ds.padding_y,
        ),
        radius: or_default(n, "style.radius", in_range(f.radius, 0.0, 32.0), ds.radius),
        border_width: or_default(
            n,
            "style.border_width",
            in_range(f.border_width, 0.0, 8.0),
            ds.border_width,
        ),
        fill: colour(n, "style.fill", &f.fill, &ds.fill),
        border: colour(n, "style.border", &f.border, &ds.border),
        ink: colour(n, "style.ink", &f.ink, &ds.ink),
        typed_ink: colour(n, "style.typed_ink", &f.typed_ink, &ds.typed_ink),
        keyline: colour(n, "style.keyline", &f.keyline, &ds.keyline),
        keyline_width: or_default(
            n,
            "style.keyline_width",
            in_range(f.keyline_width, 0.0, 8.0),
            ds.keyline_width,
        ),
        shadow: colour(n, "style.shadow", &f.shadow, &ds.shadow),
    };
    let budget = if file.snapshot_budget_ms <= 100 {
        Ok(file.snapshot_budget_ms)
    } else {
        Err(format!("{} is over 100", file.snapshot_budget_ms))
    };
    let snapshot_budget_ms = or_default(n, "snapshot_budget_ms", budget, d.snapshot_budget_ms);
    let vision = or_default(n, "vision", parse_vision(&file.vision), VisionMode::On);
    let vision_budget = if file.vision_budget_ms <= 100 {
        Ok(file.vision_budget_ms)
    } else {
        Err(format!("{} is over 100", file.vision_budget_ms))
    };
    let vision_budget_ms = or_default(n, "vision_budget_ms", vision_budget, d.vision_budget_ms);
    let gaze = or_default(n, "gaze", parse_gaze(&file.gaze), false);
    let camera = or_default(n, "camera", parse_camera(&file.camera), d.camera);
    let log = or_default(n, "log", parse_log(&file.log), d.log.clone());

    let settings = Settings {
        hotkey,
        engine: hootkey_engine::Config {
            alphabet,
            snapshot_budget: std::time::Duration::from_millis(snapshot_budget_ms),
            vision_budget: std::time::Duration::from_millis(vision_budget_ms),
            actions,
            ..hootkey_engine::Config::default()
        },
        style,
        vision,
        gaze,
        camera,
        log,
    };
    (settings, notes)
}

/// `text`, a config file, with its top-level `key` set to `value`, a TOML
/// value such as `"on"`, as the tray's "Camera" writes `gaze` (M4's step
/// 7). The key's value is replaced where TOML reads it, a quoted key or a
/// value over several lines included, so the rest of the file and its
/// comments stay as they are; without one, a line goes in before the first
/// table. The result is parsed before it is given, and must set `key` to
/// `value` and every other value as before. An `Err` says why it can't be
/// written, and nothing should be.
pub fn set_top_level(text: &str, key: &str, value: &str) -> Result<String, String> {
    let wanted: toml::Value = toml::from_str::<toml::Table>(&format!("v = {value}"))
        .ok()
        .and_then(|mut t| t.remove("v"))
        .ok_or_else(|| format!("{value} is not a TOML value"))?;
    let Ok(mut before) = toml::from_str::<toml::Table>(text) else {
        return Err("the file doesn't parse; set it there by hand".into());
    };
    let at = toml::de::DeTable::parse(text).ok().and_then(|doc| {
        doc.get_ref()
            .iter()
            .find(|(k, _)| &**k.get_ref() == key)
            .map(|(_, v)| v.span())
    });
    before.remove(key);
    // The new value, and every other value as it was.
    let fits = |out: &str| {
        toml::from_str::<toml::Table>(out)
            .is_ok_and(|mut after| after.remove(key).as_ref() == Some(&wanted) && after == before)
    };
    let refused = || format!("{key} couldn't be set in the file; set it there by hand");
    match at {
        Some(span) => {
            let (Some(head), Some(tail)) = (text.get(..span.start), text.get(span.end..)) else {
                return Err(refused());
            };
            let out = format!("{head}{value}{tail}");
            if fits(&out) { Ok(out) } else { Err(refused()) }
        }
        // The first place the check takes is before the first table: a
        // line inside a string or an array that only looks like a table's
        // header changes that value, and after a table the key is the
        // table's.
        None => insertions(text, &format!("{key} = {value}"))
            .find(|out| fits(out))
            .ok_or_else(refused),
    }
}

/// `text` with `line` put in before each line that starts with `[`, a
/// blank line between, then at the end: where the top level could end.
/// Its line ends stay as they are.
fn insertions<'a>(text: &'a str, line: &'a str) -> impl Iterator<Item = String> + 'a {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.lines().collect();
    let ends: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim_start().starts_with('['))
        .map(|(i, _)| i)
        .chain([lines.len()])
        .collect();
    ends.into_iter().map(move |at| {
        let mut with = lines.clone();
        if at == lines.len() {
            with.push(line);
        } else {
            with.splice(at..at, [line, ""]);
        }
        let mut out = with.join(newline);
        if text.ends_with('\n') || text.is_empty() {
            out.push_str(newline);
        }
        out
    })
}

/// Sets `gaze` in the config file at `path` (see [`set_top_level`]), by
/// writing a whole new file and renaming it over the old one (see
/// [`replace`]). The result must be one Hootkey reads `gaze` back from
/// (see [`gaze_reads_back`]), so the switch holds.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac read a camera")
)]
pub fn write_gaze(path: &Path, on: bool) -> Result<(), String> {
    let read = match fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    let (value, wanted) = if on {
        ("\"on\"", "on")
    } else {
        ("\"off\"", "off")
    };
    let out = set_top_level(read.as_deref().unwrap_or(DEFAULT_FILE), "gaze", value)?;
    gaze_reads_back(&out, wanted)?;
    replace(path, read.as_deref(), &out)
}

/// Whether Hootkey reads `gaze` from `text`, a config file, as `wanted`,
/// with no note about it: a file that isn't TOML loads with every
/// default, and a `gaze` it can't read with its default. A note about
/// another value doesn't matter here, as that value alone takes its
/// default (D-074).
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac read a camera")
)]
fn gaze_reads_back(text: &str, wanted: &str) -> Result<(), String> {
    let (file, notes) =
        read(text).map_err(|e| format!("Hootkey can't load the file: {}", e.message()))?;
    if file.gaze == wanted && !notes.iter().any(|n| n.starts_with("gaze: ")) {
        Ok(())
    } else {
        Err(format!(
            "Hootkey wouldn't read gaze = \"{wanted}\" from the file"
        ))
    }
}

/// Writes `out` to the file at `path`, whole or not at all
/// ([`hootkey_core::whole_file`]): each Windows session can run a Hootkey,
/// and they share the config's folder. `read` is the file as it was read,
/// None if there was none: if it has changed since, as an editor or another
/// Hootkey may have saved it, nothing is written, as that would undo the
/// change. That narrows the window to the time between the check and the
/// rename; it can't close it, as an editor takes no lock Hootkey could
/// share.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac read a camera")
)]
fn replace(path: &Path, read: Option<&str>, out: &str) -> Result<(), String> {
    let staged = Staged::new(path, out.as_bytes(), Flush::Later).map_err(|e| e.to_string())?;
    let now = match fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    if now.as_deref() != read {
        return Err("the file changed as the switch wrote it".into());
    }
    staged.commit().map_err(|e| e.to_string())
}

/// The target the config's notes are logged under. Each app's log lets it
/// through whatever `log` says, since the owl's dot sends you to the log.
pub const NOTES_TARGET: &str = "hootkey::config::notes";

/// `filter` letting the config's notes through, whatever it says: the
/// owl's dot sends you to the log for them (D-065).
pub fn with_notes(filter: Targets) -> Targets {
    filter.with_target(NOTES_TARGET, LevelFilter::WARN)
}

/// Logs each note as a warning, under [`NOTES_TARGET`].
pub fn log_notes(notes: &[String]) {
    for n in notes {
        tracing::warn!(target: NOTES_TARGET, "config: {n}");
    }
}

/// What the owl's tooltip says about the config's notes, in at most `max`
/// UTF-16 units, as Windows stores a tooltip: the first one's first line,
/// shortened if need be, and how many more the log has. `None` without
/// notes.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "the Mac's tooltip is fixed text (D-065)")
)]
pub fn summary(notes: &[String], max: usize) -> Option<String> {
    let (first, rest) = notes.split_first()?;
    let first = first.lines().next().unwrap_or_default();
    let head = "config.toml: ";
    let tail = match rest.len() {
        0 => String::new(),
        n => format!(" (and {n} more in the log)"),
    };
    let room = max.saturating_sub(utf16_len(head) + utf16_len(&tail));
    let first = if utf16_len(first) <= room {
        first.into()
    } else {
        // "…" is one unit.
        let mut kept = utf16_prefix(first, room.saturating_sub(1));
        kept.push('…');
        kept
    };
    Some(format!("{head}{first}{tail}"))
}

/// How many UTF-16 units `s` takes: two for an emoji, one for most else.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The longest start of `s` that fits in `max` UTF-16 units, cut between
/// characters.
pub fn utf16_prefix(s: &str, max: usize) -> String {
    let mut used = 0;
    s.chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= max
        })
        .collect()
}

/// A type a value in the file is read as, and what a note says it should
/// be.
trait Kind: serde::de::DeserializeOwned {
    const WHAT: &'static str;
}

impl Kind for u64 {
    const WHAT: &'static str = "a whole number, 0 or more";
}

/// An integer too: `border_width = 1` is 1.0.
impl Kind for f32 {
    const WHAT: &'static str = "a number";
}

impl Kind for bool {
    const WHAT: &'static str = "true or false";
}

impl Kind for String {
    const WHAT: &'static str = "text in quotes";
}

impl Kind for Vec<String> {
    const WHAT: &'static str = "a list of names in quotes";
}

/// One table of the file, its keys taken out one by one as they are read,
/// so the keys left are the ones Hootkey doesn't know.
struct Keys {
    table: toml::Table,
    /// What goes before a key's name in a note: "" at the top, or
    /// "actions." in `[actions]`.
    prefix: String,
    notes: Vec<String>,
}

impl Keys {
    /// `key`'s value as a `T`: `default` without one, and `default` and a
    /// note for one that isn't a `T`.
    fn take<T: Kind>(&mut self, key: &str, default: T) -> T {
        let Some(v) = self.table.remove(key) else {
            return default;
        };
        v.clone().try_into().unwrap_or_else(|_| {
            let what = T::WHAT;
            let prefix = &self.prefix;
            self.notes.push(format!(
                "{prefix}{key}: {v} is not {what}; using the default"
            ));
            default
        })
    }

    /// The table at `key`, to read its keys: an empty one without it, and
    /// an empty one and a note if `key` holds something else.
    fn table(&mut self, key: &str) -> Keys {
        let prefix = &self.prefix;
        let table = match self.table.remove(key) {
            None => toml::Table::new(),
            Some(toml::Value::Table(t)) => t,
            Some(v) => {
                self.notes.push(format!(
                    "{prefix}{key}: {v} is not a table; using its defaults"
                ));
                toml::Table::new()
            }
        };
        Keys {
            table,
            prefix: format!("{prefix}{key}."),
            notes: Vec::new(),
        }
    }

    /// The notes, and one for each key left, in the order of their names:
    /// none Hootkey knows, so each is ignored, a table once.
    fn finish(mut self) -> Vec<String> {
        let mut left: Vec<&String> = self.table.keys().collect();
        left.sort();
        let prefix = &self.prefix;
        self.notes.extend(left.into_iter().map(|key| {
            format!("{prefix}{key}: this Hootkey has no such setting, so it is ignored")
        }));
        self.notes
    }
}

/// Reads the text of a config file key by key: each key it can't read as
/// its type takes its default, with a note, and each key Hootkey doesn't
/// know gets a note and is ignored, so neither costs another value
/// (D-074). `Err` only for text that isn't TOML.
pub fn read(text: &str) -> Result<(File, Vec<String>), toml::de::Error> {
    let mut top = Keys {
        table: toml::from_str(text)?,
        prefix: String::new(),
        notes: Vec::new(),
    };
    let d = File::default();
    let hotkey = top.take("hotkey", d.hotkey);
    let alphabet = top.take("alphabet", d.alphabet);
    let snapshot_budget_ms = top.take("snapshot_budget_ms", d.snapshot_budget_ms);
    let vision = top.take("vision", d.vision);
    let vision_budget_ms = top.take("vision_budget_ms", d.vision_budget_ms);
    let gaze = top.take("gaze", d.gaze);
    let camera = top.take("camera", d.camera);
    let log = top.take("log", d.log);

    let mut a = top.table("actions");
    let da = d.actions;
    let actions = ActionsFile {
        right_click: a.take("right_click", da.right_click),
        double_click: a.take("double_click", da.double_click),
        move_only: a.take("move_only", da.move_only),
        restore_cursor: a.take("restore_cursor", da.restore_cursor),
    };
    top.notes.extend(a.finish());

    let mut s = top.table("style");
    let ds = d.style;
    let style = StyleFile {
        font: s.take("font", ds.font),
        font_size: s.take("font_size", ds.font_size),
        padding_x: s.take("padding_x", ds.padding_x),
        padding_y: s.take("padding_y", ds.padding_y),
        radius: s.take("radius", ds.radius),
        border_width: s.take("border_width", ds.border_width),
        fill: s.take("fill", ds.fill),
        border: s.take("border", ds.border),
        ink: s.take("ink", ds.ink),
        typed_ink: s.take("typed_ink", ds.typed_ink),
        keyline: s.take("keyline", ds.keyline),
        keyline_width: s.take("keyline_width", ds.keyline_width),
        shadow: s.take("shadow", ds.shadow),
    };
    top.notes.extend(s.finish());

    let file = File {
        hotkey,
        alphabet,
        snapshot_budget_ms,
        vision,
        vision_budget_ms,
        gaze,
        camera,
        log,
        actions,
        style,
    };
    Ok((file, top.finish()))
}

/// Parses the text of a config file: [`read`], then [`resolve`], with the
/// notes of both.
pub fn parse(text: &str) -> (Settings, Vec<String>) {
    match read(text) {
        Ok((file, mut notes)) => {
            let (settings, more) = resolve(&file);
            notes.extend(more);
            (settings, notes)
        }
        Err(e) => (
            Settings::default(),
            vec![format!(
                "the file doesn't parse, so every default is used: {e}"
            )],
        ),
    }
}

/// Reads `path`, writing the default file first if there is none. The
/// notes are problems, worth a warning.
pub fn load(path: &Path) -> (Settings, Vec<String>) {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let written = path
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| fs::write(path, DEFAULT_FILE));
            let notes = match written {
                Ok(()) => {
                    tracing::info!("wrote the default config to {}", path.display());
                    Vec::new()
                }
                Err(e) => vec![format!(
                    "couldn't write the default config to {}: {e}",
                    path.display()
                )],
            };
            (Settings::default(), notes)
        }
        Err(e) => (
            Settings::default(),
            vec![format!(
                "couldn't read {}: {e}; using the defaults",
                path.display()
            )],
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::SystemTime;

    use hootkey_core::whole_file::ABANDONED;
    use hootkey_engine::Action;

    use super::*;

    /// `text`, read with no note.
    fn read_ok(text: &str) -> File {
        let (file, notes) = read(text).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        file
    }

    #[test]
    fn the_overlay_gets_the_style_as_it_is_set() {
        let set = HintStyle {
            font: HintFont::System,
            font_size: 1.0,
            pad_x: 2.0,
            pad_y: 3.0,
            radius: 4.0,
            border_width: 5.0,
            fill: [0.1; 4],
            border: [0.2; 4],
            ink: [0.3; 4],
            typed_ink: [0.4; 4],
            keyline: [0.5; 4],
            keyline_width: 6.0,
            shadow: [0.6; 4],
        };
        let style = Style {
            font: LabelFont::System,
            font_size: 1.0,
            pad_x: 2.0,
            pad_y: 3.0,
            radius: 4.0,
            border_width: 5.0,
            fill: [0.1; 4],
            border: [0.2; 4],
            ink: [0.3; 4],
            typed_ink: [0.4; 4],
            keyline: [0.5; 4],
            keyline_width: 6.0,
            shadow: [0.6; 4],
        };
        assert_eq!(Style::from(&set), style);
        let nunito = HintStyle {
            font: HintFont::Nunito,
            ..set
        };
        assert_eq!(Style::from(&nunito).font, LabelFont::Nunito);
    }

    #[test]
    fn the_default_file_is_the_defaults() {
        // A key the reader forgets would be a note here.
        let file = read_ok(DEFAULT_FILE);
        assert_eq!(file, File::default());
        let (settings, problems) = parse(DEFAULT_FILE);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.hotkey, Hotkey::DEFAULT);
        assert_eq!(settings.engine.alphabet, DEFAULT_ALPHABET.to_vec());
        assert_eq!(settings.engine.actions, Actions::default());
        assert_eq!(settings.vision, VisionMode::On);
        let engine = hootkey_engine::Config::default();
        assert_eq!(settings.engine.vision_budget, engine.vision_budget);
        assert_eq!(settings.engine.snapshot_budget, engine.snapshot_budget);
    }

    #[test]
    fn vision_can_be_on_demand_or_off() {
        assert_eq!(
            parse("vision = \"on-demand\"\n").0.vision,
            VisionMode::OnDemand
        );
        assert_eq!(parse("vision = \"Off\"\n").0.vision, VisionMode::Off);
        let (settings, problems) = parse("vision = \"sometimes\"\n");
        assert_eq!(settings.vision, VisionMode::On);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn gaze_is_off_by_default() {
        let d = Settings::default();
        assert!(!d.gaze);
        assert_eq!(d.camera, DEFAULT_CAMERA);
        assert_eq!(parse_gaze("On"), Ok(true));
        assert_eq!(parse_gaze(" off"), Ok(false));
        assert!(parse_gaze("yes").is_err());
        let (settings, problems) = parse("gaze = \"on\"\ncamera = \" Integrated Camera \"\n");
        assert_eq!(settings.camera, "Integrated Camera");
        assert!(settings.gaze);
        assert!(problems.is_empty(), "{problems:?}");
        let (settings, problems) = parse("camera = \"\"\n");
        assert_eq!(settings.camera, DEFAULT_CAMERA);
        assert_eq!(problems, ["camera: it is empty; using the default"]);
    }

    #[test]
    fn the_trays_switch_sets_gaze_and_leaves_the_rest() {
        let on = set_top_level(DEFAULT_FILE, "gaze", "\"on\"").unwrap();
        let file = read_ok(&on);
        assert_eq!(file.gaze, "on");
        assert_eq!(
            File {
                gaze: "off".into(),
                ..file
            },
            File::default()
        );
        // Every other line is as it was.
        let changed: Vec<(&str, &str)> = DEFAULT_FILE
            .lines()
            .zip(on.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(changed, [("gaze = \"off\"", "gaze = \"on\"")]);
        assert!(on.ends_with('\n'));
        let off = set_top_level(&on, "gaze", "\"off\"").unwrap();
        assert_eq!(read_ok(&off).gaze, "off");
    }

    #[test]
    fn the_switch_goes_in_before_the_first_table_or_at_the_end() {
        let text = "hotkey = \"F24\"\n\n[style]\nfont = \"System\"\n# gaze = \"no\"\n";
        assert_eq!(
            set_top_level(text, "gaze", "\"on\"").unwrap(),
            "hotkey = \"F24\"\n\ngaze = \"on\"\n\n[style]\nfont = \"System\"\n# gaze = \"no\"\n"
        );
        assert_eq!(
            set_top_level("log = \"info\"", "gaze", "\"on\"").unwrap(),
            "log = \"info\"\ngaze = \"on\""
        );
        assert_eq!(
            set_top_level("", "gaze", "\"on\"").unwrap(),
            "gaze = \"on\"\n"
        );
        // Windows' line ends stay, and so does a comment after the value.
        assert_eq!(
            set_top_level(
                "gaze=\"off\"  # mine\r\nlog = \"info\"\r\n",
                "gaze",
                "\"on\""
            )
            .unwrap(),
            "gaze=\"on\"  # mine\r\nlog = \"info\"\r\n"
        );
        assert_eq!(
            set_top_level("[style]\nfont = \"System\"\r\n", "gaze", "\"on\"").unwrap(),
            "gaze = \"on\"\r\n\r\n[style]\r\nfont = \"System\"\r\n"
        );
    }

    #[test]
    fn the_switch_sets_gaze_however_it_is_written() {
        // A quoted key.
        assert_eq!(
            set_top_level("\"gaze\" = \"off\"\nlog = \"info\"\n", "gaze", "\"on\"").unwrap(),
            "\"gaze\" = \"on\"\nlog = \"info\"\n"
        );
        assert_eq!(
            set_top_level("'gaze' = 'off'\n", "gaze", "\"on\"").unwrap(),
            "'gaze' = \"on\"\n"
        );
        // A value over several lines, all of it.
        assert_eq!(
            set_top_level(
                "gaze = \"\"\"\noff\n\"\"\"\nlog = \"info\"\n",
                "gaze",
                "\"on\""
            )
            .unwrap(),
            "gaze = \"on\"\nlog = \"info\"\n"
        );
        // A line like it inside a multi-line string isn't it.
        let text = "camera = '''\ngaze = \"off\"\n'''\ngaze = \"on\"\n";
        assert_eq!(
            set_top_level(text, "gaze", "\"off\"").unwrap(),
            "camera = '''\ngaze = \"off\"\n'''\ngaze = \"off\"\n"
        );
        // Without it, a line inside a value that looks like a table's
        // header isn't the first table.
        let text = "camera = '''\n[Logitech] C920\n'''\n";
        assert_eq!(
            set_top_level(text, "gaze", "\"on\"").unwrap(),
            "camera = '''\n[Logitech] C920\n'''\ngaze = \"on\"\n"
        );
        let text = "camera = '''\n[Logitech] C920\n'''\n\n[style]\nfont = \"System\"\n";
        assert_eq!(
            set_top_level(text, "gaze", "\"on\"").unwrap(),
            "camera = '''\n[Logitech] C920\n'''\n\ngaze = \"on\"\n\n[style]\nfont = \"System\"\n"
        );
        let text = "alphabet = [\n[\"a\"],\n]\n[style]\n";
        assert_eq!(
            set_top_level(text, "gaze", "\"on\"").unwrap(),
            "alphabet = [\n[\"a\"],\n]\ngaze = \"on\"\n\n[style]\n"
        );
    }

    #[test]
    fn a_file_the_switch_cant_set_is_left_alone() {
        assert!(set_top_level("hotkey = ", "gaze", "\"on\"").is_err());
        assert!(set_top_level("", "gaze", "on").is_err(), "not a TOML value");
        // Set by a dotted key: setting it there would change the table.
        assert!(set_top_level("gaze.on = true\n", "gaze", "\"on\"").is_err());
    }

    /// A folder of its own for a test, empty at the start and removed at
    /// the end, even when the test fails.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("hootkey-config-{}-{name}", std::process::id()));
            // Left by a run with the same process ID that was stopped.
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn count(&self) -> usize {
            fs::read_dir(&self.0).unwrap().count()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writing_gaze_replaces_the_file_whole() {
        let dir = TestDir::new("write");
        let path = dir.0.join("config.toml");
        // Without a file, the default one, switched.
        write_gaze(&path, true).unwrap();
        assert_eq!(read_ok(&fs::read_to_string(&path).unwrap()).gaze, "on");
        fs::write(&path, "# mine\nvision = \"off\"\n").unwrap();
        write_gaze(&path, true).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# mine\nvision = \"off\"\ngaze = \"on\"\n"
        );
        fs::write(&path, "hotkey = ").unwrap();
        assert!(write_gaze(&path, true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "hotkey = ");
        // A name Hootkey doesn't know resets nothing (D-074), so the switch
        // holds there too.
        fs::write(&path, "visoin = \"off\"\n").unwrap();
        write_gaze(&path, true).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "visoin = \"off\"\ngaze = \"on\"\n"
        );
        // Nothing staged is left behind.
        assert_eq!(dir.count(), 1);
    }

    #[test]
    fn the_switch_writes_only_a_file_that_reads_gaze_back() {
        // A name Hootkey doesn't know, or a bad value elsewhere, costs only
        // that value, so gaze holds.
        assert_eq!(
            gaze_reads_back("visoin = \"off\"\ngaze = \"on\"\n", "on"),
            Ok(())
        );
        assert_eq!(
            gaze_reads_back("hotkey = \"F99\"\ngaze = \"off\"\n", "off"),
            Ok(())
        );
        // A gaze of the wrong type reads as the default, "off", with a note.
        assert!(gaze_reads_back("gaze = 0\n", "off").is_err());
        assert!(gaze_reads_back("gaze = \"on\"\n", "off").is_err());
        // In a table, it is that table's.
        assert!(gaze_reads_back("[style]\ngaze = \"on\"\n", "on").is_err());
        let e = gaze_reads_back("hotkey = ", "on").unwrap_err();
        assert!(e.starts_with("Hootkey can't load the file: "), "{e}");
    }

    #[test]
    fn a_file_changed_since_it_was_read_is_left_alone() {
        let dir = TestDir::new("changed");
        let path = dir.0.join("config.toml");
        fs::write(&path, "vision = \"on\"\n").unwrap();
        // Read before an editor saved it.
        assert!(replace(&path, Some("vision = \"off\"\n"), "gaze = \"on\"\n").is_err());
        // Created since it was found missing.
        assert!(replace(&path, None, "gaze = \"on\"\n").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "vision = \"on\"\n");
        assert_eq!(dir.count(), 1);
        replace(&path, Some("vision = \"on\"\n"), "gaze = \"on\"\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "gaze = \"on\"\n");
        // Removed since it was read.
        fs::remove_file(&path).unwrap();
        assert!(replace(&path, Some("gaze = \"on\"\n"), "gaze = \"off\"\n").is_err());
        assert_eq!(dir.count(), 0);
    }

    #[test]
    fn each_gaze_write_stages_in_a_file_of_its_own() {
        let dir = TestDir::new("staging");
        let path = dir.0.join("config.toml");
        // Another Hootkey's write, staged and not yet renamed, isn't
        // touched by a write or by a refused one.
        let theirs = dir.0.join("config.toml.4-0.part");
        fs::write(&theirs, "theirs").unwrap();
        // One left by a Hootkey stopped mid-write is removed; other files
        // aren't, however old.
        let old = |name: &str| {
            let p = dir.0.join(name);
            fs::write(&p, "old").unwrap();
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(SystemTime::now() - ABANDONED * 2)
                .unwrap();
            p
        };
        let abandoned = old("config.toml.7-3.part");
        let others = [old("config.toml.notes.part"), old("config.toml.7-.part")];
        write_gaze(&path, true).unwrap();
        fs::write(&path, "hotkey = ").unwrap();
        assert!(write_gaze(&path, false).is_err());
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "theirs");
        assert!(!abandoned.exists());
        assert!(others.iter().all(|p| p.exists()));
        assert_eq!(dir.count(), 4);
    }

    #[test]
    fn the_vision_budget_is_up_to_100_ms() {
        let ms = std::time::Duration::from_millis;
        let (settings, problems) = parse("vision_budget_ms = 25\n");
        assert_eq!(settings.engine.vision_budget, ms(25));
        assert!(problems.is_empty(), "{problems:?}");
        let (settings, problems) = parse("vision_budget_ms = 500\n");
        assert_eq!(settings.engine.vision_budget, ms(10));
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn hotkeys_with_modifiers_parse() {
        let h = parse_hotkey("Ctrl + Alt+Space").unwrap();
        assert!(h.modifiers.ctrl && h.modifiers.alt && !h.modifiers.shift);
        assert_eq!(h.key, PhysicalKey::Space);
        assert!(parse_hotkey("Hyper+Space").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());
    }

    #[test]
    fn f13_to_f24_can_be_the_hotkey() {
        // A bug report: `hotkey = "F24"` did nothing, because the names
        // stopped at F12 and the hotkey fell back to the default.
        // The Mac has no F21 to F24 (the test below), so it takes F20.
        let top = if cfg!(target_os = "macos") {
            "F20"
        } else {
            "F24"
        };
        let (settings, problems) = parse(&format!("hotkey = \"{top}\"\n"));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.hotkey.key.name(), Some(top));
        assert_eq!(settings.hotkey.modifiers, Modifiers::NONE);
        let h = parse_hotkey("Ctrl+F13").unwrap();
        assert!(h.modifiers.ctrl && !h.modifiers.alt);
        assert_eq!(h.key.name(), Some("F13"));
    }

    #[test]
    fn the_mac_takes_f13_to_f20_but_not_f21_to_f24() {
        for key in [PhysicalKey::CapsLock, PhysicalKey::F13, PhysicalKey::F20] {
            assert_eq!(usable_on(key, true), Ok(()), "{key:?}");
        }
        assert_eq!(
            usable_on(PhysicalKey::F24, true),
            Err("F24 has no key on the Mac".into())
        );
        assert_eq!(usable_on(PhysicalKey::F24, false), Ok(()));
        let (settings, problems) = parse("hotkey = \"F21\"\n");
        if cfg!(target_os = "macos") {
            assert_eq!(settings.hotkey, Hotkey::DEFAULT);
            assert_eq!(
                problems,
                ["hotkey: F21 has no key on the Mac; using the default"]
            );
        } else {
            assert!(problems.is_empty(), "{problems:?}");
        }
    }

    #[test]
    fn the_summary_is_the_first_notes_first_line_and_a_count() {
        assert_eq!(summary(&[], 100), None);
        let (_, problems) = parse("hotkey = \"F99\"\n");
        assert_eq!(
            summary(&problems, 100).as_deref(),
            Some("config.toml: hotkey: unknown key \"F99\"; using the default")
        );
        let (_, problems) = parse("hotkey = \"F99\"\nvision = \"sometimes\"\n");
        assert_eq!(
            summary(&problems, 100).as_deref(),
            Some(
                "config.toml: hotkey: unknown key \"F99\"; using the default (and 1 more in the log)"
            )
        );
        // TOML's errors run over several lines, with the file's text.
        let (_, problems) = parse("hotkey = ");
        let s = summary(&problems, 100).unwrap();
        assert!(!s.contains('\n'), "{s:?}");
        assert!(
            s.starts_with("config.toml: the file doesn't parse"),
            "{s:?}"
        );
    }

    #[test]
    fn a_long_first_note_is_shortened_and_the_count_kept() {
        let long = format!("hotkey = \"{}\"\nvision = \"sometimes\"\n", "X".repeat(80));
        let (_, problems) = parse(&long);
        assert_eq!(problems.len(), 2, "{problems:?}");
        let s = summary(&problems, 60).unwrap();
        assert_eq!(s.chars().count(), 60, "{s:?}");
        assert!(s.starts_with("config.toml: hotkey: unknown key"), "{s:?}");
        assert!(s.ends_with("… (and 1 more in the log)"), "{s:?}");
    }

    #[test]
    fn the_notes_get_through_whatever_the_log_filter() {
        use tracing::Level;
        for log in [
            "off",
            "error",
            "info",
            "hootkey=off",
            "info,hootkey::config=off",
        ] {
            let filter = with_notes(log.parse().unwrap());
            assert!(filter.would_enable(NOTES_TARGET, &Level::WARN), "{log}");
        }
        // Only the notes: the rest of a filter that is off stays off.
        let off = with_notes("off".parse().unwrap());
        assert!(!off.would_enable("hootkey::config", &Level::WARN));
        assert!(!off.would_enable("hootkey::win", &Level::ERROR));
    }

    #[test]
    fn the_summary_counts_utf_16_units_as_the_tray_does() {
        // Each emoji is two units: counted as characters, the count would
        // be cut off.
        let emoji = format!("hotkey = \"{}\"\nvision = \"sometimes\"\n", "😀".repeat(40));
        let (_, problems) = parse(&emoji);
        let s = summary(&problems, 60).unwrap();
        assert!(utf16_len(&s) <= 60, "{s:?}");
        assert!(s.ends_with("… (and 1 more in the log)"), "{s:?}");
        assert_eq!(utf16_prefix("a😀b", 2), "a");
        assert_eq!(utf16_prefix("a😀b", 3), "a😀");
    }

    #[test]
    fn a_bad_log_filter_gets_a_note_and_info() {
        let (settings, problems) = parse("log = \"info,hootkey=debug\"\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.log, "info,hootkey=debug");
        assert!(parse("log = \"off\"\n").1.is_empty());
        // So a reload of the same bad filter keeps the dot.
        let (settings, problems) = parse("log = \"info,hootkey=not-a-level\"\n");
        assert_eq!(settings.log, "info");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].starts_with("log: "), "{problems:?}");
    }

    #[test]
    fn a_bad_value_falls_back_to_its_default_with_a_note() {
        let (settings, problems) = parse("hotkey = \"Ctrl+Nope\"\n[style]\nfill = \"yellow\"\n");
        assert_eq!(settings.hotkey, Hotkey::DEFAULT);
        assert_eq!(settings.style.fill, Settings::default().style.fill);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    /// A whole config with no value at its default (a test checks), so a
    /// test can tell a value kept from one reset.
    const MINE: &str = r##"hotkey = "F13"
alphabet = ["KeyQ", "KeyW", "KeyE", "KeyR"]
snapshot_budget_ms = 20
vision = "on-demand"
vision_budget_ms = 30
# "Off" as written isn't the default's "off", so a reset shows.
gaze = "Off"
camera = "Integrated Camera"
log = "warn"

[actions]
right_click = "Ctrl"
double_click = "Shift"
move_only = ""
restore_cursor = true

[style]
font = "system"
font_size = 14.0
padding_x = 4.0
padding_y = 2.0
radius = 4.0
border_width = 2.0
fill = "#00FF00"
border = "#FF0000"
ink = "#0000FF"
typed_ink = "#FFFFFF"
keyline = "#000000"
keyline_width = 1.0
shadow = "#00000066"
"##;

    /// [`MINE`], as read.
    fn mine() -> File {
        File {
            hotkey: "F13".into(),
            alphabet: ["KeyQ", "KeyW", "KeyE", "KeyR"].map(String::from).to_vec(),
            snapshot_budget_ms: 20,
            vision: "on-demand".into(),
            vision_budget_ms: 30,
            gaze: "Off".into(),
            camera: "Integrated Camera".into(),
            log: "warn".into(),
            actions: ActionsFile {
                right_click: "Ctrl".into(),
                double_click: "Shift".into(),
                move_only: String::new(),
                restore_cursor: true,
            },
            style: StyleFile {
                font: "system".into(),
                font_size: 14.0,
                padding_x: 4.0,
                padding_y: 2.0,
                radius: 4.0,
                border_width: 2.0,
                fill: "#00FF00".into(),
                border: "#FF0000".into(),
                ink: "#0000FF".into(),
                typed_ink: "#FFFFFF".into(),
                keyline: "#000000".into(),
                keyline_width: 1.0,
                shadow: "#00000066".into(),
            },
        }
    }

    /// `text`'s settings keep [`MINE`]'s hotkey, label keys and fill, and
    /// its notes, which put the dot on the owl, are `notes`.
    fn keeps_mine(text: &str, notes: &[&str]) {
        let (settings, problems) = parse(text);
        assert_eq!(problems, notes, "{text}");
        assert_eq!(settings.hotkey.key, PhysicalKey::F13, "{text}");
        assert_eq!(
            settings.engine.alphabet,
            [
                PhysicalKey::KeyQ,
                PhysicalKey::KeyW,
                PhysicalKey::KeyE,
                PhysicalKey::KeyR
            ],
            "{text}"
        );
        assert_eq!(settings.style.fill, [0.0, 1.0, 0.0, 1.0], "{text}");
    }

    #[test]
    fn mine_reads_as_written_and_holds_no_default() {
        assert_eq!(read(MINE).unwrap(), (mine(), Vec::new()));
        keeps_mine(MINE, &[]);
        // Without any one of its lines it reads differently, so each value
        // is one a reset would change.
        for (i, line) in MINE.lines().enumerate().filter(|(_, l)| l.contains(" = ")) {
            let without: String = MINE
                .lines()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, l)| format!("{l}\n"))
                .collect();
            assert_ne!(read(&without).unwrap().0, mine(), "{line} is its default");
        }
    }

    #[test]
    fn a_value_of_the_wrong_type_takes_its_default_and_leaves_the_rest() {
        let d = File::default();
        let cases = [
            (
                "snapshot_budget_ms = 20",
                "snapshot_budget_ms = 5.5",
                File {
                    snapshot_budget_ms: d.snapshot_budget_ms,
                    ..mine()
                },
                "snapshot_budget_ms: 5.5 is not a whole number, 0 or more; using the default",
            ),
            (
                "vision_budget_ms = 30",
                "vision_budget_ms = -1",
                File {
                    vision_budget_ms: d.vision_budget_ms,
                    ..mine()
                },
                "vision_budget_ms: -1 is not a whole number, 0 or more; using the default",
            ),
            (
                "camera = \"Integrated Camera\"",
                "camera = 920",
                File {
                    camera: d.camera.clone(),
                    ..mine()
                },
                "camera: 920 is not text in quotes; using the default",
            ),
            (
                "restore_cursor = true",
                "restore_cursor = \"yes\"",
                File {
                    actions: ActionsFile {
                        restore_cursor: d.actions.restore_cursor,
                        ..mine().actions
                    },
                    ..mine()
                },
                "actions.restore_cursor: \"yes\" is not true or false; using the default",
            ),
            (
                "font_size = 14.0",
                "font_size = \"big\"",
                File {
                    style: StyleFile {
                        font_size: d.style.font_size,
                        ..mine().style
                    },
                    ..mine()
                },
                "style.font_size: \"big\" is not a number; using the default",
            ),
        ];
        for (line, bad, want, note) in cases {
            let text = MINE.replace(line, bad);
            assert_ne!(text, MINE, "{line} isn't in MINE");
            let (file, notes) = read(&text).unwrap();
            assert_eq!(file, want, "{bad}");
            assert_eq!(notes, [note], "{bad}");
            keeps_mine(&text, &[note]);
        }
        // The label keys too, though then they are the default's.
        let text = MINE.replace(
            "alphabet = [\"KeyQ\", \"KeyW\", \"KeyE\", \"KeyR\"]",
            "alphabet = [\"KeyQ\", 5]",
        );
        let (file, notes) = read(&text).unwrap();
        assert_eq!(
            file,
            File {
                alphabet: d.alphabet,
                ..mine()
            }
        );
        let note = "alphabet: [\"KeyQ\", 5] is not a list of names in quotes; using the default";
        assert_eq!(notes, [note]);
        let (settings, problems) = parse(&text);
        assert_eq!(problems, [note]);
        assert_eq!(settings.engine.alphabet, DEFAULT_ALPHABET.to_vec());
        assert_eq!(settings.hotkey.key, PhysicalKey::F13);
    }

    #[test]
    fn a_whole_number_is_a_number() {
        // `border_width = 1` has always read as 1.0.
        let text = MINE.replace("border_width = 2.0", "border_width = 2");
        assert_ne!(text, MINE);
        assert_eq!(read(&text).unwrap(), (mine(), Vec::new()));
    }

    #[test]
    fn a_name_hootkey_doesnt_know_is_noted_and_resets_nothing() {
        let unknown =
            |name: &str| format!("{name}: this Hootkey has no such setting, so it is ignored");
        for (text, name) in [
            // A typo, or a name another version of Hootkey has.
            (format!("hotky = \"CapsLock\"\n{MINE}"), "hotky"),
            (
                MINE.replace("[actions]\n", "[actions]\nmiddle_click = \"Alt\"\n"),
                "actions.middle_click",
            ),
            (format!("{MINE}colour = \"red\"\n"), "style.colour"),
            // A table, once.
            (
                format!("{MINE}\n[sound]\nvolume = 3\nmuted = true\n"),
                "sound",
            ),
        ] {
            let (file, notes) = read(&text).unwrap();
            assert_eq!(file, mine(), "{text}");
            assert_eq!(notes, [unknown(name)], "{text}");
            keeps_mine(&text, &[&unknown(name)]);
        }
        // Each, in the order of their names.
        let (file, notes) = read(&format!("zoom = 2\nhotkye = \"F13\"\n{MINE}")).unwrap();
        assert_eq!(file, mine());
        assert_eq!(notes, [unknown("hotkye"), unknown("zoom")]);
    }

    #[test]
    fn a_table_of_the_wrong_type_takes_its_defaults_and_leaves_the_rest() {
        let (head, rest) = MINE.split_once("[actions]").unwrap();
        let (_, style) = rest.split_once("[style]").unwrap();
        let text = format!("actions = 5\n{head}[style]{style}");
        let (file, notes) = read(&text).unwrap();
        assert_eq!(
            file,
            File {
                actions: ActionsFile::default(),
                ..mine()
            }
        );
        let note = "actions: 5 is not a table; using its defaults";
        assert_eq!(notes, [note]);
        keeps_mine(&text, &[note]);
        // The style, with the fill in it.
        let (head, _) = MINE.split_once("[style]").unwrap();
        let text = format!("style = \"big\"\n{head}");
        let (file, notes) = read(&text).unwrap();
        assert_eq!(
            file,
            File {
                style: StyleFile::default(),
                ..mine()
            }
        );
        let note = "style: \"big\" is not a table; using its defaults";
        assert_eq!(notes, [note]);
        let (settings, problems) = parse(&text);
        assert_eq!(problems, [note]);
        assert_eq!(settings.hotkey.key, PhysicalKey::F13);
    }

    #[test]
    fn the_macs_modifier_names_parse_on_every_platform() {
        assert_eq!(parse_hotkey("Cmd+Shift+Space"), Ok(Hotkey::CMD_SHIFT_SPACE));
        assert_eq!(
            parse_hotkey("command + shift + space"),
            Ok(Hotkey::CMD_SHIFT_SPACE)
        );
        let h = parse_hotkey("Ctrl+Option+Space").unwrap();
        assert!(h.modifiers.ctrl && h.modifiers.alt && !h.modifiers.meta);
        assert_eq!(parse_modifier("Opt"), Ok(Some(ActionModifier::Alt)));
        assert_eq!(parse_modifier("CMD"), Ok(Some(ActionModifier::Meta)));
        assert!(parse_hotkey("Ctrl++Space").is_err());
    }

    #[test]
    fn the_default_hotkey_is_caps_lock_on_every_platform() {
        let file = read_ok(DEFAULT_FILE);
        // D-014, and on the Mac D-072, through the remap to F18.
        assert_eq!(file.hotkey, "CapsLock");
        assert_eq!(Hotkey::DEFAULT, Hotkey::CAPS_LOCK);
        assert_eq!(parse_hotkey(&file.hotkey), Ok(Hotkey::DEFAULT));
        let alt = if cfg!(target_os = "macos") {
            "Option"
        } else {
            "Alt"
        };
        assert_eq!(file.actions.move_only, alt);
        // Users of 0.2 on the Mac have the old default in their file, which
        // still works.
        assert_eq!(parse_hotkey("Cmd+Shift+Space"), Ok(Hotkey::CMD_SHIFT_SPACE));
    }

    #[test]
    fn the_alphabet_cannot_hold_the_hotkey_escape_or_repeats() {
        let hotkey = Hotkey::CAPS_LOCK;
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse_alphabet(&names(&["KeyA", "CapsLock"]), &hotkey).is_err());
        assert!(parse_alphabet(&names(&["KeyA", "Escape"]), &hotkey).is_err());
        assert!(parse_alphabet(&names(&["KeyA", "KeyA"]), &hotkey).is_err());
        assert!(parse_alphabet(&names(&["KeyA"]), &hotkey).is_err());
        assert_eq!(
            parse_alphabet(&names(&["KeyA", "KeyS", "F13"]), &hotkey),
            Err("F13 prints nothing, so it can't be on a label".into())
        );
        assert!(parse_alphabet(&names(&["F1", "KeyA"]), &hotkey).is_err());
        assert_eq!(
            parse_alphabet(&names(&["KeyQ", "KeyW"]), &hotkey),
            Ok(vec![PhysicalKey::KeyQ, PhysicalKey::KeyW])
        );
    }

    #[test]
    fn the_fallback_alphabet_leaves_out_the_hotkeys_key() {
        let without_a: Vec<PhysicalKey> = DEFAULT_ALPHABET
            .into_iter()
            .filter(|&k| k != PhysicalKey::KeyA)
            .collect();
        // A bad alphabet with A as the hotkey's key, and the default
        // alphabet itself, which holds A: either way nine keys, not none.
        for file in [
            "hotkey = \"Ctrl+KeyA\"\nalphabet = [\"F1\", \"KeyQ\"]\n",
            "hotkey = \"Ctrl+KeyA\"\n",
        ] {
            let (settings, problems) = parse(file);
            assert_eq!(settings.engine.alphabet, without_a, "{file}");
            assert_eq!(problems.len(), 1, "{problems:?}");
        }
        assert_eq!(parse("").0.engine.alphabet, DEFAULT_ALPHABET.to_vec());
    }

    #[test]
    fn an_action_with_a_key_that_another_has_is_off_and_noted() {
        use ActionModifier::{Alt, Shift};
        let off = |name: &str, first: &str| {
            format!("actions.{name}: actions.{first} has the same key, so this is off")
        };
        for (text, actions, noted) in [
            // Right click has Shift by default.
            (
                "double_click = \"Shift\"",
                (Some(Shift), None, Some(Alt)),
                vec![off("double_click", "right_click")],
            ),
            (
                "right_click = \"Alt\"\ndouble_click = \"option\"",
                (Some(Alt), None, None),
                vec![
                    off("double_click", "right_click"),
                    off("move_only", "right_click"),
                ],
            ),
            // Actions that are off share nothing.
            (
                "right_click = \"\"\ndouble_click = \"\"",
                (None, None, Some(Alt)),
                vec![],
            ),
        ] {
            let (settings, notes) = parse(&format!("[actions]\n{text}\n"));
            let a = settings.engine.actions;
            assert_eq!((a.right_click, a.double_click, a.move_only), actions);
            assert_eq!(notes, noted, "{text}");
        }
    }

    #[test]
    fn actions_can_be_moved_or_turned_off() {
        let (settings, problems) = parse(
            "[actions]\nright_click = \"\"\ndouble_click = \"Shift\"\nrestore_cursor = true\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        let a = settings.engine.actions;
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(a.pick(shift), Action::DoubleClick);
        assert!(a.restore_cursor);
    }

    #[test]
    fn the_labels_font_is_nunito_or_the_systems() {
        assert_eq!(Settings::default().style.font, HintFont::Nunito);
        let (settings, problems) = parse("[style]\nfont = \"System\"\nborder_width = 1\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.style.font, HintFont::System);
        assert_eq!(settings.style.border_width, 1.0);
        let (settings, problems) = parse("[style]\nfont = \"Comic Sans\"\n");
        assert_eq!(settings.style.font, HintFont::Nunito);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn the_keyline_and_shadow_are_off_and_can_be_turned_on() {
        let defaults = Settings::default().style;
        assert_eq!(defaults.keyline, parse_colour("#1A1A1A").unwrap());
        assert_eq!(defaults.keyline_width, 0.0);
        assert_eq!(defaults.shadow[3], 0.0);
        let (settings, problems) = parse("[style]\nkeyline_width = 1\nshadow = \"#00000066\"\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.style.keyline_width, 1.0);
        assert!((settings.style.shadow[3] - 0.4).abs() < 1e-6);
        let (settings, problems) = parse("[style]\nkeyline_width = 20\n");
        assert_eq!(settings.style.keyline_width, 0.0);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn colours_parse_with_and_without_alpha() {
        assert_eq!(parse_colour("#FF0000").unwrap(), [1.0, 0.0, 0.0, 1.0]);
        let c = parse_colour("#00000080").unwrap();
        assert!((c[3] - 128.0 / 255.0).abs() < 1e-6);
        assert!(parse_colour("#12345").is_err());
    }

    #[test]
    fn a_file_that_does_not_parse_gives_the_defaults() {
        let (settings, problems) = parse("hotkey = ");
        assert_eq!(settings.hotkey, Hotkey::DEFAULT);
        assert_eq!(problems.len(), 1);
        // Only text that isn't TOML loses the values it does hold.
        let text = format!("{MINE}fill = ");
        assert!(read(&text).is_err());
        let (settings, problems) = parse(&text);
        assert_eq!(settings.hotkey, Hotkey::DEFAULT);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].starts_with("the file doesn't parse, so every default is used: "),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_file_is_written_with_the_defaults() {
        let dir = std::env::temp_dir().join(format!("hootkey-config-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::remove_file(&path);
        let (_, notes) = load(&path);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_FILE);
        let _ = fs::remove_dir_all(&dir);
    }
}
