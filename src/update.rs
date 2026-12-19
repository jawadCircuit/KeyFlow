//! Auto-update: asks the GitHub releases API (over WinHTTP, no extra crates) whether a
//! newer KeyFlow exists, and on request downloads the new `keyflow.exe`, swaps it in and
//! restarts. Nothing is installed unless the user presses the update button.
//!
//! Windows cannot overwrite a running executable, but it *can* rename one. So the update
//! renames the running `keyflow.exe` to `keyflow.exe.old`, moves the downloaded file into
//! its place, launches it and exits. The leftover `.old` file is deleted on next start.

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use windows::Win32::Foundation::GetLastError;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// `github.com/.../releases/latest` answers with a redirect to `/releases/tag/<tag>`.
/// Using the web redirect instead of api.github.com avoids the API's strict rate limit.
const LATEST_RELEASE_URL: &str = "https://github.com/jawadCircuit/KeyFlow/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/jawadCircuit/KeyFlow/releases";
const ASSET_NAME: &str = "keyflow.exe";

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available { version: String, download_url: String, page_url: String },
    Downloading { version: String, done: u64, total: u64 },
    Installing,
    Failed(String),
}

type Notify = Arc<dyn Fn() + Send + Sync>;

static STATUS: Lazy<Mutex<UpdateStatus>> = Lazy::new(|| Mutex::new(UpdateStatus::Idle));
static BUSY: AtomicBool = AtomicBool::new(false);
static NOTIFY: Lazy<Mutex<Option<Notify>>> = Lazy::new(|| Mutex::new(None));

pub fn status() -> UpdateStatus {
    STATUS.lock().clone()
}

/// Register the callback used to wake the UI when the update state changes.
pub fn set_notify(f: impl Fn() + Send + Sync + 'static) {
    *NOTIFY.lock() = Some(Arc::new(f));
}

fn notify() {
    let f = NOTIFY.lock().clone();
    if let Some(f) = f {
        f();
    }
}

// ---------------------------------------------------------------------------
//  Public operations (each runs on a worker thread)
// ---------------------------------------------------------------------------

/// Check GitHub for a newer release. Called once at startup and from the button.
pub fn check_in_background() {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    *STATUS.lock() = UpdateStatus::Checking;
    thread::spawn(|| {
        let status = match check_for_update() {
            Ok(Some(rel)) => UpdateStatus::Available {
                version: rel.tag,
                download_url: rel.download_url,
                page_url: rel.page_url,
            },
            Ok(None) => UpdateStatus::UpToDate,
            Err(e) => UpdateStatus::Failed(e),
        };
        *STATUS.lock() = status;
        BUSY.store(false, Ordering::SeqCst);
        notify();
    });
}

/// Download the release asset, swap it in and restart into the new version.
pub fn install_in_background(version: String, url: String) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    *STATUS.lock() = UpdateStatus::Downloading { version: version.clone(), done: 0, total: 0 };
    notify();
    thread::spawn(move || {
        if let Err(err) = install_update(&version, &url) {
            *STATUS.lock() = UpdateStatus::Failed(err);
        }
        BUSY.store(false, Ordering::SeqCst);
        notify();
    });
}

/// Delete the backup left behind by a previous update. Safe to call at any time.
pub fn cleanup_old_exe() {
    if let Ok(exe) = current_exe_path() {
        let mut old = exe.into_os_string();
        old.push(".old");
        let _ = std::fs::remove_file(PathBuf::from(old));
    }
}

fn install_update(version: &str, url: &str) -> Result<(), String> {
    let exe = current_exe_path()?;
    let dir = exe.parent().ok_or_else(|| "can't locate the KeyFlow folder".to_string())?.to_path_buf();
    let new_exe = dir.join("keyflow.exe.new");
    let _ = std::fs::remove_file(&new_exe);

    let downloaded = download_to_file(url, &new_exe, |done, total| {
        *STATUS.lock() = UpdateStatus::Downloading { version: version.to_string(), done, total };
        notify();
    });
    if let Err(e) = downloaded {
        let _ = std::fs::remove_file(&new_exe);
        return Err(e);
    }

    // Sanity check: a real Windows executable, and big enough to be the app.
    let mut head = [0u8; 2];
    let is_exe = std::fs::File::open(&new_exe)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && &head == b"MZ";
    let size = std::fs::metadata(&new_exe).map(|m| m.len()).unwrap_or(0);
    if !is_exe || size < 1_000_000 {
        let _ = std::fs::remove_file(&new_exe);
        return Err("the downloaded file isn't a valid KeyFlow executable".to_string());
    }

    *STATUS.lock() = UpdateStatus::Installing;
    notify();
    replace_and_restart(&exe, &new_exe)
}

fn replace_and_restart(exe: &Path, new_exe: &Path) -> Result<(), String> {
    let mut old_os = exe.as_os_str().to_os_string();
    old_os.push(".old");
    let old_exe = PathBuf::from(old_os);
    let _ = std::fs::remove_file(&old_exe);

    // A running exe can be renamed (only deleted), which is what makes self-updating work.
    if std::fs::rename(exe, &old_exe).is_err() {
        let _ = std::fs::remove_file(new_exe);
        return Err("couldn't replace keyflow.exe — is its folder read-only? Download the release from GitHub instead".to_string());
    }
    if let Err(e) = std::fs::rename(new_exe, exe) {
        let _ = std::fs::rename(&old_exe, exe); // roll back
        let _ = std::fs::remove_file(new_exe);
        return Err(format!("couldn't put the new version in place: {e}"));
    }
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    // `--after-update` tells the new instance this is a hand-over, not a second launch of a
    // running KeyFlow (see claim_single_instance).
    match std::process::Command::new(exe).arg("--after-update").current_dir(dir).spawn() {
        Ok(_) => std::process::exit(0), // the new instance takes over
        Err(e) => {
            let _ = std::fs::rename(exe, new_exe);
            let _ = std::fs::rename(&old_exe, exe);
            Err(format!("couldn't start the new version: {e}"))
        }
    }
}

fn current_exe_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("can't locate keyflow.exe: {e}"))?;
    let s = exe.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        return Ok(PathBuf::from(stripped));
    }
    Ok(exe)
}

// ---------------------------------------------------------------------------
//  Release feed
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReleaseInfo {
    pub tag: String,
    pub download_url: String,
    pub page_url: String,
}

fn check_for_update() -> Result<Option<ReleaseInfo>, String> {
    let rel = fetch_latest_release()?;
    Ok(rel.filter(|r| is_newer(&r.tag, APP_VERSION)))
}

fn fetch_latest_release() -> Result<Option<ReleaseInfo>, String> {
    let http = Http::open(LATEST_RELEASE_URL, "")?;
    let status = http.status();
    if status == 404 {
        return Ok(None); // repository or releases not found
    }
    if status != 200 {
        return Err(format!("GitHub returned HTTP {status} — try again later"));
    }
    // After following the redirect the URL is https://github.com/<owner>/<repo>/releases/tag/<tag>.
    let final_url = http.final_url().unwrap_or_else(|| LATEST_RELEASE_URL.to_string());
    let Some(tag) = tag_from_release_url(&final_url) else {
        return Ok(None); // redirected to the releases list: nothing published yet
    };
    let download_url = format!(
        "https://github.com/jawadCircuit/KeyFlow/releases/download/{tag}/{ASSET_NAME}"
    );
    Ok(Some(ReleaseInfo { tag, download_url, page_url: final_url }))
}

/// Pull the release tag out of a `/releases/tag/<tag>` URL; `None` for any other page.
fn tag_from_release_url(url: &str) -> Option<String> {
    let rest = url.split("/releases/tag/").nth(1)?;
    let tag = rest.split(['/', '?', '#']).next()?.trim();
    if tag.is_empty() { None } else { Some(tag.to_string()) }
}

fn download_to_file(
    url: &str,
    dest: &Path,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<u64, String> {
    let http = Http::open(url, "")?;
    let status = http.status();
    if status != 200 {
        return Err(format!("the download server answered HTTP {status}"));
    }
    let expected = http.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(dest).map_err(|e| format!("can't write {}: {e}", dest.display()))?;
    let mut done: u64 = 0;
    http.read_body(
        |chunk| {
            file.write_all(chunk).map_err(|e| format!("download failed: {e}"))?;
            done += chunk.len() as u64;
            on_progress(done, expected);
            Ok(())
        },
        200 * 1024 * 1024,
    )?;
    file.flush().map_err(|e| format!("download failed: {e}"))?;
    Ok(done)
}

// ---------------------------------------------------------------------------
//  Versions
// ---------------------------------------------------------------------------

/// `0.4.0` / `v0.4.0` / `0.4.0-beta.1` → (major, minor, patch, is_final_release).
fn parse_version(v: &str) -> Option<(u64, u64, u64, bool)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core_and_pre = v.split('+').next()?;
    let (core, pre) = match core_and_pre.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (core_and_pre, None),
    };
    let mut it = core.split('.');
    let major: u64 = it.next()?.parse().ok()?;
    let minor: u64 = it.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = it.next().unwrap_or("0").parse().ok()?;
    let is_final = pre.is_none() || pre.is_some_and(|p| p.is_empty());
    Some((major, minor, patch, is_final))
}

fn is_newer(remote: &str, current: &str) -> bool {
    match (parse_version(remote), parse_version(current)) {
        (Some(r), Some(c)) => (r.0, r.1, r.2, r.3) > (c.0, c.1, c.2, c.3),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
//  Minimal HTTPS GET over WinHTTP (raw FFI, same approach as ShellExecuteW)
// ---------------------------------------------------------------------------

#[link(name = "winhttp", kind = "raw-dylib")]
unsafe extern "system" {
    fn WinHttpOpen(psz_agent: *const u16, dw_access_type: u32, psz_proxy_w: *const u16, psz_proxy_b: *const u16, dw_flags: u32) -> *mut c_void;
    fn WinHttpConnect(h_session: *mut c_void, psz_server_name: *const u16, n_server_port: u16, dw_reserved: u32) -> *mut c_void;
    fn WinHttpOpenRequest(h_connect: *mut c_void, psz_verb: *const u16, psz_object_name: *const u16, psz_version: *const u16, psz_referrer: *const u16, pp_accept_types: *const *const u16, dw_flags: u32) -> *mut c_void;
    fn WinHttpSetTimeouts(h_internet: *mut c_void, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
    fn WinHttpSendRequest(h_request: *mut c_void, lpsz_headers: *const u16, dw_headers_length: u32, lp_optional: *mut c_void, dw_optional_length: u32, dw_total_length: u32, dw_context: usize) -> i32;
    fn WinHttpReceiveResponse(h_request: *mut c_void, lp_reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(h_request: *mut c_void, dw_info_level: u32, pwsz_name: *const u16, lp_buffer: *mut c_void, lpdw_buffer_length: *mut u32, lpdw_index: *mut u32) -> i32;
    fn WinHttpQueryOption(h_internet: *mut c_void, dw_option: u32, lp_buffer: *mut c_void, lpdw_buffer_length: *mut u32) -> i32;
    fn WinHttpQueryDataAvailable(h_request: *mut c_void, lpdw_number_of_bytes_available: *mut u32) -> i32;
    fn WinHttpReadData(h_request: *mut c_void, lp_buffer: *mut c_void, dw_number_of_bytes_to_read: u32, lpdw_number_of_bytes_read: *mut u32) -> i32;
    fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
}

const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 2;
const WINHTTP_OPTION_URL: u32 = 34;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn http_err(what: &str) -> String {
    let code = unsafe { GetLastError().0 };
    format!("{what} failed (Windows error {code})")
}

fn split_https(url: &str) -> Result<(String, String), String> {
    let rest = url.strip_prefix("https://").ok_or_else(|| "only https URLs are supported".to_string())?;
    match rest.find('/') {
        Some(i) => Ok((rest[..i].to_string(), rest[i..].to_string())),
        None => Ok((rest.to_string(), "/".to_string())),
    }
}

struct Http {
    session: *mut c_void,
    connect: *mut c_void,
    request: *mut c_void,
}

// The three handles are owned by this struct and only closed in Drop.
unsafe impl Send for Http {}

impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            if !self.request.is_null() { WinHttpCloseHandle(self.request); }
            if !self.connect.is_null() { WinHttpCloseHandle(self.connect); }
            if !self.session.is_null() { WinHttpCloseHandle(self.session); }
        }
    }
}

impl Http {
    /// Open a GET request and wait for the response headers. Follows redirects
    /// (WinHTTP does that by default), which GitHub's download URLs rely on.
    fn open(url: &str, extra_headers: &str) -> Result<Http, String> {
        let (host, path) = split_https(url)?;
        let agent = wide(&format!("KeyFlow/{APP_VERSION}"));
        let host_w = wide(&host);
        let verb = wide("GET");
        let path_w = wide(&path);
        let headers_w = wide(extra_headers);
        unsafe {
            let mut http = Http { session: std::ptr::null_mut(), connect: std::ptr::null_mut(), request: std::ptr::null_mut() };
            http.session = WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0);
            if http.session.is_null() { return Err(http_err("WinHttpOpen")); }
            WinHttpSetTimeouts(http.session, 8000, 10000, 10000, 30000);
            http.connect = WinHttpConnect(http.session, host_w.as_ptr(), 443, 0);
            if http.connect.is_null() { return Err(http_err("WinHttpConnect")); }
            http.request = WinHttpOpenRequest(
                http.connect, verb.as_ptr(), path_w.as_ptr(),
                std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE,
            );
            if http.request.is_null() { return Err(http_err("WinHttpOpenRequest")); }
            let (hdr_ptr, hdr_len) = if extra_headers.is_empty() {
                (std::ptr::null(), 0)
            } else {
                (headers_w.as_ptr(), (headers_w.len() - 1) as u32) // length in characters, without the NUL
            };
            if WinHttpSendRequest(http.request, hdr_ptr, hdr_len, std::ptr::null_mut(), 0, 0, 0) == 0 {
                return Err(http_err("WinHttpSendRequest"));
            }
            if WinHttpReceiveResponse(http.request, std::ptr::null_mut()) == 0 {
                return Err(http_err("WinHttpReceiveResponse"));
            }
            Ok(http)
        }
    }

    fn number_header(&self, info_level: u32) -> Option<u64> {
        let mut value: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                self.request, info_level, std::ptr::null(),
                &mut value as *mut u32 as *mut c_void, &mut len, std::ptr::null_mut(),
            )
        };
        if ok != 0 { Some(value as u64) } else { None }
    }

    fn status(&self) -> u32 {
        self.number_header(WINHTTP_QUERY_FLAG_NUMBER | WINHTTP_QUERY_STATUS_CODE).unwrap_or(0) as u32
    }

    fn content_length(&self) -> Option<u64> {
        self.number_header(WINHTTP_QUERY_FLAG_NUMBER | WINHTTP_QUERY_CONTENT_LENGTH)
    }

    /// The URL of the response actually received, after any redirects were followed.
    fn final_url(&self) -> Option<String> {
        // WINHTTP_OPTION_URL wants a wide-character buffer; 2048 chars is far beyond any
        // GitHub URL we deal with. `len` is in bytes and includes the terminating NUL.
        let mut buf = vec![0u16; 2048];
        let mut len = (buf.len() * 2) as u32;
        let ok = unsafe {
            WinHttpQueryOption(self.request, WINHTTP_OPTION_URL, buf.as_mut_ptr() as *mut c_void, &mut len)
        };
        if ok == 0 {
            return None;
        }
        let chars = ((len as usize) / 2).min(buf.len());
        let end = buf[..chars].iter().position(|&c| c == 0).unwrap_or(chars);
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    /// Stream the body in chunks. `max` guards against runaway responses.
    fn read_body(&self, mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>, max: u64) -> Result<u64, String> {
        let mut buf = [0u8; 32 * 1024];
        let mut total: u64 = 0;
        loop {
            let mut avail: u32 = 0;
            if unsafe { WinHttpQueryDataAvailable(self.request, &mut avail) } == 0 {
                return Err(http_err("WinHttpQueryDataAvailable"));
            }
            if avail == 0 {
                break;
            }
            let want = avail.min(buf.len() as u32);
            let mut got: u32 = 0;
            if unsafe { WinHttpReadData(self.request, buf.as_mut_ptr() as *mut c_void, want, &mut got) } == 0 {
                return Err(http_err("WinHttpReadData"));
            }
            if got == 0 {
                break;
            }
            total += got as u64;
            if total > max {
                return Err("the response was larger than expected".to_string());
            }
            on_chunk(&buf[..got as usize])?;
        }
        Ok(total)
    }
}

// ---------------------------------------------------------------------------
//  Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison() {
        assert!(is_newer("v0.4.0", "0.3.0"));
        assert!(is_newer("0.4.0", "0.3.9"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("v0.3.0", "0.3.0"));
        assert!(!is_newer("0.2.9", "0.3.0"));
        assert!(!is_newer("garbage", "0.3.0"));
        assert!(!is_newer("v0.3.0", "garbage"));
        // A pre-release of the same version only counts as older than the final release;
        // two pre-releases with the same numbers are treated as equal.
        assert!(is_newer("0.4.0", "0.4.0-beta.1"));
        assert!(!is_newer("0.4.0-beta.1", "0.4.0"));
        assert!(!is_newer("0.4.0-beta.2", "0.4.0-beta.1"));
        assert!(is_newer("0.4.1-beta.1", "0.4.0"));
    }

    #[test]
    fn tag_from_latest_release_redirect() {
        assert_eq!(
            tag_from_release_url("https://github.com/jawadCircuit/KeyFlow/releases/tag/v0.4.0").as_deref(),
            Some("v0.4.0")
        );
        assert_eq!(
            tag_from_release_url("https://github.com/jawadCircuit/KeyFlow/releases/tag/v0.4.0?expanded=true").as_deref(),
            Some("v0.4.0")
        );
        // Redirected to the releases list (nothing published yet) or anywhere else.
        assert_eq!(tag_from_release_url("https://github.com/jawadCircuit/KeyFlow/releases"), None);
        assert_eq!(tag_from_release_url("https://github.com/jawadCircuit/KeyFlow/releases/tag/"), None);
        assert_eq!(tag_from_release_url("https://github.com/jawadCircuit/KeyFlow"), None);
    }

    #[test]
    fn split_https_urls() {
        assert_eq!(split_https("https://api.github.com/repos/a/b").unwrap(), ("api.github.com".into(), "/repos/a/b".into()));
        assert_eq!(split_https("https://github.com/x/keyflow.exe").unwrap(), ("github.com".into(), "/x/keyflow.exe".into()));
        assert!(split_https("http://example.com/").is_err());
    }

    /// Follows the real "latest release" redirect and downloads its keyflow.exe. Only runs
    /// when asked for explicitly (it needs the network):
    ///     KEYFLOW_NET_TEST=1 cargo test live_network -- --nocapture
    #[test]
    fn live_network_check_and_download() {
        if std::env::var("KEYFLOW_NET_TEST").is_err() {
            return;
        }
        let rel = fetch_latest_release().expect("fetch release feed").expect("a published release");
        eprintln!("latest release: {} -> {}", rel.tag, rel.download_url);
        eprintln!("release page: {}", rel.page_url);
        let url = rel.download_url;
        let tmp = std::env::temp_dir().join("keyflow-update-selftest.exe");
        let _ = std::fs::remove_file(&tmp);
        let mut last_progress = 0u64;
        let n = download_to_file(&url, &tmp, |done, _| { last_progress = done; }).expect("download asset");
        assert!(n > 1_000_000, "downloaded file too small: {n}");
        assert_eq!(n, last_progress);
        let mut head = [0u8; 2];
        std::fs::File::open(&tmp).unwrap().read_exact(&mut head).unwrap();
        assert_eq!(&head, b"MZ");
        let _ = std::fs::remove_file(&tmp);
        eprintln!("downloaded {n} bytes from {url}");
    }
}
