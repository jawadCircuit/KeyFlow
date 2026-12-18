# KeyFlow

**A Windows keyboard shortcut remapper written in Rust.** Browse real shortcuts by category, replace any of them with a key combination of your own — or add brand-new hotkeys that type text, send key chords, open programs, launch URLs or pause KeyFlow itself.

[![Rust](https://img.shields.io/badge/Rust-edition%202024-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?logo=windows&logoColor=white)](#requirements)
[![Status](https://img.shields.io/badge/status-beta%20%C2%B7%20v0.2.0-e0a020)](#known-limitations)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

> **Beta.** KeyFlow is a working early build, not finished software. It changes how your keyboard behaves, so read [Known limitations](#known-limitations) before relying on it.

---

## Why

Windows gives you no built-in way to remap a shortcut like *Win+E* or *Ctrl+T* to something you'd rather press. KeyFlow sits between your keyboard and Windows with a low-level keyboard hook (`WH_KEYBOARD_LL`): when you press one of **your** combinations, it swallows the event and performs the **action** you assigned instead.

No drivers, no registry hacks, no background service. One executable and one `keyflow.toml` file.

## Features

- **Replace shortcuts** — 105 real shortcuts across 9 categories (Windows, Explorer, Browser, VS Code, Office, Design, Terminal, Gaming, General), with instant search. Click **Replace**, press your new keys, done. **✕ Undo** restores the original.
- **Custom keys** — bind any combination to one of five actions:

  | Action | What happens when you press it |
  |---|---|
  | **Text** | Types the text for you (Unicode-safe, supports newlines and tabs) |
  | **Keys** | Sends another shortcut, e.g. `Ctrl+Shift+Esc` |
  | **Program** | Opens a program or file via the Windows shell |
  | **URL** | Opens a link in your default browser |
  | **Toggle** | Pauses / resumes KeyFlow instantly |

- **Autosave** — every change is written immediately to `keyflow.toml` next to the executable, and restored on the next launch.
- **Pause / Resume** — one button in the header, or a Toggle hotkey, suspends all rules without closing KeyFlow.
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

## Usage

1. **Start KeyFlow** (right-click → *Run as administrator* if you want it to work in admin windows).
2. **Replace shortcuts** tab — pick a category, search if you like, hit **Replace** on a row, then press the combination you want to use instead. Press `Esc` to cancel. The row turns green and shows **✕ Undo**.
3. **Custom keys** tab — click **Click, then press keys**, press your combination, choose the action type, type the value (not needed for *Toggle*), then **+ Add hotkey**.
4. **Pause / Resume** in the top-right toggles everything on and off.

Example: add a custom hotkey `Ctrl+Alt+G` with action **URL** and value `https://github.com/jawadCircuit/KeyFlow` — pressing it now opens this page.

## How it works

```
        keyboard
           │
           ▼
  WH_KEYBOARD_LL hook  (dedicated thread, hook_thread)
           │  key down + current modifiers  →  lookup in rules
           ├── no match ──────────────────────────────► pass to Windows (CallNextHookEx)
           └── match ─► swallow key ─► execute_action
                                         ├─ Keys   → SendInput (modifiers down, key, key up, modifiers up)
                                         ├─ Text   → SendInput with KEYEVENTF_UNICODE per character
                                         ├─ Run    → ShellExecuteW(path)
                                         ├─ Url    → ShellExecuteW(url)
                                         └─ Toggle → flip `enabled`
```

- **Single source of truth** — `AppState { rules, enabled }` lives in an `Arc<RwLock<…>>` (`parking_lot`) shared by the hook thread and the egui UI, so edits apply instantly.
- **Combo strings** accept `Ctrl`/`Control`, `Alt`, `Shift`, `Win`/`Super`/`Meta`, `A–Z`, `0–9`, `F1–F24` and named keys (`Space`, `Enter`, `Tab`, `Esc`, `Backspace`, arrows, `Home`, `End`, `PgUp`, `PgDn`, `Insert`, `Delete`, `PrintScreen`, `Plus`/`Equal`, `Minus`, `Comma`, `Period`/`Dot`, `Slash`, `Backslash`, `Semicolon`, `Quote`, `Backquote`/`Grave`, `LBracket`, `RBracket`, `CapsLock`, `NumLock`, `ScrollLock`, `Pause`).
- **Matching is exact** — a rule fires only when the currently held modifiers equal the rule's modifiers (e.g. a rule on `Ctrl+K` won't fire on `Ctrl+Shift+K`).
- **The GUI** is [egui/eframe](https://github.com/emilk/egui) 0.31; key capture for the *Replace* / *Add hotkey* buttons reads egui key events and converts them to Windows virtual-key codes.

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

## Project layout

```
KeyFlow/
├─ src/
│  └─ main.rs      the whole app (~880 lines): rule engine, Win32 hook, input synthesis, config, egui UI
├─ Cargo.toml      keyflow 0.2.0 · Rust 2024 · egui/eframe 0.31 · windows 0.59 · serde + toml · parking_lot · once_cell
├─ LICENSE         MIT
└─ README.md
```

## Known limitations

KeyFlow runs in user mode and plays by Windows' rules — some things are simply out of reach:

- **`Ctrl+Alt+Del` cannot be intercepted.** It is a Secure Attention Sequence handled by the kernel; no user-mode tool can hook it.
- **Some `Win+` combinations are reserved by the shell** (`Win+L`, and partially others) and may not be replaceable.
- **Elevated windows** ignore hooks from a non-elevated process — run KeyFlow as administrator to remap there.
- **Games and apps that read raw input** may not respond to synthesized keys, because `SendInput` does not produce raw-input device events.
- **Exact modifier matching** — the trigger fires only when the held modifiers match the rule exactly.
- **`Run` paths** are passed to `ShellExecuteW` as a single string, so use a full path for programs whose folder is not on `PATH`; quotes are not specially parsed.
- **No tray icon yet** — Pause / Resume lives in the window header.
- **The GUI is minimal** and has had little polish.
- **Not code-signed**, so Windows SmartScreen may warn the first time you run the built `.exe`.

## Roadmap

- [ ] System tray icon with a right-click Pause / Resume menu
- [ ] Per-application rules
- [ ] Import / export of rule sets
- [ ] Start with Windows option
- [ ] Signed release builds and an installer
- [ ] Clean up the compiler warnings and split `main.rs` into modules

## Contributing

Issues and pull requests are welcome. If you found a bug, please include your Windows version, the shortcut you tried to remap, and the relevant part of `keyflow.toml`. Run `cargo fmt` and `cargo clippy` before opening a PR.

## License

[MIT](LICENSE) © jawadCircuit
