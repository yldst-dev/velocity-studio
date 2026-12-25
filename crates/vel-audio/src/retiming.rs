use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Resampler, SincInterpolationParameters, WindowFunction};

use crate::AudioError;

const RESAMPLE_CHUNK_FRAMES: usize = 1_024;
const RESAMPLE_SINC_LEN: usize = 128;

pub fn resample_interleaved(
    interleaved: &[f32],
    channels: usize,
    src_rate: u32,
    dst_rate: u32,
) -> Result<Vec<f32>, AudioError> {
    if src_rate == dst_rate
        || src_rate == 0
        || dst_rate == 0
        || interleaved.is_empty()
        || channels == 0
    {
        return Ok(interleaved.to_vec());
    }
    let frames = interleaved.len() / channels;
    if frames == 0 {
        return Ok(Vec::new());
    }
    let ratio = f64::from(dst_rate) / f64::from(src_rate);
    if !(1.0 / 64.0..=64.0).contains(&ratio) {
        return Err(AudioError::Decode(format!(
            "Unsupported sample rate ratio {src_rate} -> {dst_rate}"
        )));
    }
    let decode_error = |err: &dyn std::fmt::Display| AudioError::Decode(err.to_string());
    let mut resampler = Async::<f32>::new_sinc(
        ratio,
        1.0,
        &SincInterpolationParameters::new(RESAMPLE_SINC_LEN, WindowFunction::BlackmanHarris2),
        RESAMPLE_CHUNK_FRAMES,
        channels,
        FixedAsync::Input,
    )
    .map_err(|err| decode_error(&err))?;
    let input =
        InterleavedSlice::new(interleaved, channels, frames).map_err(|err| decode_error(&err))?;
    let output = resampler
        .process_all(&input, frames, None)
        .map_err(|err| decode_error(&err))?;
    Ok(output.take_data())
}

pub fn mix_sfx_at_sample(base: &mut [f32], sfx: &[f32], offset_samples: usize, gain: f32) {
    if !gain.is_finite() {
        return;
    }
    for (i, &sample) in sfx.iter().enumerate() {
        let Some(idx) = offset_samples.checked_add(i) else {
            break;
        };
        if idx >= base.len() {
            break;
        }
        let clean = if sample.is_finite() { sample } else { 0.0 };
        let existing = if base[idx].is_finite() {
            base[idx]
        } else {
            0.0
        };
        base[idx] = (existing + clean * gain).clamp(-1.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_sfx_and_resample_guard_extreme_offsets_nan_and_ratios() {
        let mut base = vec![0.25, f32::NAN, 0.5];
        mix_sfx_at_sample(&mut base, &[0.5, f32::INFINITY], usize::MAX, 1.0);
        assert_eq!(base[0], 0.25);
        mix_sfx_at_sample(&mut base, &[0.5, f32::INFINITY], 1, 1.0);
        assert_eq!(base[1], 0.5);
        assert_eq!(base[2], 0.5);
        mix_sfx_at_sample(&mut base, &[0.5], 0, f32::NAN);
        assert_eq!(base[0], 0.25);
        assert!(resample_interleaved(&[0.0; 64], 2, 1, 48_000).is_err());
    }
}
