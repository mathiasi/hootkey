// SPDX-License-Identifier: GPL-3.0-or-later
//! One-off walks of everything on screen, as the worker walks it, with each
//! element's role: for `hootkey-bench collect` on the Mac, as
//! `win::inspect` is on Windows. Every call walks on the calling thread,
//! so never on the hotkey path.
//!
//! What it gives carries executable names, roles, subroles and frames:
//! never titles, element names or text.

use std::time::Duration;

pub use super::desk::What;
use super::desk::{self, Listed};
use super::walk::{self, Bar, Names, Visit};
pub use super::walk::{Limits, WalkError, Woke};
use super::{Config, ax};
use crate::clickable::RawElement;
use crate::geom::ScreenRect;

/// One window as the window server lists it, topmost first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// The window server's number for it.
    pub id: u32,
    pub pid: i32,
    pub exe: String,
    pub what: What,
    pub layer: i32,
    /// As the window server gives it. The Dock's covers its whole display:
    /// its items' area comes from its walk ([`Found::area`]).
    pub rect: ScreenRect,
    /// Its place among its app's windows with the same frame, which is how
    /// accessibility's window is found (D-030).
    nth: usize,
}

/// What one walk found.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// What the provider's walk gives: every element with something in
    /// sight, clipped, tiny ones grown to their label (`clickable::
    /// grow_tiny`).
    pub raw: Vec<RawElement>,
    /// Each element's role, with its subrole after a `/` where it has one,
    /// such as `AXRow/AXOutlineRow`, in the same order.
    pub roles: Vec<String>,
    /// Elements read, with something in sight or not.
    pub read: usize,
    pub errors: usize,
    pub truncated: bool,
    pub web_area: bool,
    /// The root's subrole, such as `AXStandardWindow`.
    pub subrole: Option<String>,
    /// The union of what was found below the root: the Dock's items.
    pub area: Option<ScreenRect>,
}

/// Hootkey's bundle identifier. Its panels are always on screen, empty
/// and see-through, over every display (D-031); its provider leaves them
/// out as its own windows, and so does this from another process.
const HOOTKEY: &str = "dev.hootkey.hootkey";

/// The on-screen windows of other processes, topmost first, as the
/// provider lists them: app windows, open menus, the menu bar's strips and
/// the Dock, without what it leaves out (`desk::list`) and without
/// Hootkey's panels.
pub fn windows() -> Vec<Window> {
    let listed: Vec<Listed> = desk::list()
        .into_iter()
        .filter(|l| desk::bundle_id(l.pid).as_deref() != Some(HOOTKEY))
        .collect();
    listed
        .iter()
        .enumerate()
        .map(|(i, l)| Window {
            id: l.id,
            pid: l.pid,
            exe: desk::exe_of(l.pid).to_string(),
            what: l.what,
            layer: l.layer,
            rect: l.rect,
            nth: nth(&listed[..i], l),
        })
        .collect()
}

/// How many of the app's windows above `l` have its frame, as the worker
/// counts them.
fn nth(above: &[Listed], l: &Listed) -> usize {
    if l.what != What::Window {
        return 0;
    }
    above
        .iter()
        .filter(|a| a.what == What::Window && a.pid == l.pid && a.rect == l.rect)
        .count()
}

/// Each element's role, from the visits of a recorded walk.
fn roles(raw: usize, visits: &[Visit]) -> Vec<String> {
    let mut out = vec![String::new(); raw];
    for v in visits {
        if let Some(i) = v.raw
            && let Some(slot) = out.get_mut(i)
        {
            *slot = match &v.subrole {
                Some(s) => format!("{}/{s}", v.role),
                None => v.role.clone(),
            };
        }
    }
    out
}

fn found(walked: walk::Walked, visits: &[Visit]) -> Found {
    Found {
        roles: roles(walked.raw.len(), visits),
        raw: walked.raw,
        read: walked.elements,
        errors: walked.errors,
        truncated: walked.truncated,
        web_area: walked.web_area,
        subrole: walked.subrole,
        area: walked.area,
    }
}

/// The deepest a walk goes, as the worker's.
const MAX_DEPTH: usize = 200;

/// Walks `w` as the worker does: a window inside its frame, a menu where
/// it shows, the Dock over `everywhere` (every display's union). The menu
/// bar's strips are walked together, by [`menu_bar`].
pub fn walk(w: &Window, everywhere: ScreenRect, limits: Limits) -> Result<Found, WalkError> {
    let names = Names::default();
    let (root, clip, expect) = match w.what {
        What::Window => (
            walk::find_window(w.pid, w.rect, w.nth, &names)?,
            w.rect,
            Some(w.rect),
        ),
        What::Menu => {
            let (menu, _, frame) = walk::find_menu(w.pid, w.rect, &[], &names)?;
            (menu, walk::menu_area(w.rect, frame), frame)
        }
        What::Dock => (ax::application(w.pid), everywhere, None),
        What::MenuBar => return Err(WalkError::Gone),
    };
    let (walked, visits) = walk::walk_recorded(&root, clip, expect, MAX_DEPTH, limits, &names)?;
    Ok(found(walked, &visits))
}

/// The front app's menus and every app's status items, each to the depth
/// the worker walks it to ([`Bar::depth`], D-076), split by the strip each
/// element's centre is on: one [`Found`] per strip, in their order. Asks
/// every app for its status items, which took 0.8–2.2 s in Spike H.
///
/// The front app is the focused one, unless that is this process: `open`
/// can make an app with no menu bar of its own the focused one for a
/// moment. Then it is `front`, the app of the topmost window, as the
/// worker's fallback is.
pub fn menu_bar(
    strips: &[ScreenRect],
    everywhere: ScreenRect,
    limits: Limits,
    front: Option<i32>,
) -> Vec<Found> {
    let names = Names::default();
    let me = i32::try_from(std::process::id()).ok();
    let mut bars = Vec::new();
    // The parts there may be that aren't in it. An app that ended has none.
    let mut failed = 0usize;
    let app = walk::focused_app(&names)
        .filter(|&pid| Some(pid) != me)
        .or(front);
    if let Some(pid) = app {
        match walk::menu_bar(pid, &names) {
            Ok(Some(bar)) => bars.push((Bar::Menus, bar)),
            Ok(None) | Err(WalkError::Gone) => {}
            Err(_) => failed += 1,
        }
    }
    for pid in desk::processes() {
        if Some(pid) == me || !desk::is_app(pid) {
            continue;
        }
        match walk::extras_menu_bar(pid, &names) {
            Ok(Some(bar)) => bars.push((Bar::Status, bar)),
            Ok(None) | Err(WalkError::Gone) => {}
            Err(_) => failed += 1,
        }
    }
    let mut all = Found::default();
    for (kind, bar) in &bars {
        match walk::walk_recorded(bar, everywhere, None, kind.depth(), limits, &names) {
            Ok((walked, visits)) => {
                let f = found(walked, &visits);
                all.read += f.read;
                all.errors += f.errors;
                all.truncated |= f.truncated;
                all.raw.extend(f.raw);
                all.roles.extend(f.roles);
            }
            Err(WalkError::Timeout) => failed += 1,
            Err(_) => {}
        }
    }
    all.truncated |= failed > 0;
    strips
        .iter()
        .map(|strip| {
            let mut out = Found {
                read: all.read,
                errors: all.errors,
                truncated: all.truncated,
                ..Found::default()
            };
            for (e, role) in all.raw.iter().zip(&all.roles) {
                let (x, y) = e.bounds.center();
                if strip.contains(x, y) {
                    out.raw.push(*e);
                    out.roles.push(role.clone());
                }
            }
            out
        })
        .collect()
}

/// Whether this process may use accessibility. When it may not, macOS
/// lists it under Accessibility, switched off, for the user to switch on.
pub fn ask_for_trust() -> bool {
    ax::ask_for_trust()
}

/// Switches an app's tree on (D-030), never back off.
pub fn wake(pid: i32) -> Woke {
    walk::wake(pid, &Names::default())
}

/// The app's bundle identifier, such as `com.google.Chrome`.
pub fn bundle_id(pid: i32) -> Option<String> {
    desk::bundle_id(pid)
}

/// How long one message to an app may take, for every app this process
/// asks: the provider's 2 s ([`Config::messaging_timeout`]) unless set.
pub fn set_timeout(timeout: Duration) {
    ax::set_timeout(timeout);
}

/// The provider's limits for one walk.
pub fn limits() -> Limits {
    Config::default().limits
}

/// The apps whose trees the provider switches on, by bundle identifier.
pub fn wake_by_default() -> Vec<String> {
    Config::default().wake
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(id: u32, pid: i32, what: What, rect: ScreenRect) -> Listed {
        Listed {
            id,
            pid,
            layer: 0,
            rect,
            what,
        }
    }

    #[test]
    fn windows_with_one_frame_are_counted_in_order() {
        let r = ScreenRect::new(0, 0, 100, 100);
        let other = ScreenRect::new(0, 0, 50, 50);
        let all = [
            listed(1, 7, What::Window, r),
            listed(2, 8, What::Window, r),
            listed(3, 7, What::Window, other),
            listed(4, 7, What::Window, r),
            listed(5, 7, What::Menu, r),
        ];
        let got: Vec<usize> = (0..all.len()).map(|i| nth(&all[..i], &all[i])).collect();
        assert_eq!(got, vec![0, 0, 0, 1, 0]);
    }

    #[test]
    fn roles_follow_the_visits_with_something_in_sight() {
        let visit = |role: &str, subrole: Option<&str>, raw: Option<usize>| Visit {
            depth: 0,
            parent: None,
            role: role.into(),
            subrole: subrole.map(Into::into),
            frame: None,
            clip: None,
            shown: None,
            enabled: true,
            action: None,
            raw,
        };
        let visits = [
            visit("AXWindow", Some("AXStandardWindow"), Some(0)),
            visit("AXGroup", None, None),
            visit("AXRow", Some("AXOutlineRow"), Some(1)),
        ];
        assert_eq!(
            roles(2, &visits),
            vec!["AXWindow/AXStandardWindow", "AXRow/AXOutlineRow"]
        );
    }
}
