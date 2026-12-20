# Scrolling plan: hold a key, then J and K, or tilt your head

Status: **approved 2026-12-20,** with the suggested answers to the open questions at the end. You asked for it in the plan the same day, after two tries of a trial. Nothing is built in Hootkey yet: Part A follows M4's step 12, and Part B after that.

## Goal

Scroll without the mouse, in two parts:

- **Part A, the keys.** Hold the scroll key and press J to go down or K to go up, with Shift to go three times as fast. It needs no camera.
- **Part B, the head.** Hold the same key with no other, and tilt your head down or up. How far you tilt sets the speed. It's an extra, off by default, and needs [M4](M4.md)'s camera.

**Done when:**

| Part | What | Measured as |
| --- | --- | --- |
| A | The page moves as soon as you press | Key down to the first scroll sent: at most 25 ms at p95 |
| A | It never goes on by itself | Nothing is sent later than 25 ms after the key-up, or after a tap's step has ended, which takes at most 100 ms. It also stops when the key-up never comes: a password field, a lock, sleep, the Accessibility switch going off, Hootkey quitting |
| A | It doesn't cost the hints anything | Hotkey to first painted hint and the idle cost, each with scrolling on against off, show no difference beyond the runs' own spread |
| A | It's worth having | You after a week of daily use |
| B | The page stays still when you only read | Check 1 below |
| B | You choose it over J and K | Check 2 below |
| B | It costs little | Check 3 below |

Not in this plan:

- scrolling sideways, by page, or to the top or bottom
- choosing with a hint which pane scrolls
- the head on Windows, until it has proved itself on the Mac
- the head on a Mac with one display, or without a calibration (Risks)
- Linux (M6)

## What we know

**The trial** is `spikes/mac-headpose/run.sh scroll`, an app of its own on the Mac: hold right Command and tilt, or press J or K. One person tried it, twice, on 2026-12-20, with the StreamCam on the Dell at 10 fps. The logs are git-ignored, on that Mac: `spikes/mac-headpose/logs/scroll-1797795730.jsonl` and `scroll-1797796457.jsonl`.

| | First try | Second try |
| --- | --- | --- |
| Full speed | 2,500 points/s at 20° | 2,000 points/s at 30° |
| Holds | Nearly all cut off about 0.5 s after the page began to move, by a fault in the trial | As long as the key was held, up to 8.1 s |
| Your verdict | "difficult to control" | Easier to control |

- **The second try was short:** 83 s, with 7 tilts that scrolled (33.5 s in all) and 19 presses of J or K (6 s). Three more holds of the key alone moved nothing: two came before J or Esc, and the third ended without moving. It shows that the tilt can be controlled. It doesn't show that it's better than the keys, or that it's comfortable for a day.
- **You tapped J and K.** 16 of the 19 presses were under 0.15 s and moved only 16–208 points. So a tap should move a useful step, not only what its length gives.
- **Reading moves the head as much as a tilt does.** In [Spike O](../spikes/O-mac-headpose.md)'s passes, looking from the Dell's top to its bottom moved the pitch by 16° at the median, and 5.5° on the MacBook's display. With the trial's curve, 16° scrolls at about 390 points a second. This is the idea's main risk.
- **A still head keeps still.** Worked out from the same passes, with the trial's filter and a dead zone of 5°: a head looking at one dot leaves the zone in 0.8% of the frames.
- **The delay:** the pictures were 162 ms old at p50 and 201 at p90 when they were read. The filter adds to that; by how much wasn't measured.
- **The camera has to be on already.** In the trial, the first frame came 0.66 s after the camera was opened, with a face in it. Spike O measured 545–807 ms from opening to the first frame. A hold can't wait that long.

**Found while building it,** and true for Hootkey too:

- **macOS can't be asked whether the scroll key is still down.** The trial did ask, and that is what cut the holds off. The likely reason is that its own scrolls carry no modifiers, and macOS then takes the modifier keys for up. Hootkey's tap has gone by the key events it sees since 2026-12-04, for another reason, and the scroll key has to do the same.
- **The scrolls have to carry no modifiers,** or an app sees Command and a scroll, which can mean zoom.
- **Right Option is taken on your Mac,** by FluidVoice. Holding a key for dictation is common, so no key is safe for everyone: it must be a setting.
- **Accessibility for single apps only** lets a tap be made that gets no keys (macOS 27.3). That is being fixed for all of Hootkey in a change of its own.

## How it works

### Part A, the keys

- **The scroll key** is a setting, for one side's modifier key: `"RightCommand"`, for example. Today's `Hotkey` can't say which side, so this is new. By open question 1, it's right Command on the Mac and right Ctrl on Windows, off until you set it.
- **Only J and K with the scroll key are kept from the app.** Every other combination with it reaches the app as before, though on Windows the scroll key itself may have to be kept (below). J and K go by their place on the keyboard, as the label keys do.
- **A tap moves one step,** 100 points to start with, eased over at most 100 ms, even when the key is up sooner. Holding goes on at 800 points a second, the trial's speed. The steps and speeds are settings.
- **What scrolls is what's under the cursor,** as with a wheel. After a click by hint the cursor is where you clicked, unless `restore_cursor` is on.
- **With hints showing,** the scroll key ends them and then scrolls, as a real wheel does today. Hootkey's own scrolls are marked as its own, like its clicks.
- **It stops** at the key-up, and also when Hootkey sees no keys any more: secure input (a password field), a lock, sleep, or a tap that macOS switched off. A hold over two minutes ends too.
- **Missed events, two rules the trial broke** (found in review, in its `keys.rs`):
  - Each key event's own modifier flags count, not only the last change of modifiers. In the trial's code, a lost key-up of Command leaves J and K taken from the app. And after it forgets the keys, as when macOS switches its tap off, right Command still held and J reach the app.
  - A key held back from the app isn't held back for ever. After events may have been lost, a key-down that isn't a repeat is a new press, so the next J isn't swallowed while waiting for a key-up that never comes.
- **On Windows** the plan is the same, with two things to find out first. Neither is tried.
  - **Zoom.** A wheel event there can't say "no modifiers": apps look at the keyboard, so right Ctrl and a wheel would zoom. If Hootkey keeps the scroll key's own key-down from Windows, apps shouldn't see it. But then that key does nothing else, not even as Ctrl.
  - **Points.** A wheel there counts 120 a notch, which Windows turns into 3 lines by default, and many apps scroll only by whole lines. So the steps and speeds in points need a meaning there.

### Part B, the head

- **Where the head is when the key goes down is the middle.** Back there it stands still, and letting go stops it at once. The middle is the median of the last second. Between holds gaze reads 5 frames a second, so with frames arriving 0.16 s old that is about four. The trial had 5–6 at each hold's start, over 0.7 s at 10 fps, and the 0.8% above was worked out at 10. Step 5 checks how steady the middle is.
- **The curve is the trial's:** nothing within 5°, then slowly rising to 2,000 points a second at 30°. That gives 80 at 10°, 320 at 15° and 720 at 20°.
- **After J or K, the head is out** until the key is let go, so the two never mix. With no face for 0.6 s, it stops.
- **The head comes from M4's gaze thread,** with the scroll's own, calmer filter. While the key is held, the thread reads every frame, 10 a second. The rest of the time it reads every other one, as decided (D-m94gc), so there is nothing extra to pay then ([D-m94gc](../decisions/2026-12-20-D-m94gc.md)).
- **It's on only with "Camera" on** and a setting of its own. With the camera off, paused or closed, the scroll key with no other does nothing, and J and K work as always. M4 also keeps the camera closed with one display or without a calibration, so a MacBook on its own can't scroll by head (Risks).

### Log

One line per hold, in a file of its own beside `invokes.jsonl`, kept the same way: when, by the keys or the head, how long, how far, and how often it turned round. No app names. The README's "What Hootkey writes down" gets it too.

## Interface changes

A sketch; step 1 settles the names:

```rust
// hootkey-input
pub trait InputInjector: Send {
    // as today, and:
    /// Scrolls what is under the cursor, in points; positive is down the page.
    fn scroll(&mut self, points: i32) -> Result<(), InputError>;
}

pub enum HookEvent {
    // as today, and:
    /// What the scroll key and the keys with it ask for now.
    Scroll { at: Timestamp, held: ScrollHeld },
}

pub enum ScrollHeld {
    Nothing,
    /// The scroll key alone: the head's, if it's on.
    Alone,
    Keys { down: bool, fast: bool },
}
```

The rules for the keys, the curve and the steps have no system calls in them, so they and their tests run on all three OSes. The trial's `keys.rs` and `tilt.rs` are a start, not a copy: spikes are throwaway.

## Steps

Each step ends in commits that compile and pass CI on all three OSes.

**Part A**

1. **The rules and the setting:** the scroll key with its side, J, K and Shift, the tap's step, the stops, the two rules for missed events, and the log line. No system calls yet.
2. **The Mac:** the tap, the scrolls, and ending hints. One check first: which real apps misread a scroll while Command is held, though it carries no modifiers.
3. **Windows:** first the two questions above, zoom and points, then the same.
4. **Measure and try:** the table, then a week of your daily use.

**Part B,** after M4's step 12, when the Mac app has the camera:

5. **The head, behind its setting,** on the Mac. With two checks: how steady the middle is at 5 frames a second, and whether a tilt changes the display gaze picks.
6. **The three checks.** Any one of them can end Part B, and Part A stays as it is.
   - **Check 1, reading.** 10 minutes of a long article, scrolled only with the head. You say whether the page moved when you didn't mean it to. Beside it, a measured part: hold the key and read from the display's top to its bottom without meaning to scroll, 10 times on each display. That says how far the page goes by itself.
   - **Check 2, daily use.** Two weeks with both on. The tilt stays if at least a quarter of the second week's scrolling time is by the head (open question 4). Only holds that moved the page count, so pressing the key before J, K or a shortcut isn't head time.
   - **Check 3, cost.** With the key up, what gaze costs doesn't change. While it's held, reading 10 frames a second cost 3.36% of a core in Spike O. M4's bar of 3% is for an always-on camera, so I suggest that up to 4% is fine for the seconds a hold lasts.

## Where this differs from the brief

| The brief | This plan | Why |
| --- | --- | --- |
| "Not now: scroll mode" | Planned now | You asked for it on 2026-12-20 |
| The webcam picks the monitor | It also scrolls, if switched on | Your idea, and the trial held up |
| A scroll mode | No mode: it lasts as long as a key is held | Nothing to leave, and nothing to forget that you're in |

## Risks

- **The tilt and reading can't be told apart** (What we know). If check 1 fails, a wider dead zone or a slower curve may help, at the price of bigger tilts. If not, Part B ends there.
- **The neck.** In the second try, the 7 tilts that scrolled went up to 22–35°, and in half of their frames the head was more than 14° from its middle. Many times a day, that may be tiring. Only daily use shows it.
- **The delay** makes the page run on after the head has stopped. Frames can't get much fresher without a higher camera rate, which costs more all day (Spike O). Letting go of the key has no such delay.
- **The scroll key takes four shortcuts from every app:** with right Command, those are Command+J and Command+K on that side, with or without Shift. The left Command keeps them.
- **A MacBook on its own.** M4 keeps the camera closed with one display or without a calibration, so the head can't scroll then, though scrolling needs neither. Opening the camera for scrolling alone would change M4's rule and keep the camera on all day. Not in this plan.
- **The head's pitch also moves what gaze sees.** A tilt could change which display it picks. It's checked in step 5, and the cursor's display is what scrolls in any case.
- **Hints after a scroll** can be stale, as after a wheel today ([M3](M3.md)). Scrolling by keyboard and then pressing the hotkey at once will happen more often than with a mouse, so it may show more.
- **The trial had one person and one camera.** The built-in camera sits lower and at another angle, and wasn't tried.

## Open questions for you

Answered on 2026-12-20: the suggestions, all four. Whether you use right Command for anything wasn't said; with the key off until set, nothing depends on it yet. Check 3's 4% wasn't one of the questions, so it's still a suggestion, for Part B's step 6.

1. **Which key, and is it on from the start?** I suggest right Command on the Mac and right Ctrl on Windows, but off until you set it, because it takes shortcuts from other apps. Do you use right Command for anything?
2. **When is Part A built?** It needs nothing from M4. I suggest after M4's step 12, since both change the Mac app and its settings, and the webcam is required for v1 while this isn't. Sooner is possible, with some merging.
3. **What scrolls: what's under the cursor, or the window in front?** I suggest the cursor, as with a wheel. If you often find the wrong thing scrolling in daily use, the front window is the alternative.
4. **The bar for keeping the tilt:** is a quarter of the scrolling time in the second week right? It's a guess, there to keep a feature nobody uses from staying.
