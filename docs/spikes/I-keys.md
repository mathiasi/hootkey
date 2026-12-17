# Spike I: the keyboard and clicks on macOS

Status, 2026-11-26: **done, decision accepted** (see "The decision"). Caps Lock is out as the Mac's hotkey, by your choice after runs 1–3; on 2026-11-27 you chose ⌘⇧Space instead.

**Run 8, 2026-12-11:** Caps Lock remapped to F18 at the HID level passes the two counts of the Caps Lock rule that the tap failed. Its 10 ms passed from the event's timestamp to the callback; the time before the timestamp wasn't measured. On 2026-12-11 you chose it as the Mac's default: D-072, with the app's own run.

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

So an event tap can't make Caps Lock a hotkey on the Mac. The remap to F18 (plan question 3) wasn't tried then, since you dropped Caps Lock as the trigger. It can, below the tap: see the next section.

## Caps Lock remapped

Run 8, 2026-12-11, `mac-keys remap`, asked after Karabiner-Elements was seen to remap Caps Lock cleanly. Its restore paths were checked on 2026-12-08 without key presses.

**Why a tap can't, and Karabiner can.** macOS handles Caps Lock in `IOHIDKeyboardFilter`, a plugin of the HID event system between the keyboard's service and WindowServer. Its `filter()` ([IOHIDFamily](https://github.com/apple-oss-distributions/IOHIDFamily/blob/main/IOHIDEventSystemPlugIns/IOHIDKeyboardFilter.mm)) runs three steps in this order:
1. It remaps keys (`processKeyMappings`).
2. It holds Caps Lock back (`processCapsLockDelay`, `kCapsLockDelayMS` 75): the 80 ms above, and why quick taps vanish.
3. It switches caps lock and the light on the press (`processCapsLockState`).

A session-level tap sees events only after all three, which is why dropping them changed nothing in run 2. Karabiner doesn't capture keys with a tap; its `DEVELOPMENT.md` gives the same reason. A root daemon seizes each keyboard (`kIOHIDOptionsTypeSeizeDevice`) and reads its raw keys. What its rules make goes out through its own DriverKit virtual keyboard, the only keyboard the filter then sees. That costs a root daemon, a system extension you approve, DriverKit entitlements that Apple grants, and Input Monitoring.

**The remap.** `UserKeyMapping` ([TN2450](https://developer.apple.com/library/archive/technotes/tn2450/_index.html), what `hidutil property --set` writes) is applied in step 1. So Caps Lock mapped to F18 (`0x700000039` to `0x70000006D`) never reaches the delay or the switch. The filter restricts only remaps of letters, digits and punctuation (`_IOHIDIsAlphaNumericKey` in [IOKitUser](https://github.com/apple-oss-distributions/IOKitUser/blob/main/hid.subproj/IOHIDLibPrivate.c)), and Caps Lock is none of them.
- **Set by the spike itself,** an ordinary signed app: `IOHIDEventSystemClientSetProperty` on a simple client, the first of the three ways it tried. Since the PR's review it tries two: hidutil, the third, ran as a child that could set the mapping after the spike was gone. Every keyboard read it back within 0.5 s. No root, no entitlement, no hidutil.
- **Put back** however the run ended, checked with `mac-keys mapping`:

  | How the run ended | Put back by |
  | --- | --- |
  | Normally | the spike, at its end |
  | SIGINT to the spike | its watchdog, 0.16 s later |
  | The spike frozen (SIGSTOP) | its watchdog, which killed it at its deadline and put the mapping back 0.2 s later |
  | SIGKILL to the spike and its watchdog | `mac-keys unmap` |

- **The original** waits in `~/Library/Application Support/dev.hootkey.mac-keys/remap-restore-<pid>.json`, a file for each run. It is written whole, through a temporary file, before anything changes. A watchdog puts back only its own run's file, and `remap` and `unmap` only those of runs that are gone; `unmap` refuses while a remap, of any build, holds the lock below. A second `remap` refuses while another runs: each holds a lock file from before it looks for other runs until it ends, so two started together can't both pass. Each puts the original back only while some keyboard still maps Caps Lock to F18, and deletes the file once every keyboard reads the original back. With no keyboard to read, or a mapping it can't read, the file stays for a later try. The one exception: if every keyboard reads and none maps Caps Lock to F18 any more, someone changed the mapping during the run, and the file is deleted with nothing put back, so `unmap` can't bring that original back later; hidutil can, from the line each run prints before it changes anything. These came after the runs, from the PR's review, and were checked again without keys: a 3 s run, a second run refused during a first, SIGINT, and `kill -9` on both followed by `unmap`. No mapping comes back as an empty list, which hidutil shows as `(` rather than `(null)`. The filter treats both as no mapping.

**Against the rule,** with you watching the light and the letters. Same Mac and macOS as runs 1–7, the built-in keyboard. Hootkey was running too; its tap ignores F18.

| Rule | Runs 1–3, the tap only | Run 8, remapped |
| --- | --- | --- |
| One press gives exactly one hotkey | **fails:** quick taps send nothing | **passes:** 22 presses, 22 hotkeys, 4 quick taps of 50–65 ms included |
| Never toggles caps lock | **fails** | **passes:** caps lock never changed |
| Adds at most 10 ms | **fails:** about 80 ms | **not measured end to end:** 0.22 ms at p50 and 0.36 ms at most from the event's timestamp to the callback; the time from the press to the timestamp wasn't measured |

- **The hotkey comes on the press,** 50–120 ms before each release. Run 1's switch came at or after the release. So the 75 ms hold of Caps Lock is gone, as the filter's order says: it holds Caps Lock's usage, which the remap replaces first. Nothing timed a press against its event, though.
- **Caps Lock itself never showed:** no raw system event (subtype 211), no modifier change.
- **Held for 1.5 s:** one hotkey, and 12 repeats, all swallowed.
- **The grab:** six rounds of Caps Lock and two letters, and one of Caps Lock and Esc. Every label key was swallowed, and only your 3 control letters reached the window. Six other key-downs passed with the grab off and typed nothing. No key stuck.
- **Shift + Caps Lock** (run 8b, 20 s): the tap swallows Shift + F18, and the spike sets caps lock on each keyboard service (`HIDCapsLockState`, which Apple documents to set the light too). 6 presses switched it on and off in turn, 20–40 ms after each, the first way every time. The first switch flickered on, off, on within 130 ms; the others were clean. The two other ways, the client-level property and the old `IOHIDSetModifierLockState`, switch it too (`mac-keys caps-set`).
- **Run 8's first try crashed** at its first Shift + Caps Lock. The keyboards' service clients outlived the event system client they came from, and IOKit aborts on a property set then. The spike now ties each keyboard to its client's lifetime. The watchdog put the mapping back 0.04 s after the crash.

So Caps Lock can be the Mac's hotkey, through the remap, while Hootkey runs.

**Not measured:**
- From a press to its event's timestamp, with or without the remap.
- A keyboard connected while the mapping is set: whether the client-level property reaches it.
- Sleep and wake.
- A `UserKeyMapping` you already have. It is merged and put back by design, but this Mac had none.
- Caps Lock changed in System Settings' modifier keys. That remap is applied before `UserKeyMapping`, so Caps Lock would arrive as what it was changed to.
- Whether the light follows on an external keyboard.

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

**The swap, checked by pressing the keys, 2026-11-27:** the keyboard is ISO, and sends ISO's codes. `mac-keys swap`, two runs, one key each, typed by you into the spike's own window:

| Key | Presses | Code | Shows | Keyboard type in each event |
| --- | --- | --- | --- | --- |
| Left of 1 | 3 | `0x0A`, `kVK_ISO_Section` | `$` | 92, ISO |
| Left of Z | 5 | `0x32`, `kVK_ANSI_Grave` | `<` | 92, ISO |

So `keymap.rs`'s table is right for this keyboard with `iso` true: `Backquote`, the key left of 1, is `0x0A`. What is wrong is where `iso` came from.

**`LMGetKbdType` can't say which keyboard this is.** It follows the last key event, from any source:
- Spike I read ANSI.
- Three runs of `layout`, after more than an hour without input, read ISO.
- The first `swap` run read ISO before and after.
- The second read **ANSI (type 40) before** and ISO after your presses. Between the two runs, something sent key events marked ANSI; what, isn't known. The spike's own injected keys may also explain Spike I's reading.

Each event's own keyboard type (`kCGKeyboardEventKeyboardType`) said ISO for all of your keys. So the backend decides per event, from that field, which code is which key.

**What reading the layout costs**, 2026-11-27, `layout`, three runs of 200 rounds on the main thread: the current input source, then what the alphabet's 10 keys show.

| | p50 | p95 | max |
| --- | --- | --- | --- |
| The input source | 0.8–1.0 µs | 0.9–1.0 µs | 3.1 µs |
| The 10 glyphs | 0.6–0.8 µs | 0.7–0.8 µs | 1.5 µs |
| Both | 1.4–1.8 µs | 1.6–2.0 µs | 4.8 µs |

So the engine can read the layout at every hotkey, as on Windows. These are warm reads: `layout` had read the layout once before the rounds.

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

Accepted on 2026-11-26; the default hotkey was chosen on 2026-11-27. It is [D-032](../decisions/2026-11-26-D-032.md).

- **The Mac's keyboard hook is an active event tap** at the session level, at the head, on its own thread with its own run loop, needing Accessibility only. It runs M1's `grab.rs` unchanged on Mac key codes translated to scan codes.
- **The hotkey's ⌘ and ⌥ releases go through.** The Windows release disguise is off on the Mac.
- **The Mac's default hotkey is ⌘⇧Space,** not Caps Lock.
- **The tap re-enables itself** when macOS reports a timeout or user input, and its callback does no more than M1's hook: about 0.2 ms here, against a limit somewhere between 1.1 and 1.7 s.
- **Secure input is shown,** not mistaken for a broken hotkey: Hootkey checks `IsSecureEventInputEnabled` when the hotkey seems to do nothing, and says so in the tray.
- **Clicks go through enigo 0.6.1,** as on Windows (D-012).
- **Labels are read on the main thread.**

## Open

- ~~Whether Caps Lock, through the remap, becomes the Mac's default hotkey again (run 8).~~ Yes, chosen 2026-12-11: D-072, which supersedes D-032's hotkey part.
- Whether the hook needs a watchdog of its own, given the freeze reported when Accessibility is revoked with an active tap (not tested, as agreed).
- ~~The ISO and ANSI swap, by pressing the two keys.~~ Done 2026-11-27 (Labels): ISO's codes, and the keyboard type comes from each event.
- What sent the key events marked ANSI on 2026-11-27, and what type a real ANSI keyboard's events carry (none here).
