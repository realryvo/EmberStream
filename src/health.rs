//! A rolling one-minute record of how well the stream or recording is keeping up.
use std::collections::VecDeque;
use std::time::Instant;

pub const SECONDS: usize = 60;

#[derive(Clone, Copy, Default)]
pub struct Sample {
    /// Frames that reached the encoder late (viewers see these as stutter).
    pub late: u32,
    /// Encoded bitrate; 0 when only recording.
    pub kbps: f32,
    /// How full the fullest upload queue is, 0..1.
    pub backlog: f32,
}

#[derive(Default)]
pub struct History {
    pub samples: VecDeque<Sample>,
    pub total_late: u64,
    last: Option<(Instant, u64, u64)>,
}

impl History {
    /// Call every frame with running totals; keeps one sample per second.
    pub fn update(&mut self, late: u64, bytes: u64, backlog: f32) {
        let Some((at, old_late, old_bytes)) = self.last else {
            *self = Self { last: Some((Instant::now(), late, bytes)), ..Self::default() };
            return;
        };
        let secs = at.elapsed().as_secs_f32();
        if secs < 1.0 {
            return;
        }
        let new_late = late.saturating_sub(old_late);
        self.total_late += new_late;
        self.samples.push_back(Sample {
            late: new_late as u32,
            kbps: bytes.saturating_sub(old_bytes) as f32 * 8.0 / 1000.0 / secs,
            backlog,
        });
        if self.samples.len() > SECONDS {
            self.samples.pop_front();
        }
        self.last = Some((Instant::now(), late, bytes));
    }

    pub fn stop(&mut self) {
        self.last = None;
    }

    /// What is wrong right now, judged over the last five seconds.
    pub fn problem(&self) -> Option<&'static str> {
        let recent = || self.samples.iter().rev().take(5);
        if recent().any(|s| s.backlog > 0.25) {
            Some("Upload is struggling: lower the bitrate")
        } else if recent().map(|s| s.late).sum::<u32>() > 10 {
            Some("PC is struggling: lower resolution or frame rate")
        } else {
            None
        }
    }
}
