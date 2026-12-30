mod sim;

use meeting_capture::cancel_echo;
use sim::*;

/// Speech-like sound: syllables of filtered noise and a gliding voice, with pauses.
fn babble(seed: u64, pitch: f32, secs: usize) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(secs * RATE);
    let (mut phase, mut low) = (0.0f32, 0.0f32);
    while out.len() < secs * RATE {
        let len = (RATE as f32 * (0.12 + 0.1 * rng.next().abs())) as usize;
        let loud = if rng.next() > 0.5 { 0.0 } else { 0.2 };
        let (hz, voiced) = (pitch * (1.0 + 0.3 * rng.next()), 0.5 + 0.5 * rng.next());
        let brightness = 0.2 + 0.3 * rng.next().abs();
        for i in 0..len {
            phase = (phase + hz / RATE as f32).fract();
            let source = voiced * (1.0 - 2.0 * phase) + (1.0 - voiced) * rng.next();
            low += brightness * (source - low);
            out.push(low * loud * (std::f32::consts::PI * i as f32 / len as f32).sin());
        }
    }
    out.truncate(secs * RATE);
    out
}

const SECS: usize = 72;

fn voices() -> (Vec<f32>, Vec<f32>) {
    (babble(11, 210.0, SECS), babble(29, 120.0, SECS))
}

#[test]
fn removes_the_echo_and_keeps_the_speech() {
    let (near, far) = voices();
    for (delay_ms, level_db, distorted) in [(20.0, -10.0, false), (200.0, -15.0, true)] {
        let echo = Echo {
            delay_ms,
            level_db,
            drift_ppm: 3.0,
            distorted,
        };
        let call = call(&near, &far, SECS, Some(echo));
        let out = cancel_echo(&call.mic, &call.system);
        assert_eq!(out.len(), call.mic.len());
        let s = score(&call, &out, 0);
        let all = format!(
            "{delay_ms} ms: echo -{:.1}, both {:.1} -> {:.1}, near {:.1}",
            s.reduction_db, s.both_before_db, s.both_after_db, s.near_after_db
        );
        println!("{all}");
        assert!(s.reduction_db > 20.0, "{all}");
        assert!(s.both_after_db > s.both_before_db + 3.0, "{all}");
        assert!(s.near_after_db > 25.0, "{all}");
    }
}

#[test]
fn leaves_the_microphone_alone_without_echo() {
    let (near, far) = voices();
    let call = call(&near, &far, SECS, None);
    assert!(cancel_echo(&call.mic, &call.system) == call.mic);
}

#[test]
fn follows_a_new_delay_after_a_device_change() {
    let (near, far) = voices();
    let part = |delay_ms| {
        let echo = Echo {
            delay_ms,
            level_db: -12.0,
            drift_ppm: 0.0,
            distorted: false,
        };
        call(&near, &far, SECS, Some(echo))
    };
    let (mut joined, second) = (part(30.0), part(180.0));
    joined.mic.extend(second.mic);
    joined.system.extend(second.system);
    joined.clean.extend(second.clean);
    let out = cancel_echo(&joined.mic, &joined.system);
    // The change is found with a precision of one 8 s window.
    let s = score(&joined, &out, SECS + 9);
    assert!(s.reduction_db > 20.0, "{}", s.reduction_db);
}

#[test]
fn accepts_any_lengths() {
    let noise = babble(5, 150.0, 1);
    for (mic, system) in [(0, 0), (0, 500), (1, 0), (777, 100), (16_000, 3)] {
        let out = cancel_echo(&noise[..mic], &noise[..system]);
        assert_eq!(out.len(), mic);
        assert!(out.iter().all(|s| s.is_finite()));
    }
}
