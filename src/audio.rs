//! Captures desktop audio (WASAPI loopback) and the mic, mixes them in real time,
//! and feeds the mix to every running output.
use crate::config::Config;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crate::appaudio;
use crate::denoise::Cleaner;
use crate::media;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
type Queue = Arc<Mutex<VecDeque<[f32; 2]>>>;

#[derive(Default)]
pub struct AudioShared {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    /// Peak level 0..1 for [desktop, mic].
    pub levels: [f32; 2],
    pub errors: [Option<String>; 2],
    /// Level and status text for each application channel.
    pub apps: HashMap<u64, (f32, String)>,
    sinks: Vec<SyncSender<Vec<u8>>>,
}

pub type Audio = Arc<Mutex<AudioShared>>;

struct AppChannel {
    queue: Queue,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<String>>,
    level: f32,
}

impl Drop for AppChannel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A stream of 48 kHz stereo s16le chunks.
pub fn subscribe(audio: &Audio) -> Receiver<Vec<u8>> {
    let (tx, rx) = sync_channel(500);
    audio.lock().unwrap().sinks.push(tx);
    rx
}

/// Linear resampler from any device rate / channel count to 48 kHz stereo.
struct Resampler {
    step: f64,
    pos: f64,
    prev: [f32; 2],
    channels: usize,
}

impl Resampler {
    fn push(&mut self, data: impl Iterator<Item = f32>, queue: &Queue) {
        let mut q = queue.lock().unwrap();
        let mut frame = [0.0f32; 2];
        for (i, s) in data.enumerate() {
            let c = i % self.channels;
            if c < 2 {
                frame[c] = s;
            }
            if c == self.channels - 1 {
                if self.channels == 1 {
                    frame[1] = frame[0];
                }
                while self.pos < 1.0 {
                    let t = self.pos as f32;
                    q.push_back([
                        self.prev[0] + (frame[0] - self.prev[0]) * t,
                        self.prev[1] + (frame[1] - self.prev[1]) * t,
                    ]);
                    self.pos += self.step;
                }
                self.pos -= 1.0;
                self.prev = frame;
            }
        }
        // Never let latency build past 200 ms.
        while q.len() > (RATE / 5) as usize {
            q.pop_front();
        }
    }
}

fn open(host: &cpal::Host, name: &str, loopback: bool, queue: Queue) -> Result<cpal::Stream, String> {
    let device = if name.is_empty() {
        if loopback { host.default_output_device() } else { host.default_input_device() }
    } else {
        let mut list = if loopback { host.output_devices() } else { host.input_devices() }.map_err(|e| e.to_string())?;
        list.find(|d| d.name().map(|n| n == name).unwrap_or(false))
    }
    .ok_or("device not found")?;
    let supported = if loopback { device.default_output_config() } else { device.default_input_config() }
        .map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let cfg: cpal::StreamConfig = supported.into();
    let mut rs = Resampler {
        step: cfg.sample_rate.0 as f64 / RATE as f64,
        pos: 0.0,
        prev: [0.0; 2],
        channels: cfg.channels.max(1) as usize,
    };
    let err = |_e: cpal::StreamError| {};
    macro_rules! build {
        ($t:ty, $conv:expr) => {
            device.build_input_stream(&cfg, move |d: &[$t], _: &_| rs.push(d.iter().map($conv), &queue), err, None)
        };
    }
    let stream = match format {
        cpal::SampleFormat::F32 => build!(f32, |s| *s),
        cpal::SampleFormat::I16 => build!(i16, |s| *s as f32 / 32768.0),
        cpal::SampleFormat::U16 => build!(u16, |s| (*s as f32 - 32768.0) / 32768.0),
        cpal::SampleFormat::I32 => build!(i32, |s| *s as f32 / 2147483648.0),
        other => return Err(format!("unsupported sample format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

pub fn start(config: Arc<Mutex<Config>>) -> Audio {
    let audio: Audio = Arc::default();
    let shared = audio.clone();
    std::thread::spawn(move || {
        let host = cpal::default_host();
        let names = |it: Result<_, _>| -> Vec<String> {
            let it: Result<cpal::OutputDevices<cpal::Devices>, cpal::DevicesError> = it;
            it.map(|d| d.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
        };
        {
            let outputs = names(host.output_devices());
            let inputs = names(host.input_devices());
            let mut a = shared.lock().unwrap();
            a.outputs = outputs;
            a.inputs = inputs;
        }
        let queues: [Queue; 2] = Default::default();
        let mut streams: [Option<cpal::Stream>; 2] = [None, None];
        let mut opened: [Option<String>; 2] = [None, None];
        let mut clock = Instant::now();
        let mut sent: u64 = 0;
        let mut apps: HashMap<u64, AppChannel> = HashMap::new();
        let mut cleaner = Cleaner::new();
        let cleaned: Queue = Queue::default();
        let mut video_levels: HashMap<u64, f32> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_millis(10));
            let (channels, wanted, filter, videos) = {
                let c = config.lock().unwrap();
                let videos: HashMap<u64, f32> = c.scenes[c.active]
                    .sources
                    .iter()
                    .map(|s| (s.id, if s.muted { 0.0 } else { s.volume }))
                    .collect();
                ([c.desktop.clone(), c.mic.clone()], c.app_audio.clone(), c.mic_filter.clone(), videos)
            };
            apps.retain(|id, _| wanted.iter().any(|w| w.id == *id));
            for w in &wanted {
                apps.entry(w.id).or_insert_with(|| {
                    let channel = AppChannel { queue: Queue::default(), stop: Arc::default(), status: Arc::default(), level: 0.0 };
                    appaudio::capture(w.exe.clone(), channel.queue.clone(), channel.stop.clone(), channel.status.clone());
                    channel
                });
            }
            for i in 0..2 {
                if opened[i].as_ref() != Some(&channels[i].device) {
                    opened[i] = Some(channels[i].device.clone());
                    streams[i] = None;
                    queues[i].lock().unwrap().clear();
                    if i == 1 {
                        cleaner = Cleaner::new();
                        cleaned.lock().unwrap().clear();
                    }
                    let mut error = None;
                    if channels[i].device != "off" {
                        match open(&host, &channels[i].device, i == 0, queues[i].clone()) {
                            Ok(s) => streams[i] = Some(s),
                            Err(e) => error = Some(e),
                        }
                    }
                    shared.lock().unwrap().errors[i] = error;
                }
            }
            // Produce exactly as much audio as wall-clock time requires, padding with silence.
            let due = (clock.elapsed().as_secs_f64() * RATE as f64) as u64;
            let mut n = (due - sent) as usize;
            if n > RATE as usize {
                clock = Instant::now();
                sent = 0;
                n = 480;
            }
            sent += n as u64;
            let mut mix = vec![[0.0f32; 2]; n];
            let mut peaks = [0.0f32; 2];
            let filtering = filter.suppress || filter.gate;
            if filtering {
                let gate = filter.gate.then_some(filter.gate_db);
                cleaner.process(&mut queues[1].lock().unwrap(), &mut cleaned.lock().unwrap(), filter.suppress, gate);
            }
            for i in 0..2 {
                let gain = if channels[i].muted { 0.0 } else { channels[i].volume };
                let source = if i == 1 && filtering { &cleaned } else { &queues[i] };
                let mut q = source.lock().unwrap();
                for m in mix.iter_mut() {
                    let Some(s) = q.pop_front() else { break };
                    for c in 0..2 {
                        m[c] += s[c] * gain;
                        peaks[i] = peaks[i].max((s[c] * gain).abs());
                    }
                }
            }
            for w in &wanted {
                let Some(app) = apps.get_mut(&w.id) else { continue };
                let gain = if w.muted { 0.0 } else { w.volume };
                let mut peak = 0.0f32;
                let mut q = app.queue.lock().unwrap();
                for m in mix.iter_mut() {
                    let Some(s) = q.pop_front() else { break };
                    for c in 0..2 {
                        m[c] += s[c] * gain;
                        peak = peak.max((s[c] * gain).abs());
                    }
                }
                drop(q);
                app.level = peak.max(app.level * 0.92);
            }
            let playing = media::playing();
            video_levels.retain(|id, _| playing.iter().any(|p| p.0 == *id));
            for (id, queue) in &playing {
                let gain = videos.get(id).copied().unwrap_or(0.0);
                let mut peak = 0.0f32;
                let mut q = queue.lock().unwrap();
                for m in mix.iter_mut() {
                    let Some(s) = q.pop_front() else { break };
                    for c in 0..2 {
                        m[c] += s[c] * gain;
                        peak = peak.max((s[c] * gain).abs());
                    }
                }
                let level = video_levels.entry(*id).or_default();
                *level = peak.max(*level * 0.92);
            }
            let mut bytes = Vec::with_capacity(n * 4);
            for s in mix.iter().flatten() {
                bytes.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
            let mut a = shared.lock().unwrap();
            for i in 0..2 {
                a.levels[i] = peaks[i].max(a.levels[i] * 0.92);
            }
            a.apps = apps.iter().map(|(id, app)| (*id, (app.level, app.status.lock().unwrap().clone()))).collect();
            a.apps.extend(video_levels.iter().map(|(id, level)| (*id, (*level, String::new()))));
            if !bytes.is_empty() {
                a.sinks.retain(|tx| !matches!(tx.try_send(bytes.clone()), Err(TrySendError::Disconnected(_))));
            }
        }
    });
    audio
}
