pub mod video;

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};

use vel_media::write_wav_stereo_16bit;

pub use video::write_moving_bar;

pub const BPM: f64 = 142.0;

pub fn write_song(path: &Path, seconds: f64) {
    let rate = 48_000.0;
    let mut pcm = vec![0.0f32; (seconds * rate) as usize * 2];
    let beat_s = 60.0 / BPM;
    for beat in 0..((seconds - 0.4) / beat_s) as usize {
        let start = ((0.2 + beat as f64 * beat_s) * rate) as usize;
        for index in 0..9_600 {
            let t = index as f32 / rate as f32;
            let value = (TAU * (55.0 + 60.0 * (-t * 30.0).exp()) * t).sin() * (-t * 20.0).exp();
            for channel in 0..2 {
                if let Some(sample) = pcm.get_mut((start + index) * 2 + channel) {
                    *sample += value * 0.7;
                }
            }
        }
    }
    write_wav_stereo_16bit(path, 48_000, &pcm).expect("write song");
}

pub fn write_impact(path: &Path) {
    let pcm: Vec<f32> = (0..24_000)
        .flat_map(|index| {
            let t = index as f32 / 48_000.0;
            let rise = ((t - 0.1) * 60.0).min(0.0).exp();
            let fall = (-(t - 0.1).max(0.0) * 14.0).exp();
            let value = (TAU * 90.0 * t).sin() * rise * fall * 0.8;
            [value, value]
        })
        .collect();
    write_wav_stereo_16bit(path, 48_000, &pcm).expect("write impact");
}

pub fn media_dir(root: &Path) -> PathBuf {
    let dir = root.join("media");
    std::fs::create_dir_all(&dir).expect("media dir");
    dir
}
