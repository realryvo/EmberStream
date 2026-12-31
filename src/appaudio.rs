//! Audio from one application, using Windows process loopback (Windows 10 2004 or newer).
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wasapi::{initialize_mta, AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, INVALID_HANDLE_VALUE, LPARAM};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible};

pub type Queue = Arc<Mutex<VecDeque<[f32; 2]>>>;

/// pid -> (parent pid, exe name)
fn processes() -> HashMap<u32, (u32, String)> {
    let mut all = HashMap::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return all;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            all.insert(entry.th32ProcessID, (entry.th32ParentProcessID, name));
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    all
}

unsafe extern "system" fn window_cb(hwnd: HWND, data: LPARAM) -> BOOL {
    if IsWindowVisible(hwnd) != 0 && GetWindowTextLengthW(hwnd) > 0 {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (*(data as *mut Vec<u32>)).push(pid);
    }
    1
}

/// Processes that have a sound session (this includes apps hidden in the tray).
fn with_sound() -> Vec<u32> {
    std::thread::spawn(|| -> Option<Vec<u32>> {
        initialize_mta().ok().ok()?;
        let device = DeviceEnumerator::new().ok()?.get_default_device(Direction::Render).ok()?;
        let sessions = device.get_iaudiosessionmanager().ok()?.get_audiosessionenumerator().ok()?;
        Some((0..sessions.get_count().ok()?).filter_map(|i| sessions.get_session(i).ok()?.get_process_id().ok()).collect())
    })
    .join()
    .ok()
    .flatten()
    .unwrap_or_default()
}

/// Exe names of apps that can be captured: ones making sound first.
pub fn list() -> Vec<String> {
    let all = processes();
    let mut windows: Vec<u32> = Vec::new();
    unsafe {
        EnumWindows(Some(window_cb), &mut windows as *mut _ as LPARAM);
    }
    let own = std::process::id();
    let mut names: Vec<String> = Vec::new();
    for pid in with_sound().into_iter().chain(windows) {
        if pid == 0 || pid == own {
            continue;
        }
        let Some((_, name)) = all.get(&pid) else { continue };
        let lower = name.to_lowercase();
        // Shell plumbing that owns windows but is not something to capture.
        if ["explorer.exe", "applicationframehost.exe", "textinputhost.exe", "systemsettings.exe"].contains(&lower.as_str()) {
            continue;
        }
        if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            names.push(name.clone());
        }
    }
    names
}

/// The top process of an app, so that capture includes all of its children.
fn find(exe: &str) -> Option<u32> {
    let all = processes();
    let same = |pid: &u32| all.get(pid).is_some_and(|p| p.1.eq_ignore_ascii_case(exe));
    let sounding = with_sound().into_iter().find(same);
    let mut pid = match sounding {
        Some(p) => p,
        None => *all.iter().find(|(pid, p)| same(pid) && !same(&p.0))?.0,
    };
    // Walk up while the parent is the same program (browsers, Discord, ...).
    for _ in 0..16 {
        match all.get(&pid) {
            Some(p) if p.0 != pid && same(&p.0) => pid = p.0,
            _ => break,
        }
    }
    Some(pid)
}

fn alive(pid: u32, exe: &str) -> bool {
    processes().get(&pid).is_some_and(|p| p.1.eq_ignore_ascii_case(exe))
}

/// Record one app's sound until it closes or `stop` is set.
fn record(pid: u32, exe: &str, queue: &Queue, stop: &AtomicBool) -> Result<(), Box<dyn std::error::Error>> {
    let format = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None);
    let mut client = AudioClient::new_application_loopback_client(pid, true)?;
    client.initialize_client(&format, Direction::Capture, StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 }, None)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    let mut bytes: VecDeque<u8> = VecDeque::new();
    let mut checked = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        // A silent app sends no events, so a timeout here is normal.
        let _ = event.wait_for_event(200);
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            capture.read_from_device_to_deque(&mut bytes)?;
        }
        let mut q = queue.lock().unwrap();
        while bytes.len() >= 8 {
            let mut raw = [0u8; 8];
            raw.iter_mut().for_each(|b| *b = bytes.pop_front().unwrap_or(0));
            let left = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let right = f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
            q.push_back([left, right]);
        }
        // Never let latency build past 200 ms.
        while q.len() > 9_600 {
            q.pop_front();
        }
        drop(q);
        if checked.elapsed() > Duration::from_secs(2) {
            checked = Instant::now();
            if !alive(pid, exe) {
                break;
            }
        }
    }
    client.stop_stream()?;
    Ok(())
}

/// Keep capturing `exe`, waiting for it whenever it is closed.
pub fn capture(exe: String, queue: Queue, stop: Arc<AtomicBool>, status: Arc<Mutex<String>>) {
    std::thread::spawn(move || {
        if initialize_mta().is_err() {
            *status.lock().unwrap() = "Windows audio is unavailable".into();
            return;
        }
        while !stop.load(Ordering::Relaxed) {
            let message = match find(&exe) {
                None => "waiting for app".to_string(),
                Some(pid) => {
                    status.lock().unwrap().clear();
                    match record(pid, &exe, &queue, &stop) {
                        Ok(()) => "waiting for app".into(),
                        Err(e) => format!("capture failed: {e}"),
                    }
                }
            };
            *status.lock().unwrap() = message;
            for _ in 0..20 {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

/// Capture only this particular game process and its children, never another instance
/// with the same executable name. Game capture records silence if loopback is unavailable.
pub fn capture_session(pid: u32, exe: String, queue: Queue, stop: Arc<AtomicBool>, status: Arc<Mutex<String>>) {
    std::thread::spawn(move || {
        if initialize_mta().is_err() {
            *status.lock().unwrap() = "Game audio unavailable; recording silence".into();
            return;
        }
        if let Err(e) = record(pid, &exe, &queue, &stop) {
            *status.lock().unwrap() = format!("Game audio unavailable: {e}");
        }
    });
}
