use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NO_WINDOW: u32 = 0x0800_0000;
/// Release builds first; the "master" build is the fallback because its name never changes.
pub const DOWNLOAD_URLS: [&str; 2] = [
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n8.1-latest-win64-gpl-8.1.zip",
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
];

pub fn command(path: &Path) -> Command {
    let mut c = Command::new(path);
    c.creation_flags(NO_WINDOW);
    c
}

pub fn locate(configured: &str) -> Option<PathBuf> {
    let mut candidates = vec![];
    if !configured.is_empty() {
        candidates.push(PathBuf::from(configured));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        candidates.push(dir.join("ffmpeg.exe"));
    }
    candidates.push(crate::config::data_dir().join("ffmpeg.exe"));
    if let Ok(path) = std::env::var("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join("ffmpeg.exe")));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Uses curl.exe and tar.exe, both included with Windows 10 and 11.
pub fn download() -> Result<PathBuf, String> {
    let dir = crate::config::data_dir();
    let work = dir.join("download");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let zip = work.join("ffmpeg.zip");
    let run = |program: &str, args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let out = Command::new(program)
            .args(args)
            .creation_flags(NO_WINDOW)
            .output()
            .map_err(|e| format!("could not run {program}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    };
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let curl = format!("{system}\\System32\\curl.exe");
    let mut fetched = Err(String::new());
    for url in DOWNLOAD_URLS {
        fetched = run(&curl, &["-fsSL".as_ref(), "-o".as_ref(), zip.as_os_str(), url.as_ref()]);
        if fetched.is_ok() {
            break;
        }
    }
    fetched?;
    run(&format!("{system}\\System32\\tar.exe"), &["-xf".as_ref(), zip.as_os_str(), "-C".as_ref(), work.as_os_str()])?;
    let found = std::fs::read_dir(&work)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path().join("bin").join("ffmpeg.exe"))
        .find(|p| p.is_file())
        .ok_or("ffmpeg.exe was not in the download")?;
    let target = dir.join("ffmpeg.exe");
    std::fs::copy(found, &target).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&work);
    Ok(target)
}

/// Names of DirectShow video devices (webcams, capture cards, virtual cameras).
pub fn cameras(path: &Path) -> Vec<String> {
    let Ok(out) = command(path)
        .args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i", "dummy"])
        .stdin(Stdio::null())
        .output()
    else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stderr)
        .lines()
        .filter(|l| l.trim_end().ends_with("(video)"))
        .filter_map(|l| l.split('"').nth(1).map(str::to_owned))
        .collect()
}

/// The first graphics card encoder that really works here, else the CPU one.
pub fn detect_encoder(path: &Path) -> &'static str {
    for name in ["h264_nvenc", "h264_amf", "h264_qsv"] {
        // Listing encoders is not enough: FFmpeg lists ones this PC cannot run.
        let format = if name == "h264_qsv" { "nv12" } else { "yuv420p" };
        let child = command(path)
            .args(["-hide_banner", "-loglevel", "quiet", "-f", "lavfi", "-i", "color=s=1280x720:r=30"])
            .args(["-frames:v", "15", "-pix_fmt", format, "-c:v", name, "-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        let began = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return name,
                Ok(None) if began.elapsed() < std::time::Duration::from_secs(10) => {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                _ => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    "libx264"
}

/// Read FFmpeg's log on a thread, keeping the last meaningful lines.
pub fn follow_log(stderr: impl Read + Send + 'static, mut on_line: impl FnMut(String) + Send + 'static) {
    std::thread::spawn(move || {
        // FFmpeg ends progress lines with '\r' only, so split on both.
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        loop {
            let Ok(chunk) = reader.fill_buf() else { break };
            if chunk.is_empty() {
                break;
            }
            let used = chunk.len();
            for &b in chunk {
                if b == b'\r' || b == b'\n' {
                    let text = String::from_utf8_lossy(&line).trim().to_owned();
                    if !text.is_empty() {
                        on_line(text);
                    }
                    line.clear();
                } else {
                    line.push(b);
                }
            }
            reader.consume(used);
        }
    });
}
