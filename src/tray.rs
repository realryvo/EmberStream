//! The tray icon, Windows notifications, hiding the window, and one copy at a time.
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Event {
    Show,
    Quit,
}

const CLASS: &str = "EmberStreamTray";
const CALLBACK: u32 = WM_APP + 1;
/// Sent by a second copy of the app.
const SHOW: u32 = WM_APP + 2;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static EVENTS: OnceLock<(Mutex<Sender<Event>>, Box<dyn Fn() + Send + Sync>)> = OnceLock::new();

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn fill(to: &mut [u16], text: &str) {
    let len = to.len() - 1;
    for (slot, c) in to.iter_mut().zip(text.encode_utf16().take(len).chain(Some(0))) {
        *slot = c;
    }
    to[len] = 0;
}

/// False if EmberStream is already running (that copy is asked to show itself).
pub fn single_instance(wait: bool) -> bool {
    let name = wide("EmberStreamSingleInstance");
    // After an update the old copy needs a moment to close.
    for _ in 0..if wait { 75 } else { 1 } {
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                // Kept open until the process ends.
                return true;
            }
            windows_sys::Win32::Foundation::CloseHandle(mutex);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    unsafe {
        let other = FindWindowW(wide(CLASS).as_ptr(), std::ptr::null());
        if !other.is_null() {
            PostMessageW(other, SHOW, 0, 0);
        }
    }
    false
}

fn data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}

fn icon(size: i32) -> HICON {
    unsafe { LoadImageW(GetModuleHandleW(std::ptr::null()), 1 as *const u16, IMAGE_ICON, size, size, LR_SHARED) as HICON }
}

fn add(hwnd: HWND) {
    let mut d = data(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = CALLBACK;
    d.hIcon = icon(unsafe { GetSystemMetrics(SM_CXSMICON) });
    fill(&mut d.szTip, "EmberStream");
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &d);
    }
}

fn send(event: Event) {
    if let Some((tx, wake)) = EVENTS.get() {
        let _ = tx.lock().unwrap().send(event);
        wake();
    }
}

unsafe fn menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    AppendMenuW(menu, MF_STRING, 1, wide("Open EmberStream").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, 2, wide("Quit").as_ptr());
    let mut at = POINT { x: 0, y: 0 };
    GetCursorPos(&mut at);
    // Needed so the menu closes when you click elsewhere.
    SetForegroundWindow(hwnd);
    let choice = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, 0, hwnd, std::ptr::null());
    DestroyMenu(menu);
    match choice {
        1 => send(Event::Show),
        2 => send(Event::Quit),
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        CALLBACK => {
            match l as u32 {
                WM_LBUTTONUP | NIN_BALLOONUSERCLICK => send(Event::Show),
                WM_RBUTTONUP => menu(hwnd),
                _ => {}
            }
            0
        }
        SHOW => {
            send(Event::Show);
            0
        }
        // The installer asks a running copy to close this way.
        WM_CLOSE => {
            send(Event::Quit);
            0
        }
        _ => {
            // Explorer restarted: put the icon back.
            if message != 0 && message == TASKBAR_CREATED.load(Ordering::Relaxed) {
                add(hwnd);
            }
            DefWindowProcW(hwnd, message, w, l)
        }
    }
}

/// Put the icon in the tray. `wake` is called after each event so the app notices it.
pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Receiver<Event> {
    let (tx, rx) = channel();
    let _ = EVENTS.set((Mutex::new(tx), Box::new(wake)));
    std::thread::spawn(|| unsafe {
        let class = wide(CLASS);
        let instance = GetModuleHandleW(std::ptr::null());
        let mut info: WNDCLASSW = std::mem::zeroed();
        info.lpfnWndProc = Some(proc);
        info.hInstance = instance;
        info.lpszClassName = class.as_ptr();
        RegisterClassW(&info);
        // A hidden ordinary window: it receives the taskbar's broadcast.
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), instance, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);
        WINDOW.store(hwnd as isize, Ordering::Relaxed);
        add(hwnd);
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    });
    rx
}

pub fn remove() {
    let hwnd = WINDOW.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
        }
    }
}

/// A Windows notification from the tray icon.
pub fn notify(title: &str, text: &str) {
    let hwnd = WINDOW.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return;
    }
    let mut d = data(hwnd);
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
    d.hBalloonIcon = icon(32);
    fill(&mut d.szInfoTitle, title);
    fill(&mut d.szInfo, text);
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

/// Where the window was before it went to the tray.
#[derive(Clone, Copy)]
struct Before {
    hwnd: isize,
    style: isize,
    place: WINDOWPLACEMENT,
}

static BEFORE: Mutex<Option<Before>> = Mutex::new(None);

/// This process's main window, not another program that happens to share the title.
fn own_window() -> Option<isize> {
    let title = wide("EmberStream");
    let mut hwnd: HWND = std::ptr::null_mut();
    loop {
        unsafe {
            hwnd = FindWindowExW(std::ptr::null_mut(), hwnd, std::ptr::null(), title.as_ptr());
            if hwnd.is_null() {
                return None;
            }
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, &mut owner);
            if owner == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 {
                return Some(hwnd as isize);
            }
        }
    }
}

/// Take the window off the screen and the taskbar.
///
/// It is moved far off screen instead of being hidden, because a hidden window stops
/// being redrawn, and then nothing would watch the stream or answer the tray.
pub fn hide() -> bool {
    let Some(found) = own_window() else { return false };
    let hwnd = found as HWND;
    unsafe {
        let mut place: WINDOWPLACEMENT = std::mem::zeroed();
        place.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        GetWindowPlacement(hwnd, &mut place);
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        *BEFORE.lock().unwrap() = Some(Before { hwnd: found, style, place });
        ShowWindow(hwnd, SW_HIDE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (style & !(WS_EX_APPWINDOW as isize)) | WS_EX_TOOLWINDOW as isize);
        // Leaves the maximized or minimized state so the window can be moved.
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(hwnd, std::ptr::null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    true
}

pub fn show() {
    let Some(before) = BEFORE.lock().unwrap().take() else {
        // Not in the tray: just bring it forward.
        if let Some(found) = own_window() {
            unsafe {
                if IsIconic(found as HWND) != 0 {
                    ShowWindow(found as HWND, SW_RESTORE);
                }
                SetForegroundWindow(found as HWND);
            }
        }
        return;
    };
    let hwnd = before.hwnd as HWND;
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, before.style);
        let mut place = before.place;
        if place.showCmd == SW_SHOWMINIMIZED as u32 {
            place.showCmd = SW_RESTORE as u32;
        }
        SetWindowPlacement(hwnd, &place);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}
