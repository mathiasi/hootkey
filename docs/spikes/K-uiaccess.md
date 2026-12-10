# Spike K: what `uiAccess` gives Hootkey on Windows

Status, 2026-12-03: measured, with the gaps listed under "Not measured". The decision is D-048, accepted on 2026-12-03. The default build is unchanged. The signed build was made on 2026-12-10; D-048 says how, and what was checked with it.

The tool is [spikes/uiaccess](../../spikes/uiaccess/src/lib.rs). It builds two programs from one source that differ only in their manifest: `uiaccess-probe` asks for `uiAccess`, and `uiaccess-plain` doesn't. The logs are in `%LOCALAPPDATA%\hootkey-spike-k\`, outside the repository. They hold executable names, window classes, bands, sizes, counts and times. They hold no window titles, element names, text or pixels.

## Why

M1 and M2 left `uiAccess` out because it needs code signing (M1.md, Risks; PLAN.md). In daily use that is now the limit: Windows' own popups and the taskbar's previews get no usable hints. M1 found the cause for popups on 2026-11-24. `EnumWindows` leaves their windows out, and they sit in z-order bands above the overlay's band 1. The plan was to "do both parts with `uiAccess`, after a test that it puts the overlay above these popups". This is that test.

## How it was measured

- **The machine:** Windows 11 Enterprise 10.0.26300 with three monitors: the 2560×1600 built-in panel and two 2560×1440 monitors. The main taskbar and every popup were on one of the 2560×1440 monitors. The user is an administrator with a split token. `EnableSecureUIAPaths` is 1.
- **Signing:**
  - The probe was signed with a self-signed code-signing certificate, "CN=Hootkey Spike K (local test)". It lasts 30 days and was made on the host with a non-exportable key. The key was deleted right after signing.
  - You put the certificate in `LocalMachine\Root` and copied the programs to `C:\Program Files\Hootkey Spike K\`, as administrator.
  - The probe in Program Files was built from the commit "Spike K: the uiAccess probe, as signed for the runs". The signed exe's SHA-256 is `C8AEBC6CA78A0A893F115BF6532B3219B4350372A1447A0A0262D721061DB781`.
- **What `run` does:**
  - **Markers.** It draws a marker grid on every monitor: magenta squares of 8×8 px, one every 64 px. They sit on layered windows with Hootkey's overlay styles (topmost, tool window, no-activate, layered, click-through, D-016's `NonRudeHWND`).
  - **Popups.** Every 250 ms it lists the top-level windows with `FindWindowEx`. Another process's window counts as a popup if it is outside band 1 or missing from `EnumWindows`.
  - **Samples.** It reads the screen (`BitBlt` with `CAPTUREBLT`) at the centre of every marker inside a popup, 300 ms after the popup appears and then once a second. A magenta centre means the overlay is above that window at that point. Only the count is kept.
  - **The control.** At the start and end of every run, every marker on the bare desktop was seen: 2,760 of 2,760, in 14 of 14 checks.
- **Walks:**
  - A typed Caps Lock walks every popup with Hootkey's own query (`hootkey_a11y`'s `Walker` and `clickable`). It also walks the window in front if that window is elevated.
  - `--walk-popups` does the same for each popup, 700 ms after it appears. In plain 3, each walk also logged its elements' control types.
  - Each walk logs elements, items (what would get hints) and the markers seen inside the items. It outlines the items in green for 4 s. Those outlines are drawn on the same overlay and can cover a marker.
- **The runs,** all on 2026-12-03:

  | Run | Build | Driven by | Length | What was opened |
  | --- | --- | --- | --- | --- |
  | plain 1 | plain | Claude: injected Caps Lock, a test notification | 30 s | a notification |
  | plain 2 | plain, `--walk-popups` | Claude, by computer use | 480 s | Start, Search twice, quick settings |
  | probe 1 | probe | Claude | 300 s | nothing that showed (notifications were held back); the machine locked once |
  | probe 2 | probe | Claude | 600 s | a notification, Start, Search twice, quick settings (left open for 400 s) |
  | probe 3 | probe | you, by hand | 480 s | the notification centre, the overflow flyout, the taskbar preview 3 times, an elevated Task Manager; the machine locked once |
  | plain 3 | plain, `--walk-popups`, with control types | you, by hand | 177 s, stopped with `quit` | the taskbar preview, an elevated Task Manager, the overflow flyout, the notification centre |
  | probe 4 | probe, `--allow-messages` | you, by hand | 50 s, stopped with `quit` | the overflow flyout and its tray icon, the taskbar preview |

## What it shows

### 1. The `uiAccess` overlay is above Windows' own popups

The plain build's overlay and a window with Hootkey's exact styles were in band 1. The probe's were in band 2 (`ZBID_UIACCESS`), in all 4 probe runs.

Markers seen, of those inside the popup's window. Sums over all samples.

| Popup | Window | Band | Plain build | `uiAccess` build |
| --- | --- | --- | --- | --- |
| Notification | ShellExperienceHost, 396×200 | 4 | 0 of 432 (24 samples) | 432 of 432 (24 samples) |
| Start | StartMenuExperienceHost, 2560×1392 | 6 | 1,944 of 2,640 (3 samples); 0 of 168 inside its 35 items | 2,640 of 2,640 (3 samples) |
| Search | SearchHost, 858×890 | 6 | 0 of 588, twice (3 samples each) | 588 of 588, twice |
| Quick settings | ShellHost `ControlCenterWindow`, 384×1392 | 4 | 78 of 132 (first sample); 0 of 23 inside its 17 items | 49,896 of 49,896 (378 samples, open for 400 s) |
| Notification centre | ShellExperienceHost, 360×1392 | 4 | 35 of 660 (5 samples); 0 of 87 inside its 90 items | 753 of 792 (6 samples); 87 of 87 inside its 90 items |

- **Start's and quick settings' windows are larger than what they draw.** Outside the panel they are clear, so the plain build's markers show there. Inside the items, which is where hints go, the plain build had none.
- **The notification centre's 39 unseen markers** were all in the 3 samples taken while the walk's green outlines were up (119 of 132 each). The 3 samples before them saw all 132.
- **The taskbar moves to band 6** while Start, Search or quick settings is open (6 of 6 openings). No marker centre falls inside its 48 px, so this spike says nothing about drawing over it.

### 2. The taskbar preview: under the overlay, but its thumbnails aren't in the tree

- **Hovering a taskbar button** shows explorer's `XamlExplorerHostIslandWindow` in band 7. It covers the whole 2560×1440 monitor and is clear except for the preview. It appeared 4 times with the probe and once with the plain build.
- **With the plain build, the thumbnails hid some markers:** 854 to 859 of 880 were seen in 5 of 6 samples. The thumbnails covered 21 to 26.
- **With `uiAccess`, no thumbnail ever hid a marker.** In 15 of 22 samples, every marker on the monitor was seen (880 of 880). In the other 7, none was seen. No sample was in between. Once, the preview's band-7 tooltip was up as well, and its 5 markers were seen too.
- **Every marker on the monitor disappeared** while a thumbnail was hovered (1 of 6 samples with the plain build, 7 of 22 with `uiAccess`). Each time, the tooltip (`Xaml_WindowedPopupClass`, 309×41 to 320×57) came up with it. Something hides any overlay then, with or without `uiAccess`. Peek, which hides the other windows while a thumbnail is hovered, is the likely cause; that is a guess.
- **By eye, it is the same** (you, in probe 4). The dots were on top of the thumbnails, and they disappeared when you hovered over one.
- **Accessibility shows no thumbnails.** These are the control types of everything Hootkey's query found in the preview (plain build; 2 walks with the preview up, 1 while a thumbnail was hovered):
  - With the preview up: 2 elements, a window and a pane.
  - While a thumbnail was hovered: 5 elements. The tooltip, a text and another pane were added.
  - None of them has an action. In probe 3, the preview had 8 and 12 elements. The only item among them was a 32×32 button, probably a thumbnail's close button.

So `uiAccess` draws hints above the preview, except while a thumbnail is hovered. But accessibility gives nothing to hint there. Only vision could find the thumbnails, and that wasn't tried.

### 3. Finding the popups

- **With `uiAccess`, `EnumWindows` leaves nothing out.**
  - Plain build: it returned 636 to 645 of the 709 to 722 top-level windows that `FindWindowEx` found. That leaves out 73 to 77 (9 of 9 hotkeys).
  - Probe: it returned all of them, 715 to 724 (9 of 9 hotkeys).
  - It listed the windows in bands 4, 6, 7, 14 and 17. The plain build's `EnumWindows` left out every band-4 and band-6 window it met.
- **`FindWindowEx` over the whole desktop** took 0.3–1.3 ms in the plain build (n = 4) and 0.2–1.0 ms in the probe (n = 5). Once it took 12.3 ms, while Task Manager was starting.
- **Hootkey's query walks every popup from either build:**

  | Window | Elements | Items | Walk | Build, n |
  | --- | --- | --- | --- | --- |
  | Notification | 12 | 5 | 6–18 ms | plain, 4 |
  | Start | 48 | 35 | 122 ms | plain, 1 |
  | Search | 74 | 32 | 90 ms | plain, 1 |
  | Quick settings | 38 | 17 | 23 ms | plain, 1 |
  | Notification centre | 127 | 90 | 43–64 ms | both, 4 |
  | Taskbar, while Start or Search is open | 34 | 27 | 21–58 ms | plain, 3 |
  | Taskbar preview | 2–12 | 0–1 | 6–16 ms | both, 7 |
  | Task Manager, elevated | 198–233 | 45–54 | 1.2–1.9 s | probe, 2 |

  - Once, Search was walked 0.7 s after it opened and had only 2 elements, before its content had loaded. A walk at the hotkey, as Hootkey does, would come later.
  - The overflow flyout (`TopLevelWindowForOverflowXamlIsland`, 234×194) is in band 1, as ordinary windows are. So Hootkey's usual path probably covers it already. It wasn't walked, and the plain build wasn't tried on it.

### 4. Elevated windows

- **Task Manager**, elevated at High integrity, was in front, and you typed Caps Lock twice. The probe's hook saw both presses (2 of 2).
- **Its walk** returned 45 and 54 items. The first took 1.85 s. The second took 1.20 s, after waiting 1.5 s for the first.
- **The overlay was above it:** 742 of 743 markers inside the items were seen.
- **Without `uiAccess`, the hook saw nothing over it.** In plain 3, Task Manager was in front while you pressed keys, as you confirmed. The hook counted keys over 3 programs, and Task Manager wasn't one of them (n = 1). That matches M1's plan.

In all, the probe's hook saw 6 typed presses in probe 3 and 3 in probe 4, and each was handled. The 4 not over Task Manager took 4–89 ms from the press to the end of the walk.

### 5. The lock screen (by accident)

The machine locked twice during probe runs, while you were away (n = 2).

- **Every marker in the lock screen's windows was seen.** Those are explorer's `LockScreenInputOcclusionFrame` and `LockScreenBackstopFrame` and LockApp's window, all in band 17, and `BioFeedbackUX` in band 14. In probe 3 that was 201,996 of 202,000 over 202 samples, and LockApp's 2,640 of 2,640.
- **When the sign-in screen came,** `BitBlt` failed with 0x80070005, 6 times.
- **The hook counted 4 typed keys** with LockApp in front.
- **So the capture says the `uiAccess` overlay is drawn over the lock screen.** Nobody looked at the screen, and the plain build wasn't tried there. If it holds, a `uiAccess` Hootkey must hide its hints and ignore the hotkey while the session is locked.

### 6. Starting it

Each case was tried once.

- **`CreateProcess` on a `uiAccess` program fails with 740** ("requires elevation"). It does so in Program Files and out of it, signed or not. Rust's `std::process::Command` uses `CreateProcess`.
- **`ShellExecuteEx`** gives different results by case:
  - **Unsigned, or outside a trusted root:** 0x8007202B ("a referral was returned from the server"), in and out of Program Files.
  - **Signed and trusted but outside Program Files:** it starts without saying anything, *without* `uiAccess`, at medium integrity.
  - **Signed, trusted and in Program Files:** `uiAccess`, at **High integrity**. It is not elevated (elevation type 3, limited), and it stays in the parent's job.
- **From shells:** PowerShell 7's `&`, Windows PowerShell 5.1's `&`, `cmd /c` and `Start-Process` all started it with `uiAccess`. The shells fall back to `ShellExecute` after the 740.

### 7. Quitting it, and its tray icon

- **`quit` as Hootkey does it** (`FindWindow`, then a posted `WM_APP` message) failed from a medium process with 0x80070005. That is UIPI: messages from a lower integrity level are dropped.
- **`Stop-Process` from a medium shell** was denied too. So probes 1 to 3 had to run to their time limit.
- **With `--allow-messages`, `quit` works.** That option lets the quit, tray and `TaskbarCreated` messages through with `ChangeWindowMessageFilterEx`. A medium `quit` then reached the probe, and it ended 306 ms later (probe 4, n = 1). It took 307 ms for the plain build (plain 3).
- **The tray icon was added** in 4 of 4 probe runs. Explorer runs at medium, so a click on it is a message from medium to High, as `quit` is.
- **The tray test didn't work.** No click reached either build: not the plain build in plain 3, and not the probe in probes 3 and 4. The plain build should have had one. Either the click wasn't made on the spike's icon, or the spike reads clicks wrong. So nothing is known about the tray.

### Also seen

Lenovo's `tposd.exe` already has a band-2 window, so another `uiAccess` program on this machine draws in the same band.

## What `uiAccess` would cost Hootkey

- **A certificate Windows trusts**, in `LocalMachine\Root`. That is an administrator's step, once per certificate.
  - **What it trusts:** anything signed with its key. The spike's certificate is for code signing only, and it is an end entity, so it can't sign other certificates.
  - **The key must last** to sign every build. D-029 keeps the Mac's key in a container volume. Whoever can use the key can sign programs this machine trusts.
- **An administrator's copy into Program Files** for every build.
- **A High-integrity process:**
  - Medium tools can't message it or stop it. `hootkey quit` works once it lets its message through (section 7). The tray icon probably needs the same.
  - Scripts that start it with `CreateProcess` get error 740.
- **It must not act over the lock screen** (section 5).
- **Two builds** if the default stays as it is: the plain one, and the signed one for Program Files.

## Not measured

- **Vision on the taskbar preview:** whether it finds the thumbnails.
- **The plain build's walk over an elevated window.** Only its hook was tried.
- **The tray icon:** whether a click reaches a `uiAccess` Hootkey (section 7).
- **The lock screen:** on purpose and by eye, and with the plain build.
- **Other ways to start it:** the Run key, the Startup folder, Task Scheduler, and `AttachConsole` for the command line in a program started with `ShellExecute`.
- **Hootkey's real overlay:** a DirectComposition window (D-011, D-021) in band 2, and D-023's raise, there. The spike's overlay is a layered window, and a window with Hootkey's styles got band 2, but nothing was drawn through DirectComposition.
- **Other setups:** popups on the other monitors, other elevated programs than Task Manager, and other Windows versions.
- **Costs:** idle cost, and what a High-integrity Hootkey's files mean for medium tools that read them.

## To clean up

Both steps need an administrator's PowerShell:

```powershell
Remove-Item Cert:\LocalMachine\Root\8039313C8BCC0E0C4CDC4B7FCA6A6B5704A725DF
```

```powershell
Remove-Item -Recurse 'C:\Program Files\Hootkey Spike K'
```

The certificate expires on 2027-01-02, and its private key is already gone. Keep both if more runs are wanted.
