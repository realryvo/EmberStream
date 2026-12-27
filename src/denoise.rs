//! Mic clean-up: RNNoise suppression followed by a noise gate.
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

/// 10 ms at 48 kHz, the block size RNNoise works on.
const BLOCK: usize = DenoiseState::FRAME_SIZE;

pub struct Cleaner {
    state: Box<DenoiseState<'static>>,
    pending: Vec<f32>,
    gain: f32,
    hold: u32,
}

impl Cleaner {
    pub fn new() -> Self {
        Self { state: DenoiseState::new(), pending: Vec::with_capacity(BLOCK * 2), gain: 0.0, hold: 0 }
    }

    /// Move whole blocks from `raw` to `out`. `gate` is the opening level in dB.
    pub fn process(&mut self, raw: &mut VecDeque<[f32; 2]>, out: &mut VecDeque<[f32; 2]>, suppress: bool, gate: Option<f32>) {
        self.pending.extend(raw.drain(..).map(|s| (s[0] + s[1]) * 0.5));
        while self.pending.len() >= BLOCK {
            let mut block = [0.0f32; BLOCK];
            block.copy_from_slice(&self.pending[..BLOCK]);
            self.pending.drain(..BLOCK);
            if suppress {
                // RNNoise expects samples in the 16-bit range.
                let input = block.map(|s| s * 32767.0);
                let mut clean = [0.0f32; BLOCK];
                self.state.process_frame(&mut clean, &input);
                block = clean.map(|s| s / 32767.0);
            }
            let target = match gate {
                None => 1.0,
                Some(threshold) => {
                    let power = block.iter().map(|s| s * s).sum::<f32>() / BLOCK as f32;
                    if 10.0 * power.max(1e-12).log10() >= threshold {
                        // Stay open for 250 ms so word endings are not clipped.
                        self.hold = 25;
                    } else {
                        self.hold = self.hold.saturating_sub(1);
                    }
                    if self.hold > 0 { 1.0 } else { 0.0 }
                }
            };
            // Open in about 5 ms, close in about 100 ms.
            let step = if target > self.gain { 1.0 / 240.0 } else { 1.0 / 4800.0 };
            for s in block {
                self.gain += (target - self.gain).clamp(-step, step);
                out.push_back([s * self.gain; 2]);
            }
        }
        while out.len() > 9_600 {
            out.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run a signal through and return the RMS of the second half.
    fn run(signal: impl Fn(usize) -> f32, suppress: bool, gate: Option<f32>) -> f32 {
        let mut cleaner = Cleaner::new();
        let mut raw: VecDeque<[f32; 2]> = VecDeque::new();
        let mut out = VecDeque::new();
        let mut all = Vec::new();
        for block in 0..200 {
            raw.extend((0..BLOCK).map(|i| [signal(block * BLOCK + i); 2]));
            cleaner.process(&mut raw, &mut out, suppress, gate);
            all.extend(out.drain(..).map(|s| s[0]));
        }
        let tail = &all[all.len() / 2..];
        (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt()
    }

    fn hiss(i: usize) -> f32 {
        let x = (i as u32).wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let x = (x ^ (x >> 13)).wrapping_mul(0x5bd1_e995);
        ((x >> 8) as f32 / 16_777_216.0 - 0.5) * 0.04
    }

    #[test]
    fn suppression_reduces_steady_noise() {
        let before = run(hiss, false, None);
        let after = run(hiss, true, None);
        println!("noise rms {before} -> {after}");
        assert!(after < before * 0.4);
    }

    #[test]
    fn gate_cuts_quiet_and_keeps_loud() {
        let tone = |level: f32| move |i: usize| (i as f32 * 0.0576).sin() * level;
        assert!(run(tone(0.001), false, Some(-45.0)) < 1e-6);
        assert!(run(tone(0.3), false, Some(-45.0)) > 0.2);
    }
}
