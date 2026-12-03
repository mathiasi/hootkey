# Spike K: what `uiAccess` gives Hootkey on Windows

Status, 2026-12-03: measured, with the gaps listed under "Not measured". The proposed decision is D-048. You haven't accepted it yet, and the default build is unchanged.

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
  - **The control.** At the start and end of every run, every marker on the bare desktop was seen: 2,760 of 2,760, in 10 of 10 checks.
- **Walks:**
  - A typed Caps Lock walks every popup with Hootkey's own query (`hootkey_a11y`'s `Walker` and `clickable`). It also walks the window in front if that window is elevated.
  - `--walk-popups` does the same for each popup, 700 ms after it appears.
  - Each walk logs elements, items (what would get hints) and the markers seen inside the items. It outlines the items in green for 4 s. Those outlines are drawn on the same overlay and can cover a marker.
- **The runs,** all on 2026-12-03:

  | Run | Build | Driven by | Length | What was opened |
  | --- | --- | --- | --- | --- |
  | plain 1 | plain | Claude: injected Caps Lock, a test notification | 30 s | a notification |
  | plain 2 | plain, `--walk-popups` | Claude, by computer use | 480 s | Start, Search twice, quick settings |
  | probe 1 | probe | Claude | 300 s | nothing that showed (notifications were held back); the machine locked once |
  | probe 2 | probe | Claude | 600 s | a notification, Start, Search twice, quick settings (left open for 400 s) |
  | probe 3 | probe | you, by hand | 480 s | the notification centre, the overflow flyout, the taskbar preview 3 times, an elevated Task Manager; the machine locked once |

## What it shows

### 1. The `uiAccess` overlay is above Windows' own popups

The plain build's overlay and a window with Hootkey's exact styles were in band 1. The probe's were in band 2 (`ZBID_UIACCESS`), in all 3 probe runs.

Markers seen, of those inside the popup's window. Sums over all samples.

| Popup | Window | Band | Plain build | `uiAccess` build |
| --- | --- | --- | --- | --- |
| Notification | ShellExperienceHost, 396×200 | 4 | 0 of 432 (24 samples) | 432 of 432 (24 samples) |
| Start | StartMenuExperienceHost, 2560×1392 | 6 | 1,944 of 2,640 (3 samples); 0 of 168 inside its 35 items | 2,640 of 2,640 (3 samples) |
| Search | SearchHost, 858×890 | 6 | 0 of 588, twice (3 samples each) | 588 of 588, twice |
| Quick settings | ShellHost `ControlCenterWindow`, 384×1392 | 4 | 78 of 132 (first sample); 0 of 23 inside its 17 items | 49,896 of 49,896 (378 samples, open for 400 s) |
| Notification centre | ShellExperienceHost, 360×1392 | 4 | not measured | 753 of 792 (6 samples); 87 of 87 inside its 90 items |

- **Start's and quick settings' windows are larger than what they draw.** Outside the panel they are clear, so the plain build's markers show there. Inside the items, which is where hints go, the plain build had none.
- **The notification centre's 39 unseen markers** were all in the 3 samples taken while the walk's green outlines were up (119 of 132 each). The 3 samples before them saw all 132.
- **The taskbar moves to band 6** while Start, Search or quick settings is open (6 of 6 openings). No marker centre falls inside its 48 px, so this spike says nothing about drawing over it.

### 2. The taskbar preview: probably below the overlay, but the thumbnails aren't items

- **Hovering a taskbar button** showed explorer's `XamlExplorerHostIslandWindow` in band 7. It covers the whole 2560×1440 monitor and is clear except for the preview (3 times, probe 3).
- **In 9 of its 14 samples, every marker on that monitor was seen** (880 of 880). That includes 5 samples in a row, over 4 s, while the first preview was up. A preview drawn above the overlay would have hidden the markers under its thumbnails.
- **In the other 5 samples, no marker on the monitor was seen** (0 of 880). In all 5, a small band-7 window had appeared too (`Xaml_WindowedPopupClass`, 309×41, 320×57 or 314×57). It appeared 3 times, and each time every marker on the monitor went. Its own markers were unseen too (0 of 20, over 4 samples).
  - Being covered can't explain this. These windows are small, and the large one is clear.
  - Something hid the whole overlay on that monitor. The likeliest cause is peek, which hides the other windows while a thumbnail is hovered. That is a guess: nobody looked at the screen.
- **Hootkey's walk doesn't make hints of the thumbnails:**
  - With the preview up: 8 elements and no item (n = 1).
  - While a thumbnail was hovered: 12 elements and 1 item, a 32×32 button (n = 1). That is probably the thumbnail's close button.
  - Why the thumbnails don't pass the rule isn't measured. The spike now logs each walked element's control type, but that build hasn't been run on a preview.

So `uiAccess` probably solves the drawing for the preview, apart from peek. But the preview still gets no hints until the walk or vision finds the thumbnails.

### 3. Finding the popups

- **With `uiAccess`, `EnumWindows` leaves nothing out.**
  - Plain build: it returned 636 of the 709 top-level windows that `FindWindowEx` found (4 of 4 hotkeys).
  - Probe: it returned all of them, 718 to 724 (6 of 6 hotkeys).
  - It listed the windows in bands 4, 6, 7, 14 and 17. The plain build's `EnumWindows` left out every band-4 and band-6 window it met.
- **`FindWindowEx` over the whole desktop** took 0.3–1.3 ms in the plain build (n = 4) and 0.2–1.0 ms in the probe (n = 5). Once it took 12.3 ms, while Task Manager was starting.
- **Hootkey's query walks every popup from either build:**

  | Window | Elements | Items | Walk | Build, n |
  | --- | --- | --- | --- | --- |
  | Notification | 12 | 5 | 6–18 ms | plain, 4 |
  | Start | 48 | 35 | 122 ms | plain, 1 |
  | Search | 74 | 32 | 90 ms | plain, 1 |
  | Quick settings | 38 | 17 | 23 ms | plain, 1 |
  | Notification centre | 127 | 90 | 64 ms | probe, 1 |
  | Taskbar, while Start or Search is open | 34 | 27 | 21–58 ms | plain, 3 |
  | Taskbar preview | 8–12 | 0–1 | 13–16 ms | probe, 2 |
  | Task Manager, elevated | 198–233 | 45–54 | 1.2–1.9 s | probe, 2 |

  - Once, Search was walked 0.7 s after it opened and had only 2 elements, before its content had loaded. A walk at the hotkey, as Hootkey does, would come later.
  - The overflow flyout (`TopLevelWindowForOverflowXamlIsland`, 234×194) is in band 1, as ordinary windows are. So Hootkey's usual path probably covers it already. It wasn't walked, and the plain build wasn't tried on it.

### 4. Elevated windows

- **Task Manager**, elevated at High integrity, was in front, and you typed Caps Lock twice. The probe's hook saw both presses (2 of 2).
- **Its walk** returned 45 and 54 items. The first took 1.85 s. The second took 1.20 s, after waiting 1.5 s for the first.
- **The overlay was above it:** 742 of 743 markers inside the items were seen.
- **The plain build over an elevated window wasn't measured.** M1's plan says its hook sees nothing there; this spike didn't check.

In all, the probe's hook saw 6 typed presses in probe 3, and each was handled. The 4 not over Task Manager took 4–89 ms from the press to the end of the walk.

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
- **`Stop-Process` from a medium shell** was denied too. Each probe run had to run to its time limit.
- **Its tray icon was added** (3 of 3 runs). No click on it reached the probe in probe 3. The log doesn't show whether you clicked it. Explorer runs at medium, so its callback is a message from medium to High, which UIPI drops too.
- **The spike's `--allow-messages`** lets those messages through with `ChangeWindowMessageFilterEx`. It wasn't run.

### Also seen

Lenovo's `tposd.exe` already has a band-2 window, so another `uiAccess` program on this machine draws in the same band.

## What `uiAccess` would cost Hootkey

- **A certificate Windows trusts**, in `LocalMachine\Root`. That is an administrator's step, once per certificate.
  - **What it trusts:** anything signed with its key. The spike's certificate is for code signing only, and it is an end entity, so it can't sign other certificates.
  - **The key must last** to sign every build. D-029 keeps the Mac's key in a container volume. Whoever can use the key can sign programs this machine trusts.
- **An administrator's copy into Program Files** for every build.
- **A High-integrity process:**
  - Medium tools can't message it or stop it. That includes `hootkey quit`, unless it lets the messages through, and the tray icon, the same way.
  - Scripts that start it with `CreateProcess` get error 740.
- **It must not act over the lock screen** (section 5).
- **Two builds** if the default stays as it is: the plain one, and the signed one for Program Files.

## Not measured

- **The taskbar preview,** by eye: whether hints show over the thumbnails, and whether peek hides them. Also why its thumbnails aren't items, from the element types the spike now logs.
- **The plain build over an elevated window:** its hook and its walk.
- **`--allow-messages`:** whether `quit` and a tray click get through.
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
