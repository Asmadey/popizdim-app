//! A simulated call: a voice from the speakers reaches the microphone through a room.

pub const RATE: usize = 16_000;

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

pub struct Echo {
    pub delay_ms: f32,
    /// Echo level relative to the far-end signal.
    pub level_db: f32,
    pub drift_ppm: f64,
    /// Loudspeaker distortion.
    pub distorted: bool,
}

pub struct Call {
    pub mic: Vec<f32>,
    pub system: Vec<f32>,
    /// What the microphone would have recorded without echo.
    pub clean: Vec<f32>,
}

/// Turn pattern repeated over the call, in seconds: far end alone, near end alone, both.
pub const TURN: usize = 8;

pub fn turn(at: usize) -> usize {
    at / (TURN * RATE) % 3
}

pub fn call(near: &[f32], far: &[f32], secs: usize, echo: Option<Echo>) -> Call {
    let len = secs * RATE;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let system: Vec<f32> = (0..len)
        .map(|i| {
            if turn(i) == 1 {
                0.0
            } else {
                far[i % far.len()]
            }
        })
        .collect();
    let clean: Vec<f32> = (0..len)
        .map(|i| {
            let voice = if turn(i) == 0 {
                0.0
            } else {
                near[i % near.len()]
            };
            voice + rng.next() * 0.0005
        })
        .collect();
    let mut mic = clean.clone();
    if let Some(echo) = echo {
        // Exponentially decaying noise, RT60 about 0.35 s, after a direct path.
        let mut room: Vec<f32> = (0..RATE * 35 / 100)
            .map(|i| rng.next() * 0.12 * 10f32.powf(-3.0 * i as f32 / (0.35 * RATE as f32)))
            .collect();
        room[0] = 1.0;
        let energy: f32 = room.iter().map(|v| v * v).sum();
        let scale = 10f32.powf(echo.level_db / 20.0) / energy.sqrt();
        let played: Vec<f32> = system
            .iter()
            .map(|&v| {
                if echo.distorted {
                    (v * 3.0 + 0.3 * v * v).tanh() / 3.0
                } else {
                    v
                }
            })
            .collect();
        let delay = echo.delay_ms as f64 / 1000.0 * RATE as f64;
        // The room is applied to a drifting copy: linear interpolation is enough here.
        let drifted: Vec<f32> = (0..len)
            .map(|i| {
                let at = i as f64 * (1.0 + echo.drift_ppm * 1e-6) - delay;
                if at < 0.0 {
                    return 0.0;
                }
                let (i, f) = (at as usize, at.fract() as f32);
                let get = |i: usize| played.get(i).copied().unwrap_or(0.0);
                get(i) * (1.0 - f) + get(i + 1) * f
            })
            .collect();
        for (i, m) in mic.iter_mut().enumerate() {
            let n = room.len().min(i + 1);
            let sum: f32 = (0..n).map(|j| room[j] * drifted[i - j]).sum();
            *m += sum * scale;
        }
    }
    Call { mic, system, clean }
}

pub fn db(ratio: f32) -> f32 {
    10.0 * ratio.max(1e-12).log10()
}

pub struct Score {
    /// Echo reduction while only the far end speaks.
    pub reduction_db: f32,
    /// Near-end signal to anything else, before and after, while both speak.
    pub both_before_db: f32,
    pub both_after_db: f32,
    /// The same while only the near end speaks.
    pub near_after_db: f32,
}

/// The first `skip` seconds are left out.
pub fn score(call: &Call, out: &[f32], skip: usize) -> Score {
    let mut sums = [[0.0f32; 3]; 3];
    for i in skip * RATE..call.mic.len() {
        let s = &mut sums[turn(i)];
        s[0] += call.clean[i].powi(2);
        s[1] += (call.mic[i] - call.clean[i]).powi(2);
        s[2] += if turn(i) == 0 {
            out[i].powi(2)
        } else {
            (out[i] - call.clean[i]).powi(2)
        };
    }
    Score {
        reduction_db: db((sums[0][0] + sums[0][1]) / sums[0][2]),
        both_before_db: db(sums[2][0] / sums[2][1]),
        both_after_db: db(sums[2][0] / sums[2][2]),
        near_after_db: db(sums[1][0] / sums[1][2]),
    }
}
