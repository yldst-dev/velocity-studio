use std::path::Path;

use ffmpeg_next::format;
use ffmpeg_next::media::Type;
use vel_schema::{EngineDiagnostic, EntityId, Rational, TimeUs, US_PER_SECOND};

use crate::MediaError;
use crate::encoders::ensure_ffmpeg_init;

const MAX_VFR_PROBE_PACKETS: usize = 300;
const VFR_CV_THRESHOLD: f64 = 0.04;

#[derive(Debug, Clone)]
pub struct VideoProbeInfo {
    pub width: u32,
    pub height: u32,
    pub duration_us: TimeUs,
    pub avg_fps: Rational,
    pub is_vfr: bool,
    pub pts_delta_cv: f64,
    pub needs_proxy: bool,
    pub sampled_packets: usize,
}

pub fn probe_video_file(path: &Path) -> Result<VideoProbeInfo, MediaError> {
    ensure_ffmpeg_init();
    let mut ictx = format::input(path)?;
    let stream = ictx
        .streams()
        .best(Type::Video)
        .ok_or_else(|| MediaError::NoEncoderAvailable("No video stream in input".to_string()))?;

    let stream_idx = stream.index();
    let time_base = stream.time_base();
    let avg_rate = stream.avg_frame_rate();
    let r_rate = stream.rate();

    let dec_ctx = ffmpeg_next::codec::Context::from_parameters(stream.parameters())?;
    let video_dec = dec_ctx.decoder().video()?;
    let width = video_dec.width();
    let height = video_dec.height();

    let avg_fps = if avg_rate.numerator() > 0 && avg_rate.denominator() > 0 {
        Rational::new(avg_rate.numerator() as u32, avg_rate.denominator() as u32)
    } else if r_rate.numerator() > 0 && r_rate.denominator() > 0 {
        Rational::new(r_rate.numerator() as u32, r_rate.denominator() as u32)
    } else {
        Rational::FPS_60
    };

    let duration_us = if ictx.duration() > 0 {
        u64::try_from(
            ictx.duration() as u128 * u128::from(US_PER_SECOND)
                / u128::from(ffmpeg_next::ffi::AV_TIME_BASE as u64),
        )
        .unwrap_or(u64::MAX)
    } else {
        0
    };

    let mut pts_list: Vec<i64> = Vec::with_capacity(MAX_VFR_PROBE_PACKETS);
    for (pkt_stream, packet) in ictx.packets() {
        if pkt_stream.index() != stream_idx {
            continue;
        }
        if let Some(pts) = packet.pts().or_else(|| packet.dts()) {
            pts_list.push(pts);
            if pts_list.len() >= MAX_VFR_PROBE_PACKETS {
                break;
            }
        }
    }

    let sampled_packets = pts_list.len();
    pts_list.sort_unstable();
    let deltas: Vec<f64> = pts_list
        .windows(2)
        .filter_map(|w| {
            let d = w[1].saturating_sub(w[0]);
            if d > 0 {
                let sec = (d as f64) * f64::from(time_base.numerator().max(1))
                    / f64::from(time_base.denominator().max(1));
                Some(sec)
            } else {
                None
            }
        })
        .collect();

    let pts_delta_cv = coefficient_of_variation(&deltas);
    let rate_divergence = if avg_rate.numerator() > 0
        && avg_rate.denominator() > 0
        && r_rate.numerator() > 0
        && r_rate.denominator() > 0
    {
        let a = f64::from(avg_rate.numerator()) / f64::from(avg_rate.denominator());
        let r = f64::from(r_rate.numerator()) / f64::from(r_rate.denominator());
        ((a - r).abs() / r.max(1e-3)) > 0.08
    } else {
        false
    };

    let is_vfr = if deltas.len() >= 10 {
        pts_delta_cv > VFR_CV_THRESHOLD || (pts_delta_cv > 0.01 && rate_divergence)
    } else {
        rate_divergence
    };
    let needs_proxy = is_vfr || width >= 3840;

    let final_duration_us = if duration_us > 0 {
        duration_us
    } else {
        avg_fps.frames_to_us(sampled_packets as u64)
    };

    Ok(VideoProbeInfo {
        width,
        height,
        duration_us: final_duration_us,
        avg_fps,
        is_vfr,
        pts_delta_cv,
        needs_proxy,
        sampled_packets,
    })
}

pub fn diagnostic_if_vfr(
    info: &VideoProbeInfo,
    asset_id: EntityId,
    name: &str,
) -> Option<EngineDiagnostic> {
    if info.is_vfr {
        Some(EngineDiagnostic::vfr_detected(asset_id, name))
    } else {
        None
    }
}

fn coefficient_of_variation(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    if mean <= 1e-9 {
        return 0.0;
    }
    let variance = values
        .iter()
        .map(|v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / values.len() as f64;
    variance.sqrt() / mean
}
