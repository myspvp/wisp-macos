//! The opening sound: a soft rising shimmer made here (no sound file) and played by the system itself.
//! Played through the engine it would keep the engine's sound process, and its memory, alive.

use std::f64::consts::TAU;
#[cfg(windows)]
use std::sync::OnceLock;

const RATE: u32 = 44_100;

#[cfg(windows)]
#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn PlaySoundW(sound: *const u8, module: isize, flags: u32) -> i32;
}

#[cfg(target_os = "macos")]
pub fn play() {
    std::thread::spawn(|| {
        let file = std::env::temp_dir().join("wisp-open.wav");
        if std::fs::write(&file, wave()).is_ok() {
            let _ = std::process::Command::new("/usr/bin/afplay").arg(&file).status();
        }
    });
}

#[cfg(windows)]
pub fn play() {
    static WAVE: OnceLock<Vec<u8>> = OnceLock::new(); // must outlive the playing, which goes on in the background
    const ASYNC: u32 = 1;
    const NO_DEFAULT: u32 = 2;
    const MEMORY: u32 = 4;
    // SAFETY: a complete WAV file in memory that is never freed.
    unsafe {
        PlaySoundW(WAVE.get_or_init(wave).as_ptr(), 0, ASYNC | NO_DEFAULT | MEMORY);
    }
}

/// Five notes entering one after another, each fading away; 16 bit mono WAV.
fn wave() -> Vec<u8> {
    let mut mix = vec![0.0f64; (RATE as f64 * 1.35) as usize];
    for (i, pitch) in [659.25, 987.77, 1318.51, 1479.98, 1975.53].into_iter().enumerate() {
        let start = ((0.05 + i as f64 * 0.08) * RATE as f64) as usize;
        let loud = 0.07 - i as f64 * 0.008;
        let mut phase = 0.0;
        for (n, sample) in mix.iter_mut().skip(start).take((0.95 * RATE as f64) as usize).enumerate() {
            let t = n as f64 / RATE as f64;
            // A quick rise, then an even fall to silence; the pitch settles from just below.
            let level = if t < 0.02 { loud * t / 0.02 } else { loud * (0.0001 / loud).powf(((t - 0.02) / 0.88).min(1.0)) };
            phase += TAU * pitch * (0.995 + 0.005 * (t / 0.12).min(1.0)) / RATE as f64;
            *sample += level * phase.sin();
        }
    }
    let size = mix.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u16, 1].map(u16::to_le_bytes).concat()); // plain samples, one channel
    out.extend([RATE, RATE * 2].map(u32::to_le_bytes).concat());
    out.extend([2u16, 16].map(u16::to_le_bytes).concat());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(mix.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_soft_second_of_sound() {
        let w = wave();
        assert_eq!((&w[..4], &w[36..40]), (&b"RIFF"[..], &b"data"[..]));
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        let samples: Vec<i32> = w[44..].chunks(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as i32).collect();
        let peak = samples.iter().map(|s| s.abs()).max().unwrap() as f64 / 32767.0;
        assert!(peak > 0.05 && peak < 0.4, "{peak}");
        assert!(samples.len() < RATE as usize * 3 / 2 && samples.last().unwrap().abs() < 100);
    }
}
