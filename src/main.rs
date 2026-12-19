// Release builds are a GUI-subsystem app, so launching keyflow.exe does not open a
// black console window. Debug builds keep the console for `cargo run` diagnostics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use parking_lot::RwLock;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::thread;
use windows::core::{PCWSTR, w};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_REMOVE, RegisterRawInputDevices};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

mod update;

// ---------------------------------------------------------------------------
//  Raw FFI for ShellExecuteW (avoids windows crate type issues)
// ---------------------------------------------------------------------------

unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        lpOperation: PCWSTR,
        lpFile: PCWSTR,
        lpParameters: PCWSTR,
        lpDirectory: PCWSTR,
        nShowCmd: i32,
    ) -> isize;
}

// ---------------------------------------------------------------------------
//  Rule engine
// ---------------------------------------------------------------------------

const M_CTRL: u16 = 1;
const M_ALT: u16 = 2;
const M_SHIFT: u16 = 4;
const M_WIN: u16 = 8;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
enum RuleAction {
    Keys(String),
    Text(String),
    Run(String),
    Url(String),
    Toggle,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
struct Rule {
    vk: u16,
    mods: u16,
    action: RuleAction,
}

/// One **Replace shortcuts** action: the catalog shortcut `original` (e.g. "Win+E") is
/// replaced by the combination `trigger_vk` + `trigger_mods` (e.g. Win+Q). Remembered so
/// the tab can show the right row as Replaced and Undo can tell the two rules of a swap
/// (`Win+Q â†’ Win+E` and `Win+E â†’ Win+Q`) apart from a replacement of the other side.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
struct Replace {
    original: String,
    trigger_vk: u16,
    trigger_mods: u16,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct AppState {
    // (Clone: the UI edits a snapshot, releases the lock, then saves it â€” see persist_state.)
    rules: Vec<Rule>,
    enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaces: Vec<Replace>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            enabled: true,
            replaces: Vec::new(),
        }
    }
}

static VK_NAMES: &[(&str, u16)] = &[
    ("Backspace", 0x08), ("Tab", 0x09), ("Enter", 0x0D), ("Esc", 0x1B), ("Space", 0x20),
    ("PgUp", 0x21), ("PgDn", 0x22), ("End", 0x23), ("Home", 0x24),
    ("Left", 0x25), ("Up", 0x26), ("Right", 0x27), ("Down", 0x28),
    ("Insert", 0x2D), ("Delete", 0x2E),
    ("CapsLock", 0x14), ("NumLock", 0x90), ("ScrollLock", 0x91),
    ("PrintScreen", 0x2C), ("PrtScn", 0x2C), ("Pause", 0x13),
    ("Plus", 0xBB), ("Equal", 0xBB), ("Minus", 0xBD),
    ("Comma", 0xBC), ("Period", 0xBE), ("Dot", 0xBE),
    ("Slash", 0xBF), ("Backslash", 0x5C), ("Semicolon", 0xBA),
    ("Quote", 0xDE), ("Backquote", 0xC0), ("Grave", 0xC0),
    ("LBracket", 0xDB), ("RBracket", 0xDD),
];

fn parse_combo(s: &str) -> Option<(u16, u16)> {
    let s = s.trim();
    if s.is_empty() { return None; }
    let mut vk: u16 = 0;
    let mut mods: u16 = 0;
    for part in s.split('+') {
        let t = part.trim().to_lowercase();
        if t.is_empty() { return None; }
        match t.as_str() {
            "ctrl" | "control" => mods |= M_CTRL,
            "alt" => mods |= M_ALT,
            "shift" => mods |= M_SHIFT,
            "win" | "super" | "meta" => mods |= M_WIN,
            _ => {
                let v = name_to_vk(&t)?;
                if is_modifier_vk(v) { return None; }
                vk = v;
            }
        }
    }
    if vk == 0 { return None; }
    Some((vk, mods))
}

fn name_to_vk(s: &str) -> Option<u16> {
    let s = s.trim();
    if s.len() == 1 {
        let c = s.chars().next()?;
        if c >= 'a' && c <= 'z' { return Some(c as u16 & 0x5F); }
        if c >= '0' && c <= '9' { return Some(c as u16); }
        unsafe {
            let mut buf = [0u16; 1];
            c.encode_utf16(&mut buf);
            let v = VkKeyScanW(buf[0]);
            if v != -1 { return Some((v & 0xFF) as u16); }
        }
        return None;
    }
    if s.starts_with('f') && s.len() > 1 {
        let num: u32 = s[1..].parse().ok()?;
        if num >= 1 && num <= 24 { return Some((0x70u32 + num - 1) as u16); }
    }
    for (name, vk) in VK_NAMES {
        if name.eq_ignore_ascii_case(s) { return Some(*vk); }
    }
    None
}

fn vk_to_name(vk: u16) -> String {
    if (b'A' as u16..=b'Z' as u16).contains(&vk) { return char::from_u32(vk as u32).unwrap_or('?').to_string(); }
    if (b'0' as u16..=b'9' as u16).contains(&vk) { return char::from_u32(vk as u32).unwrap_or('?').to_string(); }
    if (0x70..=0x87).contains(&vk) { return format!("F{}", vk - 0x70 + 1); }
    for (name, vk_val) in VK_NAMES {
        if *vk_val == vk { return name.to_string(); }
    }
    format!("0x{:02X}", vk)
}

fn combo_to_string(vk: u16, mods: u16) -> String {
    let mut s = String::new();
    if mods & M_CTRL != 0 { s.push_str("Ctrl+"); }
    if mods & M_ALT != 0 { s.push_str("Alt+"); }
    if mods & M_SHIFT != 0 { s.push_str("Shift+"); }
    if mods & M_WIN != 0 { s.push_str("Win+"); }
    s.push_str(&vk_to_name(vk));
    s
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x11 | 0x12 | 0x10 | 0x5B | 0x5C | 0xA2 | 0xA3 | 0xA4 | 0xA5 | 0xA0 | 0xA1)
}

fn current_mods() -> u16 {
    unsafe {
        let mut m = 0;
        if (GetAsyncKeyState(0x11) as u16) & 0x8000u16 != 0 { m |= M_CTRL; }
        if (GetAsyncKeyState(0x12) as u16) & 0x8000u16 != 0 { m |= M_ALT; }
        if (GetAsyncKeyState(0x10) as u16) & 0x8000u16 != 0 { m |= M_SHIFT; }
        if ((GetAsyncKeyState(0x5B) as u16) | (GetAsyncKeyState(0x5C) as u16)) & 0x8000u16 != 0 { m |= M_WIN; }
        m
    }
}

fn send_input(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// eframe/egui's windowing layer (winit) registers every keyboard and mouse for Raw Input
/// with RIDEV_DEVNOTIFY as soon as its event loop is created. While a window of the registering
/// process is in the foreground, Windows bypasses every low-level keyboard hook for the keys
/// typed into that window â€” including hooks owned by other processes. For KeyFlow that is
/// fatal: the user clicks Replace (KeyFlow is now in front), presses Win+Q, the hook never sees
/// it, and Windows runs its own shortcut (Search opens) instead of KeyFlow capturing and
/// swapping the combination.
/// KeyFlow uses no raw input device events, so remove winit's registration once the window
/// exists. After that the hook sees every key even while KeyFlow itself is the foreground
/// window, and can swallow the Windows shortcut before it fires.
fn release_raw_input_registration() {
    let devices = [
        RAWINPUTDEVICE {
            usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
            usUsage: 0x02,     // HID_USAGE_GENERIC_MOUSE
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND(std::ptr::null_mut()),
        },
        RAWINPUTDEVICE {
            usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
            usUsage: 0x06,     // HID_USAGE_GENERIC_KEYBOARD
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND(std::ptr::null_mut()),
        },
    ];
    unsafe {
        let _ = RegisterRawInputDevices(&devices, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
    }
}

/// HWND of the most recent foreground window that did not belong to KeyFlow. Used to hand
/// focus back to the user's previous window after a Replace captures its combination, so
/// that testing the new combo acts on that window and not on KeyFlow itself (replacing
/// "Close window" Alt+F4 with Win+Q would otherwise make the very first Win+Q close KeyFlow),
/// and to retarget key/text actions when KeyFlow is still the window in front.
static LAST_FOREIGN_FOREGROUND: AtomicIsize = AtomicIsize::new(0);

/// Window classes that belong to the shell/desktop rather than to an app the user works in.
/// They are never chosen as a place to send keys: activating Start, Search or the desktop
/// leaves KeyFlow effectively in front again, and the next Alt+F4 would land on KeyFlow.
const SHELL_WINDOW_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "ApplicationManager_ImmersiveShellWindow",
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "TaskListThumbnailWnd",
    "SysShadow",
];

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// True when the window belongs to another process, is a real visible top-level app window
/// with a title, and is not cloaked (a suspended UWP window â€” Start, Search, Settings on
/// another virtual desktop, â€¦ â€” is "visible" yet cannot take focus).
fn is_usable_foreign_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let pid = window_pid(hwnd);
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let mut cloaked: u32 = 0;
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        // Owned windows (dialogs, tooltips) follow their owner; the owner is the real window.
        if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
            if !owner.0.is_null() {
                return false;
            }
        }
        if GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        !SHELL_WINDOW_CLASSES.contains(&class.as_str())
    }
}

/// Polls the foreground window so KeyFlow always knows which other app window the user came
/// from. Only real app windows are remembered, so a flash of Start / Search / the desktop
/// does not erase the window the user was actually working in.
fn track_foreign_foreground() {
    thread::spawn(move || loop {
        thread::sleep(std::time::Duration::from_millis(40));
        let hwnd = unsafe { GetForegroundWindow() };
        if is_usable_foreign_window(hwnd) {
            LAST_FOREIGN_FOREGROUND.store(hwnd.0 as isize, Ordering::Relaxed);
        }
    });
}

/// True when the window in front belongs to KeyFlow itself.
fn keyflow_is_foreground() -> bool {
    let hwnd = unsafe { GetForegroundWindow() };
    !hwnd.0.is_null() && window_pid(hwnd) == std::process::id()
}

/// Topmost app window (in Z-order, i.e. the first one behind KeyFlow) that is not in `skip`.
fn find_foreign_window(skip: &[isize]) -> Option<HWND> {
    struct Ctx<'a> {
        skip: &'a [isize],
        found: Option<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        if ctx.skip.contains(&(hwnd.0 as isize)) || !is_usable_foreign_window(hwnd) {
            return BOOL(1); // keep looking
        }
        ctx.found = Some(hwnd);
        BOOL(0) // stop
    }
    let mut ctx = Ctx { skip, found: None };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

/// The window to hand focus to: the last app window the user had in front if it is still a
/// usable window, otherwise the topmost usable app window behind KeyFlow. Never KeyFlow itself
/// and never the desktop / Start / Search.
fn focus_target(skip: &[isize]) -> Option<HWND> {
    let prev = HWND(LAST_FOREIGN_FOREGROUND.load(Ordering::Relaxed) as *mut core::ffi::c_void);
    if !skip.contains(&(prev.0 as isize)) && is_usable_foreign_window(prev) {
        return Some(prev);
    }
    find_foreign_window(skip)
}

/// Hand focus from KeyFlow to another window, verifying that the switch really happened.
/// Tries the remembered previous window first, then the topmost app window behind KeyFlow
/// (the remembered one may have been closed, or may be a window that cannot take focus).
/// Returns true when KeyFlow is no longer the foreground window (or never was).
fn hand_focus_back_to_previous_window() -> bool {
    if !keyflow_is_foreground() {
        return true;
    }
    let mut tried: Vec<isize> = Vec::new();
    // Keep the waits short: this can run inside the keyboard hook callback, and Windows drops
    // low-level hooks whose callback blocks for too long.
    for _ in 0..3 {
        let Some(target) = focus_target(&tried) else {
            break;
        };
        tried.push(target.0 as isize);
        unsafe {
            let _ = SetForegroundWindow(target);
        }
        for _ in 0..10 {
            if !keyflow_is_foreground() {
                return true;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    !keyflow_is_foreground()
}

/// Virtual keys that are "extended" (E0-prefixed on the wire). Without KEYEVENTF_EXTENDEDKEY
/// they would be interpreted as their numpad twins, so arrows, Delete, right Ctrl, Win etc.
/// need the flag when synthesized.
fn is_extended_vk(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5)
}

/// `dwExtraInfo` stamped on every key event KeyFlow synthesizes. The hook skips these even
/// in debug test mode, so a rule's own action keys reach the system instead of re-entering
/// KeyFlow's state machine (release builds ignore all injected input anyway).
const OWN_INPUT_TAG: usize = 0x4B46_4C57; // "KFLW"

/// One keyboard event for SendInput, with the scan code derived from the virtual key.
fn key_input(vk: u16, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags: u32 = 0;
    if up { flags |= 0x0002; }                 // KEYEVENTF_KEYUP
    if is_extended_vk(vk) { flags |= 0x0001; } // KEYEVENTF_EXTENDEDKEY
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                dwExtraInfo: OWN_INPUT_TAG,
                time: 0,
            },
        },
    }
}

fn send_key(vk: u16, up: bool) {
    send_input(&[key_input(vk, up)]);
}

/// Tap a key (down + up) as one atomic batch.
fn tap_key(vk: u16) {
    send_input(&[key_input(vk, false), key_input(vk, true)]);
}

fn send_chord(combo: &str) {
    if let Some((vk, mods)) = parse_combo(combo) {
        // Explicit left-hand modifier keys, all with scan codes â€” the most compatible synthesis.
        let held: Vec<u16> = [
            (M_CTRL, VK_LCONTROL.0),
            (M_ALT, VK_LMENU.0),
            (M_SHIFT, VK_LSHIFT.0),
            (M_WIN, VK_LWIN.0),
        ]
        .into_iter()
        .filter(|(m, _)| mods & m != 0)
        .map(|(_, v)| v)
        .collect();
        let mut inputs: Vec<INPUT> = Vec::new();
        for &m in &held { inputs.push(key_input(m, false)); }
        inputs.push(key_input(vk, false));
        inputs.push(key_input(vk, true));
        for &m in held.iter().rev() { inputs.push(key_input(m, true)); }
        send_input(&inputs);
    }
}

fn send_text(text: &str) {
    let mut inputs: Vec<INPUT> = Vec::new();
    for c in text.chars() {
        match c {
            '\n' | '\r' => {
                inputs.push(key_input(VK_RETURN.0, false));
                inputs.push(key_input(VK_RETURN.0, true));
            }
            '\t' => {
                inputs.push(key_input(VK_TAB.0, false));
                inputs.push(key_input(VK_TAB.0, true));
            }
            _ => {
                // KEYEVENTF_UNICODE packets: wScan carries one UTF-16 code unit, wVk is 0.
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let down = KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: *unit,
                        dwFlags: KEYBD_EVENT_FLAGS(0x0004),
                        dwExtraInfo: OWN_INPUT_TAG,
                        time: 0,
                    };
                    let up = KEYBDINPUT { dwFlags: KEYBD_EVENT_FLAGS(0x0004 | 0x0002), ..down };
                    inputs.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: down } });
                    inputs.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: up } });
                }
            }
        }
    }
    if !inputs.is_empty() {
        send_input(&inputs);
    }
}

/// Run/URL action: hand a NUL-terminated path to the shell. (`encode_wide()` does not add
/// a terminator â€” without it ShellExecuteW reads past the buffer and usually fails.)
fn shell_open(target: &str) -> isize {
    let wide: Vec<u16> = OsStr::new(target).encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        shell_execute(PCWSTR::from_raw(wide.as_ptr()))
    }
}

unsafe fn shell_execute(file: PCWSTR) -> isize {
    unsafe {
        ShellExecuteW(
            HWND(std::ptr::null_mut()),
            PCWSTR::null(),
            file,
            PCWSTR::null(),
            PCWSTR::null(),
            1, // SW_SHOWNORMAL
        )
    }
}

/// Resolve a `Run` value before handing it to the shell. A full path (or a URL, or a
/// program on PATH such as `notepad`) is passed through, but people type plain names like
/// `keyflow` in the Custom keys tab — and the shell only searches PATH, never the folder
/// keyflow.exe lives in. So a bare name is first looked up next to keyflow.exe:
/// `keyflow` -> `<keyflow folder>\keyflow.exe`, `notes.txt` -> `<keyflow folder>\notes.txt`.
fn resolve_program(target: &str) -> String {
    let name = target.trim().trim_matches('"');
    if name.is_empty() || name.contains('\\') || name.contains('/') || name.contains(':') {
        return name.to_string();
    }
    if let Some(dir) = current_exe_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        let direct = dir.join(name);
        if direct.is_file() {
            return direct.to_string_lossy().into_owned();
        }
        if !name.contains('.') {
            let with_exe = dir.join(format!("{name}.exe"));
            if with_exe.is_file() {
                return with_exe.to_string_lossy().into_owned();
            }
        }
    }
    name.to_string()
}

fn execute_action(action: &RuleAction) {
    match action {
        RuleAction::Keys(combo) => send_chord(combo),
        RuleAction::Text(text) => send_text(text),
        RuleAction::Run(target) => {
            let resolved = resolve_program(target);
            let rc = shell_open(&resolved);
            if rc <= 32 {
                log_line(&format!("ShellExecuteW failed for {target:?} (resolved to {resolved:?}, code {rc})"));
            }
        }
        RuleAction::Url(target) => {
            let rc = shell_open(target);
            if rc <= 32 {
                log_line(&format!("ShellExecuteW failed for {target:?} (code {rc})"));
            }
        }
        RuleAction::Toggle => {}
    }
}

// ---------------------------------------------------------------------------
//  Catalog
// ---------------------------------------------------------------------------

static CATALOG: &[(&str, &str, &str)] = &[
    ("Windows", "Open File Explorer", "Win+E"),
    ("Windows", "Run dialog", "Win+R"),
    ("Windows", "Settings", "Win+I"),
    ("Windows", "Show desktop", "Win+D"),
    ("Windows", "Task View", "Win+Tab"),
    ("Windows", "Action Center", "Win+A"),
    ("Windows", "Search", "Win+S"),
    ("Windows", "Clipboard history", "Win+V"),
    ("Windows", "Screen snip", "Win+Shift+S"),
    ("Windows", "Project / display", "Win+P"),
    ("Windows", "Quick link menu", "Win+X"),
    ("Windows", "Emoji picker", "Win+Period"),
    ("Windows", "New virtual desktop", "Win+Ctrl+D"),
    ("Windows", "Next virtual desktop", "Win+Ctrl+Right"),
    ("Windows", "Previous virtual desktop", "Win+Ctrl+Left"),
    ("Windows", "Task Manager", "Ctrl+Shift+Esc"),
    ("Windows", "Close window", "Alt+F4"),
    ("Windows", "Properties", "Alt+Enter"),
    ("Explorer", "New folder", "Ctrl+Shift+N"),
    ("Explorer", "Up one level", "Alt+Up"),
    ("Explorer", "Back", "Alt+Left"),
    ("Explorer", "Forward", "Alt+Right"),
    ("Explorer", "Address bar", "Alt+D"),
    ("Explorer", "Rename", "F2"),
    ("Explorer", "Refresh", "F5"),
    ("Explorer", "Delete permanently", "Shift+Delete"),
    ("Explorer", "Full screen", "F11"),
    ("Browser", "New tab", "Ctrl+T"),
    ("Browser", "Close tab", "Ctrl+W"),
    ("Browser", "Reopen closed tab", "Ctrl+Shift+T"),
    ("Browser", "Next tab", "Ctrl+Tab"),
    ("Browser", "Previous tab", "Ctrl+Shift+Tab"),
    ("Browser", "Address bar", "Ctrl+L"),
    ("Browser", "Bookmark this page", "Ctrl+D"),
    ("Browser", "Bookmarks bar", "Ctrl+Shift+B"),
    ("Browser", "Incognito / InPrivate", "Ctrl+Shift+N"),
    ("Browser", "Downloads", "Ctrl+J"),
    ("Browser", "History", "Ctrl+H"),
    ("Browser", "Find on page", "Ctrl+F"),
    ("Browser", "Reload", "Ctrl+R"),
    ("Browser", "Hard reload", "Ctrl+Shift+R"),
    ("Browser", "DevTools", "F12"),
    ("Browser", "Zoom in", "Ctrl+Plus"),
    ("Browser", "Zoom out", "Ctrl+Minus"),
    ("Browser", "Reset zoom", "Ctrl+0"),
    ("VS Code", "Command Palette", "Ctrl+Shift+P"),
    ("VS Code", "Quick Open file", "Ctrl+P"),
    ("VS Code", "Toggle terminal", "Ctrl+Backquote"),
    ("VS Code", "Toggle sidebar", "Ctrl+B"),
    ("VS Code", "Search in files", "Ctrl+Shift+F"),
    ("VS Code", "Toggle line comment", "Ctrl+Slash"),
    ("VS Code", "Move line up", "Alt+Up"),
    ("VS Code", "Move line down", "Alt+Down"),
    ("VS Code", "Duplicate line", "Shift+Alt+Up"),
    ("VS Code", "Select next occurrence", "Ctrl+D"),
    ("VS Code", "Delete line", "Ctrl+Shift+K"),
    ("VS Code", "Rename symbol", "F2"),
    ("Office", "Bold", "Ctrl+B"),
    ("Office", "Italic", "Ctrl+I"),
    ("Office", "Underline", "Ctrl+U"),
    ("Office", "Save", "Ctrl+S"),
    ("Office", "Undo", "Ctrl+Z"),
    ("Office", "Redo", "Ctrl+Y"),
    ("Office", "Find", "Ctrl+F"),
    ("Office", "Print", "Ctrl+P"),
    ("Office", "Page break (Word)", "Ctrl+Enter"),
    ("Office", "Toggle filter (Excel)", "Ctrl+Shift+L"),
    ("Office", "AutoSum (Excel)", "Alt+Equal"),
    ("Office", "Edit cell (Excel)", "F2"),
    ("Design", "Free transform", "Ctrl+T"),
    ("Design", "Duplicate layer", "Ctrl+J"),
    ("Design", "New layer", "Ctrl+Shift+N"),
    ("Design", "Merge down", "Ctrl+E"),
    ("Design", "Fit on screen", "Ctrl+0"),
    ("Design", "Step backward", "Ctrl+Alt+Z"),
    ("Design", "Step forward", "Ctrl+Shift+Z"),
    ("Design", "Brush tool", "B"),
    ("Design", "Move tool", "V"),
    ("Design", "Save as", "Ctrl+Shift+S"),
    ("Terminal", "New tab", "Ctrl+Shift+T"),
    ("Terminal", "Close tab", "Ctrl+Shift+W"),
    ("Terminal", "Next tab", "Ctrl+Tab"),
    ("Terminal", "Previous tab", "Ctrl+Shift+Tab"),
    ("Terminal", "Clear screen", "Ctrl+L"),
    ("Terminal", "Copy selection", "Ctrl+Shift+C"),
    ("Terminal", "Paste", "Ctrl+Shift+V"),
    ("Gaming", "Game Bar", "Win+G"),
    ("Gaming", "Record clip", "Win+Alt+R"),
    ("Gaming", "Toggle fullscreen", "Alt+Enter"),
    ("Gaming", "Fullscreen", "F11"),
    ("Gaming", "Screenshot (Game Bar)", "Win+Alt+PrintScreen"),
    ("General", "Copy", "Ctrl+C"),
    ("General", "Paste", "Ctrl+V"),
    ("General", "Cut", "Ctrl+X"),
    ("General", "Select all", "Ctrl+A"),
    ("General", "Undo", "Ctrl+Z"),
    ("General", "Redo", "Ctrl+Y"),
    ("General", "Save", "Ctrl+S"),
    ("General", "Open", "Ctrl+O"),
    ("General", "New", "Ctrl+N"),
    ("General", "Print", "Ctrl+P"),
    ("General", "Find", "Ctrl+F"),
    ("General", "Close", "Ctrl+W"),
    ("General", "Screenshot", "PrintScreen"),
    ("General", "Close program", "Alt+F4"),
];

static CATS: &[&str] = &[
    "All", "Windows", "Explorer", "Browser", "VS Code", "Office", "Design", "Terminal", "Gaming", "General",
];

// ---------------------------------------------------------------------------
//  Config
// ---------------------------------------------------------------------------

fn exe_dir() -> String {
    let mut buf = [0u16; 260];
    unsafe {
        let n = GetModuleFileNameW(HMODULE(std::ptr::null_mut()), buf.as_mut_ptr(), buf.len() as u32);
        let p: String = String::from_utf16_lossy(&buf[..n as usize]);
        if let Some(pos) = p.rfind('\\') { p[..=pos].to_string() } else { p }
    }
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleFileNameW(hmodule: HMODULE, lpFilename: *mut u16, nSize: u32) -> u32;
    fn GetCurrentThreadId() -> u32;
}

fn config_path() -> String {
    format!("{}keyflow.toml", exe_dir())
}

/// Append a line to `keyflow.log` next to the exe. Release builds have no console, so this
/// is where startup and hook problems end up.
fn log_line(msg: &str) {
    use std::io::Write;
    let path = format!("{}keyflow.log", exe_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}

fn load_rules() -> AppState {
    let path = config_path();
    match std::fs::read_to_string(&path) {
        Ok(content) => match toml::from_str::<AppState>(&content) {
            Ok(mut state) => {
                prune_replaces(&mut state);
                state
            }
            Err(_) => AppState::default(),
        },
        Err(_) => AppState::default(),
    }
}

fn save_rules(state: &AppState) {
    let path = config_path();
    if let Ok(toml_str) = toml::to_string(state) {
        let _ = std::fs::write(&path, toml_str);
    }
}

/// Save the current state **without holding the hook's lock while touching the disk**. The
/// keyboard hook takes the read lock on every key press; if the UI kept the write lock while
/// a save stalled (slow or full disk), the hook callback would block â€” and Windows silently
/// removes low-level hooks whose callback blocks for too long.
fn persist_state() {
    let snapshot = HOOK_STATE.read().clone();
    save_rules(&snapshot);
}

fn find_rule_for(rules: &[Rule], vk: u16, mods: u16) -> Option<usize> {
    rules.iter().position(|r| r.vk == vk && r.mods == mods)
}

/// Drop Replace records whose rule was deleted some other way (Custom keys tab, edited toml).
fn prune_replaces(state: &mut AppState) {
    let AppState { rules, replaces, .. } = state;
    replaces.retain(|r| {
        rules.iter().any(|rule| {
            rule.vk == r.trigger_vk
                && rule.mods == r.trigger_mods
                && rule.action == RuleAction::Keys(r.original.clone())
        })
    });
}

impl AppState {
    /// The Replace recorded for the catalog shortcut `original` (e.g. "Win+E"), while the
    /// rule it created still exists.
    fn replace_for(&self, original: &str) -> Option<&Replace> {
        let action = RuleAction::Keys(original.to_string());
        self.replaces.iter().find(|r| {
            r.original == original
                && self
                    .rules
                    .iter()
                    .any(|rule| rule.vk == r.trigger_vk && rule.mods == r.trigger_mods && rule.action == action)
        })
    }

    /// Replace the catalog shortcut `original` with the combination `new_vk` + `new_mods`:
    /// the new combination runs `original`, and `original` itself is handed over to the new
    /// combination â€” pressing the old shortcut now sends the new one, so it keeps doing what
    /// the new combination did natively in Windows (Win+Q â†’ Explorer, Win+E â†’ Search).
    /// Returns `false` when the pressed combination is already the row's shortcut.
    fn apply_replace(&mut self, original: &str, new_vk: u16, new_mods: u16) -> bool {
        let Some((orig_vk, orig_mods)) = parse_combo(original) else {
            return false;
        };
        if orig_vk == new_vk && orig_mods == new_mods {
            return false;
        }
        // An older record for this shortcut is superseded by the rules written below.
        self.replaces.retain(|r| r.original != original);
        upsert_rule(
            &mut self.rules,
            Rule { vk: new_vk, mods: new_mods, action: RuleAction::Keys(original.to_string()) },
        );
        let new_combo = combo_to_string(new_vk, new_mods);
        // Hand the old shortcut over when KeyFlow can synthesize the new combination.
        if parse_combo(&new_combo).is_some() {
            upsert_rule(
                &mut self.rules,
                Rule { vk: orig_vk, mods: orig_mods, action: RuleAction::Keys(new_combo) },
            );
        }
        self.replaces.push(Replace {
            original: original.to_string(),
            trigger_vk: new_vk,
            trigger_mods: new_mods,
        });
        true
    }

    /// Undo a Replace: drop the rule that runs `original` from its new combination and the
    /// hand-over rule on `original` itself. Returns `false` when nothing was replaced.
    fn undo_replace(&mut self, original: &str) -> bool {
        let Some(idx) = self.replaces.iter().position(|r| r.original == original) else {
            return false;
        };
        let rep = self.replaces.remove(idx);
        let action = RuleAction::Keys(original.to_string());
        if let Some(ri) = self.rules.iter().position(|r| {
            r.vk == rep.trigger_vk && r.mods == rep.trigger_mods && r.action == action
        }) {
            self.rules.remove(ri);
        }
        if let Some((orig_vk, orig_mods)) = parse_combo(original) {
            let handover = RuleAction::Keys(combo_to_string(rep.trigger_vk, rep.trigger_mods));
            if let Some(si) = self.rules.iter().position(|r| {
                r.vk == orig_vk && r.mods == orig_mods && r.action == handover
            }) {
                self.rules.remove(si);
            }
        }
        prune_replaces(self);
        true
    }
}

/// Add `rule`, or overwrite the existing rule that uses the same trigger (vk + mods).
/// Returns true when an existing rule was overridden.
fn upsert_rule(rules: &mut Vec<Rule>, rule: Rule) -> bool {
    match find_rule_for(rules, rule.vk, rule.mods) {
        Some(idx) => {
            rules[idx] = rule;
            true
        }
        None => {
            rules.push(rule);
            false
        }
    }
}

// ---------------------------------------------------------------------------
//  Keyboard hook (WH_KEYBOARD_LL)
// ---------------------------------------------------------------------------
//
//  Why the obvious approach fails for Win+E, Win+R, Win+L, Win+D â€¦:
//  Windows lets the shell own those combinations the moment it sees the *Win
//  key-down*. By the time the second key reaches a low-level hook the shell has
//  already been told "Win is down", so swallowing just that second key does not
//  stop the built-in action. The hook therefore never lets Windows see the Win
//  key-down in the first place:
//
//    Win down              â†’ held back (swallowed) while any rule or capture can use Win
//    Win down + key        â†’ rule matches: swallow the key, run the rule. No rule:
//                            replay the held Win-down and let the key through, so the
//                            native Win+key still works.
//    Win down + Win up     â†’ nothing was pressed in between: replay a Win tap so the
//                            Start menu still opens.
//
//  Modifiers the user is physically holding are released with a synthetic key-up
//  before an action's keys are sent, so a trigger like Alt+F9 replaced by Ctrl+T
//  does not reach the app as Alt+Ctrl+T. The physical key-up of such a modifier is
//  swallowed, because the OS has already been told it is up.

type HookState = Arc<RwLock<AppState>>;

static HOOK_STATE: once_cell::sync::Lazy<HookState> = once_cell::sync::Lazy::new(|| {
    Arc::new(RwLock::new(load_rules()))
});

/// Set while the UI waits for the user to press a new hotkey. The hook then records the
/// next non-modifier key (plus the tracked modifiers) instead of running rules, which is
/// the only way to capture Win+â€¦ combinations that egui never reports.
static CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Result of a capture: `Some((vk, mods))`; `vk == 0` means the user pressed Esc.
static CAPTURED: once_cell::sync::Lazy<parking_lot::Mutex<Option<(u16, u16)>>> =
    once_cell::sync::Lazy::new(|| parking_lot::Mutex::new(None));

static HOOK_CORE: once_cell::sync::Lazy<parking_lot::Mutex<HookCore>> =
    once_cell::sync::Lazy::new(|| parking_lot::Mutex::new(HookCore::default()));

/// Modifier family (M_*) a physical modifier key belongs to.
fn mod_bit(vk: u16) -> Option<u16> {
    match vk {
        0xA0 | 0xA1 => Some(M_SHIFT),      // LShift / RShift
        0xA2 | 0xA3 => Some(M_CTRL),       // LCtrl / RCtrl
        0xA4 | 0xA5 => Some(M_ALT),        // LAlt / RAlt
        0x5B | 0x5C => Some(M_WIN),        // LWin / RWin
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum WinBuf {
    /// No Win key is being held back.
    #[default]
    None,
    /// A Win key-down is held back; the OS has not seen it yet.
    Buffered(u16),
    /// A Win key-down was held back and never given to the OS, so its key-up must be swallowed.
    Consumed,
}

/// What the dispatcher should do after one physical key event.
#[derive(Debug, PartialEq)]
enum Action {
    /// Let the key through.
    Pass,
    /// Swallow the key.
    Swallow,
    /// Inject Win down, then let the current key through (native Win+key).
    PassWithWinDown(u16),
    /// Inject a Win tap and swallow the current key (Win pressed and released alone).
    TapWin(u16),
    /// Run this rule, then swallow the current key.
    Fire(Rule),
    /// Capture finished with (vk, mods); vk == 0 means cancelled.
    Captured(u16, u16),
}

/// Immutable snapshot the state machine needs; rules are cloned out so no lock is held
/// while an action runs.
struct HookInput<'a> {
    enabled: bool,
    capture: bool,
    rules: &'a [Rule],
}

impl HookInput<'_> {
    fn wants_win(&self) -> bool {
        self.capture
            || self.rules.iter().any(|r| {
                r.mods & M_WIN != 0 && (self.enabled || matches!(r.action, RuleAction::Toggle))
            })
    }
}

#[derive(Default)]
struct HookCore {
    /// Modifiers physically held, as seen by the hook (independent of what the OS was told).
    mods: u16,
    win: WinBuf,
    /// Modifier families the OS was told are up; their physical key-up must be swallowed.
    released: u16,
}

impl HookCore {
    fn on_key(&mut self, vk: u16, down: bool, inp: &HookInput) -> Vec<Action> {
        if let Some(bit) = mod_bit(vk) {
            let was_released = self.released & bit != 0;
            if !down {
                self.released &= !bit;
            }
            if bit == M_WIN {
                return self.on_win(vk, down, was_released, inp);
            }
            // A modifier arriving while Win is held back (Win+Shift+S, Win+Ctrl+D â€¦) just
            // passes through: Win stays hidden until the next regular key decides whether
            // the combination is remapped. Windows matches registered Win hotkeys regardless
            // of the order the modifiers arrive in, so flushing Win lazily is still native.
            if down {
                self.mods |= bit;
                vec![Action::Pass]
            } else {
                self.mods &= !bit;
                vec![if was_released { Action::Swallow } else { Action::Pass }]
            }
        } else if !down {
            vec![Action::Pass]
        } else {
            self.on_regular(vk, inp)
        }
    }

    fn on_win(&mut self, vk: u16, down: bool, was_released: bool, inp: &HookInput) -> Vec<Action> {
        if down {
            self.mods |= M_WIN;
            if inp.wants_win() {
                if self.win == WinBuf::None {
                    self.win = WinBuf::Buffered(vk);
                }
                vec![Action::Swallow]
            } else {
                vec![Action::Pass]
            }
        } else {
            self.mods &= !M_WIN;
            match std::mem::take(&mut self.win) {
                WinBuf::Buffered(w) if !was_released => vec![Action::TapWin(w)],
                WinBuf::Buffered(_) | WinBuf::Consumed => vec![Action::Swallow],
                WinBuf::None => vec![if was_released { Action::Swallow } else { Action::Pass }],
            }
        }
    }

    fn on_regular(&mut self, vk: u16, inp: &HookInput) -> Vec<Action> {
        let mods = self.mods;
        if inp.capture {
            self.hold_win_back();
            return if vk == VK_ESCAPE.0 {
                vec![Action::Captured(0, 0)]
            } else {
                vec![Action::Captured(vk, mods)]
            };
        }
        if let Some(rule) = inp.rules.iter().find(|r| r.vk == vk && r.mods == mods) {
            if inp.enabled || matches!(rule.action, RuleAction::Toggle) {
                self.hold_win_back();
                return vec![Action::Fire(rule.clone())];
            }
        }
        match std::mem::take(&mut self.win) {
            WinBuf::Buffered(w) => vec![Action::PassWithWinDown(w)],
            _ => vec![Action::Pass],
        }
    }

    /// A rule fired (or a capture finished) while Win was held back: the shell must never
    /// see a Win key-up for a Win key-down it never received.
    fn hold_win_back(&mut self) {
        if let WinBuf::Buffered(_) = self.win {
            self.win = WinBuf::Consumed;
        }
    }
}

/// Prepare the key-ups that tell the OS every physically held modifier is now up, and
/// remember them so the real key-up is swallowed later. Run before an action's keys are
/// sent, otherwise held modifiers leak into the synthesized combination. Returns the
/// inputs to send *after* the hook lock has been dropped (sending input re-enters the hook).
fn take_held_modifier_releases(core: &mut HookCore) -> Vec<INPUT> {
    const MODIFIER_KEYS: &[(u16, u16)] = &[
        (0xA0, M_SHIFT), (0xA1, M_SHIFT),
        (0xA2, M_CTRL), (0xA3, M_CTRL),
        (0xA4, M_ALT), (0xA5, M_ALT),
        (0x5B, M_WIN), (0x5C, M_WIN),
    ];
    let mut ups = Vec::new();
    for &(vk, bit) in MODIFIER_KEYS {
        let is_down = unsafe { (GetAsyncKeyState(vk as i32) as u16) & 0x8000 != 0 };
        if is_down {
            ups.push(key_input(vk, true));
            core.released |= bit;
        }
    }
    ups
}

/// Apply the hook state machine to one physical key event and carry out the result.
/// Returns true when the event must be swallowed.
fn dispatch_key(vk: u16, down: bool) -> bool {
    let actions = {
        let mut core = HOOK_CORE.lock();
        let st = HOOK_STATE.read();
        let inp = HookInput {
            enabled: st.enabled,
            capture: CAPTURE_ACTIVE.load(Ordering::SeqCst),
            rules: &st.rules,
        };
        core.on_key(vk, down, &inp)
    }; // core and the state lock are released before anything is executed

    let mut swallow = false;
    for action in actions {
        match action {
            Action::Pass => swallow = false,
            Action::Swallow => swallow = true,
            Action::PassWithWinDown(w) => {
                send_key(w, false);
                swallow = false;
            }
            Action::TapWin(w) => {
                tap_key(w);
                swallow = true;
            }
            Action::Fire(rule) => {
                // Launching programs / URLs can take a while (DDE, slow installs â€¦). Windows
                // silently removes low-level hooks whose callback blocks for too long, so
                // those two actions run on a worker thread; key injection stays inline to
                // keep the order of synthesized input deterministic.
                if matches!(rule.action, RuleAction::Run(_) | RuleAction::Url(_)) {
                    let action = rule.action.clone();
                    thread::spawn(move || execute_action(&action));
                } else {
                    let ups = take_held_modifier_releases(&mut HOOK_CORE.lock());
                    if !ups.is_empty() {
                        send_input(&ups);
                    }
                    // Keys/Text go to whatever window is in front; never let that be KeyFlow's
                    // own window (after a Replace on "Close window", Win+Q sends Alt+F4).
                    // If no other window can take focus, the action is dropped rather than
                    // letting it act on KeyFlow itself.
                    let safe_to_send = if matches!(rule.action, RuleAction::Keys(_) | RuleAction::Text(_)) {
                        hand_focus_back_to_previous_window()
                    } else {
                        true
                    };
                    if safe_to_send {
                        execute_action(&rule.action);
                    }
                    if matches!(rule.action, RuleAction::Toggle) {
                        let mut st = HOOK_STATE.write();
                        st.enabled = !st.enabled;
                    }
                }
                swallow = true;
            }
            Action::Captured(vk, mods) => {
                *CAPTURED.lock() = Some((vk, mods));
                swallow = true;
            }
        }
    }
    swallow
}

/// Debug builds only: with `KEYFLOW_TEST_INJECTED=1` the hook stops ignoring synthesized
/// keys (`LLKHF_INJECTED`), so the end-to-end behaviour can be tested with SendInput.
/// Release builds always ignore injected input, which prevents feedback loops.
#[cfg(debug_assertions)]
fn test_accepts_injected() -> bool {
    static FLAG: once_cell::sync::Lazy<bool> = once_cell::sync::Lazy::new(|| {
        std::env::var_os("KEYFLOW_TEST_INJECTED").is_some_and(|v| v != "0")
    });
    *FLAG
}

#[cfg(not(debug_assertions))]
fn test_accepts_injected() -> bool {
    false
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    #[cfg(debug_assertions)]
    if test_tracing() {
        test_trace(&format!("hookproc entry code={code}"));
    }
    if code == HC_ACTION as i32 {
        let kbs = unsafe { &*(l_param.0 as *const KBDLLHOOKSTRUCT) };
        // KBDLLHOOKSTRUCT flags: 0x01 = LLKHF_EXTENDED (arrows, Delete, right Ctrl/Alt,
        // Win, â€¦), 0x10 = LLKHF_INJECTED. Do NOT confuse the two: using 0x01 here made the
        // hook ignore every extended key â€” the Win key included â€” and accept synthesized
        // non-extended keys as if they were physical.
        let injected = (kbs.flags.0 & 0x00000010) != 0;
        // Keys synthesized by KeyFlow itself (a rule's Keys/Text action) are never fed back
        // into the state machine, even when debug test mode accepts other injected input.
        let own = kbs.dwExtraInfo == OWN_INPUT_TAG;
        let vk = kbs.vkCode as u16;
        let down = w_param.0 == WM_KEYDOWN as usize || w_param.0 == WM_SYSKEYDOWN as usize;
        #[cfg(debug_assertions)]
        if test_tracing() {
            test_trace(&format!(
                "hook vk=0x{vk:02X} down={down} injected={injected} accept_inj={}",
                test_accepts_injected()
            ));
        }
        if (!injected || test_accepts_injected()) && !own {
            let swallowed = dispatch_key(vk, down);
            #[cfg(debug_assertions)]
            if test_tracing() {
                test_trace(&format!("  -> swallow={swallowed}"));
            }
            if swallowed {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, w_param, l_param) }
}

/// Thread id of the hook thread, 0 until the hook is installed.
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// Private window message posted to the hook thread to ask it to reinstall the hook.
const WM_KEYFLOW_REHOOK: u32 = WM_APP + 1;

/// Windows calls the most recently installed low-level keyboard hook first. Another remapper
/// (an AutoHotkey script with a `$#q::` hotkey, say) can end up in front of KeyFlow after it
/// reinstalls its own hook, and then it swallows a combination before KeyFlow ever sees it â€”
/// the other program's action runs instead of KeyFlow capturing the keys or matching a rule.
/// Reinstalling KeyFlow's hook puts it back at the front of the chain.
/// Debug builds only: `KEYFLOW_TEST_TRACE=1` logs hook diagnostics to stderr, and
/// `KEYFLOW_TEST_TRACE_FILE=<path>` appends the same lines to a file. Trace lines are
/// buffered in memory and written by a separate logger thread (see `spawn_trace_writer`),
/// flushed every 40 ms. The hook callback must never touch the disk itself: a slow write
/// inside it can exceed Windows' low-level hook timeout, after which Windows silently drops
/// the hook (which made capture go deaf for a second or two in tests).
#[cfg(debug_assertions)]
static TEST_TRACE: once_cell::sync::Lazy<(std::time::Instant, parking_lot::Mutex<Vec<String>>)> =
    once_cell::sync::Lazy::new(|| (std::time::Instant::now(), parking_lot::Mutex::new(Vec::new())));

#[cfg(debug_assertions)]
fn test_trace(msg: &str) {
    let (start, lines) = &*TEST_TRACE;
    lines.lock().push(format!("[{:>6}ms] {msg}", start.elapsed().as_millis()));
}

/// Debug builds only: drains `test_trace` lines to stderr and `KEYFLOW_TEST_TRACE_FILE`.
#[cfg(debug_assertions)]
fn spawn_trace_writer() {
    use std::io::Write;
    let path = std::env::var_os("KEYFLOW_TEST_TRACE_FILE");
    thread::spawn(move || loop {
        thread::sleep(std::time::Duration::from_millis(40));
        let lines = std::mem::take(&mut *TEST_TRACE.1.lock());
        if lines.is_empty() {
            continue;
        }
        let batch = lines.join("\n") + "\n";
        if let Some(p) = &path {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = f.write_all(batch.as_bytes());
            }
        }
        let _ = std::io::stderr().write_all(batch.as_bytes());
    });
}

#[cfg(debug_assertions)]
fn test_tracing() -> bool {
    std::env::var_os("KEYFLOW_TEST_TRACE").is_some()
}

fn refresh_hook() {
    let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
    #[cfg(debug_assertions)]
    if test_tracing() {
        test_trace(&format!("refresh_hook tid={tid}"));
    }
    if tid == 0 {
        return;
    }
    *REHOOK_DONE.0.lock() = false;
    let r = unsafe { PostThreadMessageW(tid, WM_KEYFLOW_REHOOK, WPARAM(0), LPARAM(0)) };
    #[cfg(debug_assertions)]
    if test_tracing() {
        test_trace(&format!("  post -> {r:?}"));
    }
    if r.is_err() {
        return;
    }
    // Wait (briefly) for the hook thread to finish reinstalling, so the next key the user
    // presses already travels through the new hook instead of racing the reinstall.
    let mut done = REHOOK_DONE.0.lock();
    while !*done {
        if REHOOK_DONE.1.wait_for(&mut done, std::time::Duration::from_millis(500)).timed_out() {
            break;
        }
    }
}

/// Signalled by the hook thread once a reinstall attempt (requested via `refresh_hook`) is over.
static REHOOK_DONE: once_cell::sync::Lazy<(parking_lot::Mutex<bool>, parking_lot::Condvar)> =
    once_cell::sync::Lazy::new(|| (parking_lot::Mutex::new(true), parking_lot::Condvar::new()));

fn install_keyboard_hook(hinst: HINSTANCE) -> windows::core::Result<HHOOK> {
    unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), Some(hinst), 0)
    }
}

fn hook_thread() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let hinst: HINSTANCE = hinst.into();
        let hook = install_keyboard_hook(hinst);
        if hook.is_err() {
            // Release builds have no console, so report failures in keyflow.log next to the exe.
            let err = GetLastError().0;
            log_line(&format!("Failed to install keyboard hook (Win32 error {err})"));
            return;
        }
        let mut hook = hook.unwrap();
        HOOK_THREAD_ID.store(GetCurrentThreadId(), Ordering::SeqCst);
        #[cfg(debug_assertions)]
        if test_tracing() {
            test_trace(&format!("hook installed handle=0x{:X}", hook.0 as usize));
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            #[cfg(debug_assertions)]
            if test_tracing() {
                test_trace(&format!(
                    "hook_thread msg hwnd_null={} msg=0x{:X}",
                    msg.hwnd.0.is_null(),
                    msg.message
                ));
            }
            if msg.hwnd.0.is_null() && msg.message == WM_KEYFLOW_REHOOK {
                // Unhook first, then install again: keeping the old hook while installing the
                // new one would route every key through KeyFlow's state machine twice.
                let _ = UnhookWindowsHookEx(hook);
                let mut installed = None;
                for _ in 0..3 {
                    match install_keyboard_hook(hinst) {
                        Ok(h) => {
                            installed = Some(h);
                            break;
                        }
                        Err(e) => {
                            #[cfg(debug_assertions)]
                            if test_tracing() {
                                test_trace(&format!("  rehook install failed: {e:?}"));
                            }
                            #[cfg(not(debug_assertions))]
                            let _ = &e;
                            thread::sleep(std::time::Duration::from_millis(15));
                        }
                    }
                }
                match installed {
                    Some(h) => {
                        hook = h;
                        #[cfg(debug_assertions)]
                        if test_tracing() {
                            test_trace(&format!("  rehook installed handle=0x{:X}", h.0 as usize));
                        }
                        // Start from what is physically down right now, so a reinstall while
                        // a key is held cannot leave stale modifier / Win-buffer state behind.
                        let mut core = HOOK_CORE.lock();
                        core.mods = current_mods();
                        let win_down = ((GetAsyncKeyState(VK_LWIN.0 as i32) as u16)
                            | (GetAsyncKeyState(VK_RWIN.0 as i32) as u16))
                            & 0x8000
                            != 0;
                        if !win_down {
                            core.win = WinBuf::None;
                        }
                    }
                    None => log_line("Failed to reinstall keyboard hook to reclaim key precedence"),
                }
                // Wake refresh_hook() on the UI thread.
                {
                    let mut done = REHOOK_DONE.0.lock();
                    *done = true;
                    REHOOK_DONE.1.notify_all();
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        #[cfg(debug_assertions)]
        if test_tracing() {
            test_trace("hook_thread message loop ended");
        }

        let _ = UnhookWindowsHookEx(hook);
    }
}

// ---------------------------------------------------------------------------
//  GUI
// ---------------------------------------------------------------------------

struct KeyFlowApp {
    state: HookState,
    tab: usize,
    cat_sel: usize,
    search: String,
    capturing: bool,
    replace_idx: Option<usize>,
    hotkey_vk: u16,
    hotkey_mods: u16,
    custom_type: usize,
    custom_value: String,
    /// Feedback line under the "Add new hotkey" form (e.g. "Overwrote Win+Q").
    notice: Option<String>,
    /// Set once winit's raw input registration has been removed (see
    /// `release_raw_input_registration`). Re-applied on the first frame after the window exists.
    raw_input_released: bool,
    /// "Start with Windows" toggle state, read from the Run key at startup and changed only
    /// by the checkbox in the header.
    autostart: bool,
    /// Frames left until the window is hidden for a `--minimized` (start with Windows) launch.
    /// eframe always shows the window after its first painted frame, so the hide happens on
    /// the following frame.
    hide_on_start: u8,
}

impl Default for KeyFlowApp {
    fn default() -> Self {
        Self {
            state: HOOK_STATE.clone(),
            tab: 0,
            cat_sel: 0,
            search: String::new(),
            capturing: false,
            replace_idx: None,
            hotkey_vk: 0,
            hotkey_mods: 0,
            custom_type: 0,
            custom_value: String::new(),
            notice: None,
            raw_input_released: false,
            autostart: autostart_enabled(),
            hide_on_start: if std::env::args().skip(1).any(|a| a == MINIMIZED_ARG) { 2 } else { 0 },
        }
    }
}

impl KeyFlowApp {
    /// Called once when the egui context exists: wire UI wake-ups for the updater and
    /// silently check GitHub for a newer release in the background.
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        update::set_notify(move || ctx.request_repaint());
        update::check_in_background();
        // Do not wait for the first frame: the keyboard hook must see keys while KeyFlow is
        // in front (clicking Replace makes KeyFlow the foreground window).
        release_raw_input_registration();
        Self::default()
    }

    /// The small update button. It quietly sits in the header as "Check for updates";
    /// when a newer release exists it turns into "Update to vX.Y.Z" and one click
    /// downloads, swaps the exe and restarts.
    fn update_ui(ui: &mut egui::Ui, ctx: &egui::Context) {
        let status = update::status();
        match status {
            update::UpdateStatus::Idle | update::UpdateStatus::UpToDate => {
                let hint = match status {
                    update::UpdateStatus::UpToDate => format!("You're on the latest version (v{})", update::APP_VERSION),
                    _ => "Check GitHub for a newer KeyFlow release".to_string(),
                };
                if ui.small_button("Check for updates").on_hover_text(hint).clicked() {
                    update::check_in_background();
                }
            }
            update::UpdateStatus::Checking => {
                ui.add_enabled(false, egui::Button::new("Checkingâ€¦").small());
            }
            update::UpdateStatus::Available { version, download_url, page_url } => {
                if ui
                    .small_button(format!("Update to {version}"))
                    .on_hover_text("Download the new version and restart KeyFlow")
                    .clicked()
                {
                    update::install_in_background(version.clone(), download_url);
                }
                if ui
                    .small_button("Notes")
                    .on_hover_text(format!("Open the {version} release page: {page_url}"))
                    .clicked()
                {
                    execute_action(&RuleAction::Url(page_url));
                }
            }
            update::UpdateStatus::Downloading { version, done, total } => {
                let text = if total > 0 {
                    format!("Updating to {version}â€¦ {}%", done.saturating_mul(100) / total)
                } else {
                    format!("Updating to {version}â€¦")
                };
                ui.label(egui::RichText::new(text).small());
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
            update::UpdateStatus::Installing => {
                ui.label(egui::RichText::new("Restartingâ€¦").small());
            }
            update::UpdateStatus::Failed(err) => {
                if ui
                    .small_button("Retry update")
                    .on_hover_text(format!("Update failed: {err}"))
                    .clicked()
                {
                    update::check_in_background();
                }
                if ui
                    .small_button("Releases")
                    .on_hover_text("Open the GitHub releases page to download manually")
                    .clicked()
                {
                    execute_action(&RuleAction::Url(update::RELEASES_PAGE_URL.to_string()));
                }
            }
        }
    }

    /// Ask the hook to grab the next key combination (Win combos included).
    fn begin_capture(&mut self, replace_idx: Option<usize>) {
        *CAPTURED.lock() = None;
        CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
        self.capturing = true;
        self.replace_idx = replace_idx;
        // Make sure KeyFlow is in front of any other remapper's hook before the user presses
        // the combination, otherwise that program would swallow it before we can capture it.
        refresh_hook();
    }

    /// Stop listening for a hotkey; nothing is applied.
    fn stop_capture(&mut self) {
        CAPTURE_ACTIVE.store(false, Ordering::SeqCst);
        *CAPTURED.lock() = None;
        self.capturing = false;
        self.replace_idx = None;
    }

    /// A complete combination arrived (vk == 0 means Esc): use it for the pending
    /// replace or custom-hotkey capture, then stop listening.
    fn finish_capture(&mut self, vk: u16, mods: u16) {
        if vk == 0 {
            self.stop_capture();
            return;
        }
        if let Some(ci) = self.replace_idx {
            let row_name = CATALOG[ci].1;
            let original = CATALOG[ci].2;
            let new_combo = combo_to_string(vk, mods);
            let changed = {
                let mut st = HOOK_STATE.write();
                st.apply_replace(original, vk, mods)
            };
            if changed {
                persist_state();
            }
            self.notice = Some(if changed {
                format!(
                    "{new_combo} now runs \"{row_name}\". {original} now sends {new_combo}, \
                     so the old shortcut does what {new_combo} did natively in Windows."
                )
            } else {
                format!("Nothing changed: {original} is already the shortcut for \"{row_name}\".")
            });
            // A new rule should get first pick of its keys even if another remapper's hook
            // was ahead of ours when the capture started.
            refresh_hook();
            if changed {
                // The swap is live now. Hand focus back to the window the user came from so
                // testing the new combination acts on that window, not on KeyFlow itself.
                hand_focus_back_to_previous_window();
            }
        } else {
            self.hotkey_vk = vk;
            self.hotkey_mods = mods;
        }
        self.stop_capture();
    }
}

const ROW_H: f32 = 58.0;
const ROW_GAP: f32 = 8.0;

impl KeyFlowApp {
    fn ui(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(egui::RichText::new("KeyFlow").size(28.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(if self.state.read().enabled { "Pause" } else { "Resume" }).clicked() {
                        {
                            let mut s = self.state.write();
                            s.enabled = !s.enabled;
                        }
                        persist_state();
                        refresh_hook();
                    }
                    if ui
                        .checkbox(&mut self.autostart, "Start with Windows")
                        .on_hover_text(
                            "Launch KeyFlow automatically when you sign in to Windows, quietly in the notification area (no window opens), so your hotkeys work right after every reboot. Left-click the tray icon when you want the window. No administrator rights needed; turn it off again to remove it.",
                        )
                        .changed()
                    {
                        match set_autostart(self.autostart) {
                            Ok(()) => {
                                self.notice = Some(if self.autostart {
                                    "Start with Windows is on: KeyFlow will start quietly in the tray when you sign in — hotkeys active, no window."
                                        .to_string()
                                } else {
                                    "Start with Windows is off: KeyFlow will no longer launch by itself."
                                        .to_string()
                                });
                            }
                            Err(e) => {
                                // Put the checkbox back to what Windows actually has.
                                self.autostart = autostart_enabled();
                                self.notice = Some(format!("Couldn't change Start with Windows: {e}"));
                            }
                        }
                    }
                    KeyFlowApp::update_ui(ui, ctx);
                });
            });
            ui.label("Browse real shortcuts by niche, then replace any of them with your own keys.");
            ui.label(
                egui::RichText::new(
                    "Closing this window hides KeyFlow to the notification area (tray) â€” your hotkeys keep working. \
                     Left-click the tray icon to reopen, right-click it and choose Quit KeyFlow to exit.",
                )
                .small()
                .color(egui::Color32::GRAY),
            );
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.selectable_label(self.tab == 0, "Replace shortcuts").clicked() && self.tab != 0 {
                    self.tab = 0;
                    self.notice = None;
                }
                if ui.selectable_label(self.tab == 1, "Custom keys").clicked() && self.tab != 1 {
                    self.tab = 1;
                    self.notice = None;
                }
            });
            ui.separator();

            match self.tab {
                0 => self.draw_replace_tab(ui),
                1 => self.draw_custom_tab(ui),
                _ => {}
            }
        });
    }

    fn draw_replace_tab(&mut self, ui: &mut egui::Ui) {
        let cat = CATS[self.cat_sel];

        ui.horizontal(|ui| {
            for (i, c) in CATS.iter().enumerate() {
                if ui.selectable_label(self.cat_sel == i, *c).clicked() {
                    self.cat_sel = i;
                }
            }
        });

        ui.label("Search:");
        ui.text_edit_singleline(&mut self.search);

        let view: Vec<usize> = (0..CATALOG.len())
            .filter(|&i| {
                if self.cat_sel != 0 && CATALOG[i].0 != cat { return false; }
                if !self.search.is_empty() {
                    let s = self.search.to_lowercase();
                    if !CATALOG[i].1.to_lowercase().contains(&s)
                        && !CATALOG[i].2.to_lowercase().contains(&s)
                    {
                        return false;
                    }
                }
                true
            })
            .collect();

        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .max_height(ui.available_height() - 100.0)
            .show_rows(ui, ROW_H + ROW_GAP, view.len(), |ui, row_range| {
                for vi in row_range {
                    let ci = view[vi];
                    let cname = CATALOG[ci].1;
                    let cshortcut = CATALOG[ci].2;
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(cname).strong());
                            ui.label(egui::RichText::new(CATALOG[ci].0).small().color(egui::Color32::GRAY));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let new_combo = {
                                let state = self.state.read();
                                state
                                    .replace_for(cshortcut)
                                    .map(|r| combo_to_string(r.trigger_vk, r.trigger_mods))
                            };
                            if let Some(new_combo) = new_combo {
                                if ui.button("âœ• Undo").clicked() {
                                    HOOK_STATE.write().undo_replace(cshortcut);
                                    persist_state();
                                }
                                ui.label(egui::RichText::new("Replaced").color(egui::Color32::GREEN))
                                    .on_hover_text(format!(
                                        "{new_combo} runs \"{cname}\" now.\n\
                                         {cshortcut} sends {new_combo}, so the old shortcut does what \
                                         {new_combo} did natively in Windows before the replace."
                                    ));
                                ui.label(
                                    egui::RichText::new(format!("with {new_combo}"))
                                        .small()
                                        .color(egui::Color32::GRAY),
                                );
                            } else if self.capturing && self.replace_idx == Some(ci) {
                                ui.label(egui::RichText::new("Press new comboâ€¦ (Esc cancels)").strong());
                            } else if ui.button("Replace").clicked() {
                                self.notice = None;
                                self.begin_capture(Some(ci));
                            }
                        });
                    });
                    ui.separator();
                }
            });

        ui.separator();
        if self.capturing && self.replace_idx.is_some() {
            ui.label(egui::RichText::new("Press your new key combination now â€” Esc cancels.").strong());
        } else {
            ui.label(if self.state.read().enabled {
                "Pick a shortcut â†’ Replace â†’ press your new keys. The old shortcut takes over the new keys' native action."
            } else {
                "Paused"
            });
        }
        if let Some(msg) = &self.notice {
            ui.label(egui::RichText::new(msg).color(egui::Color32::from_rgb(140, 200, 140)));
        }
    }

    fn draw_custom_tab(&mut self, ui: &mut egui::Ui) {
        // The "Add new hotkey" form is pinned to the bottom of the tab so it is always
        // fully visible. It used to sit below the scrolling list and on a normal-sized
        // window its "+ Add hotkey" button was clipped off-screen, so nothing got saved.
        egui::TopBottomPanel::bottom("custom_add_hotkey_form")
            .resizable(false)
            .show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.group(|ui| {
                    ui.label("Add new hotkey");

                    ui.horizontal(|ui| {
                        ui.label("Hotkey:");
                        if self.capturing && self.replace_idx.is_none() {
                            ui.label(egui::RichText::new("Press your key combinationâ€¦ (Esc cancels)").strong());
                        } else {
                            let label = if self.hotkey_vk != 0 {
                                combo_to_string(self.hotkey_vk, self.hotkey_mods)
                            } else {
                                "Click, then press keys".to_string()
                            };
                            if ui.button(&label).clicked() {
                                self.begin_capture(None);
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label("Action:");
                        ui.radio_value(&mut self.custom_type, 0, "Text");
                        ui.radio_value(&mut self.custom_type, 1, "Keys");
                        ui.radio_value(&mut self.custom_type, 2, "Program");
                        ui.radio_value(&mut self.custom_type, 3, "URL");
                        ui.radio_value(&mut self.custom_type, 4, "Toggle");
                    });

                    ui.horizontal(|ui| {
                        ui.label("Value:");
                        if self.custom_type != 4 {
                            ui.add(egui::TextEdit::singleline(&mut self.custom_value).desired_width(280.0));
                        } else {
                            ui.label("(none)");
                        }
                    });

                    ui.horizontal(|ui| {
                        if ui.button("+ Add hotkey").clicked() {
                            if self.hotkey_vk == 0 {
                                self.notice = Some("Pick a hotkey first: click the button above, then press your keys.".to_string());
                            } else if self.custom_type != 4 && self.custom_value.trim().is_empty() {
                                self.notice = Some("Enter a value for the action first.".to_string());
                            } else {
                                let action = match self.custom_type {
                                    0 => RuleAction::Text(self.custom_value.trim().to_string()),
                                    1 => RuleAction::Keys(self.custom_value.trim().to_string()),
                                    2 => RuleAction::Run(self.custom_value.trim().to_string()),
                                    3 => RuleAction::Url(self.custom_value.trim().to_string()),
                                    _ => RuleAction::Toggle,
                                };
                                let label = combo_to_string(self.hotkey_vk, self.hotkey_mods);
                                let rule = Rule {
                                    vk: self.hotkey_vk,
                                    mods: self.hotkey_mods,
                                    action,
                                };
                                let overridden = {
                                    let mut st = HOOK_STATE.write();
                                    // A trigger can only have one rule: assigning a combination that is
                                    // already in the list overrides it instead of being silently ignored.
                                    let overridden = upsert_rule(&mut st.rules, rule);
                                    prune_replaces(&mut st);
                                    overridden
                                };
                                persist_state();
                                // Saving a rule is also the moment to get in front of any other
                                // remapper's hook, so the new rule wins its keys from now on.
                                refresh_hook();
                                self.notice = Some(if overridden {
                                    format!("Overwrote the existing {label} hotkey.")
                                } else {
                                    format!("Added {label}.")
                                });
                                self.hotkey_vk = 0;
                                self.hotkey_mods = 0;
                                self.custom_value.clear();
                            }
                        }
                        if let Some(msg) = &self.notice {
                            ui.label(egui::RichText::new(msg).color(egui::Color32::from_rgb(140, 200, 140)));
                        }
                    });
                });
            });

        let states = self.state.read();
        let enabled = states.enabled;
        let rules = states.rules.clone();
        drop(states);

        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Your custom hotkeys");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(if enabled { "Active" } else { "Paused" });
                });
            });

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if rules.is_empty() {
                        ui.label("No custom hotkeys yet â€” add one below.");
                    }
                    for (i, rule) in rules.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(combo_to_string(rule.vk, rule.mods));
                            let desc = match &rule.action {
                                RuleAction::Toggle => "Pauses / resumes KeyFlow".to_string(),
                                RuleAction::Keys(k) => format!("Replaces with: {}", k),
                                RuleAction::Text(t) => format!("Types: {}", t),
                                RuleAction::Run(p) => format!("Opens: {}", p),
                                RuleAction::Url(u) => format!("Opens link: {}", u),
                            };
                            ui.label(desc);
                            if ui.button("âœ•").clicked() {
                                {
                                    let mut st = HOOK_STATE.write();
                                    st.rules.remove(i);
                                    prune_replaces(&mut st);
                                }
                                persist_state();
                            }
                        });
                        ui.separator();
                    }
                });
        });
    }
}

impl eframe::App for KeyFlowApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // The keyboard hook lives in this process, so the window must not end it: the close
        // button (or Alt+F4 on KeyFlow) hides KeyFlow to the notification area and the rules
        // keep working. "Quit KeyFlow" in the tray menu really exits (see quit_keyflow).
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            hide_main_window();
            if self.capturing {
                self.stop_capture();
            }
            notify_minimized_to_tray();
        }

        if !self.raw_input_released {
            self.raw_input_released = true;
            release_raw_input_registration();
        }
        // Launched by Windows at sign-in (`--minimized`): stay in the notification area with
        // no window on the desktop. eframe shows the window after its first painted frame, so
        // wait one frame and then hide it.
        if self.hide_on_start > 0 {
            self.hide_on_start -= 1;
            if self.hide_on_start == 0 {
                hide_main_window();
            }
        }
        self.ui(ctx, _frame);

        if !self.capturing {
            return;
        }

        // Primary path: the keyboard hook swallows the pressed combination (Win+â€¦ included)
        // and leaves the result here. Poll for it while capturing.
        // Take the result out of the mutex first: the guard must be released before
        // finish_capture() runs, because stop_capture() locks CAPTURED again and parking_lot
        // mutexes are not reentrant (holding the guard across the call deadlocked the UI).
        let captured = CAPTURED.lock().take();
        if let Some((vk, mods)) = captured {
            #[cfg(debug_assertions)]
            if test_tracing() {
                test_trace(&format!("ui captured vk=0x{vk:02X} mods=0x{mods:X}"));
            }
            self.finish_capture(vk, mods);
            // Draw one more frame right away: the prompt and the captured hotkey on screen
            // were laid out before this frame's result was known.
            ctx.request_repaint();
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(30));

        // Fallback path: only reached when the hook is not installed. With a working hook,
        // captured keys never reach egui (Win is not even reported in egui modifiers on
        // Windows), so the hook result above always wins.
        ctx.input(|i| {
            for event in &i.events {
                if !self.capturing {
                    break;
                }
                if let egui::Event::Key { key, pressed: true, modifiers, .. } = event {
                    if *key == egui::Key::Escape {
                        self.stop_capture();
                        break;
                    }
                    let vk = egui_key_to_vk(*key);
                    // egui-winit never sets a Win modifier on Windows, so read it from the OS.
                    let mods = egui_mods_to_mods(modifiers) | (current_mods() & M_WIN);
                    if vk != 0 && !is_modifier_vk(vk) {
                        self.finish_capture(vk, mods);
                        break;
                    }
                }
            }
        });
        if !self.capturing {
            ctx.request_repaint();
        }
    }
}

fn egui_key_to_vk(key: egui::Key) -> u16 {
    match key {
        egui::Key::A => 0x41, egui::Key::B => 0x42, egui::Key::C => 0x43,
        egui::Key::D => 0x44, egui::Key::E => 0x45, egui::Key::F => 0x46,
        egui::Key::G => 0x47, egui::Key::H => 0x48, egui::Key::I => 0x49,
        egui::Key::J => 0x4A, egui::Key::K => 0x4B, egui::Key::L => 0x4C,
        egui::Key::M => 0x4D, egui::Key::N => 0x4E, egui::Key::O => 0x4F,
        egui::Key::P => 0x50, egui::Key::Q => 0x51, egui::Key::R => 0x52,
        egui::Key::S => 0x53, egui::Key::T => 0x54, egui::Key::U => 0x55,
        egui::Key::V => 0x56, egui::Key::W => 0x57, egui::Key::X => 0x58,
        egui::Key::Y => 0x59, egui::Key::Z => 0x5A,
        egui::Key::Num0 => 0x30, egui::Key::Num1 => 0x31, egui::Key::Num2 => 0x32,
        egui::Key::Num3 => 0x33, egui::Key::Num4 => 0x34, egui::Key::Num5 => 0x35,
        egui::Key::Num6 => 0x36, egui::Key::Num7 => 0x37, egui::Key::Num8 => 0x38,
        egui::Key::Num9 => 0x39,
        egui::Key::F1 => 0x70, egui::Key::F2 => 0x71, egui::Key::F3 => 0x72,
        egui::Key::F4 => 0x73, egui::Key::F5 => 0x74, egui::Key::F6 => 0x75,
        egui::Key::F7 => 0x76, egui::Key::F8 => 0x77, egui::Key::F9 => 0x78,
        egui::Key::F10 => 0x79, egui::Key::F11 => 0x7A, egui::Key::F12 => 0x7B,
        egui::Key::Escape => 0x1B, egui::Key::Space => 0x20,
        egui::Key::Enter => 0x0D, egui::Key::Tab => 0x09,
        egui::Key::Backspace => 0x08, egui::Key::Delete => 0x2E,
        egui::Key::ArrowLeft => 0x25, egui::Key::ArrowUp => 0x26,
        egui::Key::ArrowRight => 0x27, egui::Key::ArrowDown => 0x28,
        egui::Key::Home => 0x24, egui::Key::End => 0x23,
        egui::Key::PageUp => 0x21, egui::Key::PageDown => 0x22,
        egui::Key::Insert => 0x2D,
        egui::Key::Minus => 0xBD, egui::Key::Equals => 0xBB,
        egui::Key::Semicolon => 0xBA,
        egui::Key::Comma => 0xBC, egui::Key::Period => 0xBE,
        egui::Key::Slash => 0xBF, egui::Key::Backslash => 0x5C,
        egui::Key::Quote => 0xDE,
        _ => 0,
    }
}

/// Fallback capture only: egui does not represent the Win key in its modifiers on Windows,
/// so the caller adds it from `current_mods()`.
fn egui_mods_to_mods(mods: &egui::Modifiers) -> u16 {
    let mut m = 0;
    if mods.ctrl { m |= M_CTRL; }
    if mods.alt { m |= M_ALT; }
    if mods.shift { m |= M_SHIFT; }
    m
}

// ---------------------------------------------------------------------------
//  Start with Windows (per-user Run key, no administrator rights needed)
// ---------------------------------------------------------------------------
//
//  The toggle in the header adds/removes a single value under
//  HKCU\Software\Microsoft\Windows\CurrentVersion\Run. Windows launches that command when
//  the user signs in, so KeyFlow starts by itself after every reboot. It is stored in the
//  registry (not only in keyflow.toml) because the command line is what Windows reads.

/// Full path of the running keyflow.exe, without the `\\?\` prefix Windows sometimes adds.
fn current_exe_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let s = exe.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(stripped) => Some(std::path::PathBuf::from(stripped)),
        None => Some(exe),
    }
}

/// Argument Windows passes when launching KeyFlow at sign-in: start in the tray, without
/// opening the window, so nothing pops up on the desktop at boot.
const MINIMIZED_ARG: &str = "--minimized";

/// The command stored in the Run key: the exe path in quotes (it may contain spaces),
/// followed by `--minimized` so the app starts quietly in the notification area.
fn autostart_command(exe: &std::path::Path) -> String {
    format!("\"{}\" {MINIMIZED_ARG}", exe.display())
}

/// True when a Run-key value launches `exe`. Tolerates missing quotes, different case and
/// forward slashes, so an entry written by hand or by an installer still counts as "on".
fn autostart_matches(value: &str, exe: &std::path::Path) -> bool {
    let norm = |s: &str| s.trim().trim_matches('"').replace('/', "\\").to_lowercase();
    let v = norm(value);
    if v.is_empty() {
        return false;
    }
    let e = norm(&exe.to_string_lossy());
    // An entry may carry arguments ("C:\...\keyflow.exe" --minimized): ignore everything
    // after the closing quote of the exe path.
    let v_exe = if let Some(stripped) = v.strip_prefix('"') {
        stripped.split('"').next().unwrap_or("").to_string()
    } else if let Some(idx) = v.find(".exe") {
        v[..idx + 4].to_string()
    } else {
        v.clone()
    };
    v_exe == e
}

/// The command currently stored in the Run key (`KeyFlow` value), if any.
fn autostart_value() -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    unsafe {
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            w!("KeyFlow"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        );
        if r.0 != 0 {
            return None;
        }
    }
    let len = (size as usize / 2).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// True when the current exe is registered to start with Windows.
fn autostart_enabled() -> bool {
    let Some(exe) = current_exe_path() else {
        return false;
    };
    autostart_value().is_some_and(|value| autostart_matches(&value, &exe))
}

/// Called at startup: if KeyFlow is registered to start with Windows but the stored command
/// is not the current form (for example an entry from an older version without
/// `--minimized`, or one written by hand without quotes), rewrite it so the next sign-in
/// launches this exe quietly in the tray.
fn upgrade_autostart_entry() {
    let Some(exe) = current_exe_path() else {
        return;
    };
    let Some(stored) = autostart_value() else {
        return;
    };
    if autostart_matches(&stored, &exe) && stored.trim() != autostart_command(&exe) {
        let _ = set_autostart(true);
    }
}

/// Add or remove the Run-key entry for the current exe. Registry errors are returned as a
/// readable message; nothing is written to keyflow.toml.
fn set_autostart(on: bool) -> Result<(), String> {
    unsafe {
        let mut key = HKEY::default();
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        );
        if err.0 != 0 {
            return Err(format!("couldn't open the Windows startup list (error {})", err.0));
        }
        let result = if on {
            let Some(exe) = current_exe_path() else {
                let _ = RegCloseKey(key);
                return Err("couldn't locate keyflow.exe".to_string());
            };
            let cmd = autostart_command(&exe);
            // REG_SZ: UTF-16 code units, NUL-terminated. The size passed to the API is in
            // bytes and includes the terminator.
            let data: Vec<u8> = cmd.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect();
            let r = RegSetValueExW(key, w!("KeyFlow"), None, REG_SZ, Some(&data));
            if r.0 != 0 {
                Err(format!("couldn't add KeyFlow to the Windows startup list (error {})", r.0))
            } else {
                Ok(())
            }
        } else {
            let r = RegDeleteValueW(key, w!("KeyFlow"));
            // Deleting a value that isn't there is not an error for the toggle: it is off.
            if r.0 != 0 && r.0 != 2 {
                Err(format!("couldn't remove KeyFlow from the Windows startup list (error {})", r.0))
            } else {
                Ok(())
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

// ---------------------------------------------------------------------------
//  Background lifetime: close hides to the notification area, tray icon, single instance
// ---------------------------------------------------------------------------
//
//  The keyboard hook lives in this process: if the process exited when the window was
//  closed, every rule (custom keys included) would stop. So the window's close button hides
//  KeyFlow to the notification area instead. The tray icon brings the window back (left
//  click) or quits for real (right click -> Quit KeyFlow, which removes the hook).

/// Hidden tray window, so the UI thread can show the one-time "still running" notice.
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static HIDE_NOTICE_SHOWN: AtomicBool = AtomicBool::new(false);

const WM_TRAY_ICON: u32 = WM_APP + 0x20;
const TRAY_CMD_OPEN: usize = 1;
const TRAY_CMD_QUIT: usize = 2;

/// HWND of KeyFlow's own egui window (winit class "Window Class", title "KeyFlow").
fn main_window_hwnd() -> Option<HWND> {
    struct Ctx {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        if window_pid(hwnd) != ctx.pid {
            return BOOL(1);
        }
        let mut class = [0u16; 32];
        let n = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
        if String::from_utf16_lossy(&class[..n.min(class.len())]) != "Window Class" {
            return BOOL(1);
        }
        let mut title = [0u16; 16];
        let tn = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
        if String::from_utf16_lossy(&title[..tn.min(title.len())]) != "KeyFlow" {
            return BOOL(1);
        }
        ctx.found = Some(hwnd);
        BOOL(0)
    }
    let mut ctx = Ctx { pid: std::process::id(), found: None };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

/// Bring the window back from the tray and to the front.
///
/// This is done with plain Win32 calls (not an egui viewport command) because egui only runs
/// its update loop while the window is visible: a repaint request for a hidden window never
/// reaches `update()`, so the tray could not wake it that way.
fn show_main_window() {
    let Some(hwnd) = main_window_hwnd() else {
        return;
    };
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Hide the window to the notification area. Plain Win32 on purpose: winit keeps its own
/// "visible" flag, and hiding through `ViewportCommand::Visible(false)` would leave that
/// flag false after `show_main_window()` re-shows the window, making later hides a no-op.
fn hide_main_window() {
    if let Some(hwnd) = main_window_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Really quit: remove the tray icon and end the process, and with it the keyboard hook.
fn quit_keyflow() -> ! {
    let raw = TRAY_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let data = tray_data(hwnd);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
    std::process::exit(0);
}

fn copy_wide<const N: usize>(dst: &mut [u16; N], text: &str) {
    for (slot, ch) in dst.iter_mut().zip(text.encode_utf16()) {
        *slot = ch;
    }
}

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

/// Adds the KeyFlow icon to the notification area. Also called again when Explorer restarts.
unsafe fn add_tray_icon(hwnd: HWND) -> bool {
    unsafe {
        let mut data = tray_data(hwnd);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY_ICON;
        // keyflow.exe has no embedded icon resource, so use the standard application icon.
        data.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        copy_wide(&mut data.szTip, "KeyFlow - hotkeys are active");
        Shell_NotifyIconW(NIM_ADD, &data).as_bool()
    }
}

/// One-time balloon the first time the window is closed: tells the user KeyFlow is still
/// running and where to find it (Windows 11 puts new tray icons in the overflow flyout).
fn notify_minimized_to_tray() {
    if HIDE_NOTICE_SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    let raw = TRAY_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    let mut data = tray_data(hwnd);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    copy_wide(&mut data.szInfoTitle, "KeyFlow is still running");
    copy_wide(
        &mut data.szInfo,
        "Your hotkeys keep working. Right-click the tray icon to quit KeyFlow.",
    );
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

/// Right-click menu of the tray icon: Open KeyFlow / Quit KeyFlow.
unsafe fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, TRAY_CMD_OPEN, w!("Open KeyFlow"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, TRAY_CMD_QUIT, w!("Quit KeyFlow"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Required so the menu closes when the user clicks somewhere else.
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match cmd.0 as usize {
            TRAY_CMD_OPEN => show_main_window(),
            TRAY_CMD_QUIT => quit_keyflow(),
            _ => {}
        }
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_TRAY_ICON => {
                match lparam.0 as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => show_main_window(),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                    _ => {}
                }
                LRESULT(0)
            }
            // Also accept the menu commands as messages (used by tests and keyboard access).
            WM_COMMAND => {
                match (wparam.0 & 0xFFFF) as usize {
                    TRAY_CMD_OPEN => show_main_window(),
                    TRAY_CMD_QUIT => quit_keyflow(),
                    _ => {}
                }
                LRESULT(0)
            }
            _ => {
                // Explorer restarted: the notification area forgot every icon, so add ours again.
                let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
                if taskbar_created != 0 && msg == taskbar_created {
                    add_tray_icon(hwnd);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
    }
}

/// Owns the hidden tray window and its message loop for the lifetime of the process.
fn tray_thread() {
    unsafe {
        let Ok(hmodule) = GetModuleHandleW(None) else {
            return;
        };
        let hinst: HINSTANCE = hmodule.into();
        let class = w!("KeyFlowTray");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinst,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }
        // A regular (but never shown) top-level window: unlike a message-only window it
        // receives the TaskbarCreated broadcast and its popup menu dismisses correctly.
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("KeyFlow"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        TRAY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        let added = add_tray_icon(hwnd);
        #[cfg(debug_assertions)]
        if test_tracing() {
            test_trace(&format!("tray icon added={added}"));
        }
        let _ = added;

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let data = tray_data(hwnd);
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

/// Name of the event that marks "a KeyFlow from this folder is running". Copies in the same
/// folder share one instance; a debug build in target\debug does not collide with the
/// installed copy.
fn instance_event_name() -> String {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .map(|d| d.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // FNV-1a: stable for the same folder across builds.
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in dir.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("Local\\KeyFlowShow-{hash:016x}")
}

/// Returns false when another KeyFlow for this folder is already running: that instance is
/// asked to show its window and this process should exit without touching the hook.
fn claim_single_instance() -> bool {
    // The updater starts the new exe right before the old process exits; that hand-over is
    // not a second launch.
    if std::env::args().any(|a| a == "--after-update") {
        return true;
    }
    let name: Vec<u16> = instance_event_name().encode_utf16().chain(std::iter::once(0)).collect();
    let name = PCWSTR(name.as_ptr());
    unsafe {
        if let Ok(existing) = OpenEventW(EVENT_MODIFY_STATE, false, name) {
            // This process was just launched by the user, so it may pass on the right to bring
            // the already-running instance's window to the front.
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetEvent(existing);
            return false;
        }
        if let Ok(event) = CreateEventW(None, false, false, name) {
            // A later launch (or the updater) sets the event: bring the window back.
            // (HANDLE is not Send, so the waiter thread gets the raw value.)
            let raw = event.0 as isize;
            thread::spawn(move || loop {
                let event = HANDLE(raw as *mut core::ffi::c_void);
                if WaitForSingleObject(event, u32::MAX) == WAIT_OBJECT_0 {
                    show_main_window();
                } else {
                    break;
                }
            });
        }
        true
    }
}

// ---------------------------------------------------------------------------
//  Main
// ---------------------------------------------------------------------------

fn main() -> eframe::Result {
    if !claim_single_instance() {
        // Another KeyFlow (same folder) is already running and was just asked to show itself.
        return Ok(());
    }

    // Release builds have no console: keep panic messages in keyflow.log instead of losing them.
    std::panic::set_hook(Box::new(|info| {
        log_line(&format!("panic: {info}"));
    }));

    // Remove keyflow.exe.old left behind by an earlier self-update.
    update::cleanup_old_exe();

    // Started by Windows at sign-in (`--minimized`): stay in the notification area without
    // opening the window, so nothing pops up on the desktop at boot.
    let start_hidden = std::env::args().skip(1).any(|a| a == MINIMIZED_ARG);
    // Keep the startup entry in its current form (with `--minimized`) if it points at us.
    upgrade_autostart_entry();

    thread::spawn(move || {
        hook_thread();
    });
    track_foreign_foreground();
    thread::spawn(tray_thread);

    #[cfg(debug_assertions)]
    if test_tracing() {
        spawn_trace_writer();
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([900.0, 680.0])
            .with_min_inner_size([620.0, 460.0])
            .with_visible(!start_hidden),
        ..Default::default()
    };
    eframe::run_native(
        "KeyFlow",
        options,
        Box::new(|cc| Ok(Box::new(KeyFlowApp::new(cc)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const LWIN: u16 = 0x5B;
    const LSHIFT: u16 = 0xA0;
    const LCTRL: u16 = 0xA2;
    const LALT: u16 = 0xA4;
    const ESC: u16 = 0x1B;
    const E: u16 = 0x45;
    const L: u16 = 0x4C;
    const P: u16 = 0x50;
    const R: u16 = 0x52;
    const S: u16 = 0x53;
    const X: u16 = 0x58;

    fn rule(mods: u16, vk: u16, action: RuleAction) -> Rule {
        Rule { vk, mods, action }
    }

    fn keys(combo: &str) -> RuleAction {
        RuleAction::Keys(combo.to_string())
    }

    fn inp(rules: &[Rule], enabled: bool, capture: bool) -> HookInput<'_> {
        HookInput { enabled, capture, rules }
    }

    fn run(core: &mut HookCore, i: &HookInput, events: &[(u16, bool)]) -> Vec<Vec<Action>> {
        events.iter().map(|&(vk, down)| core.on_key(vk, down, i)).collect()
    }

    #[test]
    fn win_e_is_taken_over_and_never_reaches_the_shell() {
        let rules = vec![rule(M_WIN, E, keys("Ctrl+E"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (E, true), (E, false), (LWIN, false)]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Fire(rules[0].clone())],
            vec![Action::Pass],
            vec![Action::Swallow],
        ]);
        assert_eq!((c.mods, c.win, c.released), (0, WinBuf::None, 0));
    }

    #[test]
    fn win_pressed_alone_still_opens_start() {
        let rules = vec![rule(M_WIN, E, keys("Ctrl+E"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (LWIN, false)]);
        assert_eq!(got, vec![vec![Action::Swallow], vec![Action::TapWin(LWIN)]]);
        assert_eq!((c.mods, c.win), (0, WinBuf::None));
    }

    #[test]
    fn win_combo_without_a_rule_still_reaches_windows() {
        let rules = vec![rule(M_WIN, E, keys("Ctrl+E"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (X, true), (X, false), (LWIN, false)]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::PassWithWinDown(LWIN)],
            vec![Action::Pass],
            vec![Action::Pass],
        ]);
        assert_eq!((c.mods, c.win, c.released), (0, WinBuf::None, 0));
    }

    #[test]
    fn win_shift_s_without_a_rule_is_native() {
        let rules = vec![rule(M_WIN, E, keys("Ctrl+E"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[
            (LWIN, true), (LSHIFT, true), (S, true), (S, false), (LSHIFT, false), (LWIN, false),
        ]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Pass],
            vec![Action::PassWithWinDown(LWIN)],
            vec![Action::Pass],
            vec![Action::Pass],
            vec![Action::Pass],
        ]);
        assert_eq!((c.mods, c.win), (0, WinBuf::None));
    }

    #[test]
    fn win_shift_s_can_be_remapped_as_a_whole() {
        let rules = vec![rule(M_WIN | M_SHIFT, S, keys("Ctrl+Shift+S"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[
            (LWIN, true), (LSHIFT, true), (S, true), (S, false), (LSHIFT, false), (LWIN, false),
        ]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Pass],
            vec![Action::Fire(rules[0].clone())],
            vec![Action::Pass],
            vec![Action::Pass],
            vec![Action::Swallow],
        ]);
        assert_eq!((c.mods, c.win), (0, WinBuf::None));
    }

    #[test]
    fn win_l_can_be_remapped_as_a_trigger() {
        let rules = vec![rule(M_WIN, L, keys("Ctrl+L"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (L, true), (L, false), (LWIN, false)]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Fire(rules[0].clone())],
            vec![Action::Pass],
            vec![Action::Swallow],
        ]);
    }

    #[test]
    fn win_alt_r_matches_only_with_exact_modifiers() {
        let rules = vec![rule(M_WIN | M_ALT, R, keys("Ctrl+R"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[
            (LALT, true), (LWIN, true), (R, true), (R, false), (LWIN, false), (LALT, false),
        ]);
        assert_eq!(got, vec![
            vec![Action::Pass],
            vec![Action::Swallow],
            vec![Action::Fire(rules[0].clone())],
            vec![Action::Pass],
            vec![Action::Swallow],
            vec![Action::Pass],
        ]);

        // Win+Shift+R must not fire the Win+Alt+R rule; it falls through to Windows.
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (LSHIFT, true), (R, true), (R, false), (LSHIFT, false), (LWIN, false)]);
        assert_eq!(got[2], vec![Action::PassWithWinDown(LWIN)]);
    }

    #[test]
    fn paused_keyflow_does_not_hold_the_win_key() {
        let rules = vec![rule(M_WIN, E, keys("Ctrl+E"))];
        let i = inp(&rules, false, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (E, true), (E, false), (LWIN, false)]);
        assert_eq!(got, vec![vec![Action::Pass], vec![Action::Pass], vec![Action::Pass], vec![Action::Pass]]);
    }

    #[test]
    fn toggle_rule_still_works_while_paused() {
        let rules = vec![rule(M_WIN, P, RuleAction::Toggle)];
        let i = inp(&rules, false, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (P, true), (P, false), (LWIN, false)]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Fire(rules[0].clone())],
            vec![Action::Pass],
            vec![Action::Swallow],
        ]);
    }

    #[test]
    fn without_win_rules_the_win_key_is_never_touched() {
        let rules = vec![rule(M_CTRL, 0x4B, keys("Ctrl+Shift+K"))];
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (LWIN, false)]);
        assert_eq!(got, vec![vec![Action::Pass], vec![Action::Pass]]);
    }

    #[test]
    fn capture_records_a_win_combo_and_hides_it_from_windows() {
        let rules: Vec<Rule> = vec![];
        let i = inp(&rules, true, true);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[
            (LWIN, true), (LSHIFT, true), (S, true), (S, false), (LSHIFT, false), (LWIN, false),
        ]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Pass],
            vec![Action::Captured(S, M_WIN | M_SHIFT)],
            vec![Action::Pass],
            vec![Action::Pass],
            vec![Action::Swallow],
        ]);
        assert_eq!((c.mods, c.win), (0, WinBuf::None));
    }

    #[test]
    fn escape_cancels_a_capture() {
        let rules: Vec<Rule> = vec![];
        let i = inp(&rules, true, true);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LWIN, true), (ESC, true), (ESC, false), (LWIN, false)]);
        assert_eq!(got, vec![
            vec![Action::Swallow],
            vec![Action::Captured(0, 0)],
            vec![Action::Pass],
            vec![Action::Swallow],
        ]);
    }

    #[test]
    fn physical_key_up_of_a_forced_released_modifier_is_swallowed() {
        let rules = vec![rule(M_ALT, 0x78, keys("Ctrl+T"))]; // Alt+F9 â†’ Ctrl+T
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        let got = run(&mut c, &i, &[(LALT, true), (0x78, true), (0x78, false), (LALT, false)]);
        assert_eq!(got[0], vec![Action::Pass]);
        assert_eq!(got[1], vec![Action::Fire(rules[0].clone())]);

        // Simulate release_held_modifiers(): the OS was told Alt is up.
        c.released |= M_ALT;
        // Physical Alt key-up is swallowed once and clears the debt.
        assert_eq!(c.on_key(LALT, false, &i), vec![Action::Swallow]);
        assert_eq!(c.released & M_ALT, 0);
        // The next physical Alt key-up (no debt) passes normally.
        c.on_key(LALT, true, &i);
        assert_eq!(c.on_key(LALT, false, &i), vec![Action::Pass]);
    }

    #[test]
    fn modifier_still_held_can_trigger_again_after_forced_release() {
        let rules = vec![rule(M_CTRL, 0x78, keys("Ctrl+T"))]; // Ctrl+F9, held Ctrl stays tracked
        let i = inp(&rules, true, false);
        let mut c = HookCore::default();
        c.on_key(LCTRL, true, &i);
        c.released |= M_CTRL; // first trigger released Ctrl at the OS level
        let got = c.on_key(0x78, true, &i);
        assert_eq!(got, vec![Action::Fire(rules[0].clone())]);
        assert_eq!(c.mods & M_CTRL, M_CTRL);
    }

    #[test]
    fn adding_a_hotkey_overrides_the_existing_trigger() {
        let mut rules = vec![rule(M_WIN, 0x58, keys("Alt+F4"))]; // Win+X -> Alt+F4
        // Same trigger, new action: the old rule is replaced, not duplicated or ignored.
        let replaced = upsert_rule(&mut rules, rule(M_WIN, 0x58, RuleAction::Toggle));
        assert!(replaced);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].action, RuleAction::Toggle);
        // A trigger that is free is simply added.
        let replaced = upsert_rule(&mut rules, rule(M_ALT, 0x73, keys("Win+S"))); // Alt+F4 -> Win+S
        assert!(!replaced);
        assert_eq!(rules.len(), 2);
        assert_eq!(find_rule_for(&rules, 0x73, M_ALT), Some(1));
    }

    #[test]
    fn every_catalog_shortcut_can_be_synthesized() {
        // Replace relies on parse_combo for both sides of the swap.
        for (cat, name, shortcut) in CATALOG {
            assert!(parse_combo(shortcut).is_some(), "{cat}/{name}: {shortcut:?} does not parse");
        }
    }

    #[test]
    fn replace_swaps_the_original_shortcut() {
        // Pick "Open File Explorer" (Win+E), press Win+Q.
        let mut st = AppState::default();
        assert!(st.apply_replace("Win+E", 0x51, M_WIN));
        assert_eq!(st.rules.len(), 2);
        // Win+Q now runs Explorerâ€¦
        assert!(st.rules.contains(&rule(M_WIN, 0x51, keys("Win+E"))));
        // â€¦and Win+E sends Win+Q instead, so it keeps Win+Q's native Windows action (Search).
        assert!(st.rules.contains(&rule(M_WIN, 0x45, keys("Win+Q"))));
        assert_eq!(
            st.replace_for("Win+E"),
            Some(&Replace { original: "Win+E".into(), trigger_vk: 0x51, trigger_mods: M_WIN })
        );
        assert_eq!(st.replace_for("Win+Q"), None);

        // The hook fires the right rule for each physical combination.
        let i = inp(&st.rules, true, false);
        let mut core = HookCore::default();
        let q = run(&mut core, &i, &[(LWIN, true), (0x51, true)]);
        assert_eq!(q[1], vec![Action::Fire(rule(M_WIN, 0x51, keys("Win+E")))]);
        let mut core = HookCore::default();
        let e = run(&mut core, &i, &[(LWIN, true), (E, true)]);
        assert_eq!(e[1], vec![Action::Fire(rule(M_WIN, E, keys("Win+Q")))]);
    }

    #[test]
    fn autostart_entry_matches_the_exe_in_any_reasonable_spelling() {
        let exe = std::path::Path::new(r"C:\Users\jawad\Downloads\keyflow.exe");
        assert!(autostart_matches(r#""C:\Users\jawad\Downloads\keyflow.exe""#, exe));
        assert!(autostart_matches(r"C:\Users\jawad\Downloads\keyflow.exe", exe));
        assert!(autostart_matches(r#""c:\users\JAWAD\downloads\KeyFlow.exe""#, exe));
        assert!(autostart_matches(r#""C:/Users/jawad/Downloads/keyflow.exe""#, exe));
        // Arguments after the path still belong to the same entry.
        assert!(autostart_matches(r#""C:\Users\jawad\Downloads\keyflow.exe" --minimized"#, exe));
        // A different exe or an empty value is not "on" for this copy.
        assert!(!autostart_matches(r#""C:\KeyFlow\KeyFlow.exe""#, exe));
        assert!(!autostart_matches("", exe));
        assert!(autostart_matches(r#"  "C:\Users\jawad\Downloads\keyflow.exe"  "#, exe));
    }

    #[test]
    fn bare_run_names_are_looked_up_next_to_keyflow() {
        // A full path, a URL or a name with an extension is passed through unchanged.
        assert_eq!(resolve_program(r"C:\Tools\app.exe"), r"C:\Tools\app.exe");
        assert_eq!(resolve_program("https://example.com"), "https://example.com");
        assert_eq!(resolve_program("  notepad  "), "notepad");
        // A plain name that exists next to keyflow.exe resolves to that file.
        let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let probe = dir.join("kf_resolve_probe.exe");
        std::fs::write(&probe, b"MZ").unwrap();
        let expected = probe.to_string_lossy().into_owned();
        let got = resolve_program("kf_resolve_probe");
        let got_exe = resolve_program("kf_resolve_probe.exe");
        let _ = std::fs::remove_file(&probe);
        assert_eq!(got, expected);
        assert_eq!(got_exe, expected);
        // ... and a name that is not there stays as typed (the shell may still find it on PATH).
        assert_eq!(resolve_program("definitely_not_next_to_keyflow"), "definitely_not_next_to_keyflow");
    }

    #[test]
    fn autostart_command_quotes_the_path() {
        let exe = std::path::Path::new(r"C:\Program Files\KeyFlow\keyflow.exe");
        assert_eq!(
            autostart_command(exe),
            r#""C:\Program Files\KeyFlow\keyflow.exe" --minimized"#
        );
        assert!(autostart_matches(&autostart_command(exe), exe));
        // An older/plain entry for the same exe still counts as "on" (it is upgraded at startup).
        assert!(autostart_matches(r#""C:\Program Files\KeyFlow\keyflow.exe""#, exe));
    }

    #[test]
    fn replace_with_the_same_combo_changes_nothing() {
        let mut st = AppState::default();
        assert!(!st.apply_replace("Win+E", E, M_WIN));
        assert!(st.rules.is_empty());
        assert!(st.replaces.is_empty());
    }

    #[test]
    fn replace_overwrites_a_rule_already_on_the_new_combo() {
        let mut st = AppState { rules: vec![rule(M_WIN, 0x51, RuleAction::Toggle)], ..Default::default() };
        assert!(st.apply_replace("Win+E", 0x51, M_WIN));
        assert_eq!(st.rules.len(), 2);
        assert!(st.rules.contains(&rule(M_WIN, 0x51, keys("Win+E"))));
        assert!(st.rules.contains(&rule(M_WIN, 0x45, keys("Win+Q"))));
    }

    #[test]
    fn undo_replace_removes_both_sides_of_the_swap() {
        let mut st = AppState { rules: vec![rule(M_ALT, 0x73, RuleAction::Toggle)], ..Default::default() };
        assert!(st.apply_replace("Win+E", 0x51, M_WIN));
        assert_eq!(st.rules.len(), 3);
        assert!(st.undo_replace("Win+E"));
        assert_eq!(st.rules, vec![rule(M_ALT, 0x73, RuleAction::Toggle)]);
        assert!(st.replaces.is_empty());
        // Nothing left to undo.
        assert!(!st.undo_replace("Win+E"));
    }

    #[test]
    fn replacing_a_catalog_shortcut_with_another_catalog_shortcut_swaps_them() {
        // Replace "Search" (Win+S) with Win+E: Win+E opens Search, Win+S opens Explorer.
        let mut st = AppState::default();
        assert!(st.apply_replace("Win+S", E, M_WIN));
        assert!(st.rules.contains(&rule(M_WIN, E, keys("Win+S"))));
        assert!(st.rules.contains(&rule(M_WIN, S, keys("Win+E"))));
        // Only the row that was actually replaced shows as Replaced, not the other side.
        assert_eq!(
            st.replace_for("Win+S"),
            Some(&Replace { original: "Win+S".into(), trigger_vk: E, trigger_mods: M_WIN })
        );
        assert_eq!(st.replace_for("Win+E"), None);
        // Undo of the replaced row leaves the other side untouched (it is part of the swap).
        assert!(st.undo_replace("Win+S"));
        assert!(st.rules.is_empty());
    }

    #[test]
    fn replaces_are_forgotten_when_their_rule_is_deleted_elsewhere() {
        let mut st = AppState::default();
        assert!(st.apply_replace("Win+E", 0x51, M_WIN));
        // Delete the Win+Q rule from the Custom keys tab.
        let i = find_rule_for(&st.rules, 0x51, M_WIN).unwrap();
        st.rules.remove(i);
        prune_replaces(&mut st);
        assert!(st.replaces.is_empty());
        assert_eq!(st.replace_for("Win+E"), None);
    }

    #[test]
    fn replaces_round_trip_through_toml() {
        let mut st = AppState::default();
        assert!(st.apply_replace("Win+E", 0x51, M_WIN));
        let text = toml::to_string(&st).unwrap();
        let back: AppState = toml::from_str(&text).unwrap();
        assert_eq!(back.rules, st.rules);
        assert_eq!(back.replaces, st.replaces);
        // Older config files without `replaces` still load.
        let old: AppState = toml::from_str("rules = []\nenabled = true\n").unwrap();
        assert!(old.replaces.is_empty());
    }

    #[test]
    fn releasing_raw_input_and_reading_the_foreground_are_safe_to_call() {
        // Called on startup and on every rule action; must never panic even when no raw input
        // registration exists (RegisterRawInputDevices then simply reports an error).
        release_raw_input_registration();
        release_raw_input_registration();
        let _ = keyflow_is_foreground();
        let _ = hand_focus_back_to_previous_window();
        // Whatever window is chosen as a focus target must belong to another process.
        if let Some(h) = find_foreign_window(&[]) {
            assert_ne!(window_pid(h), std::process::id());
        }
        for &class in SHELL_WINDOW_CLASSES {
            assert!(!class.is_empty());
        }
    }
}
