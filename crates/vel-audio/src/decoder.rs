use std::fs::File;
use std::path::Path;

use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use vel_schema::{TimeUs, US_PER_SECOND};

use crate::AudioError;

#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: usize,
    pub interleaved: Vec<f32>,
    pub duration_us: TimeUs,
}

impl DecodedAudio {
    pub fn to_mono(&self) -> Vec<f32> {
        if self.channels <= 1 {
            return self
                .interleaved
                .iter()
                .map(|&s| if s.is_finite() { s } else { 0.0 })
                .collect();
        }
        let frames = self.interleaved.len() / self.channels;
        let inv = 1.0 / (self.channels as f32);
        let mut mono = Vec::with_capacity(frames);
        for chunk in self.interleaved.chunks_exact(self.channels) {
            let sum: f32 = chunk
                .iter()
                .map(|&s| if s.is_finite() { s } else { 0.0 })
                .sum();
            mono.push(sum * inv);
        }
        mono
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: usize,
}

struct OpenedAudio {
    reader: Box<dyn FormatReader>,
    track_id: u32,
    codec: AudioCodecParameters,
}

fn open_audio(path: &Path) -> Result<OpenedAudio, AudioError> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let reader = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| AudioError::Decode(err.to_string()))?;

    let track = reader
        .default_track(TrackType::Audio)
        .ok_or_else(|| AudioError::Decode("No audio track found".to_string()))?;
    let track_id = track.id;
    let codec = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| AudioError::Decode("Missing audio codec parameters".to_string()))?
        .clone();
    Ok(OpenedAudio {
        reader,
        track_id,
        codec,
    })
}

fn format_of(codec: &AudioCodecParameters) -> AudioFormat {
    AudioFormat {
        sample_rate: codec.sample_rate.unwrap_or(48_000),
        channels: codec
            .channels
            .as_ref()
            .map_or(2, |channels| channels.count()),
    }
}

pub fn probe_audio_format(path: &Path) -> Option<AudioFormat> {
    open_audio(path).ok().map(|opened| format_of(&opened.codec))
}

pub fn decode_audio_file(path: &Path) -> Result<DecodedAudio, AudioError> {
    let OpenedAudio {
        reader: mut format,
        track_id,
        codec: codec_params,
    } = open_audio(path)?;

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
        .map_err(|err| AudioError::Decode(err.to_string()))?;

    let AudioFormat {
        mut sample_rate,
        mut channels,
    } = format_of(&codec_params);
    sample_rate = sample_rate.max(1);
    channels = channels.max(1);
    let mut locked_channels: Option<usize> = None;
    let mut locked_rate: Option<u32> = None;
    let mut interleaved = Vec::new();
    let mut scratch = Vec::new();
    const MAX_DECODED_SAMPLES: usize = 250_000_000;

    loop {
        if interleaved.len() >= MAX_DECODED_SAMPLES {
            break;
        }
        let packet = match format.next_packet() {
            Ok(Some(pkt)) => pkt,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(AudioError::Decode(err.to_string())),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(AudioError::Decode(err.to_string())),
        };
        let spec = decoded.spec();
        let pkt_rate = spec.rate().max(1);
        let pkt_channels = spec.channels().count().max(1);
        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }
        let target_channels = *locked_channels.get_or_insert(pkt_channels);
        let target_rate = *locked_rate.get_or_insert(pkt_rate);
        sample_rate = target_rate;
        channels = target_channels;

        let Some(needed) = frames.checked_mul(pkt_channels) else {
            break;
        };
        scratch.resize(needed, 0.0f32);
        decoded.copy_to_slice_interleaved(&mut scratch[..needed]);
        for s in &mut scratch[..needed] {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
        let remaining_samples = MAX_DECODED_SAMPLES.saturating_sub(interleaved.len());
        let max_frames = remaining_samples / target_channels;
        let frames_to_take = frames.min(max_frames);
        if frames_to_take == 0 {
            break;
        }
        if pkt_channels == target_channels {
            interleaved.extend_from_slice(&scratch[..frames_to_take * target_channels]);
        } else {
            interleaved.reserve(frames_to_take * target_channels);
            for frame_idx in 0..frames_to_take {
                let base = frame_idx * pkt_channels;
                for ch in 0..target_channels {
                    interleaved.push(scratch[base + ch.min(pkt_channels - 1)]);
                }
            }
        }
    }

    if interleaved.is_empty() {
        return Err(AudioError::Decode("Decoded 0 audio samples".to_string()));
    }

    let total_frames = (interleaved.len() / channels.max(1)) as u128;
    let duration_us =
        ((total_frames * u128::from(US_PER_SECOND)) / u128::from(sample_rate.max(1))) as TimeUs;

    Ok(DecodedAudio {
        sample_rate,
        channels,
        interleaved,
        duration_us,
    })
}
