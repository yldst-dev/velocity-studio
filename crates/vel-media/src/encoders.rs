use std::collections::HashMap;
use std::sync::Once;

use ffmpeg_next::Dictionary;
use ffmpeg_next::codec::{self, Context};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::sys::AVHWDeviceType;
use vel_schema::{ExportCodec, ExportQualityPreset, Rational};

use crate::MediaError;

static FFMPEG_INIT: Once = Once::new();

pub fn ensure_ffmpeg_init() {
    FFMPEG_INIT.call_once(|| {
        let _ = ffmpeg_next::init();
        ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Error);
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedEncoder {
    pub name: String,
    pub codec: ExportCodec,
    pub is_hardware: bool,
    pub pixel_format: Pixel,
}

#[derive(Debug, Clone)]
pub struct HardwareEncoderRegistry {
    by_codec: HashMap<ExportCodec, Vec<ProbedEncoder>>,
}

impl HardwareEncoderRegistry {
    pub fn probe() -> Self {
        ensure_ffmpeg_init();
        let mut by_codec = HashMap::new();

        type EncoderCandidate<'a> = (&'a str, bool, Pixel);
        let candidates: [(ExportCodec, &[EncoderCandidate<'_>]); 4] = [
            (
                ExportCodec::H264,
                &[
                    ("h264_videotoolbox", true, Pixel::NV12),
                    ("h264_nvenc", true, Pixel::NV12),
                    ("h264_amf", true, Pixel::NV12),
                    ("mpeg4", false, Pixel::YUV420P),
                ],
            ),
            (
                ExportCodec::Hevc,
                &[
                    ("hevc_videotoolbox", true, Pixel::NV12),
                    ("hevc_nvenc", true, Pixel::NV12),
                    ("hevc_amf", true, Pixel::NV12),
                    ("mpeg4", false, Pixel::YUV420P),
                ],
            ),
            (
                ExportCodec::Av1,
                &[
                    ("av1_nvenc", true, Pixel::NV12),
                    ("av1_amf", true, Pixel::NV12),
                    ("hevc_videotoolbox", true, Pixel::NV12),
                    ("h264_videotoolbox", true, Pixel::NV12),
                    ("mpeg4", false, Pixel::YUV420P),
                ],
            ),
            (
                ExportCodec::ProRes,
                &[
                    ("prores_videotoolbox", true, Pixel::UYVY422),
                    ("prores_ks", false, Pixel::YUV422P10LE),
                    ("hevc_videotoolbox", true, Pixel::NV12),
                    ("mpeg4", false, Pixel::YUV420P),
                ],
            ),
        ];

        for (export_codec, list) in candidates {
            let mut working = Vec::new();
            for &(name, is_hw, pix_fmt) in list {
                if probe_encoder_dummy(name, pix_fmt) {
                    working.push(ProbedEncoder {
                        name: name.to_string(),
                        codec: export_codec,
                        is_hardware: is_hw,
                        pixel_format: pix_fmt,
                    });
                }
            }
            by_codec.insert(export_codec, working);
        }

        Self { by_codec }
    }

    pub fn best_for(&self, codec: ExportCodec) -> Result<&ProbedEncoder, MediaError> {
        self.by_codec
            .get(&codec)
            .and_then(|list| list.first())
            .ok_or_else(|| MediaError::NoEncoderAvailable(format!("{codec:?}")))
    }

    pub fn all_for(&self, codec: ExportCodec) -> &[ProbedEncoder] {
        self.by_codec.get(&codec).map(Vec::as_slice).unwrap_or(&[])
    }
}

pub fn probe_encoder_dummy(name: &str, pix_fmt: Pixel) -> bool {
    ensure_ffmpeg_init();
    let Some(codec) = codec::encoder::find_by_name(name) else {
        return false;
    };
    let ctx = Context::new_with_codec(codec);
    let Ok(mut video) = ctx.encoder().video() else {
        return false;
    };
    video.set_width(64);
    video.set_height(64);
    video.set_format(pix_fmt);
    video.set_time_base((1, 30));
    video.set_frame_rate(Some((30, 1)));
    video.set_bit_rate(500_000);
    video.open_with(Dictionary::new()).is_ok()
}

pub fn encoder_options_for_preset(
    encoder_name: &str,
    preset: ExportQualityPreset,
    width: u32,
    height: u32,
    fps: Rational,
) -> (usize, Dictionary<'static>) {
    let mut opts = Dictionary::new();
    let pixels_per_sec =
        f64::from(width.max(64)) * f64::from(height.max(64)) * fps.as_f64().max(1.0);
    let bpp_factor = match preset {
        ExportQualityPreset::Draft => 0.06,
        ExportQualityPreset::Balanced => 0.14,
        ExportQualityPreset::High => 0.28,
        ExportQualityPreset::VisuallyLossless => 0.55,
    };
    let target_bitrate = ((pixels_per_sec * bpp_factor).clamp(1_000_000.0, 160_000_000.0)) as usize;

    if encoder_name.ends_with("_videotoolbox") {
        if encoder_name.starts_with("prores") {
            let profile = match preset {
                ExportQualityPreset::Draft => "0",
                ExportQualityPreset::Balanced => "1",
                ExportQualityPreset::High => "2",
                ExportQualityPreset::VisuallyLossless => "3",
            };
            opts.set("profile", profile);
        } else {
            let q = match preset {
                ExportQualityPreset::Draft => "45",
                ExportQualityPreset::Balanced => "65",
                ExportQualityPreset::High => "80",
                ExportQualityPreset::VisuallyLossless => "92",
            };
            opts.set("q:v", q);
            opts.set("realtime", "0");
        }
    } else if encoder_name.ends_with("_nvenc") {
        let cq = match preset {
            ExportQualityPreset::Draft => "28",
            ExportQualityPreset::Balanced => "21",
            ExportQualityPreset::High => "16",
            ExportQualityPreset::VisuallyLossless => "10",
        };
        opts.set("rc", "vbr");
        opts.set("cq", cq);
        opts.set("preset", "p4");
    } else if encoder_name.ends_with("_amf") {
        let qp = match preset {
            ExportQualityPreset::Draft => "28",
            ExportQualityPreset::Balanced => "21",
            ExportQualityPreset::High => "16",
            ExportQualityPreset::VisuallyLossless => "10",
        };
        opts.set("rc", "cqp");
        opts.set("qp_i", qp);
        opts.set("qp_p", qp);
    } else if encoder_name == "prores_ks" {
        let profile = match preset {
            ExportQualityPreset::Draft => "0",
            ExportQualityPreset::Balanced => "1",
            ExportQualityPreset::High => "2",
            ExportQualityPreset::VisuallyLossless => "3",
        };
        opts.set("profile", profile);
    }

    (target_bitrate, opts)
}

pub fn preferred_ffmpeg_hw_device_types() -> Vec<AVHWDeviceType> {
    #[cfg(target_os = "macos")]
    {
        vec![AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX]
    }
    #[cfg(target_os = "windows")]
    {
        vec![
            AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            AVHWDeviceType::AV_HWDEVICE_TYPE_D3D12VA,
            AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN,
        ]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        vec![AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN]
    }
}
