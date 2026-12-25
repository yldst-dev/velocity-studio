use ffmpeg_next::ffi;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling::{Context as ScalerContext, Flags as ScaleFlags};
use ffmpeg_next::util::color;
use ffmpeg_next::util::frame::video::Video as VideoFrame;

use crate::MediaError;

const SWS_CS_BT709: i32 = 1;
const SWS_CS_FCC: i32 = 4;
const SWS_CS_BT601: i32 = 5;
const SWS_CS_SMPTE240M: i32 = 7;
const SWS_CS_BT2020: i32 = 9;
const SWS_UNITY: i32 = 1 << 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColorProfile {
    matrix: i32,
    full_range: bool,
}

impl ColorProfile {
    pub(crate) const WORKING: Self = Self {
        matrix: SWS_CS_BT709,
        full_range: false,
    };

    pub(crate) const RGB: Self = Self {
        matrix: SWS_CS_BT709,
        full_range: true,
    };

    pub(crate) fn of(frame: &VideoFrame) -> Self {
        let matrix = match frame.color_space() {
            color::Space::BT709 => SWS_CS_BT709,
            color::Space::BT470BG | color::Space::SMPTE170M => SWS_CS_BT601,
            color::Space::FCC => SWS_CS_FCC,
            color::Space::SMPTE240M => SWS_CS_SMPTE240M,
            color::Space::BT2020NCL | color::Space::BT2020CL => SWS_CS_BT2020,
            _ if frame.height() <= 576 => SWS_CS_BT601,
            _ => SWS_CS_BT709,
        };
        let full_range = frame.color_range() == color::Range::JPEG
            || matches!(
                frame.format(),
                Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P | Pixel::YUVJ440P
            );
        Self { matrix, full_range }
    }
}

type ConversionKey = (Pixel, u32, u32, ColorProfile);

pub(crate) struct FrameConverter {
    format: Pixel,
    width: u32,
    height: u32,
    scaler: Option<(ConversionKey, ScalerContext)>,
}

impl FrameConverter {
    pub(crate) fn new(format: Pixel, width: u32, height: u32) -> Self {
        Self {
            format,
            width: width.max(1),
            height: height.max(1),
            scaler: None,
        }
    }

    pub(crate) fn convert(
        &mut self,
        source: &VideoFrame,
        profile: ColorProfile,
        target: &mut VideoFrame,
    ) -> Result<(), MediaError> {
        if source.width() == 0 || source.height() == 0 {
            return Err(MediaError::Ffmpeg(ffmpeg_next::Error::InvalidData));
        }
        let key = (source.format(), source.width(), source.height(), profile);
        if self
            .scaler
            .as_ref()
            .is_none_or(|(cached, _)| *cached != key)
        {
            let mut scaler = ScalerContext::get(
                source.format(),
                source.width().max(1),
                source.height().max(1),
                self.format,
                self.width,
                self.height,
                ScaleFlags::BILINEAR,
            )?;
            let working = ColorProfile::WORKING;
            unsafe {
                ffi::sws_setColorspaceDetails(
                    scaler.as_mut_ptr(),
                    ffi::sws_getCoefficients(profile.matrix),
                    i32::from(profile.full_range),
                    ffi::sws_getCoefficients(working.matrix),
                    i32::from(working.full_range),
                    0,
                    SWS_UNITY,
                    SWS_UNITY,
                );
            }
            self.scaler = Some((key, scaler));
        }
        if let Some((_, scaler)) = &mut self.scaler {
            scaler.run(source, target)?;
        }
        Ok(())
    }
}
