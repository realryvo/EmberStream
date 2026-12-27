//! Original ambient setup music, synthesized live (no audio files, nothing copyrighted).
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Cmaj9, Am9, Fmaj9, G13 as MIDI notes. The first note of each is the bass.
const CHORDS: [[u8; 5]; 4] = [[48, 59, 64, 67, 74], [45, 55, 60, 64, 71], [41, 57, 60, 64, 67], [43, 53, 59, 64, 69]];
const CHORD_SECONDS: f32 = 6.0;
const BELL_SECONDS: f32 = 0.75;
const BELL_ORDER: [usize; 8] = [1, 3, 2, 4, 3, 1, 4, 2];

fn hz(note: u8) -> f32 {
    440.0 * 2f32.powf((note as f32 - 69.0) / 12.0)
}

struct Synth {
    rate: f32,
    t: f64,
    echo: Vec<(f32, f32)>,
    at: usize,
    gain: f32,
}

impl Synth {
    fn new(rate: f32) -> Self {
        Self { rate, t: 0.0, echo: vec![(0.0, 0.0); (rate * 0.56) as usize], at: 0, gain: 0.0 }
    }

    fn next(&mut self, playing: bool) -> (f32, f32) {
        let t = self.t;
        self.t += 1.0 / self.rate as f64;
        // Two second fade in, about one second fade out.
        let step = 1.0 / self.rate;
        self.gain = if playing { (self.gain + step * 0.5).min(1.0) } else { (self.gain - step).max(0.0) };

        let sine = |f: f32| ((t * f as f64).fract() as f32 * TAU).sin();
        let chord_pos = (t / CHORD_SECONDS as f64) as usize;
        let into = (t % CHORD_SECONDS as f64) as f32;
        let (mut l, mut r) = (0.0, 0.0);

        // Pad: each chord swells in and overlaps the tail of the previous one.
        for (index, level) in [(chord_pos, (into / 2.0).min(1.0)), (chord_pos.wrapping_sub(1), (1.0 - into / 2.0).max(0.0))] {
            if level <= 0.0 || index == usize::MAX {
                continue;
            }
            let chord = CHORDS[index % CHORDS.len()];
            l += sine(hz(chord[0])) * 0.10 * level;
            r += sine(hz(chord[0])) * 0.10 * level;
            for &n in &chord[1..] {
                l += sine(hz(n) * 0.998) * 0.035 * level;
                r += sine(hz(n) * 1.002) * 0.035 * level;
            }
        }

        // Soft bells picking through the chord, an octave up.
        let beat = (t / BELL_SECONDS as f64) as usize;
        let age = (t % BELL_SECONDS as f64) as f32;
        let chord = CHORDS[chord_pos % CHORDS.len()];
        let f = hz(chord[BELL_ORDER[beat % BELL_ORDER.len()]] + 12);
        let envelope = (age / 0.012).min(1.0) * (-age * 5.5).exp();
        let bell = (sine(f) + 0.25 * sine(f * 2.0)) * envelope * 0.10;
        let pan = if beat % 2 == 0 { 0.7 } else { 0.3 };
        l += bell * pan;
        r += bell * (1.0 - pan);

        // Ping-pong echo.
        let (el, er) = self.echo[self.at];
        self.echo[self.at] = (l + er * 0.35, r + el * 0.35);
        self.at = (self.at + 1) % self.echo.len();
        ((l + el * 0.3) * self.gain, (r + er * 0.3) * self.gain)
    }
}

/// Plays until dropped, then fades out.
pub struct Music {
    stop: Arc<AtomicBool>,
    pub muted: Arc<AtomicBool>,
}

impl Drop for Music {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Music {
    pub fn start() -> Self {
        let stop: Arc<AtomicBool> = Arc::default();
        let muted: Arc<AtomicBool> = Arc::default();
        let (s, m) = (stop.clone(), muted.clone());
        std::thread::spawn(move || {
            // No sound device just means a silent setup.
            let Some(_stream) = open(s.clone(), m) else { return };
            while !s.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_millis(1200));
        });
        Self { stop, muted }
    }
}

fn open(stop: Arc<AtomicBool>, muted: Arc<AtomicBool>) -> Option<cpal::Stream> {
    let device = cpal::default_host().default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels.max(1) as usize;
    let mut synth = Synth::new(config.sample_rate.0 as f32);
    macro_rules! build {
        ($t:ty, $conv:expr) => {
            device.build_output_stream(
                &config,
                move |out: &mut [$t], _: &_| {
                    let playing = !stop.load(Ordering::Relaxed) && !muted.load(Ordering::Relaxed);
                    for frame in out.chunks_mut(channels) {
                        let (l, r) = synth.next(playing);
                        for (i, sample) in frame.iter_mut().enumerate() {
                            let v: f32 = match i {
                                0 => l,
                                1 => r,
                                _ => 0.0,
                            };
                            *sample = $conv(v.clamp(-1.0, 1.0));
                        }
                    }
                },
                |_| {},
                None,
            )
        };
    }
    let stream = match format {
        cpal::SampleFormat::F32 => build!(f32, |v| v),
        cpal::SampleFormat::I16 => build!(i16, |v: f32| (v * 32767.0) as i16),
        cpal::SampleFormat::U16 => build!(u16, |v: f32| (v * 32767.0 + 32768.0) as u16),
        _ => return None,
    }
    .ok()?;
    stream.play().ok()?;
    Some(stream)
}

#[cfg(test)]
mod tests {
    #[test]
    fn audible_and_never_clips() {
        let mut s = super::Synth::new(48_000.0);
        let mut peak = 0.0f32;
        for _ in 0..48_000 * 48 {
            let (l, r) = s.next(true);
            peak = peak.max(l.abs()).max(r.abs());
        }
        println!("peak {peak}");
        assert!(peak > 0.1 && peak < 0.9);
    }
}
