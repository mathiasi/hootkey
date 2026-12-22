// SPDX-License-Identifier: GPL-3.0-or-later
//! The visible walk (D-030): only what can be on screen. Each element costs
//! one message for its own attributes and one for its children; tables
//! and outlines give only their visible rows and header, lists their
//! visible children, and nothing below a leaf or outside what clips it is
//! asked for.
//!
//! Actions cost a message per element, so they are asked for only where
//! they decide something: for an element whose role says nothing (open
//! question 4 of the M3 plan), and for an interactive one inside a row,
//! cell or tab, where D-040 gives a hint only to parts with an action of
//! their own. Any other interactive element counts as having one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use objc2_application_services::AXError;
use objc2_core_foundation::{CFArray, CFRetained, CFString};

use super::ax::{self, Element};
use super::roles;
use crate::clickable::{self, Kind, Place, RawElement};
use crate::geom::ScreenRect;

/// Edges closer than this are the same: the window server and
/// accessibility round differently.
const SAME_EDGE: i32 = 2;
/// Deeper elements are left out, and the walk marked as cut short.
const MAX_DEPTH: usize = 200;
/// Sheets on sheets are looked for this deep: a save dialog's "Replace?" is
/// the second.
const MAX_SHEETS: usize = 4;
/// How far up from the element at a menu's centre its menu may be.
const MAX_MENU_CLIMB: usize = 8;
/// Menu windows are bigger than their menus by a margin, 75 points in
/// step 5's runs. A larger gap below the window's top isn't a margin.
const MAX_MENU_MARGIN: i32 = 100;
/// How well a frame must match a menu window to be its menu, from 0 to 1
/// ([`menu_match`]).
const MIN_MENU_MATCH: f64 = 0.5;

/// The attribute names, made once per thread.
#[derive(Debug)]
pub struct Names {
    pub role: CFRetained<CFString>,
    children: CFRetained<CFString>,
    visible_rows: CFRetained<CFString>,
    header: CFRetained<CFString>,
    visible_children: CFRetained<CFString>,
    parent: CFRetained<CFString>,
    windows: CFRetained<CFString>,
    menu_bar: CFRetained<CFString>,
    extras_menu_bar: CFRetained<CFString>,
    focused_app: CFRetained<CFString>,
    manual: CFRetained<CFString>,
    enhanced: CFRetained<CFString>,
    /// Role, subrole, position, size and enabled, in that order.
    own: CFRetained<CFArray<CFString>>,
    /// Position and size.
    frame: CFRetained<CFArray<CFString>>,
}

impl Default for Names {
    fn default() -> Self {
        let name = CFString::from_static_str;
        let own = ["AXRole", "AXSubrole", "AXPosition", "AXSize", "AXEnabled"].map(name);
        let frame = ["AXPosition", "AXSize"].map(name);
        Self {
            role: name("AXRole"),
            children: name("AXChildren"),
            visible_rows: name("AXVisibleRows"),
            header: name("AXHeader"),
            visible_children: name("AXVisibleChildren"),
            parent: name("AXParent"),
            windows: name("AXWindows"),
            menu_bar: name("AXMenuBar"),
            extras_menu_bar: name("AXExtrasMenuBar"),
            focused_app: name("AXFocusedApplication"),
            manual: name("AXManualAccessibility"),
            enhanced: name("AXEnhancedUserInterface"),
            own: CFArray::from_retained_objects(&own),
            frame: CFArray::from_retained_objects(&frame),
        }
    }
}

/// The limits of one walk. One that reaches them keeps what it found,
/// marked as cut short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_time: Duration,
    pub max_elements: usize,
}

/// Why a walk found nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkError {
    /// The app didn't answer within the messaging timeout.
    Timeout,
    /// The root is gone.
    Gone,
    /// The root isn't where the window is: another window of the app.
    Elsewhere,
    /// The window moved while it was walked.
    Moved,
    /// Stopped for something more urgent: a menu opened.
    Interrupted,
    Failed(i32),
}

impl From<AXError> for WalkError {
    fn from(e: AXError) -> Self {
        match e {
            AXError::CannotComplete => Self::Timeout,
            AXError::InvalidUIElement => Self::Gone,
            e => Self::Failed(ax::code(e)),
        }
    }
}

/// What one walk found.
#[derive(Clone, Debug, Default)]
pub struct Walked {
    /// Every element with an area inside what clips it, in walk order,
    /// with bounds clipped to that. A tiny clickable one has its label's
    /// box instead, where it can ([`clickable::grow_tiny`]).
    pub raw: Vec<RawElement>,
    /// Elements read, with an area or not.
    pub elements: usize,
    pub messages: u64,
    /// Elements that couldn't be read, usually because they had just gone.
    pub errors: usize,
    /// Stopped at a limit, so some of it is missing.
    pub truncated: bool,
    pub web_area: bool,
    /// The root's subrole, such as `AXStandardWindow`, for logs.
    pub subrole: Option<String>,
    /// The union of what was found, for the Dock, whose window covers the
    /// whole display.
    pub area: Option<ScreenRect>,
}

struct Node {
    role: String,
    subrole: Option<String>,
    rect: Option<ScreenRect>,
    enabled: bool,
}

fn read(e: &Element, names: &Names) -> Result<Node, AXError> {
    let values = ax::attributes(e, &names.own)?;
    let get = |i: usize| values.get(i);
    let role = get(0).and_then(|v| ax::as_string(&v));
    let Some(role) = role else {
        // An element without a role is one that is going away.
        return Err(AXError::InvalidUIElement);
    };
    let position = get(2);
    let size = get(3);
    Ok(Node {
        role,
        subrole: get(1).and_then(|v| ax::as_string(&v)),
        rect: ax::bounds(position.as_deref(), size.as_deref()),
        enabled: get(4).and_then(|v| ax::as_bool(&v)).unwrap_or(true),
    })
}

/// An element's bounds alone.
pub fn frame(e: &Element, names: &Names) -> Result<Option<ScreenRect>, AXError> {
    let values = ax::attributes(e, &names.frame)?;
    Ok(ax::bounds(
        values.get(0).as_deref(),
        values.get(1).as_deref(),
    ))
}

/// The children of an element that may be on screen: the app's own answer
/// for tables, outlines and lists, otherwise all of them. A table's column
/// headers aren't among its rows.
fn visible_children(e: &Element, role: &str, names: &Names) -> Result<Vec<Element>, AXError> {
    let own = match role {
        "AXTable" | "AXOutline" => ax::attribute(e, &names.visible_rows).ok(),
        "AXList" => ax::attribute(e, &names.visible_children).ok(),
        _ => None,
    };
    let mut own = own.map(|v| ax::as_elements(&v)).unwrap_or_default();
    if !own.is_empty() {
        if role != "AXList" {
            let header = ax::attribute(e, &names.header).ok();
            own.extend(header.and_then(ax::as_element));
        }
        return Ok(own);
    }
    match ax::attribute(e, &names.children) {
        Ok(v) => Ok(ax::as_elements(&v)),
        Err(AXError::CannotComplete) => Err(AXError::CannotComplete),
        Err(_) => Ok(Vec::new()),
    }
}

fn has_click_action(e: &Element) -> Result<bool, AXError> {
    match ax::actions(e) {
        Ok(actions) => Ok(actions
            .iter()
            .any(|a| roles::CLICK_ACTIONS.contains(&a.as_str()))),
        Err(AXError::CannotComplete) => Err(AXError::CannotComplete),
        Err(_) => Ok(false),
    }
}

/// Frames within [`SAME_EDGE`] on every side, as [`find_window`] matches
/// them.
pub(crate) fn same_rect(a: &ScreenRect, b: &ScreenRect) -> bool {
    (a.left - b.left).abs() <= SAME_EDGE
        && (a.top - b.top).abs() <= SAME_EDGE
        && (a.right - b.right).abs() <= SAME_EDGE
        && (a.bottom - b.bottom).abs() <= SAME_EDGE
}

/// Whether a window walked at `rect` is still as it was. An error if it
/// moved: some of what was found can already be where the window is now, and
/// compose would move that along with it a second time. It moves nothing in a
/// window whose size changed, which gives false, and the next listing asks for
/// another walk of it.
pub fn still_at(root: &Element, rect: &ScreenRect, names: &Names) -> Result<bool, WalkError> {
    match frame(root, names)? {
        Some(now) if same_rect(&now, rect) => Ok(true),
        Some(now) if !same_extent(&now, rect) => Ok(false),
        _ => Err(WalkError::Moved),
    }
}

/// Sizes that differ by no more than frames of the same place can.
fn same_extent(a: &ScreenRect, b: &ScreenRect) -> bool {
    (a.width() - b.width()).abs() <= i64::from(2 * SAME_EDGE)
        && (a.height() - b.height()).abs() <= i64::from(2 * SAME_EDGE)
}

fn union(a: Option<ScreenRect>, b: ScreenRect) -> ScreenRect {
    match a {
        None => b,
        Some(a) => ScreenRect::new(
            a.left.min(b.left),
            a.top.min(b.top),
            a.right.max(b.right),
            a.bottom.max(b.bottom),
        ),
    }
}

/// One element that a recorded walk read ([`walk_recorded`]), in walk
/// order: what a dump needs to say what a hint is on, and what holds and
/// clips it. Roles and frames only, never titles or text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub depth: usize,
    /// The visit of the element it is a child of, by index.
    pub parent: Option<usize>,
    pub role: String,
    pub subrole: Option<String>,
    /// Its own frame, as the app gives it.
    pub frame: Option<ScreenRect>,
    /// What clips it; `None` when nothing of its clip is left.
    pub clip: Option<ScreenRect>,
    /// What of its frame is inside that clip.
    pub shown: Option<ScreenRect>,
    pub enabled: bool,
    /// Whether it counts as having a click action, for an element with
    /// something in sight.
    pub action: Option<bool>,
    /// Its index in [`Walked::raw`], for an element with something in
    /// sight.
    pub raw: Option<usize>,
}

/// One stacked element: its depth, what clips it (`None`: nothing of its
/// clip is left), whether a row, cell or tab holds it, the nearest
/// element above it with an area, by its index in [`Walked::raw`], and in
/// a recorded walk, its parent's visit.
struct Pending {
    element: Element,
    depth: usize,
    clip: Option<ScreenRect>,
    held: bool,
    parent: Option<usize>,
    visit: Option<usize>,
}

/// What a walk does besides walking: when to stop early, and where to
/// record each element it reads.
struct Extra<'a> {
    stop: Option<&'a AtomicBool>,
    visits: Option<&'a mut Vec<Visit>>,
}

/// Walks what can be seen below `root`, inside `clip`. With `expect`, the
/// root must have those bounds: a window's root that is somewhere else is
/// another window of the app. `max_depth` 1 asks for the root's children
/// only, as for the front app's menus ([`Bar::depth`]). The walk ends
/// early once `stop` is set.
pub fn walk(
    root: &Element,
    clip: ScreenRect,
    expect: Option<ScreenRect>,
    max_depth: usize,
    limits: Limits,
    stop: Option<&AtomicBool>,
    names: &Names,
) -> Result<Walked, WalkError> {
    let extra = Extra { stop, visits: None };
    walk_with(root, clip, expect, max_depth, limits, names, extra)
}

/// [`walk`], recording every element it reads, for a dump of what the
/// hints are on. Never on the hotkey path.
pub fn walk_recorded(
    root: &Element,
    clip: ScreenRect,
    expect: Option<ScreenRect>,
    max_depth: usize,
    limits: Limits,
    names: &Names,
) -> Result<(Walked, Vec<Visit>), WalkError> {
    let mut visits = Vec::new();
    let extra = Extra {
        stop: None,
        visits: Some(&mut visits),
    };
    let walked = walk_with(root, clip, expect, max_depth, limits, names, extra)?;
    Ok((walked, visits))
}

fn walk_with(
    root: &Element,
    clip: ScreenRect,
    expect: Option<ScreenRect>,
    max_depth: usize,
    limits: Limits,
    names: &Names,
    mut extra: Extra<'_>,
) -> Result<Walked, WalkError> {
    let stop = extra.stop;
    let start = Instant::now();
    let messages = ax::messages();
    let mut out = Walked::default();
    let mut stack = vec![Pending {
        element: root.clone(),
        depth: 0,
        clip: Some(clip),
        held: false,
        parent: None,
        visit: None,
    }];
    let mut places: Vec<Place> = Vec::new();
    let max_depth = max_depth.min(MAX_DEPTH);
    while let Some(p) = stack.pop() {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Err(WalkError::Interrupted);
        }
        if start.elapsed() > limits.max_time || out.elements >= limits.max_elements {
            out.truncated = true;
            break;
        }
        let node = match read(&p.element, names) {
            Ok(node) => node,
            Err(e) if p.depth == 0 => return Err(e.into()),
            Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
            Err(_) => {
                out.errors += 1;
                continue;
            }
        };
        if p.depth == 0 {
            if let Some(expect) = expect
                && !node.rect.is_some_and(|r| same_rect(&r, &expect))
            {
                return Err(WalkError::Elsewhere);
            }
            out.subrole.clone_from(&node.subrole);
        }
        out.elements += 1;
        let kind = roles::kind(&node.role, node.subrole.as_deref());
        let shown = node.rect.zip(p.clip).and_then(|(r, c)| r.intersect(&c));
        let mut parent = p.parent;
        let mut action = None;
        if let Some(bounds) = shown {
            let asks = match kind.role() {
                Some(_) => p.held,
                None => !roles::never_acts(&node.role),
            };
            let has_action = if node.enabled && asks {
                has_click_action(&p.element).map_err(WalkError::from)?
            } else {
                kind.role().is_some()
            };
            action = Some(has_action);
            parent = Some(out.raw.len());
            out.raw.push(RawElement {
                bounds,
                kind,
                enabled: node.enabled,
                has_action,
            });
            places.push(Place {
                parent: p.parent,
                tiny: node.rect.is_some_and(|r| clickable::is_tiny(&r, 1.0)),
                cuts: roles::clips(&node.role),
            });
            if p.depth > 0 {
                out.area = Some(union(out.area, bounds));
            }
        }
        if kind == Kind::Document {
            out.web_area = true;
        }
        let visit = extra.visits.as_deref_mut().map(|visits| {
            visits.push(Visit {
                depth: p.depth,
                parent: p.visit,
                role: node.role.clone(),
                subrole: node.subrole.clone(),
                frame: node.rect,
                clip: p.clip,
                shown,
                enabled: node.enabled,
                action,
                raw: shown.map(|_| out.raw.len() - 1),
            });
            visits.len() - 1
        });
        // An element with an area and nothing of it in sight hides its
        // children too. One without an area may be a plain group.
        let below = if node.rect.is_some() && shown.is_none() {
            None
        } else if roles::clips(&node.role) {
            shown
        } else {
            p.clip
        };
        if below.is_none() || roles::is_leaf(&node.role) {
            continue;
        }
        if p.depth >= max_depth {
            if p.depth >= MAX_DEPTH {
                out.truncated = true;
            }
            continue;
        }
        let children = visible_children(&p.element, &node.role, names).map_err(WalkError::from)?;
        let held = p.held || roles::holds_parts(kind);
        stack.extend(children.into_iter().rev().map(|element| Pending {
            element,
            depth: p.depth + 1,
            clip: below,
            held,
            parent,
            visit,
        }));
    }
    clickable::grow_tiny(&mut out.raw, &places, clip);
    out.messages = ax::messages() - messages;
    Ok(out)
}

/// The window of `pid` with bounds `rect` that is the `nth` (from 0) of
/// its windows with those bounds: process, bounds and order (D-030). Where
/// none of its `AXWindows` is, the window may be a sheet, such as Photos'
/// export dialog, or a popover: a window of its own to the window server,
/// but to accessibility only a child of the window it is on, or of the
/// element it points at.
pub fn find_window(
    pid: i32,
    rect: ScreenRect,
    nth: usize,
    names: &Names,
) -> Result<Element, WalkError> {
    let app = ax::application(pid);
    let windows = ax::attribute(&app, &names.windows)?;
    let mut like = 0;
    let mut under = Vec::new();
    for w in ax::as_elements(&windows) {
        match frame(&w, names) {
            Ok(Some(r)) if same_rect(&r, &rect) => {
                if like == nth {
                    return Ok(w);
                }
                like += 1;
                under.push(w);
            }
            // A sheet is over the window it is on.
            Ok(Some(r)) if r.overlaps(&rect) => under.push(w),
            Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
            _ => {}
        }
    }
    let mut skip = nth - like;
    for w in &under {
        let found = nth_sheet(w, &rect, &mut skip, MAX_SHEETS, &|e| sheets(e, names))?;
        if let Some(sheet) = found {
            return Ok(sheet);
        }
    }
    popover_at(&app, &rect, names)?.ok_or(WalkError::Gone)
}

/// The popover with bounds `rect`. The element it points at can be anywhere
/// in its window's tree, so it is found from inside: from the element at its
/// centre, up.
fn popover_at(
    app: &Element,
    rect: &ScreenRect,
    names: &Names,
) -> Result<Option<Element>, WalkError> {
    let (x, y) = rect.center();
    let mut at = ax::at_position(app, x as f32, y as f32);
    for _ in 0..MAX_DEPTH {
        let e = match at {
            Ok(e) => e,
            Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
            Err(_) => return Ok(None),
        };
        let node = match read(&e, names) {
            Ok(node) => node,
            Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
            Err(_) => return Ok(None),
        };
        match node.role.as_str() {
            "AXPopover" if node.rect.is_some_and(|r| same_rect(&r, rect)) => return Ok(Some(e)),
            "AXWindow" => return Ok(None),
            _ => {}
        }
        at = ax::attribute(&e, &names.parent)
            .and_then(|v| ax::as_element(v).ok_or(AXError::NoValue));
    }
    Ok(None)
}

/// The sheets on a window or on another sheet, with their frames.
fn sheets(e: &Element, names: &Names) -> Result<Vec<(Element, Option<ScreenRect>)>, WalkError> {
    let children = match ax::attribute(e, &names.children) {
        Ok(v) => ax::as_elements(&v),
        Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
        Err(_) => return Ok(Vec::new()),
    };
    let mut out = Vec::new();
    for c in children {
        match read(&c, names) {
            Ok(node) if node.role == "AXSheet" => out.push((c, node.rect)),
            Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
            _ => {}
        }
    }
    Ok(out)
}

/// The sheet with bounds `rect` on `parent`, or on one of its sheets, after
/// `skip` others with those bounds, counted down here. A sheet's own sheets
/// come before it, as they do on screen.
fn nth_sheet<E>(
    parent: &E,
    rect: &ScreenRect,
    skip: &mut usize,
    depth: usize,
    sheets: &impl Fn(&E) -> Result<Vec<(E, Option<ScreenRect>)>, WalkError>,
) -> Result<Option<E>, WalkError> {
    if depth == 0 {
        return Ok(None);
    }
    for (sheet, frame) in sheets(parent)? {
        if let Some(found) = nth_sheet(&sheet, rect, skip, depth - 1, sheets)? {
            return Ok(Some(found));
        }
        if frame.is_some_and(|f| same_rect(&f, rect)) {
            if *skip == 0 {
                return Ok(Some(sheet));
            }
            *skip -= 1;
        }
    }
    Ok(None)
}

/// The window less a margin on every side, if anything is left.
fn inside(window: &ScreenRect, margin: i32) -> Option<ScreenRect> {
    let r = ScreenRect::new(
        window.left + margin,
        window.top + margin,
        window.right - margin,
        window.bottom - margin,
    );
    (!r.is_empty()).then_some(r)
}

/// How well a menu's frame matches the menu window at `window`, from 0 to
/// 1: how much of the smaller of the frame and the window less its margin
/// the two share. The margin is how far the frame's top is below the
/// window's, the same 75 points in every menu seen. Sliding along the menu
/// bar can leave a menu in a window of another menu's size and place: one
/// filled part of a bigger window, and a long one reached far past a
/// smaller window, covering all of it.
fn menu_match(frame: &ScreenRect, window: &ScreenRect) -> f64 {
    let margin = frame.top - window.top;
    if !(0..=MAX_MENU_MARGIN).contains(&margin) {
        return 0.0;
    }
    let Some((overlap, inner)) = inside(window, margin).and_then(|inner| {
        let both = frame.intersect(&inner)?;
        Some((both.area(), inner.area()))
    }) else {
        return 0.0;
    };
    let smaller = frame.area().min(inner);
    if smaller <= 0 {
        return 0.0;
    }
    overlap as f64 / smaller as f64
}

/// What of a menu's window shows the menu: where its frame and the window
/// less its margin overlap. A menu's frame can reach past its window, as a
/// long one does after sliding along the menu bar. Without a frame that
/// matches, the whole window.
pub fn menu_area(window: ScreenRect, frame: Option<ScreenRect>) -> ScreenRect {
    frame
        .and_then(|f| {
            let margin = f.top - window.top;
            if !(0..=MAX_MENU_MARGIN).contains(&margin) {
                return None;
            }
            f.intersect(&inside(&window, margin)?)
        })
        .unwrap_or(window)
}

/// How an open menu's element was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuFound {
    /// `AXMenuOpened` named it.
    Notice,
    /// At the window's centre, among the app's own windows.
    Position,
    /// At the window's centre, another app's: MenuBarAgent shows the
    /// status items' menus.
    Elsewhere,
    /// Among the app's windows, filling the menu window: Control Center's
    /// menus answer no hit test.
    Window,
}

impl MenuFound {
    pub fn name(self) -> &'static str {
        match self {
            Self::Notice => "notice",
            Self::Position => "position",
            Self::Elsewhere => "elsewhere",
            Self::Window => "window",
        }
    }
}

/// The best match so far for a menu window: how well, the menu, how it was
/// found and its frame.
type Candidate = (f64, Element, MenuFound, ScreenRect);

/// Weighs one menu against the window at `rect`, keeping it if it matches
/// best so far. True if it fills the window as a settled menu does, when
/// looking further is pointless.
fn weigh(
    menu: Element,
    how: MenuFound,
    rect: &ScreenRect,
    best: &mut Option<Candidate>,
    names: &Names,
) -> Result<bool, WalkError> {
    let f = match frame(&menu, names) {
        Ok(Some(f)) => f,
        Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
        _ => return Ok(false),
    };
    let score = menu_match(&f, rect);
    if score < MIN_MENU_MATCH {
        tracing::debug!(
            how = how.name(),
            score = format!("{score:.2}"),
            left = f.left - rect.left,
            top = f.top - rect.top,
            right = f.right - rect.right,
            bottom = f.bottom - rect.bottom,
            "a menu doesn't match its window"
        );
        return Ok(false);
    }
    if best.as_ref().is_none_or(|b| score > b.0) {
        *best = Some((score, menu, how, f));
    }
    Ok(score > 0.95)
}

/// Whether a menu walked in a window at `walked` still shows in that window
/// at `now`: the window kept its top left corner. Sliding along the menu
/// bar moves it to another menu's place; a menu that only grows, as
/// Chrome's View menu did by 44 points 160–620 ms after it showed in step
/// 5's runs, as an item's text changed, is the same menu.
pub fn same_menu(walked: &ScreenRect, now: &ScreenRect) -> bool {
    (walked.left, walked.top) == (now.left, now.top)
}

/// The open menu in the window at `rect`, with its frame: of the menu
/// holding the element at the window's centre (among the app's own windows,
/// else whatever app's it is, never ours: the hints' overlay is in front
/// while they show) and the menus that `AXMenuOpened` named, the one that
/// matches the window best ([`menu_match`]). The one at the centre is
/// what shows, so it wins a tie: a closed menu's element stays.
pub fn find_menu(
    pid: i32,
    rect: ScreenRect,
    opened: &[Element],
    names: &Names,
) -> Result<(Element, MenuFound, Option<ScreenRect>), WalkError> {
    let mut best = None;
    let found = |best: Option<Candidate>| {
        best.map(|(_, menu, how, f)| (menu, how, Some(f)))
            .ok_or(WalkError::Gone)
    };
    let me = i32::try_from(std::process::id()).ok();
    for (within, how) in [
        (ax::application(pid), MenuFound::Position),
        (ax::system_wide(), MenuFound::Elsewhere),
    ] {
        match menu_at_centre(&within, how, rect, names) {
            Ok(Some(menu)) if ax::pid(&menu) != me => {
                if weigh(menu, how, &rect, &mut best, names)? {
                    return found(best);
                }
                break;
            }
            Err(WalkError::Timeout) => return Err(WalkError::Timeout),
            _ => {}
        }
    }
    for menu in opened {
        if weigh(menu.clone(), MenuFound::Notice, &rect, &mut best, names)? {
            return found(best);
        }
    }
    if best.is_none() {
        best = filling_window(pid, &rect, names)?;
    }
    found(best)
}

/// Among the app's windows, then its children, the one that fills the
/// menu window at `rect` ([`fills`]). Control Center's app element doesn't
/// answer a hit test (`kAXErrorNotImplemented` in step 5's runs), and the
/// system's finds what is under its menus. Only a close fit counts: an
/// app's big window under its own menu overlaps it all.
fn filling_window(
    pid: i32,
    rect: &ScreenRect,
    names: &Names,
) -> Result<Option<Candidate>, WalkError> {
    let app = ax::application(pid);
    for (list, attribute) in [("windows", &names.windows), ("children", &names.children)] {
        let elements = match ax::attribute(&app, attribute) {
            Ok(v) => ax::as_elements(&v),
            Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
            Err(_) => Vec::new(),
        };
        for e in elements {
            let node = match read(&e, names) {
                Ok(node) => node,
                Err(AXError::CannotComplete) => return Err(WalkError::Timeout),
                Err(_) => continue,
            };
            let Some(f) = node.rect else {
                continue;
            };
            if fills(&f, rect) {
                return Ok(Some((1.0, e, MenuFound::Window, f)));
            }
            tracing::debug!(
                list,
                role = %node.role,
                subrole = node.subrole.as_deref().unwrap_or(""),
                left = f.left - rect.left,
                top = f.top - rect.top,
                right = f.right - rect.right,
                bottom = f.bottom - rect.bottom,
                "an app's window doesn't fill its menu window"
            );
        }
    }
    Ok(None)
}

/// Whether `frame` is the window at `rect`, or the window less the same
/// margin on every side, give or take [`SAME_EDGE`].
fn fills(frame: &ScreenRect, rect: &ScreenRect) -> bool {
    let margin = frame.top - rect.top;
    (-SAME_EDGE..=MAX_MENU_MARGIN).contains(&margin)
        && inside(rect, margin.max(0)).is_some_and(|inner| same_rect(frame, &inner))
}

/// The menu holding the element at the centre of the window at `rect`, as
/// `within`, an app's element or the system-wide one, hit-tests it.
fn menu_at_centre(
    within: &Element,
    how: MenuFound,
    rect: ScreenRect,
    names: &Names,
) -> Result<Option<Element>, WalkError> {
    let (x, y) = rect.center();
    let mut e = match ax::at_position(within, x as f32, y as f32) {
        Ok(e) => e,
        Err(error) => {
            tracing::debug!(
                how = how.name(),
                ?error,
                "nothing at a menu window's centre"
            );
            return Err(error.into());
        }
    };
    let mut roles = Vec::new();
    for _ in 0..MAX_MENU_CLIMB {
        let role = ax::attribute(&e, &names.role)?;
        let role = ax::as_string(&role);
        if role.as_deref() == Some("AXMenu") {
            return Ok(Some(e));
        }
        roles.push(role.unwrap_or_default());
        let Some(parent) = ax::as_element(ax::attribute(&e, &names.parent)?) else {
            break;
        };
        e = parent;
    }
    tracing::debug!(
        how = how.name(),
        roles = %roles.join(" < "),
        "no menu at a menu window's centre"
    );
    Ok(None)
}

/// The app whose menus are in the menu bar. It may have no window in
/// front, as Finder when the desktop is clicked.
pub fn focused_app(names: &Names) -> Option<i32> {
    let app = ax::attribute(&ax::system_wide(), &names.focused_app).ok()?;
    ax::pid(&*ax::as_element(app)?)
}

/// The front app's menu bar, if it has one.
pub fn menu_bar(pid: i32, names: &Names) -> Result<Option<Element>, WalkError> {
    bar(pid, &names.menu_bar)
}

/// One of an app's bars, or `None` if the app says it has none. Any other
/// error doesn't tell.
fn bar(pid: i32, attribute: &CFString) -> Result<Option<Element>, WalkError> {
    match ax::attribute(&ax::application(pid), attribute) {
        Ok(bar) => Ok(ax::as_element(bar)),
        Err(AXError::NoValue | AXError::AttributeUnsupported | AXError::NotImplemented) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The status items the `live` example's drill knows, by what their
/// identifier, description or title holds, in lower case, in English or
/// Danish: each opens a menu when clicked.
const KNOWN_STATUS: [(&str, &[&str]); 3] = [
    ("wifi", &["wifi", "wi-fi", "wi\u{2011}fi"]),
    ("bluetooth", &["bluetooth"]),
    ("battery", &["batter"]),
];

/// The frames of an element's children, such as a menu bar's titles. For
/// the `live` example's drill.
pub fn children_frames(e: &Element, names: &Names) -> Vec<ScreenRect> {
    let Ok(children) = ax::attribute(e, &names.children) else {
        return Vec::new();
    };
    ax::as_elements(&children)
        .iter()
        .filter_map(|c| frame(c, names).ok().flatten())
        .collect()
}

/// The text attributes a status item may say what it is with.
const STATUS_TEXTS: [&str; 6] = [
    "AXIdentifier",
    "AXDescription",
    "AXTitle",
    "AXHelp",
    "AXValue",
    "AXRoleDescription",
];
/// How deep a status item's own element may be in its bar: MenuBarAgent's
/// (Wi-Fi, battery, the clock, Control Center) are each in a SwiftUI group
/// (`AXGroup`, subrole `AXHostingView`), at depth 2 on macOS 27.2 (D-076).
pub const STATUS_DEPTH: usize = 3;

/// One of the bars the menu bar's walk reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bar {
    /// The front app's menus: their titles only, since below a title is a
    /// menu that isn't open.
    Menus,
    /// An app's status items.
    Status,
}

impl Bar {
    /// How deep [`walk`] goes in it. A status item bar is walked down to
    /// [`STATUS_DEPTH`], so that MenuBarAgent's items are reached inside
    /// their groups. A status item is a leaf (`AXMenuBarItem`), so the walk
    /// goes no further below one, and a bar whose items are its children,
    /// as other apps' are, is walked as at depth 1 (D-076).
    pub fn depth(self) -> usize {
        match self {
            Self::Menus => 1,
            Self::Status => STATUS_DEPTH,
        }
    }
}

/// What a status item bar's elements say about themselves, without what
/// they say: per element, indented by depth, its role, subrole, frame and
/// the length of each text attribute it has. For the `live` example's
/// scan.
pub fn status_shapes(bar: &Element, names: &Names) -> Vec<String> {
    let mut out = Vec::new();
    shapes(bar, 0, names, &mut out);
    out
}

fn shapes(e: &Element, depth: usize, names: &Names, out: &mut Vec<String>) {
    if depth >= STATUS_DEPTH {
        return;
    }
    let Ok(children) = ax::attribute(e, &names.children) else {
        return;
    };
    for c in ax::as_elements(&children) {
        let node = read(&c, names).ok();
        let lengths: Vec<String> = STATUS_TEXTS
            .iter()
            .filter_map(|t| {
                let v = ax::attribute(&c, &CFString::from_static_str(t)).ok()?;
                let n = ax::as_string(&v)?.chars().count();
                Some(format!("{}:{n}", t.trim_start_matches("AX")))
            })
            .collect();
        let frame = node.as_ref().and_then(|n| n.rect).map_or("-".into(), |r| {
            format!("{},{} {}x{}", r.left, r.top, r.width(), r.height())
        });
        out.push(format!(
            "{}{}/{} {frame} {}",
            "  ".repeat(depth),
            node.as_ref().map_or("?", |n| n.role.as_str()),
            node.as_ref()
                .and_then(|n| n.subrole.as_deref())
                .unwrap_or("-"),
            lengths.join(" ")
        ));
        shapes(&c, depth + 1, names, out);
    }
}

/// The frames of a status item bar's items, each with which of
/// [`KNOWN_STATUS`] it is, if any: its elements that aren't groups, down to
/// [`STATUS_DEPTH`]. Their text is read only to tell, never kept. For the
/// `live` example's drill.
pub fn status_items(bar: &Element, names: &Names) -> Vec<(Option<&'static str>, ScreenRect)> {
    let mut out = Vec::new();
    items(bar, 0, names, &mut out);
    out
}

fn items(
    e: &Element,
    depth: usize,
    names: &Names,
    out: &mut Vec<(Option<&'static str>, ScreenRect)>,
) {
    if depth >= STATUS_DEPTH {
        return;
    }
    let Ok(children) = ax::attribute(e, &names.children) else {
        return;
    };
    for c in ax::as_elements(&children) {
        let Ok(node) = read(&c, names) else {
            continue;
        };
        if node.role == "AXGroup" {
            items(&c, depth + 1, names, out);
            continue;
        }
        let Some(f) = node.rect else {
            continue;
        };
        let said: Vec<String> = STATUS_TEXTS
            .iter()
            .filter_map(|t| ax::attribute(&c, &CFString::from_static_str(t)).ok())
            .filter_map(|v| ax::as_string(&v))
            .map(|s| s.to_lowercase())
            .collect();
        let kind = KNOWN_STATUS
            .iter()
            .find(|(_, needles)| said.iter().any(|s| needles.iter().any(|n| s.contains(n))))
            .map(|(kind, _)| *kind);
        out.push((kind, f));
    }
}

/// An app's status items, if it has any.
pub fn extras_menu_bar(pid: i32, names: &Names) -> Result<Option<Element>, WalkError> {
    bar(pid, &names.extras_menu_bar)
}

/// What switching an app's tree on did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Woke {
    /// `AXManualAccessibility`, or `AXEnhancedUserInterface` where that
    /// isn't supported.
    pub enhanced: bool,
    /// The error code: `AXEnhancedUserInterface` reports -25208 even when
    /// it works, so its effect shows in the element count only.
    pub status: i32,
}

/// Switches an app's tree on (D-030), never back off.
pub fn wake(pid: i32, names: &Names) -> Woke {
    let app = ax::application(pid);
    let status = ax::set_bool(&app, &names.manual, true);
    if status != AXError::AttributeUnsupported {
        return Woke {
            enhanced: false,
            status: ax::code(status),
        };
    }
    Woke {
        enhanced: true,
        status: ax::code(ax::set_bool(&app, &names.enhanced, true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sheets by number, each on the window or sheet given with it.
    fn find(
        sheets: &[(u32, u32, ScreenRect)],
        rect: ScreenRect,
        skip: usize,
    ) -> (Option<u32>, usize) {
        let mut skip = skip;
        let on = |parent: &u32| {
            let on_it = sheets.iter().filter(|(_, on, _)| on == parent);
            Ok(on_it.map(|&(id, _, frame)| (id, Some(frame))).collect())
        };
        let found = nth_sheet(&0, &rect, &mut skip, MAX_SHEETS, &on);
        (found.unwrap_or_default(), skip)
    }

    /// Photos' export dialog on 2026-12-15, with a sheet of its own.
    #[test]
    fn a_sheet_is_found_by_its_bounds_on_its_window_or_on_another_sheet() {
        let export = ScreenRect::new(3574, 916, 4123, 1360);
        let replace = ScreenRect::new(3720, 1000, 3980, 1140);
        let sheets = [(1, 0, export), (2, 1, replace)];
        assert_eq!(find(&sheets, export, 0).0, Some(1));
        assert_eq!(find(&sheets, replace, 0).0, Some(2));
        // The window server and accessibility round differently.
        assert_eq!(find(&sheets, export.offset(1, -2), 0).0, Some(1));
        // Still sliding in: not there yet.
        assert_eq!(find(&sheets, export.offset(0, -30), 0).0, None);
        assert_eq!(find(&[], export, 0).0, None);
    }

    #[test]
    fn sheets_with_the_same_bounds_go_front_to_back() {
        let rect = ScreenRect::new(100, 100, 500, 400);
        // Two on the window, the first with one as large on it.
        let sheets = [(1, 0, rect), (2, 1, rect), (3, 0, rect)];
        let nth = |n| find(&sheets, rect, n);
        assert_eq!(nth(0).0, Some(2), "a sheet's own sheet is in front of it");
        assert_eq!(nth(1).0, Some(1));
        assert_eq!(nth(2).0, Some(3));
        // Past the last: the rest is left for the next window's sheets.
        assert_eq!(nth(4), (None, 1));
    }

    #[test]
    fn sheets_on_themselves_end() {
        let rect = ScreenRect::new(100, 100, 500, 400);
        assert_eq!(find(&[(0, 0, rect)], rect.offset(50, 0), 0).0, None);
    }

    #[test]
    fn menus_match_windows_by_overlap_below_the_margin() {
        // History, settled: 75 points inside its window on every side.
        let window = ScreenRect::new(222, -44, 882, 893);
        let history = ScreenRect::new(297, 31, 807, 818);
        assert!(menu_match(&history, &window) > 0.99);
        // History left in a bigger window placed for another menu.
        let wide = ScreenRect::new(293, -44, 1132, 1266);
        assert!(menu_match(&history, &wide) >= MIN_MENU_MATCH);
        // A long menu in History's window, reaching past its bottom.
        let long = ScreenRect::new(364, 31, 874, 1598);
        assert!(menu_match(&long, &window) >= MIN_MENU_MATCH);
        // A long menu covering all of a smaller window.
        let covering = ScreenRect::new(207, 31, 1025, 2227);
        assert!(menu_match(&covering, &window) > 0.99);
        // No margin at the top, or a menu beside the window.
        assert_eq!(menu_match(&history.offset(0, -80), &window), 0.0);
        assert_eq!(menu_match(&history.offset(700, 0), &window), 0.0);
    }

    #[test]
    fn only_a_close_fit_fills_a_menu_window() {
        let window = ScreenRect::new(222, -44, 882, 893);
        assert!(fills(&window, &window));
        assert!(fills(&ScreenRect::new(297, 31, 807, 818), &window));
        assert!(fills(&ScreenRect::new(298, 32, 806, 817), &window));
        // A browser window under the menu, overlapping all of it.
        assert!(!fills(&ScreenRect::new(0, 33, 1800, 1100), &window));
        // A long menu reaching past its window.
        assert!(!fills(&ScreenRect::new(297, 31, 807, 1598), &window));
    }

    #[test]
    fn a_menu_that_grows_is_the_same_and_one_that_moves_is_not() {
        let window = ScreenRect::new(222, -44, 882, 893);
        let wider = ScreenRect::new(222, -44, 926, 893);
        assert!(same_menu(&window, &wider));
        // Slid along the menu bar to the next menu.
        let next = ScreenRect::new(293, -44, 1088, 1266);
        assert!(!same_menu(&window, &next));
    }

    #[test]
    fn a_menu_shows_where_its_frame_and_window_overlap() {
        let window = ScreenRect::new(222, -44, 882, 893);
        let long = ScreenRect::new(364, 31, 874, 1598);
        assert_eq!(
            menu_area(window, Some(long)),
            ScreenRect::new(364, 31, 807, 818)
        );
        let history = ScreenRect::new(297, 31, 807, 818);
        assert_eq!(menu_area(window, Some(history)), history);
        assert_eq!(menu_area(window, None), window);
        assert_eq!(menu_area(window, Some(history.offset(0, -80))), window);
    }

    #[test]
    fn status_item_bars_are_walked_to_where_menubaragents_items_are() {
        // MenuBarAgent's items are each in a SwiftUI group, at depth 2.
        assert!(Bar::Status.depth() >= 2);
        assert_eq!(Bar::Status.depth(), STATUS_DEPTH);
        // A status item is a leaf: the walk doesn't go into its menu, as
        // FluidVoice's and Amphetamine's items have one below them.
        assert!(roles::is_leaf("AXMenuBarItem"));
        assert!(!roles::is_leaf("AXGroup"));
    }

    #[test]
    fn the_front_apps_menus_are_walked_to_their_titles_only() {
        assert_eq!(Bar::Menus.depth(), 1);
    }

    #[test]
    fn errors_say_what_the_worker_does_next() {
        assert_eq!(WalkError::from(AXError::CannotComplete), WalkError::Timeout);
        assert_eq!(WalkError::from(AXError::InvalidUIElement), WalkError::Gone);
        assert!(matches!(
            WalkError::from(AXError::APIDisabled),
            WalkError::Failed(_)
        ));
    }
}
