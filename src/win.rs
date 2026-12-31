//! Small Win32 helpers: monitor list, window list, child process cleanup.
use std::os::windows::io::AsRawHandle;
use std::process::Child;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{LocalFree, BOOL, HANDLE, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy)]
pub struct Monitor {
    pub handle: isize,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

unsafe extern "system" fn monitor_cb(monitor: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> BOOL {
    let list = &mut *(data as *mut Vec<Monitor>);
    let r = &*r;
    list.push(Monitor { handle: monitor as isize, x: r.left, y: r.top, w: (r.right - r.left) as u32, h: (r.bottom - r.top) as u32 });
    1
}

pub fn monitors() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(monitor_cb), &mut list as *mut _ as LPARAM);
    }
    list
}

unsafe extern "system" fn window_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = &mut *(data as *mut Vec<String>);
    if IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 {
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 {
            let t = String::from_utf16_lossy(&buf[..n as usize]);
            if t != "Program Manager" && !t.starts_with("EmberStream") {
                list.push(t);
            }
        }
    }
    1
}

pub fn windows() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    unsafe {
        EnumWindows(Some(window_cb), &mut list as *mut _ as LPARAM);
    }
    list.sort();
    list.dedup();
    list
}

/// Put a child in a job that Windows kills when this app exits, so no FFmpeg is left behind.
pub fn adopt(child: &Child) {
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        );
        job as usize
    });
    unsafe {
        AssignProcessToJobObject(job as HANDLE, child.as_raw_handle() as HANDLE);
    }
}

struct Search {
    title: String,
    found: isize,
}

unsafe extern "system" fn find_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    let search = &mut *(data as *mut Search);
    let mut buf = [0u16; 256];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if IsWindowVisible(hwnd) != 0 && n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == search.title {
        search.found = hwnd as isize;
        return 0;
    }
    1
}

pub fn find_window(title: &str) -> Option<isize> {
    let mut search = Search { title: title.to_owned(), found: 0 };
    unsafe {
        EnumWindows(Some(find_cb), &mut search as *mut _ as LPARAM);
    }
    (search.found != 0).then_some(search.found)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn open_url(url: &str) {
    let (verb, target) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// Ask Windows 11 to round the corners of our borderless window.
pub fn round_corners(title: &str) {
    if let Some(hwnd) = find_window(title) {
        let preference: i32 = DWMWCP_ROUND;
        unsafe {
            DwmSetWindowAttribute(hwnd as HWND, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &preference as *const _ as *const _, 4);
        }
    }
}

/// Encrypt (or decrypt) with DPAPI, so saved logins only open for this Windows user.
fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = if protect {
            CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        };
        if ok == 0 {
            return None;
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(result)
    }
}

pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, true)
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, false)
}

/// A visible top-level window and its exact process identity. Never use a title alone
/// to choose a game: titles can change or be shared by unrelated apps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub exe: String,
    pub title: String,
}

fn game_window(hwnd: HWND) -> Option<GameWindow> {
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::Foundation::CloseHandle;
    unsafe {
        if hwnd.is_null() || IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == std::process::id() { return None; }
        let mut rect: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut rect) == 0 || rect.right - rect.left < 200 || rect.bottom - rect.top < 120 {
            return None;
        }
        let mut title_buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        if n <= 0 { return None; }
        let title = String::from_utf16_lossy(&title_buf[..n as usize]);
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() { return None; }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(handle);
        if ok == 0 { return None; }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let exe = path.rsplit(['\\', '/']).next()?.to_owned();
        if ["explorer.exe", "applicationframehost.exe", "systemsettings.exe", "textinputhost.exe", "searchhost.exe", "emberstream.exe"].iter().any(|n| exe.eq_ignore_ascii_case(n)) {
            return None;
        }
        Some(GameWindow { hwnd: hwnd as isize, pid, exe, title })
    }
}

pub fn app_in_foreground() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut pid); }
    pid == std::process::id()
}

pub fn foreground_game_window() -> Option<GameWindow> {
    game_window(unsafe { GetForegroundWindow() })
}

unsafe extern "system" fn game_window_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    if let Some(window) = game_window(hwnd) {
        (*(data as *mut Vec<GameWindow>)).push(window);
    }
    1
}

pub fn game_windows() -> Vec<GameWindow> {
    let mut list: Vec<GameWindow> = Vec::new();
    unsafe { EnumWindows(Some(game_window_cb), &mut list as *mut _ as LPARAM); }
    list.sort_by_key(|w| w.exe.to_lowercase());
    list
}

/// Minimized/alt-tabbed windows still belong to the same game. Stop only when
/// the exact handle disappears or switches process.
pub fn game_window_alive(window: &GameWindow) -> bool {
    unsafe {
        let hwnd = window.hwnd as HWND;
        let mut pid = 0;
        IsWindow(hwnd) != 0 && GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid == window.pid
    }
}
