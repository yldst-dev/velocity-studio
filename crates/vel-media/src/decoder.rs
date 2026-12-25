use std::path::Path;

use ffmpeg_next::format::{self, Pixel};
use ffmpeg_next::media::Type;
use ffmpeg_next::util::frame::video::Video as VideoFrame;
use vel_schema::{Rational, TimeRangeUs, TimeUs, US_PER_SECOND};

use crate::MediaError;
use crate::color::{ColorProfile, FrameConverter};
use crate::encoders::ensure_ffmpeg_init;

#[derive(Debug, Clone)]
pub struct DecodedVideoFrame {
    pub frame_index: u64,
    pub pts_us: TimeUs,
    pub rgba8: Vec<u8>,
    pub was_freeze_fallback: bool,
}

#[derive(Debug, Clone)]
pub struct DecodedVideoSequence {
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub frames: Vec<DecodedVideoFrame>,
    pub corrupt_intervals: Vec<TimeRangeUs>,
}

pub struct FreezeFallbackTracker {
    last_valid_rgba8: Option<Vec<u8>>,
    frame_duration_us: TimeUs,
    pub corrupt_intervals: Vec<TimeRangeUs>,
}

impl FreezeFallbackTracker {
    pub fn new(frame_duration_us: TimeUs) -> Self {
        Self {
            last_valid_rgba8: None,
            frame_duration_us: frame_duration_us.max(1),
            corrupt_intervals: Vec::new(),
        }
    }

    pub fn record_valid(&mut self, rgba8: &[u8]) {
        self.last_valid_rgba8 = Some(rgba8.to_vec());
    }

    pub fn recover_corrupt_frame(
        &mut self,
        frame_index: u64,
        pts_us: TimeUs,
        width: u32,
        height: u32,
    ) -> DecodedVideoFrame {
        let range = TimeRangeUs::new(pts_us, pts_us.saturating_add(self.frame_duration_us));
        self.corrupt_intervals.push(range);
        let fallback_buf = self.last_valid_rgba8.clone().unwrap_or_else(|| {
            vec![
                0u8;
                (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(4)
            ]
        });
        DecodedVideoFrame {
            frame_index,
            pts_us,
            rgba8: fallback_buf,
            was_freeze_fallback: true,
        }
    }
}

pub fn decode_video_to_rgba8(
    path: &Path,
    max_frames: Option<usize>,
) -> Result<DecodedVideoSequence, MediaError> {
    ensure_ffmpeg_init();
    let mut ictx = format::input(path)?;
    let stream = ictx
        .streams()
        .best(Type::Video)
        .ok_or_else(|| MediaError::NoEncoderAvailable("No video stream found".to_string()))?;

    let stream_idx = stream.index();
    let time_base = stream.time_base();
    let avg = stream.avg_frame_rate();
    let fps = if avg.numerator() > 0 && avg.denominator() > 0 {
        Rational::new(avg.numerator() as u32, avg.denominator() as u32)
    } else {
        Rational::FPS_60
    };

    let dec_ctx = ffmpeg_next::codec::Context::from_parameters(stream.parameters())?;
    let mut decoder = dec_ctx.decoder().video()?;
    let width = decoder.width();
    let height = decoder.height();
    if width == 0 || height == 0 {
        return Err(MediaError::Ffmpeg(ffmpeg_next::Error::InvalidData));
    }
    let mut converter = FrameConverter::new(Pixel::RGBA, width, height);

    let mut tracker = FreezeFallbackTracker::new(fps.frame_duration_us());
    let mut frames = Vec::new();
    let mut raw_frame = VideoFrame::empty();
    let mut rgba_frame = VideoFrame::new(Pixel::RGBA, width, height);

    let mut drain = |dec: &mut ffmpeg_next::decoder::Video,
                     trk: &mut FreezeFallbackTracker,
                     out: &mut Vec<DecodedVideoFrame>|
     -> Result<(), MediaError> {
        loop {
            match dec.receive_frame(&mut raw_frame) {
                Ok(()) => {
                    converter.convert(&raw_frame, ColorProfile::of(&raw_frame), &mut rgba_frame)?;
                    let rgba8 = copy_tight_rgba(&rgba_frame, width, height);
                    let frame_index = out.len() as u64;
                    let pts_us = raw_frame
                        .timestamp()
                        .filter(|&ts| ts >= 0)
                        .map(|ts| {
                            u64::try_from(
                                (ts as u128)
                                    * u128::from(time_base.numerator().max(1) as u64)
                                    * u128::from(US_PER_SECOND)
                                    / u128::from(time_base.denominator().max(1) as u64),
                            )
                            .unwrap_or(u64::MAX)
                        })
                        .unwrap_or_else(|| fps.frames_to_us(frame_index));
                    trk.record_valid(&rgba8);
                    out.push(DecodedVideoFrame {
                        frame_index,
                        pts_us,
                        rgba8,
                        was_freeze_fallback: false,
                    });
                    if let Some(limit) = max_frames
                        && out.len() >= limit
                    {
                        return Ok(());
                    }
                }
                Err(ffmpeg_next::Error::Other { errno }) if errno == ffmpeg_next::error::EAGAIN => {
                    break;
                }
                Err(ffmpeg_next::Error::Eof) => break,
                Err(ffmpeg_next::Error::InvalidData) => {
                    let frame_index = out.len() as u64;
                    let pts_us = fps.frames_to_us(frame_index);
                    out.push(trk.recover_corrupt_frame(frame_index, pts_us, width, height));
                    break;
                }
                Err(err) => return Err(MediaError::Ffmpeg(err)),
            }
        }
        Ok(())
    };

    for (pkt_stream, packet) in ictx.packets() {
        if pkt_stream.index() != stream_idx {
            continue;
        }
        match decoder.send_packet(&packet) {
            Ok(()) => {}
            Err(ffmpeg_next::Error::InvalidData) => {
                let frame_index = frames.len() as u64;
                let pts_us = fps.frames_to_us(frame_index);
                frames.push(tracker.recover_corrupt_frame(frame_index, pts_us, width, height));
                continue;
            }
            Err(err) => return Err(MediaError::Ffmpeg(err)),
        }
        drain(&mut decoder, &mut tracker, &mut frames)?;
        if let Some(limit) = max_frames
            && frames.len() >= limit
        {
            break;
        }
    }

    let _ = decoder.send_eof();
    if max_frames.is_none_or(|limit| frames.len() < limit) {
        drain(&mut decoder, &mut tracker, &mut frames)?;
    }

    Ok(DecodedVideoSequence {
        width,
        height,
        fps,
        frames,
        corrupt_intervals: tracker.corrupt_intervals,
    })
}

fn copy_tight_rgba(frame: &VideoFrame, width: u32, height: u32) -> Vec<u8> {
    let stride = frame.stride(0);
    let row_bytes = (width as usize).saturating_mul(4);
    let total_bytes = row_bytes.saturating_mul(height as usize);
    let src = frame.data(0);
    let mut out = Vec::with_capacity(total_bytes);
    for y in 0..height as usize {
        let start = y.saturating_mul(stride);
        if let Some(end) = start.checked_add(row_bytes)
            && end <= src.len()
        {
            out.extend_from_slice(&src[start..end]);
        } else {
            out.resize(out.len().saturating_add(row_bytes), 0);
        }
    }
    out
}
