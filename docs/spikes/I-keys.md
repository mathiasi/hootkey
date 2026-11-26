# Spike I: the keyboard and clicks on macOS

Status, 2026-11-26: **done, decision accepted** (see "The decision"). Caps Lock is out as the Mac's hotkey, by your choice after runs 1–3; which key replaces it is still open.

The plan is [M3-spikes.md](../plans/M3-spikes.md), and the tool is [spikes/mac-keys](../../spikes/mac-keys/src/main.rs). Each run's output is in its git-ignored `logs/`. No typed key was recorded: only counts, times, event kinds, and what Caps Lock and the modifiers send.

**Setup.** MacBook Air M1, macOS 27.2.1, its built-in keyboard, Danish layout. One active tap at the session level, inserted at the head, on a thread of its own. It ended itself after at most 55 s, and a watchdog process would have killed the spike 5 s later; none had to. Accessibility was never changed while a tap ran.

## Against the rules

| Rule | Result |
| --- | --- |
| Caps Lock stays the default if one press gives exactly one hotkey, never toggles caps lock, and adds at most 10 ms | **fails** on all three counts |
| The tap passes if 1,000 grabbed keys leave none in the app beneath and no key stuck | **passes**: 1,000 injected, 0 characters reached the window, none stuck; the control's 20 all arrived |
| Any missed click rules enigo out | **enigo stays**: 40 of 40 exact on two displays, as plain CGEvents |

## Caps Lock

Runs 1, 2 and 3, with the light and the letters watched by you.

- **A press that counts** comes as a system event (`NX_SYSDEFINED`, subtype 8, key type 4) going down, a modifier change with the new state, and the same system event going up. No key-down or key-up.
- **Every press, counted or not,** also sends an undocumented system event, subtype 211, with data1 1 on the way down and 0 on the way up.
- **Quick taps don't count.** Six quick taps in run 1 switched nothing, as you saw: macOS's own handling of Caps Lock, not the tap's.
- **Switching on is late:** about 80 ms after the press, at or just after its release. Switching off came within 10 ms.
- **Dropping the events doesn't stop it.** In run 2 all 18 of Caps Lock's events were dropped, and caps lock still switched on all 11 presses, light and letters. Apps and the system then disagreed about caps lock for up to 8 s.
- **The grab leaked with Caps Lock** (run 3, step 1): the letters after it appeared. The late hotkey is the likely reason, since a letter typed within the 80 ms comes before it. Not proven: the repeat (run 3b) caught no Caps Lock press.

So an event tap can't make Caps Lock a hotkey on the Mac. The remap to F18 (plan question 3) wasn't tried, since you dropped Caps Lock as the trigger.

## The grab

Runs 3c and 3d with ⌘ Command + ⇧ Shift + Space as the hotkey, chosen only for the test. M1's `grab.rs` ran unchanged on Mac key codes translated to its scan codes, except that its "disguised release" of the hotkey's ⌘ goes through. On Windows the hook injects a harmless key before that release, against menus and Start; the Mac needs neither, and without the injection, swallowing the release would leave ⌘ stuck.

| What you did | Seen by the tap | Seen by you |
| --- | --- | --- |
| ⌘⇧Space, then two letters, 5 times | 7 hotkeys, 13 label keys, 44 events swallowed, the ⌘ release passed each time | as described |
| ⌘⇧Space, then Esc | the grab ended | as described |
| ⌘⇧Space, then Shift + a letter, then a letter | swallowed | as described |
| ⌘⇧Space, then a letter held | 29 of 32 repeats swallowed (the others came outside a grab) | nothing appeared or repeated |
| ⌘⇧Space, then volume | the media key passed | the volume changed |
| Typing and ⌘A afterwards | no key down by the system's count | nothing stuck |

**Latency** from an event's timestamp to the callback, over every run: 0.11–0.31 ms at p50, 0.2–6 ms at p95, at most 8.7 ms. The hotkey's own: 0.16–0.22 ms at p50, 0.24 ms at most with ⌘⇧Space. The timestamps are in nanoseconds of the host clock.

## A slow tap

Run 4: the callback slept longer on every key-down, from 100 ms up by half each time.

- **macOS switched the tap off** (`kCGEventTapDisabledByTimeout`) when one key held it for 1.70 s. The key before, at 1.14 s, didn't.
- **Switching it back on in the callback was enough:** 209 more events arrived normally.
- Keys waited behind the sleeping tap for up to 1.5 s, everywhere: that is what a slow tap costs the whole system, before macOS steps in.

## Password fields

Run 5, typing nonsense into a Safari password field, then a normal one: with secure input on, the tap saw **2 events** (against about 20 typed); with it off, 80. A tap is blind in a password field, so Hootkey's hotkey can't work there, and `IsSecureEventInputEnabled` says when.

## Other taps

`CGGetEventTapList` lists 13 taps. Two can see keys and are active or listening:
- **FluidVoice:** an active tap at the session level, enabled, for keys. Ours was inserted at the head, so it should see keys before FluidVoice's; whether FluidVoice still saw the ones we swallowed wasn't checked.
- **AltTab:** a listen-only one at the session level for keys, and others that are disabled.

The latency figures in that list are garbage for most taps (up to 2×10¹¹ µs), so the list says who taps, not how fast.

## Labels

`UCKeyTranslate` must run on the main thread; called elsewhere, the input source call aborts the process. On the Danish layout the default alphabet shows **A S D F J K L Æ G H**, as on Windows.

The keyboard reported itself as **ANSI**, though Danish Mac keyboards are ISO. On ISO keyboards the key left of 1 and the one left of Z swap key codes (`kVK_ISO_Section` and `kVK_ANSI_Grave`). It only matters for keys outside the alphabet, and wasn't checked by pressing them.

## Clicks

Run 7, on faint panels of the spike's own over both displays, 20 points per display (5 × 4, 8 points in from the edges, away from hot corners), each method once:

| Method | Dell (3008×1692 points) | Built-in (1680×1050) |
| --- | --- | --- |
| enigo 0.6.1 | 20 of 20, 0 points off | 20 of 20, 0 points off |
| plain CGEvents | 20 of 20, 0 points off | 20 of 20, 0 points off |

No extra clicks. enigo's Mac code works in global points, the same space as the accessibility tree, so no conversion is needed.

## Permissions

With Accessibility switched on, `CGPreflightListenEventAccess` (Input Monitoring) also said yes, and macOS never asked for Input Monitoring separately.

## The decision

Accepted on 2026-11-26, with the default hotkey left open. It goes into `DECISIONS.md` under the next free number when this branch merges, so that it doesn't clash with the Windows branch's.

- **The Mac's keyboard hook is an active event tap** at the session level, at the head, on its own thread with its own run loop, needing Accessibility only. It runs M1's `grab.rs` unchanged on Mac key codes translated to scan codes.
- **The hotkey's ⌘ and ⌥ releases go through.** The Windows release disguise is off on the Mac.
- **Not Caps Lock by default on the Mac.** The default is still to choose (open below).
- **The tap re-enables itself** when macOS reports a timeout or user input, and its callback does no more than M1's hook: about 0.2 ms here, against a limit somewhere between 1.1 and 1.7 s.
- **Secure input is shown,** not mistaken for a broken hotkey: Hootkey checks `IsSecureEventInputEnabled` when the hotkey seems to do nothing, and says so in the tray.
- **Clicks go through enigo 0.6.1,** as on Windows (D-012).
- **Labels are read on the main thread.**

## Open

- **The default hotkey on the Mac.** ⌘⇧Space worked in the test, but it is Homerow's default too, and Homerow is installed here. Other choices: ⌃⌥Space, a key such as F18 for keyboards that have one, or Caps Lock remapped at the HID level (plan question 3).
- Whether the hook needs a watchdog of its own, given the freeze reported when Accessibility is revoked with an active tap (not tested, as agreed).
- The ISO and ANSI swap, by pressing the two keys.
