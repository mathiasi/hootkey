# Spike C: what UI Automation costs

Status, 2026-11-10: done for the questions that shape M1's accessibility provider; the decision is D-013. Not covered: how File Explorer and VS Code signal changes (part 2 ran out of time before them).

The tool is `spikes/uia-snapshot`, run as `out\windows\uia-snapshot.exe walk|watch`. It uses the M1 plan's query:
- one `FindAllBuildCache` per top-level window over its subtree, for control elements that are not off-screen
- a cache of bounds, control type, enabled, keyboard-focusable, and the Invoke, Toggle, SelectionItem and ExpandCollapse patterns
- no live element references (element mode "none")

It records only executable names, window classes, counts and timings. Never window titles, element names or text.

## Part 1: walking every window

37 visible top-level windows on the three monitors: one cold round (each window's first query from this process), then five warm rounds.

**The whole desktop takes seconds:** the cold round took 6.2 s, and warm rounds 3.8 s at p50 (max 4.1 s).

**Single windows**, warm p50, by kind of app:

| Kind | Apps here | Clickable | Warm walk |
| --- | --- | --- | --- |
| Chromium / Electron | Claude, Slack, VS Code, ChatGPT | 130–274 | 67–177 ms |
| Chrome, page in front (part 2) | Chrome | 58–259 | 69 ms p50, 164 ms p95 |
| File Explorer | 21 windows | 65–284 | 88–131 ms; 294 ms for one with 539 elements |
| Taskbars and desktop | Explorer | 20–34 | 17–29 ms |
| Win32 and WinUI | Notepad, Photos, Windows Terminal | 7–33 | 17–41 ms |
| WPF | Visual Studio, Fork | 100–130 | 427–682 ms (cold 0.7–1.2 s) |

What it shows:

1. **Chromium and Electron apps switch accessibility on at the first query.** That first query returns a skeleton of 14–22 elements. From the second one on, the full tree comes back (194–494 elements). The provider has to query such a window twice at startup.
2. **Chrome windows in the background showed only the browser's own UI** (tabs, toolbar: 91–128 elements), and never more over six rounds. With Chrome in front and a page loaded (part 2), the page's elements were there.
3. **Most of the work is for windows nobody can see.** Of 3,737 clickable elements, 3,097 (83%) were covered by another window, and 640 were visible: 301, 219 and 120 on the three monitors.
4. **The occlusion check is cheap:** `WindowFromPoint` on each element's centre took 12.4 ms for all 3,737, or 3.3 µs each.
5. **Labels need more than eight keys.** The 640 visible elements all get labels at once. Eight keys give 512 labels of up to three keystrokes, and ten give 1,000.
6. **Switching accessibility on cost nothing measurable at idle.** Over 30 s before and after the walks: Chrome went from 4.3% to 3.5% of a core, VS Code from 3.1% to 2.6%, and Slack, Teams and Outlook stayed under 0.4%.

Two things found while building it:
- **The UIA client must be created as `CUIAutomation8`.** Only that one implements `IUIAutomation2`, which sets the connection and transaction timeouts. `uiautomation`'s `UIAutomation::new()` creates the older `CUIAutomation`, so the spike creates the client itself and wraps it with `UIAutomation::from`.
- **`uiautomation` 0.25.1 doesn't build without its `input` feature:** its core imports `inputs::MouseButton` whatever the features.

## Part 2: what signals a change

`watch` re-walked the window in front every 250 ms for 2 minutes while the user used the machine. For each tick it logged how many clickable elements had moved, appeared or gone since the previous tick, and which WinEvents (out-of-context `SetWinEventHook`) that window had raised in between. A tick counts as "changed" when at least 10% (and at least 3) of the elements changed.

Chrome was in front for 96 ticks:
- **21 ticks changed.** 18 of them came with WinEvents from Chrome, and 3 came with none. The frequent events in changed ticks were `OBJECT_SHOW`, `OBJECT_HIDE`, `OBJECT_NAMECHANGE`, `OBJECT_LOCATIONCHANGE`, `OBJECT_VALUECHANGE` and `OBJECT_REORDER`.
- **The events are noisy.** Of the 75 ticks without a change, `OBJECT_STATECHANGE` fired in 27 and `OBJECT_REORDER` in 17.
- **A page change empties the tree first.** It dropped to 58–60 elements (the browser's own UI), then filled in over 0.5–1 s, in several steps.

The Claude window was in front for 369 ticks, and changed in 2 of them. File Explorer and VS Code were not in front during the run.

## The decision

[D-013](../decisions/2026-11-10-D-013.md). In short:
- Walk in the background, never on the hotkey path.
- Walk only windows that are at least partly visible.
- Refresh a window when any of its WinEvents arrive, debounced and rate-capped.
- Check occlusion when the hotkey fires.
- Use a ten-key alphabet.

## Open

- **How File Explorer (folder changes) and VS Code (scrolling, switching files) signal changes.** M1's provider logs the same data in normal use, so this gets answered there.
- **The three Chrome windows that part 1 counted** (visible, not minimised, not cloaked), which the user couldn't see. If they are on another virtual desktop, the provider needs `IVirtualDesktopManager::IsWindowOnCurrentVirtualDesktop` as well as the cloaked check.
  - **Answered 2026-11-14:** most likely they were left on monitors that had been unplugged; they come back to the laptop panel when focused. No virtual-desktop check, then: windows on other desktops are cloaked anyway. The provider judges visibility inside the monitors, so it skips them (D-015).
