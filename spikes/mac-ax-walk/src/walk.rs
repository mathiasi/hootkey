// SPDX-License-Identifier: GPL-3.0-or-later
//! Walking windows in every variant, and what else M1's provider does with
//! the result: occlusion, one thread per app, and what is outside windows.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use hootkey_a11y::geom::ScreenRect;
use objc2_application_services::AXError;
use objc2_core_foundation::{CFArray, CFRetained, CFString};

use crate::ax::{self, Element};
use crate::desk::{self, Window};
use crate::stats::{Log, max, p50, pct, quoted};

/// Roles that get a hint whatever their actions, as M1's control types do.
const INTERACTIVE: &[&str] = &[
    "AXButton",
    "AXCell",
    "AXCheckBox",
    "AXColorWell",
    "AXComboBox",
    "AXDisclosureTriangle",
    "AXDockItem",
    "AXIncrementor",
    "AXLink",
    "AXMenuBarItem",
    "AXMenuButton",
    "AXMenuItem",
    "AXPopUpButton",
    "AXRadioButton",
    "AXRow",
    "AXSlider",
    "AXSwitch",
    "AXTextArea",
    "AXTextField",
];

/// Actions that make an element of any other role clickable. Not
/// `AXShowMenu` and `AXScrollToVisible`: Chromium gives them to everything.
const CLICK_ACTIONS: &[&str] = &["AXConfirm", "AXOpen", "AXPick", "AXPress"];

/// Roles whose children the visible walk doesn't ask for.
const LEAVES: &[&str] = &[
    "AXImage",
    "AXScrollBar",
    "AXSplitter",
    "AXStaticText",
    "AXValueIndicator",
];

/// Roles that cut off what is outside them.
const CLIPS: &[&str] = &["AXScrollArea", "AXWebArea", "AXWindow"];

/// Edges closer than this are the same: the two sides round differently.
const SAME_EDGE: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// One attribute per message.
    Single,
    /// All attributes of an element in one message.
    Multi,
    /// The same, and the actions of elements whose role says nothing.
    Actions,
    /// Only what can be on screen; two messages per element.
    Visible,
}

impl Variant {
    const ALL: [Self; 4] = [Self::Single, Self::Multi, Self::Actions, Self::Visible];

    fn name(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multi => "multi",
            Self::Actions => "actions",
            Self::Visible => "visible",
        }
    }
}

struct Names {
    role: CFRetained<CFString>,
    position: CFRetained<CFString>,
    size: CFRetained<CFString>,
    enabled: CFRetained<CFString>,
    children: CFRetained<CFString>,
    visible_rows: CFRetained<CFString>,
    header: CFRetained<CFString>,
    visible_children: CFRetained<CFString>,
    /// Role, position, size and enabled, in that order.
    own: CFRetained<CFArray<CFString>>,
    /// The same, then children.
    all: CFRetained<CFArray<CFString>>,
}

impl Names {
    fn new() -> Self {
        let name = CFString::from_static_str;
        let own = ["AXRole", "AXPosition", "AXSize", "AXEnabled"].map(name);
        let all = ["AXRole", "AXPosition", "AXSize", "AXEnabled", "AXChildren"].map(name);
        Self {
            role: name("AXRole"),
            position: name("AXPosition"),
            size: name("AXSize"),
            enabled: name("AXEnabled"),
            children: name("AXChildren"),
            visible_rows: name("AXVisibleRows"),
            header: name("AXHeader"),
            visible_children: name("AXVisibleChildren"),
            own: CFArray::from_retained_objects(&own),
            all: CFArray::from_retained_objects(&all),
        }
    }
}

struct Node {
    role: String,
    rect: Option<ScreenRect>,
    enabled: bool,
    /// Empty in the visible walk, which asks for them separately.
    children: Vec<Element>,
}

fn read(e: &Element, variant: Variant, names: &Names) -> Result<Node, AXError> {
    if variant == Variant::Single {
        let role = ax::attribute(e, &names.role)?;
        let position = ax::attribute(e, &names.position).ok();
        let size = ax::attribute(e, &names.size).ok();
        let enabled = ax::attribute(e, &names.enabled).ok();
        let children = ax::attribute(e, &names.children).ok();
        let position = position.and_then(|v| ax::as_point(&v));
        let size = size.and_then(|v| ax::as_size(&v));
        return Ok(Node {
            role: ax::as_string(&role).unwrap_or_default(),
            rect: position.zip(size).map(|(p, s)| ax::rect(p, s)),
            enabled: enabled.and_then(|v| ax::as_bool(&v)).unwrap_or(true),
            children: children.map(|v| ax::as_elements(&v)).unwrap_or_default(),
        });
    }
    let wanted = if variant == Variant::Visible {
        &names.own
    } else {
        &names.all
    };
    let values = ax::attributes(e, wanted)?;
    let position = values.get(1).and_then(|v| ax::as_point(&v));
    let size = values.get(2).and_then(|v| ax::as_size(&v));
    Ok(Node {
        role: values
            .get(0)
            .and_then(|v| ax::as_string(&v))
            .unwrap_or_default(),
        rect: position.zip(size).map(|(p, s)| ax::rect(p, s)),
        enabled: values.get(3).and_then(|v| ax::as_bool(&v)).unwrap_or(true),
        children: values
            .get(4)
            .map(|v| ax::as_elements(&v))
            .unwrap_or_default(),
    })
}

/// The children of an element that may be on screen: the app's own answer
/// for tables, outlines and lists, otherwise all of them. A table's column
/// headers aren't among its rows.
fn visible_children(e: &Element, role: &str, names: &Names) -> Vec<Element> {
    let own = match role {
        "AXTable" | "AXOutline" => ax::attribute(e, &names.visible_rows).ok(),
        "AXList" => ax::attribute(e, &names.visible_children).ok(),
        _ => None,
    };
    let mut own = own.map(|v| ax::as_elements(&v)).unwrap_or_default();
    if !own.is_empty() {
        if role != "AXList" {
            let header = ax::attribute(e, &names.header).ok();
            own.extend(header.and_then(|v| v.downcast().ok()));
        }
        return own;
    }
    ax::attribute(e, &names.children)
        .map(|v| ax::as_elements(&v))
        .unwrap_or_default()
}

/// One clickable element.
#[derive(Clone, Debug)]
pub struct Item {
    pub role: String,
    /// What of it is inside the window, or inside what scrolls it.
    pub shown: ScreenRect,
    /// All of it.
    raw: ScreenRect,
    /// Scrolled out of sight: outside every area that clips it.
    scrolled_off: bool,
    /// Inside an element whose children the visible walk doesn't ask for.
    under_leaf: bool,
}

#[derive(Debug, Default)]
pub struct Walk {
    pub ms: f64,
    pub calls: u64,
    pub elements: usize,
    /// Enabled, inside the window, and clickable by role.
    pub items: Vec<Item>,
    /// The rest with an area inside the window: text, images, groups.
    others: Vec<Item>,
    /// Clickable only by their actions.
    by_action: usize,
    errors: usize,
    /// Stopped at a limit, so the counts are too low.
    truncated: bool,
    /// Every process that answered.
    pids: BTreeSet<i32>,
    /// Elements per role, and how many of them only actions made clickable.
    roles: BTreeMap<String, [usize; 2]>,
    web_areas: Vec<Element>,
}

impl Walk {
    /// Chromium and Electron show their pages only once their tree is on.
    pub fn has_web_area(&self) -> bool {
        !self.web_areas.is_empty()
    }
}

/// No walk may take longer, or find more elements.
const MAX_TIME: Duration = Duration::from_secs(10);
const MAX_ELEMENTS: usize = 30_000;
const MAX_DEPTH: usize = 200;

pub fn walk(root: &Element, window: ScreenRect, variant: Variant) -> Walk {
    let names = Names::new();
    let start = Instant::now();
    let calls = ax::calls();
    let mut out = Walk::default();
    // What clips an element (none: nothing of its clip is left), and whether
    // it is inside a leaf.
    let mut stack = vec![(root.clone(), 0usize, Some(window), false)];
    while let Some((e, depth, clip, leaf)) = stack.pop() {
        if start.elapsed() > MAX_TIME || out.elements >= MAX_ELEMENTS || depth > MAX_DEPTH {
            out.truncated = true;
            if depth > MAX_DEPTH {
                continue;
            }
            break;
        }
        let Ok(node) = read(&e, variant, &names) else {
            out.errors += 1;
            continue;
        };
        out.elements += 1;
        if let Some(pid) = ax::pid(&e) {
            out.pids.insert(pid);
        }
        let visible = variant == Variant::Visible;
        let raw = node.rect.filter(|r| r.width() > 0 && r.height() > 0);
        let clipped = raw.zip(clip).and_then(|(r, c)| r.intersect(&c));
        // Only the visible walk drops what is scrolled off.
        let inside = if visible {
            clipped
        } else {
            raw.and_then(|r| r.intersect(&window))
        };
        let count = out.roles.entry(node.role.clone()).or_default();
        count[0] += 1;
        if let (Some(raw), Some(shown)) = (raw, inside) {
            let item = Item {
                role: node.role.clone(),
                shown,
                raw,
                scrolled_off: clipped.is_none(),
                under_leaf: leaf,
            };
            if node.enabled && INTERACTIVE.contains(&node.role.as_str()) {
                out.items.push(item);
            } else {
                out.others.push(item);
                if node.enabled
                    && variant == Variant::Actions
                    && ax::actions(&e)
                        .iter()
                        .any(|a| CLICK_ACTIONS.contains(&a.as_str()))
                {
                    count[1] += 1;
                    out.by_action += 1;
                }
            }
        }
        let is_leaf = LEAVES.contains(&node.role.as_str());
        // An element with an area and nothing of it inside hides its
        // children too. One without an area may be a plain group.
        let below = if raw.is_some() && clipped.is_none() {
            None
        } else if CLIPS.contains(&node.role.as_str()) && clipped.is_some() {
            clipped
        } else {
            clip
        };
        let children = if visible {
            if below.is_none() || is_leaf {
                continue;
            }
            visible_children(&e, &node.role, &names)
        } else {
            node.children
        };
        if node.role == "AXWebArea" {
            out.web_areas.push(e);
        }
        let children = children.into_iter().rev();
        stack.extend(children.map(|c| (c, depth + 1, below, leaf || is_leaf)));
    }
    out.ms = start.elapsed().as_secs_f64() * 1e3;
    out.calls = ax::calls() - calls;
    out
}

fn same_rect(a: &ScreenRect, b: &ScreenRect) -> bool {
    (a.left - b.left).abs() <= SAME_EDGE
        && (a.top - b.top).abs() <= SAME_EDGE
        && (a.right - b.right).abs() <= SAME_EDGE
        && (a.bottom - b.bottom).abs() <= SAME_EDGE
}

/// The app's accessibility windows with this window's bounds. More than one
/// means that process and bounds don't tell them apart.
fn same_bounds(window: &Window) -> Vec<Element> {
    let names = Names::new();
    let app = ax::application(window.pid);
    let Ok(list) = ax::attribute(&app, &CFString::from_static_str("AXWindows")) else {
        return Vec::new();
    };
    ax::as_elements(&list)
        .into_iter()
        .filter(|e| {
            read(e, Variant::Visible, &names)
                .ok()
                .and_then(|n| n.rect)
                .is_some_and(|r| same_rect(&r, &window.rect))
        })
        .collect()
}

/// This window's accessibility window, by the private call: the spike's own
/// results must not mix windows up.
pub fn find(window: &Window) -> Option<Element> {
    let app = ax::application(window.pid);
    let list = ax::attribute(&app, &CFString::from_static_str("AXWindows")).ok()?;
    ax::as_elements(&list)
        .into_iter()
        .find(|e| ax::window_id(e) == Some(window.id))
}

/// How well process, bounds and order would do without the private call:
/// the n-th of several like windows on screen, for the n-th of them in
/// `AXWindows`.
fn guessed(window: &Window, windows: &[Window]) -> (usize, bool) {
    let like = |w: &&Window| w.pid == window.pid && same_rect(&w.rect, &window.rect);
    let n = windows
        .iter()
        .filter(like)
        .take_while(|w| w.id != window.id)
        .count();
    let found = same_bounds(window);
    let right = found.get(n).and_then(|e| ax::window_id(e)) == Some(window.id);
    (found.len(), right)
}

pub fn log_walk(log: &mut Log, window: &Window, what: &str, round: usize, w: &Walk, cpu: f64) {
    log.line(&format!(
        "\"app\":{},\"w\":{},\"h\":{},\"variant\":{},\"round\":{round},\"ms\":{:.2},\"calls\":{},\
         \"elements\":{},\"by_role\":{},\"by_action\":{},\"errors\":{},\"truncated\":{},\
         \"processes\":{},\"cpu_ms\":{cpu:.2}",
        quoted(&window.app),
        window.rect.width(),
        window.rect.height(),
        quoted(what),
        w.ms,
        w.calls,
        w.elements,
        w.items.len(),
        w.by_action,
        w.errors,
        w.truncated,
        w.pids.len(),
    ));
}

fn cpu(pids: &BTreeSet<i32>) -> f64 {
    pids.iter().filter_map(|&p| desk::cpu_ms(p)).sum()
}

struct Target {
    window: Window,
    root: Element,
    pids: BTreeSet<i32>,
    web_areas: Vec<Element>,
    items: Vec<Item>,
}

pub fn run(warm: usize, budget: Duration, covered: bool, log: &mut Log) -> Result<(), String> {
    let start = Instant::now();
    let windows = desk::windows();
    println!("displays: {:?}", desk::displays());
    println!("on screen: {} windows", windows.len());

    let mut targets = Vec::new();
    let mut roles: BTreeMap<String, [usize; 2]> = BTreeMap::new();
    println!("\n== cold: the first walk of each window, every element, multi");
    for window in &windows {
        if window.layer != 0 || !(window.visible || covered) {
            continue;
        }
        let (like, right) = guessed(window, &windows);
        let Some(root) = find(window) else {
            println!("{}: no accessibility window", label(window));
            log.line(&format!("\"app\":{},\"found\":false", quoted(&window.app)));
            continue;
        };
        if like != 1 || !right {
            println!(
                "{}: {like} accessibility windows with these bounds; the guess is {}",
                label(window),
                if right { "right" } else { "wrong" }
            );
        }
        log.line(&format!(
            "\"app\":{},\"found\":true,\"same_bounds\":{like},\"guess_right\":{right}",
            quoted(&window.app)
        ));
        let w = walk(&root, window.rect, Variant::Multi);
        println!("{}: {}", label(window), brief(&w));
        log_walk(log, window, "cold", 0, &w, 0.0);
        targets.push(Target {
            window: window.clone(),
            root,
            pids: w.pids,
            web_areas: w.web_areas,
            items: Vec::new(),
        });
    }
    if targets.is_empty() {
        return Err("no window to walk".into());
    }

    let pids: BTreeSet<i32> = targets.iter().flat_map(|t| t.pids.clone()).collect();
    let before = cpu(&pids);
    std::thread::sleep(Duration::from_secs(5));
    println!(
        "\nthe walked apps at rest: {:.1}% of a core together",
        (cpu(&pids) - before) / 50.0
    );

    println!("\n== warm, {warm} rounds: ms p50 / max, then the last round");
    let mut every_multi = Vec::new();
    let mut stopped = false;
    for t in &mut targets {
        println!("{}", label(&t.window));
        let (mut every, mut every_other) = (Vec::new(), Vec::new());
        for variant in Variant::ALL {
            let (mut ms, mut app_cpu) = (Vec::new(), Vec::new());
            let mut last = Walk::default();
            for round in 1..=warm {
                if start.elapsed() > budget {
                    stopped = true;
                    break;
                }
                let before = cpu(&t.pids);
                let w = walk(&t.root, t.window.rect, variant);
                let used = cpu(&t.pids) - before;
                log_walk(log, &t.window, variant.name(), round, &w, used);
                ms.push(w.ms);
                app_cpu.push(used);
                // Apps open helpers as they go; their CPU time counts next.
                t.pids.extend(w.pids.iter().copied());
                last = w;
            }
            if ms.is_empty() {
                continue;
            }
            println!(
                "  {:8} {:8.1} / {:8.1} ms, app CPU {:7.1} ms | {}",
                variant.name(),
                p50(&ms),
                max(&ms),
                p50(&app_cpu),
                brief(&last)
            );
            match variant {
                Variant::Multi => {
                    every_multi.extend(ms);
                    every = last.items;
                    every_other = last.others;
                }
                Variant::Visible => {
                    lost("clickable", &every, &last.items, t, log);
                    lost("other", &every_other, &last.others, t, log);
                    t.items = last.items;
                }
                Variant::Actions => {
                    for (role, [all, acted]) in last.roles {
                        let sum = roles.entry(role).or_default();
                        sum[0] += all;
                        sum[1] += acted;
                    }
                }
                Variant::Single => {}
            }
        }
    }
    println!(
        "\nevery element, multi, all windows: p50 {:.1}, p95 {:.1}, max {:.1} ms over {} walks \
         (the rule: p95 at most 500 ms)",
        p50(&every_multi),
        pct(&every_multi, 95.0),
        max(&every_multi),
        every_multi.len()
    );
    if stopped {
        println!("stopped at --budget: some rounds are missing");
    }

    println!("\n== roles (elements, of which only their actions make them clickable)");
    for (role, [all, acted]) in &roles {
        let mark = if INTERACTIVE.contains(&role.as_str()) {
            "clickable"
        } else {
            ""
        };
        println!("  {role:24} {all:6} {acted:6} {mark}");
    }

    threads(&targets, log);
    search(&targets, log);
    occlusion(&targets, log);
    outside(&windows, log);
    let order =
        |w: &[Window]| -> Vec<u32> { w.iter().filter(|w| w.layer == 0).map(|w| w.id).collect() };
    if order(&windows) != order(&desk::windows()) {
        println!("\nWINDOWS CHANGED during the run: the occlusion numbers don't hold");
        log.line("\"windows_changed\":true");
    }
    println!("\ntook {:.0} s", start.elapsed().as_secs_f64());
    Ok(())
}

/// What the visible walk leaves out of what the full one found, and why: it
/// is scrolled off, or belongs to an element that isn't asked for children.
/// Anything else would be a real loss. Judged from geometry alone, so it
/// also holds for covered windows; the two walks are some ms apart, so an
/// element that moved in between counts as a loss too.
fn lost(what: &str, every: &[Item], visible: &[Item], t: &Target, log: &mut Log) {
    let place = |i: &Item| {
        (
            i.role.clone(),
            i.raw.left,
            i.raw.top,
            i.raw.right,
            i.raw.bottom,
        )
    };
    let kept: BTreeSet<_> = visible.iter().map(place).collect();
    let (mut scrolled_off, mut under_leaf) = (0, 0);
    let mut rest: BTreeMap<&str, usize> = BTreeMap::new();
    for item in every.iter().filter(|i| !kept.contains(&place(i))) {
        if item.scrolled_off {
            scrolled_off += 1;
        } else if item.under_leaf {
            under_leaf += 1;
        } else {
            *rest.entry(&item.role).or_default() += 1;
        }
    }
    let unexplained: usize = rest.values().sum();
    println!(
        "  {what}, left out by the visible walk: {scrolled_off} scrolled off, {under_leaf} inside leaves, \
         {unexplained} other {rest:?}"
    );
    log.line(&format!(
        "\"app\":{},\"kind\":{},\"of\":{},\"scrolled_off\":{scrolled_off},\"under_leaf\":{under_leaf},\
         \"unexplained\":{unexplained}",
        quoted(&t.window.app),
        quoted(what),
        every.len()
    ));
}

fn label(w: &Window) -> String {
    format!("{} {}x{}", w.app, w.rect.width(), w.rect.height())
}

fn brief(w: &Walk) -> String {
    format!(
        "{:.1} ms, {} calls, {} elements, clickable {} by role + {} by action, {} processes{}{}",
        w.ms,
        w.calls,
        w.elements,
        w.items.len(),
        w.by_action,
        w.pids.len(),
        if w.errors > 0 {
            format!(", {} errors", w.errors)
        } else {
            String::new()
        },
        if w.truncated { ", CUT SHORT" } else { "" }
    )
}

/// All targets on this thread, against one thread per app.
fn threads(targets: &[Target], log: &mut Log) {
    let mut by_app: BTreeMap<i32, Vec<Window>> = BTreeMap::new();
    for t in targets {
        by_app
            .entry(t.window.pid)
            .or_default()
            .push(t.window.clone());
    }
    let walk_all = |windows: &[Window]| {
        for w in windows {
            if let Some(root) = &find(w) {
                walk(root, w.rect, Variant::Multi);
            }
        }
    };
    let (mut one, mut many) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        let t = Instant::now();
        by_app.values().for_each(|w| walk_all(w));
        one.push(t.elapsed().as_secs_f64() * 1e3);
        let t = Instant::now();
        std::thread::scope(|s| {
            for windows in by_app.values() {
                s.spawn(move || walk_all(windows));
            }
        });
        many.push(t.elapsed().as_secs_f64() * 1e3);
    }
    println!(
        "\n== all {} apps, every element, p50 of 3: one thread {:.0} ms, one per app {:.0} ms",
        by_app.len(),
        p50(&one),
        p50(&many)
    );
    log.line(&format!(
        "\"apps\":{},\"one_thread_ms\":{:.1},\"thread_per_app_ms\":{:.1}",
        by_app.len(),
        p50(&one),
        p50(&many)
    ));
}

/// Vimac's query, on every web area found.
fn search(targets: &[Target], log: &mut Log) {
    const KINDS: &[&str] = &[
        "AXButtonSearchKey",
        "AXCheckBoxSearchKey",
        "AXControlSearchKey",
        "AXLinkSearchKey",
        "AXRadioGroupSearchKey",
        "AXTextFieldSearchKey",
    ];
    println!("\n== web areas: AXUIElementsForSearchPredicate, visible only");
    let names = Names::new();
    let predicate = CFString::from_static_str("AXUIElementsForSearchPredicate");
    for t in targets {
        for area in &t.web_areas {
            let parameters = ax::search_parameters(KINDS, 2000);
            let mut search_ms = Vec::new();
            let mut read_ms = Vec::new();
            let mut found = 0;
            for _ in 0..5 {
                let start = Instant::now();
                let Ok(result) = ax::parameterized(area, &predicate, &parameters) else {
                    continue;
                };
                let elements = ax::as_elements(&result);
                search_ms.push(start.elapsed().as_secs_f64() * 1e3);
                let start = Instant::now();
                for e in &elements {
                    let _ = read(e, Variant::Visible, &names);
                }
                read_ms.push(start.elapsed().as_secs_f64() * 1e3);
                found = elements.len();
            }
            println!(
                "{}: {}/5 answered, {found} found, search p50 {:.1} ms, reading them p50 {:.1} ms",
                label(&t.window),
                search_ms.len(),
                p50(&search_ms),
                p50(&read_ms)
            );
            log.line(&format!(
                "\"app\":{},\"search_answers\":{},\"found\":{found},\"search_ms\":{:.2},\
                 \"read_ms\":{:.2}",
                quoted(&t.window.app),
                search_ms.len(),
                p50(&search_ms),
                p50(&read_ms)
            ));
        }
    }
}

/// The window order, against asking for the element at each click point.
fn occlusion(targets: &[Target], log: &mut Log) {
    const MAX_POINTS: usize = 400;
    let mut list_ms = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        desk::windows();
        list_ms.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let windows = desk::windows();
    let normal: Vec<&Window> = windows.iter().filter(|w| w.layer == 0).collect();
    let mut points = Vec::new();
    let mut hidden = 0;
    for t in targets {
        let above = normal.iter().take_while(|w| w.id != t.window.id);
        let above: Vec<ScreenRect> = above.map(|w| w.rect).collect();
        for item in &t.items {
            let r = item.shown;
            let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            let inside = |c: &ScreenRect| x >= c.left && x < c.right && y >= c.top && y < c.bottom;
            if above.iter().any(inside) {
                hidden += 1;
            } else {
                points.push((x, y, t));
            }
        }
    }
    println!(
        "\n== occlusion: window list p50 {:.2} ms, max {:.2} ms; {} click points visible by the \
         window order, {hidden} covered",
        p50(&list_ms),
        max(&list_ms),
        points.len()
    );
    let step = points.len().div_ceil(MAX_POINTS).max(1);
    let (mut ms, mut agree) = (Vec::new(), 0);
    for (x, y, t) in points.iter().step_by(step) {
        let start = Instant::now();
        let hit = ax::at_position(*x as f32, *y as f32);
        ms.push(start.elapsed().as_secs_f64() * 1e3);
        let owner = hit.and_then(|e| ax::pid(&e));
        agree += usize::from(owner.is_some_and(|p| t.pids.contains(&p)));
    }
    println!(
        "element at position, {} points: p50 {:.2}, p95 {:.2}, max {:.2} ms; {agree} belong to \
         the expected app",
        ms.len(),
        p50(&ms),
        pct(&ms, 95.0),
        max(&ms)
    );
    log.line(&format!(
        "\"window_list_ms\":{:.3},\"visible_points\":{},\"covered_points\":{hidden},\
         \"hit_points\":{},\"hit_ms_p50\":{:.3},\"hit_ms_p95\":{:.3},\"hit_agree\":{agree}",
        p50(&list_ms),
        points.len(),
        ms.len(),
        p50(&ms),
        pct(&ms, 95.0)
    ));
}

/// Status items: an app's `AXExtrasMenuBar`. They have no windows of their
/// own in the window list, so every process is asked.
fn extras(log: &mut Log) {
    let name = CFString::from_static_str("AXExtrasMenuBar");
    let everywhere = ScreenRect::new(-100_000, -100_000, 100_000, 100_000);
    let processes = desk::processes();
    let start = Instant::now();
    let mut owners = 0;
    let mut items = 0;
    for &pid in &processes {
        let app = ax::application(pid);
        let bar = ax::attribute(&app, &name).ok();
        let Some(bar) = bar.and_then(|v| v.downcast().ok()) else {
            continue;
        };
        let w = walk(&bar, everywhere, Variant::Multi);
        owners += 1;
        items += w.items.len();
        println!("{} AXExtrasMenuBar: {}", desk::executable(pid), brief(&w));
    }
    let ms = start.elapsed().as_secs_f64() * 1e3;
    println!(
        "status items: {items} clickable in {owners} of {} processes, {ms:.0} ms for asking all",
        processes.len()
    );
    log.line(&format!(
        "\"extras_processes\":{},\"extras_owners\":{owners},\"extras_items\":{items},\
         \"extras_ms\":{ms:.1}",
        processes.len()
    ));
}

/// The menu bar, status items, the Dock, and windows that aren't normal ones.
fn outside(windows: &[Window], log: &mut Log) {
    println!("\n== outside windows: every element, multi");
    let everywhere = ScreenRect::new(-100_000, -100_000, 100_000, 100_000);
    let mut done = BTreeSet::new();
    let front = windows.iter().find(|w| w.layer == 0).map(|w| w.pid);
    let mut part = |window: &Window, name: &'static str| {
        if !done.insert((window.pid, name)) {
            return;
        }
        let app = ax::application(window.pid);
        let roots = if name == "AXChildren" {
            vec![app]
        } else {
            ax::attribute(&app, &CFString::from_static_str(name))
                .ok()
                .and_then(|v| v.downcast().ok())
                .into_iter()
                .collect()
        };
        for root in roots {
            let w = walk(&root, everywhere, Variant::Multi);
            println!("{} {name}: {}", window.app, brief(&w));
            log_walk(log, window, name, 0, &w, 0.0);
        }
    };
    for w in windows {
        if Some(w.pid) == front {
            part(w, "AXMenuBar");
        }
        if w.app == "Dock" || w.app == "NotificationCenter" {
            part(w, "AXChildren");
        }
    }
    extras(log);
    println!("\nwindows above the normal ones, and what is at their centre:");
    let names = Names::new();
    for w in windows.iter().filter(|w| w.layer != 0) {
        let (x, y) = (
            (w.rect.left + w.rect.right) / 2,
            (w.rect.top + w.rect.bottom) / 2,
        );
        let hit = ax::at_position(x as f32, y as f32);
        let found = hit.as_ref().map_or("nothing".to_owned(), |e| {
            let role = read(e, Variant::Visible, &names).map(|n| n.role);
            let owner = ax::pid(e).map_or("?".to_owned(), desk::executable);
            format!("{} of {owner}", role.unwrap_or_default())
        });
        println!("  {} layer {}: {found}", label(w), w.layer);
    }
}
