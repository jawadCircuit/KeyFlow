# KeyFlow

**A Windows keyboard shortcut remapper written in Rust.** Browse real shortcuts by category, replace any of them with a key combination of your own — **including the `Win+…` combinations Windows normally keeps for itself** — or add brand-new hotkeys that type text, send key chords, open programs, launch URLs or pause KeyFlow itself.

[![Rust](https://img.shields.io/badge/Rust-edition%202024-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?logo=windows&logoColor=white)](#requirements)
[![Status](https://img.shields.io/badge/status-beta%20%C2%B7%20v0.6.10-e0a020)](#known-limitations)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

> **Beta.** KeyFlow is a working early build, not finished software. It changes how your keyboard behaves, so read [Known limitations](#known-limitations) before relying on it.

---

## Why

Windows gives you no built-in way to remap a shortcut like *Win+E* or *Ctrl+T* to something you'd rather press. KeyFlow sits between your keyboard and Windows with a low-level keyboard hook (`WH_KEYBOARD_LL`): when you press one of **your** combinations, it swallows the event and performs the **action** you assigned instead.

That includes shell-owned combinations such as `Win+E`, `Win+R`, `Win+D`, `Win+L` or `Win+Shift+S`. The trick is that KeyFlow holds the Win key back from Windows and only decides what to do when the next key — or the Win release — arrives, so Explorer never gets a chance to claim the combination first. Details in [How it works](#how-it-works).

No drivers, no registry hacks, no background service. One executable and one `keyflow.toml` file.

## Features

- **Replace shortcuts** — 105 real shortcuts across 9 categories (Windows, Explorer, Browser, VS Code, Office, Design, Terminal, Gaming, General), with instant search. Click **Replace**, press your new keys (Win combos included) and the two shortcuts **swap**: your new keys run the shortcut, and the old shortcut sends the new keys so it keeps that combination's native Windows action. Example: **Open File Explorer** (`Win+E`) → **Replace** → press `Win+Q` ⇒ `Win+Q` opens Explorer and `Win+E` opens Search. **✕ Undo** removes both sides of the swap.
- **Windows-key combinations as triggers** — assign `Win+E`, `Win+R`, `Win+D`, `Win+L`, `Win+Shift+S`, `Win+Alt+R` … to anything you like. Any `Win+` combination you have *not* assigned still does exactly what Windows normally does, and tapping Win alone still opens the Start menu. If none of your rules use Win, KeyFlow never touches the Win key.
- **Custom keys** — bind any combination to one of five actions:

  | Action | What happens when you press it |
  |---|---|
  | **Text** | Types the text for you (Unicode-safe, supports newlines and tabs) |
  | **Keys** | Sends another shortcut, e.g. `Ctrl+Shift+Esc` |
  | **Program** | Opens a program or file via the Windows shell |
  | **URL** | Opens a link in your default browser |
  | **Toggle** | Pauses / resumes KeyFlow instantly |

- **Autosave** — every change is written immediately to `keyflow.toml` next to the executable, and restored on the next launch.
- **One-click updates** — KeyFlow checks for a newer release in the background when it starts. If there is one, a small **Update to vX.Y.Z** button appears in the header: one click downloads the new `keyflow.exe`, swaps it in and restarts. Nothing is installed unless you press it. See [Updates](#updates).
- **Pause / Resume** — one button in the header, or a Toggle hotkey, suspends all rules without closing KeyFlow.
- **Stays running in the notification area** — closing the KeyFlow window hides it to the tray icon instead of quitting, so your hotkeys (Replace and Custom alike) keep working. Left-click the tray icon to reopen the window; right-click it for **Open KeyFlow** / **Quit KeyFlow**. Only **Quit KeyFlow** ends the process and stops the rules. Launching `keyflow.exe` again while it's already running just brings the existing window back.
- **Start with Windows** — a checkbox in the header registers (or removes) KeyFlow in Windows' per-user startup list (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` as `"<path>\keyflow.exe" --minimized`). After every reboot or sign-in KeyFlow starts **silently in the notification area — no window opens** — with your rules already active; left-click the tray icon whenever you want the window. No administrator rights are needed, and the checkbox reflects what Windows actually has on the next start.
- **No feedback loops** — keys injected by KeyFlow are flagged (`LLKHF_INJECTED`) and ignored by the hook, so a rule can never trigger itself.

## Requirements

- Windows 10 or 11 (x64).
- [Rust](https://rustup.rs/) **1.85 or newer** (the project uses the 2024 edition) with the `stable-x86_64-pc-windows-msvc` or `stable-x86_64-pc-windows-gnu` toolchain.
- Administrator rights **only** if you want remaps to work inside elevated (admin) windows.

## Build & run

```bash
git clone https://github.com/jawadCircuit/KeyFlow.git
cd KeyFlow

# debug build
cargo run

# release build
cargo build --release
# → target\release\keyflow.exe
```

Copy `keyflow.exe` into a folder you can write to (for example `D:\Tools\KeyFlow\`) — that is where `keyflow.toml` will be created.

Release builds are a GUI-subsystem executable, so launching `keyflow.exe` opens the KeyFlow window and **no console window**. Debug builds (`cargo run`) keep the console for diagnostics. Hook or startup errors in a release build are appended to `keyflow.log` next to the executable.

## Usage

1. **Start KeyFlow** (right-click → *Run as administrator* if you want it to work in admin windows).
2. **Replace shortcuts** tab — pick a category, search if you like, hit **Replace** on a row, then press the combination you want to use instead (for example `Win+Q` or `Win+Shift+S`). Press `Esc` to cancel. The row turns green, shows the new combination (**with Win+Q**) and **✕ Undo**. The old shortcut is handed the new combination, so nothing is lost: replacing *Open File Explorer* (`Win+E`) with `Win+Q` makes `Win+E` open Search (what `Win+Q` did natively) while `Win+Q` opens Explorer. **✕ Undo** removes both rules. As soon as a Replace is saved, focus is handed back to the window you were in before KeyFlow (or, if you closed it, the topmost app window behind KeyFlow), so you can test the new combination on that window — replacing *Close window* (`Alt+F4`) with `Win+Q` and pressing `Win+Q` closes that other window, not KeyFlow.
3. **Custom keys** tab — click **Click, then press keys**, press your combination, choose the action type, type the value (not needed for *Toggle*), then **+ Add hotkey**. If that combination already has a rule, it is overwritten (a confirmation line says so). The action types: **Text** types the text; **Keys** sends another shortcut; **Program** opens a program or file (a full path always works; a plain name like `keyflow` is first looked up in KeyFlow's own folder, then on `PATH`); **URL** opens a link; **Toggle** pauses/resumes KeyFlow. Keys sent by a *Keys* action are tagged as KeyFlow's own and are never fed back into its rules (that is what prevents loops), so a *Keys* action sending `Win+Q` opens Windows Search, not KeyFlow's own `Win+Q` rule. Rows can be removed with **✕**; changes are saved immediately.
4. **Pause / Resume** in the top-right toggles everything on and off.
5. **Closing the window** (the X button or Alt+F4 on KeyFlow) hides KeyFlow to the notification area; your rules keep running. Click the tray icon to bring the window back, or right-click it and choose **Quit KeyFlow** to really exit and release the keyboard hook.
6. **Start with Windows** (checkbox in the header) — tick it once and KeyFlow launches by itself every time you sign in to Windows, **starting hidden in the tray**: no window pops up, only the tray icon appears, and your hotkeys work right away. Left-click the tray icon when you want the window. Untick it to remove the startup entry again. It is per-user and needs no administrator rights. Your rules are already saved automatically in `keyflow.toml` next to the exe, so the same rules are active on every launch. (You can also start it hidden by hand with `keyflow.exe --minimized`.)

While a hotkey is being captured, the keys you press are swallowed — the combination is recorded and nothing else happens. Assigning `Win+E` does not open Explorer on the way, and assigning `Win+L` does not lock the PC.

Example: add a custom hotkey `Ctrl+Alt+G` with action **URL** and value `https://github.com/jawadCircuit/KeyFlow` — pressing it now opens this page.

## How it works

```
          keyboard
             │
             ▼
  WH_KEYBOARD_LL hook (dedicated thread) ──► HookCore state machine (pure Rust, unit-tested)
             │
             ├─ Win down ──► held back (Windows is not told yet)
             │     ├─ Win + key, rule matches ──► swallow key ──► release held modifiers ──► execute_action
             │     ├─ Win + key, no rule ──────► replay Win down, let the key through (native Win+key)
             │     └─ Win released alone ──────► replay a Win tap (Start menu opens)
             │
             ├─ other key, rule matches ──► swallow key ──► release held modifiers ──► execute_action
             └─ anything else ────────────► pass to Windows (CallNextHookEx)

  execute_action
    ├─ Keys   → SendInput: modifier keys down, key, key up, modifiers up (with scan codes)
    ├─ Text   → SendInput with KEYEVENTF_UNICODE per UTF-16 code unit
    ├─ Run    → ShellExecuteW(path)   on a worker thread
    ├─ Url    → ShellExecuteW(url)    on a worker thread
    └─ Toggle → flip `enabled`
```

- **Why `Win+E`, `Win+R`, `Win+L` … used to be impossible.** Windows hands those combinations to the shell the moment it sees the *Win key-down*. When the second key arrived at a low-level hook the shell had already been told "Win is down", so swallowing only that second key left the built-in action running. KeyFlow therefore never lets Windows see the Win key-down while a rule (or a capture) can use Win: the Win key is held back, and the hook decides what happens when the next key — or the Win release — arrives. A matching rule swallows the key and runs the action; no rule means the held Win-down is replayed just before the key passes, so the native shortcut still fires (Windows matches registered `Win+` hotkeys no matter what order the modifiers arrived in). Everything other than the Win key passes through untouched, and without Win rules the Win key is never held at all.
- **Clean modifiers before an action.** Modifiers you are still holding when a rule fires are released with a synthetic key-up before the action's keys are sent, so `Alt+F9 → Ctrl+T` reaches the app as `Ctrl+T`, not `Alt+Ctrl+T`. The physical key-up of such a modifier is swallowed (the OS already saw it go up). KeyFlow matches rules against the modifiers it tracks physically, so keeping the modifier held still triggers the rule again.
- **Capture goes through the hook.** *Replace* and *Click, then press keys* ask the hook for the next combination instead of reading egui key events — egui never reports the Win key on Windows. `Esc` cancels. (A fallback that reads egui key events only exists for the case where the hook could not be installed.)
- **The hook works while KeyFlow itself is in front.** egui's windowing layer (winit) registers the process for Raw Input device notifications the moment its event loop starts. On Windows 11 that makes the system bypass low-level keyboard hooks for keys typed into a window of the registering process — so while KeyFlow's own window was in front (exactly the situation right after clicking **Replace**), the hook never saw `Win+Q`, Windows ran its own Search shortcut, and the capture never completed. KeyFlow uses no raw input device events, so it removes that registration on startup and on its first frame. With the hook seeing every key again, the Windows shortcut is swallowed while the capture is armed (and while a rule uses it).
- **KeyFlow never sends its own actions to itself.** A rule's `Keys`/`Text` action goes to the window in front; if that is KeyFlow (for example the first `Win+Q` right after replacing *Close window* `Alt+F4`), KeyFlow hands focus back to the last other app window you had — or the topmost app window behind it if that one is gone — and waits briefly for the switch before sending the keys. Start, Search, the desktop and other shell windows are never chosen as the target, and if no other app window can take focus the action is dropped instead of hitting KeyFlow.
- **Single source of truth** — `AppState { rules, enabled, replaces }` lives in an `Arc<RwLock<…>>` (`parking_lot`) shared by the hook thread and the egui UI, so edits apply instantly. Rules are cloned out before an action runs, so the hook callback never blocks on a lock held by the UI; saving to disk happens on a snapshot after the lock is released, so a slow save can never stall the hook. `replaces` records which catalog shortcut was swapped with which combination, so **Replace shortcuts** shows the right row as *Replaced* and **✕ Undo** knows both rules it wrote (`Win+Q → Win+E` and `Win+E → Win+Q`).
- **Combo strings** accept `Ctrl`/`Control`, `Alt`, `Shift`, `Win`/`Super`/`Meta`, `A–Z`, `0–9`, `F1–F24` and named keys (`Space`, `Enter`, `Tab`, `Esc`, `Backspace`, arrows, `Home`, `End`, `PgUp`, `PgDn`, `Insert`, `Delete`, `PrintScreen`, `Plus`/`Equal`, `Minus`, `Comma`, `Period`/`Dot`, `Slash`, `Backslash`, `Semicolon`, `Quote`, `Backquote`/`Grave`, `LBracket`, `RBracket`, `CapsLock`, `NumLock`, `ScrollLock`, `Pause`).
- **Matching is exact** — a rule fires only when the currently held modifiers equal the rule's modifiers (e.g. a rule on `Ctrl+K` won't fire on `Ctrl+Shift+K`, and a rule on `Win+E` won't fire on `Win+Shift+E`).
- **The GUI** is [egui/eframe](https://github.com/emilk/egui) 0.31. The `HookCore` state machine has no Win32 dependencies, so `cargo test` covers the Win-key buffering, replay, capture and modifier-release logic.

### Configuration file

`keyflow.toml` is plain TOML — you can edit it by hand while KeyFlow is closed:

```toml
enabled = true

[[rules]]
vk = 84                 # 'T'
mods = 3                # 1 = Ctrl, 2 = Alt, 4 = Shift, 8 = Win  →  Ctrl+Alt+T
action = { Url = "https://github.com/jawadCircuit/KeyFlow" }

[[rules]]
vk = 67                 # 'C'
mods = 9                # Ctrl + Win
action = { Keys = "Ctrl+Shift+C" }

[[rules]]
vk = 80                 # 'P'
mods = 6                # Alt + Shift
action = "Toggle"       # pauses / resumes KeyFlow
```

`vk` is a Windows virtual-key code; `action` is one of `{ Keys = "…" }`, `{ Text = "…" }`, `{ Run = "…" }`, `{ Url = "…" }` or `"Toggle"`.

Replacing *Open File Explorer* (`Win+E`) with `Win+Q` writes two rules plus a record of the swap:

```toml
[[rules]]
vk = 81                 # 'Q'
mods = 8                # Win
action = { Keys = "Win+E" }   # Win+Q opens Explorer

[[rules]]
vk = 69                 # 'E'
mods = 8                # Win
action = { Keys = "Win+Q" }   # Win+E sends Win+Q → native Search

[[replaces]]
original = "Win+E"
trigger_vk = 81
trigger_mods = 8
```

The `[[replaces]]` entries are optional (older config files without them load fine). If you delete one of the rules by hand or from the **Custom keys** tab, the matching `replaces` entry is dropped on the next load/save.

## Updates

KeyFlow keeps itself up to date from this repository's GitHub releases.

- **On startup** a worker thread asks `https://github.com/jawadCircuit/KeyFlow/releases/latest` for the newest release tag (it follows GitHub's redirect to `/releases/tag/<tag>`; no GitHub API key or account is involved, and nothing about you is sent — just a plain HTTPS GET). The request is made with Windows' built-in WinHTTP, so there are no extra network libraries or DLLs to ship.
- **The button** in the header is small and quiet: it reads **Check for updates**, or **Checking…** while the request is in flight. When you're already current, hovering it says *You're on the latest version (v0.6.10)*.
- **When a newer version exists** the button changes to **Update to vX.Y.Z** (with a **Notes** button beside it that opens the release page). Clicking it:
  1. downloads `keyflow.exe` from the release asset (with a live *Updating… 42 %* progress readout);
  2. sanity-checks that the download really is a Windows executable;
  3. renames the running `keyflow.exe` to `keyflow.exe.old`, moves the new file into place (Windows lets a running exe be renamed, just not overwritten);
  4. launches the new `keyflow.exe` and exits the old one. The leftover `.old` file is removed on the next start.
- **If anything fails** (offline, GitHub unreachable, read-only folder) the button becomes **Retry update**, its tooltip gives the reason, and a **Releases** button opens the release page so you can download manually. Rules in `keyflow.toml` are never touched by an update.
- You can build from source instead at any time (`cargo build --release`); the updater simply compares version numbers, so a locally built newer `main` will not be "updated" to an older published release.

## Project layout

```
KeyFlow/
├─ src/
│  ├─ main.rs      rule engine, Win-key-aware hook state machine, input synthesis, config,
│  │               egui UI, unit tests (`cargo test`)
│  └─ update.rs    self-updater: GitHub release check over WinHTTP, download, exe swap, restart
├─ Cargo.toml      keyflow 0.6.10 · Rust 2024 · egui/eframe 0.31 · windows 0.59 · serde + toml · parking_lot · once_cell
├─ LICENSE         MIT
└─ README.md
```

## Known limitations

KeyFlow runs in user mode and plays by Windows' rules — some things are simply out of reach:

- **`Ctrl+Alt+Del` cannot be intercepted or assigned.** It is the Secure Attention Sequence, handled by the kernel below every user-mode hook, so KeyFlow never sees it: it can be neither a trigger nor something an action sends.
- **`Win+L` works as a trigger, not as an action.** KeyFlow can take `Win+L` over as a trigger — pressing it runs your rule instead of locking the PC. But an action that *sends* `Win+L`, or any key pressed while KeyFlow is paused, reaches Windows unchanged, so Windows locks the PC. Other shell combinations used as action keys (`Win+E`, `Win+D` …) likewise do what Windows normally does.
- **Win key timing while Win rules exist.** While at least one rule uses Win, the Win key-down is held back until the next key arrives or until you release it; a single Win press still opens Start (the tap is replayed when you let go). If no rule uses Win, the key is never held. Pausing KeyFlow hands it straight back to Windows.
- **A few system combinations are handled below user mode** and cannot be blocked by any hook, `Ctrl+Alt+Del` being the one that matters in practice.
- **Elevated windows** ignore hooks from a non-elevated process — run KeyFlow as administrator to remap there.
- **Games and apps that read raw input** may not respond to synthesized keys, because `SendInput` does not produce raw-input device events.
- **Exact modifier matching** — the trigger fires only when the held modifiers match the rule exactly.
- **`Run` paths** are passed to `ShellExecuteW` as a single string: a full path always works, a plain name (`keyflow`, `notepad`) is looked up in KeyFlow's own folder first and then on `PATH`. Programs in another folder that is not on `PATH` need their full path; quotes and arguments are not specially parsed.
- **The tray menu is small** — Open KeyFlow / Quit KeyFlow only; Pause / Resume lives in the window header (or a Toggle hotkey). Windows 11 may put the new tray icon into the hidden-icons flyout (`^`) — drag it onto the taskbar to keep it visible.
- **The GUI is minimal** and has had little polish.
- **Other keyboard-hook programs compete for your keys.** Windows calls the most recently installed low-level keyboard hook first, so a script in AutoHotkey (or a similar tool) that maps a combination like `Win+Q` can catch it before KeyFlow does. KeyFlow reinstalls its hook when you start a capture, save a hotkey or pause/resume, which puts it back in front and is enough for rules and capture as long as the other program does not keep re-taking precedence (AutoHotkey re-takes it after it sends keys); if a combination still runs the other program's action, pause or remove that script.
- **Self-update needs internet and a writable folder** — KeyFlow downloads new versions from GitHub, so it must be able to reach `github.com`; and it replaces `keyflow.exe` in place, so if you keep it in a read-only location use the release page instead. The exe is replaced immediately before restarting, so the update takes effect once, on that click — it never runs in the background.
- **Not code-signed**, so Windows SmartScreen may warn the first time you run the built `.exe`.

## Roadmap

- [x] System tray icon (left-click opens the window, right-click Quit)
- [x] Start with Windows toggle (per-user Run key, no admin needed)
- [ ] Pause / Resume from the tray menu
- [ ] Per-application rules
- [ ] Import / export of rule sets
- [ ] Signed release builds and an installer
- [x] Remap shell-owned `Win+…` combinations (Win key held back, replayed natively when no rule matches)
- [x] Hook-driven hotkey capture so `Win+…` can be recorded in the UI
- [x] Automatic update check with a one-click update button in the header
- [ ] Clean up the compiler warnings and split `main.rs` into modules

## Changelog

### v0.6.10 — Custom key "Program" actions accept a plain name like `keyflow`

- **Fixed: a Custom key whose action was Program with a plain name (e.g. `keyflow`) did nothing.** The value was passed to `ShellExecuteW` as-is, and the shell only searches `PATH`, never the folder `keyflow.exe` lives in — `keyflow.log` showed `ShellExecuteW failed for "keyflow" (code 2)`. A bare name is now first looked up next to `keyflow.exe` (`keyflow` → `<keyflow folder>\keyflow.exe`, `notes.txt` → `<keyflow folder>\notes.txt`) before being handed to the shell, so `Win+Q → Program: keyflow` launches KeyFlow, or brings the running KeyFlow window back (single instance), and the failure is logged with the resolved path if anything still goes wrong.
- **Note on `Keys` actions:** keys sent by a *Keys* action are tagged as KeyFlow's own and deliberately never re-enter its rules (loop prevention), so `Alt+F4 → Keys: Win+Q` opens Windows Search natively rather than running a `Win+Q` rule. To make a trigger open KeyFlow, use the *Program* action with `keyflow` (or the full path).
- Verified with the real debug build started hidden in the tray: `F9 → Run "keyflow"` resolved to `<debug folder>\keyflow.exe`, the second launcher handed over to the running instance and exited, and the hidden window came up; nothing was written to `keyflow.log`. `cargo test`: 31 passing.

### v0.6.9 — Start with Windows starts quietly in the tray (no window at boot)

- **"Start with Windows" now launches KeyFlow hidden.** The startup entry is `"<path>\keyflow.exe" --minimized`: at sign-in the process starts in the notification area with the keyboard hook installed and every rule active, and no KeyFlow window opens on the desktop. Left-click the tray icon whenever you want the window; closing it hides it back to the tray as before. `keyflow.exe --minimized` does the same when launched by hand.
- **Existing startup entries are upgraded automatically.** If KeyFlow is registered to start with Windows but the stored command is an older/plain form (no `--minimized`, unquoted path, or written by hand), it is rewritten to the current `"<path>" --minimized` form at startup, so the next sign-in is quiet too. The checkbox still shows On for any entry that points at the current exe.
- Verified with the real debug build launched as `keyflow.exe --minimized`: the window exists but stays hidden, the tray icon is present, a custom rule (`F9 → Win+E`) still opens Explorer while the window has never been shown, a tray left-click shows the window, and closing it hides it again. `cargo test`: 30 passing.

### v0.6.8 — Start with Windows toggle

- **New: "Start with Windows" checkbox in the header.** Ticking it writes one value (`KeyFlow` = `"<full path>\keyflow.exe"`) to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, so Windows launches KeyFlow by itself when the user signs in — after every reboot the hotkeys are active without opening anything. Unticking removes the value. Per-user, no administrator rights, and nothing is written to `keyflow.toml`. The checkbox state is read back from the registry on startup and compared with the exe's current path, so an entry written by hand or an installer, or left pointing at a moved/renamed exe, shows the right state; if a change fails, the checkbox reverts and a message explains why.
- Rules were already saved permanently and automatically (`keyflow.toml` next to the exe, loaded on every launch); this closes the "starts at boot" half for every user, since KeyFlow is a portable exe with no installer.
- Verified with the real debug build via UI Automation: clicking the checkbox turns it on and writes the Run value, relaunching shows it still on, clicking it again turns it off and removes the value; the registry was left as it was before the test. Unit tests cover how an entry is matched against the exe path. `cargo test`: 30 passing.

### v0.6.7 — closing the window no longer stops your hotkeys (runs in the notification area)

- **Fixed: after registering a key, closing KeyFlow stopped every rule (custom keys too).** The keyboard hook lives in the KeyFlow process, and closing the window ended that process. Now the close button (or Alt+F4 on KeyFlow) cancels the close and hides the window to a tray icon; the process and its hook keep running, so all rules keep working while KeyFlow is "closed". A one-time notification says KeyFlow is still running and where the icon is.
- **Tray icon:** left-click (or double-click) brings the window back and to the front; right-click shows **Open KeyFlow** / **Quit KeyFlow**. *Quit KeyFlow* removes the icon, ends the process and with it the hook. The icon is re-added automatically if Explorer restarts.
- **Opening `keyflow.exe` again just reopens the existing window.** A second launch of the same install detects the running instance, asks it to show its window and exits without installing a second hook (two instances would otherwise both act on every key). A debug build in `target\debug` and the installed copy are treated as separate installs.
- **Self-update hand-over:** the updater starts the new exe with `--after-update` so the fresh instance is never mistaken for a second launch while the old process is still exiting.
- Verified with the real executable: closing the window hides it while the process stays responsive; a custom key (`F9 → Win+E`) still opens Explorer while hidden; launching the exe again reopens the window and exits the second process; the tray Quit command ends the process and the key stops firing. `cargo test`: 28 passing.

### v0.6.6 — the window no longer freezes after a Replace (or custom-hotkey) capture

- **Fixed: KeyFlow stopped responding right after a Replace was registered ("it works, then crashes").** The UI polled the hook's capture result with `if let Some(..) = CAPTURED.lock().take() { … }`. The mutex guard lived for the whole `if let` block, and inside it `finish_capture()` → `stop_capture()` locks the same mutex again. `parking_lot` mutexes are not reentrant, so the UI thread deadlocked with itself. The rule and the swap were already saved to `keyflow.toml` at that point, which is why the Replace appeared to work and then the app "crashed" (no crash record — the window just stopped pumping messages). The result is now taken out of the mutex before `finish_capture()` runs.
- Verified with the real executable: after capturing `Win+Q` on *Close window* with KeyFlow in front, the UI keeps responding, focus returns to the previous window, and the next `Win+Q` closes that window while KeyFlow stays alive and responsive. `cargo test`: 28 passing.

### v0.6.5 — the focus hand-back after Replace can no longer land on Start, Search or nowhere

- **Fixed: KeyFlow closed itself on the first `Win+Q` after replacing *Close window* (`Alt+F4`) when the remembered previous window was gone (for example, you had just closed it with that very shortcut).** v0.6.4 handed focus back to the last foreign window blindly. If that window had been closed in the meantime, `SetForegroundWindow` failed silently and focus fell to the desktop/Start/Search (cloaked shell windows), which KeyFlow did not recognise as "not me" — so the rule's `Alt+F4` still reached KeyFlow's own window. KeyFlow now only remembers and targets real app windows (another process, visible, not cloaked, unowned, has a title, not a shell/desktop/taskbar class), falls back to the topmost app window behind KeyFlow when the remembered one is unusable, and verifies that the foreground really moved (up to three candidates). If no other app window can take focus, the `Keys`/`Text` action is dropped rather than sent to KeyFlow.
- Verified with the real executable and mouse/keyboard input: after saving `Win+Q → Alt+F4` and closing the previous window (Notepad) with `Win+Q`, focus returns to the next app window, a second `Win+Q` closes that window while KeyFlow stays running, and with no other window open nothing is sent to KeyFlow. `cargo test`: 28 passing.

### v0.6.4 — Replace works while KeyFlow is in front

- **Fixed: clicking Replace and pressing a Windows shortcut (`Win+Q`, `Win+S`, …) opened the Windows action instead of being captured.** egui's windowing layer (winit) registers the process for Raw Input device notifications when its event loop starts. While a window of the registering process is in the foreground, Windows skips low-level keyboard hooks for the keys typed into it — and clicking **Replace** makes KeyFlow's window the foreground one. The hook thread was alive and the hook was installed, but the callback was never called, so `Win+Q` went straight to Windows and opened Search. KeyFlow now removes winit's raw input registration on startup and on its first frame (it uses no raw input device events), so the hook sees every key even while KeyFlow is in front, swallows the combination during capture, and the Windows action never runs.
- **Fixed: the first press after replacing a window-closing shortcut closed KeyFlow itself ("KeyFlow crashed").** Replacing *Close window* (`Alt+F4`) with `Win+Q` makes `Win+Q` send `Alt+F4` to the window in front — right after Replace that was KeyFlow, so KeyFlow closed with no crash record and every later `Win+Q` simply opened Search. Now focus is handed back to the window you were in before KeyFlow as soon as a Replace is saved, and a rule's `Keys`/`Text` action that would go to KeyFlow's own window is redirected to that previous window instead.
- Verified with the real executable: with KeyFlow's window in front, every key press after clicking its title bar now reaches the hook (25/25, previously ~10/25), capturing `Win+Q` on *Open File Explorer* works with KeyFlow in front, and with `Win+Q → Alt+F4` saved, pressing `Win+Q` while KeyFlow is in front closes the previous window (Notepad) and KeyFlow keeps running. `cargo test`: 28 passing.

### v0.6.3 — Replace swaps shortcuts

- **Replace shortcuts now really overrides Windows' own shortcuts.** Pick a shortcut, click **Replace**, press your combination: the new combination runs the shortcut, and the *old* shortcut is handed the new combination, so it keeps doing what the new keys did natively in Windows. Example: **Open File Explorer** (`Win+E`) → **Replace** → `Win+Q` ⇒ `Win+Q` opens Explorer and `Win+E` opens Search. Before this, `Win+E` kept opening Explorer (or did nothing useful) and `Win+Q`'s native Search was simply lost; the old behaviour is described in the v0.6.0 notes below.
- **`✕ Undo` removes both sides of the swap**, and the row now shows *Replaced* with the new combination (**with Win+Q**); hovering explains what each side does. If the new combination already had a rule (for example a Custom key), that rule is overwritten by the replace.
- **Replace records survive restarts.** `keyflow.toml` gains an optional `[[replaces]]` list (written only when you have replaces), so rows still show as *Replaced* after a restart and two rows sharing a shortcut string can no longer be confused with each other. Deleting a rule from the **Custom keys** tab, or overwriting it from **+ Add hotkey**, drops the stale record.
- **Hook robustness.** Saving `keyflow.toml` now happens on a snapshot after the state lock is released, so a slow or failing disk write can never block the keyboard hook callback (Windows silently drops low-level hooks whose callback stalls too long). Debug-build tracing is buffered in memory and flushed by a logger thread for the same reason.
- Verified end-to-end with the real executable and a captured `Win+Q`: `Win+Q` opens Explorer, `Win+E` opens Search, and **✕ Undo** restores both. `cargo test`: 27 passing.

### v0.6.2 — capture wins over other keyboard hooks

- **Fixed: pressing a combination that already has a rule ran the old action instead of being captured.** When another program with a low-level keyboard hook — in practice an AutoHotkey script started at login — installed its hook after KeyFlow, Windows called it first, so the combination was acted on before KeyFlow could see it. KeyFlow now reinstalls its keyboard hook at the moment you click **Click, then press keys** (and after saving a hotkey, finishing a Replace-tab capture, or pausing/resuming), which puts it back at the front of the hook chain and switches modifier/Win-buffer state to what is physically held. Reinstalling is done on the hook thread and the UI waits for it, so no key press races the swap.
- **Fixed: the window stayed on "Press your key combination…" after a capture.** The capture result arrives on the hook thread and only reaches the UI on its next poll; the frame that handled it did not ask for a repaint, so the prompt and the old hotkey stayed on screen until the mouse moved. The UI now repaints immediately once a capture ends (by result or by Esc).
- Verified with an AutoHotkey script running the same hook: clicks on **Click, then press keys** followed by `Win+Q` are swallowed by KeyFlow and shown as the captured hotkey. `cargo test`: 19 passing.

### v0.6.1 — the "Add new hotkey" form is always visible

- **Fixed: the "+ Add hotkey" button could be off-screen.** In **Custom keys**, the *Add new hotkey* form sat below the scrolling list and was clipped on a normal-sized window — you could pick the hotkey and the action, but never reach **+ Add hotkey**, so the rule was never saved and the original shortcut (e.g. `Alt+F4`) kept doing what Windows normally does. The form is now pinned to the bottom of the tab and laid out compactly, so it is fully visible at any window size.
- **Window opens at 900×680** with a minimum size of 620×460.

### v0.6.0 — overrides instead of silent refusals

- **Assigning an already-used combination now overrides it.** In **Custom keys**, clicking **+ Add hotkey** with a trigger that already has a rule used to do nothing at all. It now replaces that rule's action and confirms with a line like *"Overwrote the existing Win+Q hotkey."* The same form now explains what's missing when no hotkey is picked or the value is empty, instead of ignoring the click.
- **`Replace` tab** then only made the new keys run the original shortcut; pressing those keys lost their native Windows action — `Alt+F4` opened Search when it replaced `Win+S`, and `Win+Q` opened Explorer when it replaced `Win+E` while `Win+E` kept opening Explorer too. Since v0.6.3 Replace swaps the two: the old shortcut takes over the new keys' native action (see above).

### v0.5.0 — the "keys stopped working" fix

- **No more console window.** Release builds are now marked as a Windows GUI application (`windows_subsystem = "windows"`), so double-clicking `keyflow.exe` only shows the KeyFlow window. Startup, hook and panic errors go to `keyflow.log` in the same folder instead of a terminal that isn't there.
- **Fixed: `Win+…` shortcuts and every extended key were ignored.** The hook tested `KBDLLHOOKSTRUCT.flags & 0x01` for "injected input", but `0x01` is `LLKHF_EXTENDED` — `LLKHF_INJECTED` is `0x10`. As a result the hook silently dropped the Win key, arrows, Delete, right Ctrl/Alt and other extended keys, so `Win+` rules, many remaps and hotkey capture never fired. It now tests `0x10`, so synthesized keys are still ignored (no feedback loops) and real extended keys are handled.
- **Fixed: `Run` and `URL` actions failed.** The target path/URL was handed to `ShellExecuteW` without a NUL terminator. It is now NUL-terminated, and failure codes are written to `keyflow.log`.
- **Hardened modifier release.** Held modifiers are now released with `SendInput` only after the hook lock is dropped, so synthesized input can never re-enter the state machine while it is locked.
- Verified end-to-end with the real executable: `Ctrl+F9 → Run` and `Win+X → Run` both fire, and `Keys` actions synthesize their chord. `cargo test`: 18 passing.

### v0.4.0

- One-click self-update from GitHub releases (WinHTTP, no extra crates), background check on startup.

### v0.3.0

- Remap shell-owned `Win+…` combinations; hook-driven hotkey capture; `Win+E`, `Win+R`, `Win+L` and `Win+Shift+S` work as triggers.

## Contributing

Issues and pull requests are welcome. If you found a bug, please include your Windows version, the shortcut you tried to remap, and the relevant part of `keyflow.toml`. Run `cargo fmt` and `cargo clippy` before opening a PR.

## License

[MIT](LICENSE) © jawadCircuit
