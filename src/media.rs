//! The sound of video file sources, handed from the video engine to the audio mixer.
use std::collections::VecDeque;
use std::io::Read;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

pub type Queue = Arc<Mutex<VecDeque<[f32; 2]>>>;

/// (source id, its sound). A dead entry means the video is no longer playing.
static PLAYING: Mutex<Vec<(u64, Weak<Mutex<VecDeque<[f32; 2]>>>)>> = Mutex::new(Vec::new());

pub fn playing() -> Vec<(u64, Queue)> {
    let mut all = PLAYING.lock().unwrap();
    all.retain(|(_, q)| q.strong_count() > 0);
    all.iter().filter_map(|(id, q)| Some((*id, q.upgrade()?))).collect()
}

pub struct Sound {
    _queue: Queue,
    stop: Arc<AtomicBool>,
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Wait for FFmpeg to connect and send 48 kHz stereo floats. Returns the address to use.
pub fn listen(id: u64) -> std::io::Result<(Sound, String)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let address = format!("tcp://{}", listener.local_addr()?);
    let queue = Queue::default();
    let stop: Arc<AtomicBool> = Arc::default();
    let (feed, done) = (Arc::downgrade(&queue), stop.clone());
    PLAYING.lock().unwrap().push((id, feed.clone()));
    std::thread::spawn(move || {
        let stream = loop {
            if done.load(Ordering::Relaxed) {
                return;
            }
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        if stream.set_nonblocking(false).is_err() {
            return;
        }
        let mut stream = std::io::BufReader::new(stream);
        let mut raw = [0u8; 8];
        while !done.load(Ordering::Relaxed) && stream.read_exact(&mut raw).is_ok() {
            let Some(queue) = feed.upgrade() else { return };
            let mut q = queue.lock().unwrap();
            q.push_back([
                f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]),
                f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]),
            ]);
            // Keep sound close to the picture.
            while q.len() > 24_000 {
                q.pop_front();
            }
        }
    });
    Ok((Sound { _queue: queue, stop }, address))
}
