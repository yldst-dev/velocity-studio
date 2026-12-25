use std::path::{Path, PathBuf};
use std::time::Instant;

use ffmpeg_next::codec::{self, Context, Flags as CodecFlags};
use ffmpeg_next::format::{self, Flags as FormatFlags, Pixel, Sample};
use ffmpeg_next::media::Type as MediaType;
use ffmpeg_next::util::channel_layout::ChannelLayout;
use ffmpeg_next::util::color;
use ffmpeg_next::util::frame::audio::Audio as AudioFrame;
use ffmpeg_next::util::frame::video::Video as VideoFrame;
use ffmpeg_next::{Dictionary, Packet, Rational as FfRational};
use vel_schema::{ExportCodec, ExportQualityPreset, Rational, TimeUs};

use crate::cache::ScrubThrottle;
use crate::color::{ColorProfile, FrameConverter};
use crate::encoders::{HardwareEncoderRegistry, encoder_options_for_preset, ensure_ffmpeg_init};
use crate::streaming::pts_to_us;
use crate::{MediaError, PROXY_MAX_GOP_SIZE};

#[derive(Debug, Clone)]
pub struct ExportStats {
    pub encoder_name: String,
    pub is_hardware: bool,
    pub encoded_frames: u64,
    pub has_audio_stream: bool,
    pub output_bytes: u64,
    pub elapsed_ms: u64,
}

struct AudioTrack {
    encoder: ffmpeg_next::encoder::Audio,
    stream_idx: usize,
    encoder_tb: FfRational,
    stream_tb: FfRational,
    pcm: Vec<f32>,
    cursor: usize,
    frame: AudioFrame,
}

impl AudioTrack {
    fn encode_until(
        &mut self,
        end_sample: usize,
        packet: &mut Packet,
        octx: &mut format::context::Output,
    ) -> Result<(), MediaError> {
        let chunk = self.frame.samples();
        let total = self.pcm.len() / 2;
        while self.cursor < end_sample.min(total) {
            let samples = &self.pcm[self.cursor * 2..((self.cursor + chunk) * 2).min(total * 2)];
            for channel in 0..2 {
                let plane = self
                    .frame
                    .data_mut(channel)
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut();
                let values = samples.iter().skip(channel).step_by(2).copied();
                for (slot, value) in plane.zip(values.chain(std::iter::repeat(0.0))) {
                    let clean = if value.is_finite() {
                        value.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    };
                    slot.copy_from_slice(&clean.to_ne_bytes());
                }
            }
            self.frame.set_pts(Some(self.cursor as i64));
            self.encoder.send_frame(&self.frame)?;
            self.drain(packet, octx)?;
            self.cursor += chunk;
        }
        Ok(())
    }

    fn drain(
        &mut self,
        packet: &mut Packet,
        octx: &mut format::context::Output,
    ) -> Result<(), MediaError> {
        while next_packet(&mut self.encoder, packet)? {
            packet.set_stream(self.stream_idx);
            packet.rescale_ts(self.encoder_tb, self.stream_tb);
            packet.write_interleaved(octx)?;
        }
        Ok(())
    }
}

pub struct StreamingVideoExporter {
    output_path: PathBuf,
    encoder_name: String,
    is_hardware: bool,
    width: u32,
    height: u32,
    started: Instant,
    octx: format::context::Output,
    video_encoder: ffmpeg_next::encoder::Video,
    video_stream_idx: usize,
    video_tb: FfRational,
    out_video_tb: FfRational,
    audio: Option<AudioTrack>,
    converter: FrameConverter,
    src_frame: VideoFrame,
    dst_frame: VideoFrame,
    packet: Packet,
    encoded_frames: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct VideoExportSpec {
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub codec: ExportCodec,
    pub quality: ExportQualityPreset,
    pub gop_size: Option<u32>,
}

impl StreamingVideoExporter {
    pub fn open(
        output_path: &Path,
        spec: VideoExportSpec,
        audio_stereo_48k: Option<Vec<f32>>,
        registry: &HardwareEncoderRegistry,
    ) -> Result<Self, MediaError> {
        let VideoExportSpec {
            width,
            height,
            fps,
            codec,
            quality,
            gop_size,
        } = spec;
        if width == 0 || height == 0 {
            return Err(MediaError::Ffmpeg(ffmpeg_next::Error::InvalidData));
        }
        ensure_ffmpeg_init();
        let started = Instant::now();
        let chosen = registry.best_for(codec)?;
        let ff_codec = codec::encoder::find_by_name(&chosen.name)
            .ok_or_else(|| MediaError::NoEncoderAvailable(chosen.name.clone()))?;

        if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }

        let mut octx = format::output(output_path)?;
        let global_header = octx.format().flags().contains(FormatFlags::GLOBAL_HEADER);

        let mut ost = octx.add_stream(ff_codec)?;
        let video_stream_idx = ost.index();
        let video_tb = FfRational::new(fps.safe_den() as i32, fps.num.max(1) as i32);
        ost.set_time_base(video_tb);

        let ctx = Context::new_with_codec(ff_codec);
        let mut enc_cfg = ctx.encoder().video()?;
        enc_cfg.set_width(width);
        enc_cfg.set_height(height);
        enc_cfg.set_format(chosen.pixel_format);
        enc_cfg.set_time_base(video_tb);
        enc_cfg.set_frame_rate(Some(FfRational::new(
            fps.num.max(1) as i32,
            fps.safe_den() as i32,
        )));
        enc_cfg.set_gop(gop_size.unwrap_or_else(|| (fps.as_f64().round() as u32).clamp(12, 120)));
        enc_cfg.set_colorspace(color::Space::BT709);
        enc_cfg.set_color_range(color::Range::MPEG);
        enc_cfg.set_color_primaries(color::Primaries::BT709);
        enc_cfg.set_color_transfer_characteristic(color::TransferCharacteristic::BT709);
        let (bitrate, opts) = encoder_options_for_preset(&chosen.name, quality, width, height, fps);
        enc_cfg.set_bit_rate(bitrate);
        if global_header {
            enc_cfg.set_flags(CodecFlags::GLOBAL_HEADER);
        }

        let video_encoder = enc_cfg.open_with(opts)?;
        ost.set_parameters(&video_encoder);

        let pending_audio = if let Some(pcm) = audio_stereo_48k.filter(|pcm| !pcm.is_empty())
            && let Some(aac_codec) = codec::encoder::find_by_name("aac")
        {
            let mut ast = octx.add_stream(aac_codec)?;
            let audio_stream_idx = ast.index();
            let audio_tb = FfRational::new(1, 48_000);
            ast.set_time_base(audio_tb);

            let a_ctx = Context::new_with_codec(aac_codec);
            let mut a_cfg = a_ctx.encoder().audio()?;
            a_cfg.set_rate(48_000);
            a_cfg.set_channel_layout(ChannelLayout::STEREO);
            a_cfg.set_format(Sample::F32(format::sample::Type::Planar));
            a_cfg.set_time_base(audio_tb);
            a_cfg.set_bit_rate(256_000);
            if global_header {
                a_cfg.set_flags(CodecFlags::GLOBAL_HEADER);
            }
            let a_enc = a_cfg.open_as(aac_codec)?;
            ast.set_parameters(&a_enc);
            Some((a_enc, audio_stream_idx, audio_tb, pcm))
        } else {
            None
        };

        let mut muxer_options = Dictionary::new();
        if matches!(octx.format().name(), "mp4" | "mov") {
            muxer_options.set("movflags", "+faststart");
        }
        octx.write_header_with(muxer_options)?;

        let out_video_tb = octx
            .stream(video_stream_idx)
            .ok_or(MediaError::Ffmpeg(ffmpeg_next::Error::StreamNotFound))?
            .time_base();
        let audio = match pending_audio {
            Some((encoder, stream_idx, encoder_tb, pcm)) => {
                let stream_tb = octx
                    .stream(stream_idx)
                    .ok_or(MediaError::Ffmpeg(ffmpeg_next::Error::StreamNotFound))?
                    .time_base();
                let samples = (encoder.frame_size() as usize).max(1024);
                let mut frame = AudioFrame::new(
                    Sample::F32(format::sample::Type::Planar),
                    samples,
                    ChannelLayout::STEREO,
                );
                frame.set_rate(48_000);
                Some(AudioTrack {
                    stream_tb,
                    encoder,
                    stream_idx,
                    encoder_tb,
                    pcm,
                    cursor: 0,
                    frame,
                })
            }
            None => None,
        };

        let src_frame = VideoFrame::new(Pixel::RGBA, width, height);
        let mut dst_frame = VideoFrame::new(chosen.pixel_format, width, height);
        dst_frame.set_color_space(color::Space::BT709);
        dst_frame.set_color_range(color::Range::MPEG);
        dst_frame.set_color_primaries(color::Primaries::BT709);
        dst_frame.set_color_transfer_characteristic(color::TransferCharacteristic::BT709);

        Ok(Self {
            output_path: output_path.to_path_buf(),
            encoder_name: chosen.name.clone(),
            is_hardware: chosen.is_hardware,
            width,
            height,
            started,
            octx,
            video_encoder,
            video_stream_idx,
            video_tb,
            out_video_tb,
            audio,
            converter: FrameConverter::new(chosen.pixel_format, width, height),
            src_frame,
            dst_frame,
            packet: Packet::empty(),
            encoded_frames: 0,
        })
    }

    pub fn encoder_name(&self) -> &str {
        &self.encoder_name
    }

    pub fn push_frame_rgba8(&mut self, rgba: &[u8]) -> Result<(), MediaError> {
        copy_rgba_into_frame(rgba, self.width, self.height, &mut self.src_frame);
        self.converter
            .convert(&self.src_frame, ColorProfile::RGB, &mut self.dst_frame)?;
        self.encode_converted_frame()
    }

    fn encode_converted_frame(&mut self) -> Result<(), MediaError> {
        self.dst_frame.set_pts(Some(self.encoded_frames as i64));
        self.video_encoder.send_frame(&self.dst_frame)?;
        self.drain_video()?;
        self.encoded_frames += 1;
        if let Some(audio) = &mut self.audio {
            let end_sample = self.encoded_frames as f64 * f64::from(self.video_tb) * 48_000.0;
            let target = if end_sample.is_finite() && end_sample > 0.0 {
                end_sample.ceil().min(usize::MAX as f64) as usize
            } else {
                0
            };
            audio.encode_until(target, &mut self.packet, &mut self.octx)?;
        }
        Ok(())
    }

    fn drain_video(&mut self) -> Result<(), MediaError> {
        while next_packet(&mut self.video_encoder, &mut self.packet)? {
            if self.packet.duration() <= 0 {
                self.packet.set_duration(1);
            }
            self.packet.set_stream(self.video_stream_idx);
            self.packet.rescale_ts(self.video_tb, self.out_video_tb);
            self.packet.write_interleaved(&mut self.octx)?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<ExportStats, MediaError> {
        self.video_encoder.send_eof()?;
        self.drain_video()?;
        if let Some(audio) = &mut self.audio {
            audio.encode_until(usize::MAX, &mut self.packet, &mut self.octx)?;
            audio.encoder.send_eof()?;
            audio.drain(&mut self.packet, &mut self.octx)?;
        }
        self.octx.write_trailer()?;
        let output_bytes = std::fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        Ok(ExportStats {
            encoder_name: self.encoder_name,
            is_hardware: self.is_hardware,
            encoded_frames: self.encoded_frames,
            has_audio_stream: self.audio.is_some(),
            output_bytes,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
        })
    }
}

pub fn export_rgba8_video(
    output_path: &Path,
    spec: VideoExportSpec,
    frames_rgba8: &[Vec<u8>],
    registry: &HardwareEncoderRegistry,
) -> Result<ExportStats, MediaError> {
    export_rgba8_video_with_audio(output_path, spec, frames_rgba8, None, registry)
}

pub fn export_rgba8_video_with_audio(
    output_path: &Path,
    spec: VideoExportSpec,
    frames_rgba8: &[Vec<u8>],
    audio_stereo_48k: Option<&[f32]>,
    registry: &HardwareEncoderRegistry,
) -> Result<ExportStats, MediaError> {
    let mut exporter = StreamingVideoExporter::open(
        output_path,
        spec,
        audio_stereo_48k.map(<[f32]>::to_vec),
        registry,
    )?;
    for rgba in frames_rgba8 {
        exporter.push_frame_rgba8(rgba)?;
    }
    exporter.finish()
}

pub fn transcode_cfr_short_gop_proxy(
    input_path: &Path,
    output_path: &Path,
    target_fps: Rational,
    throttle: Option<&ScrubThrottle>,
    registry: &HardwareEncoderRegistry,
) -> Result<ExportStats, MediaError> {
    transcode_proxy_with_progress(
        input_path,
        output_path,
        target_fps,
        throttle,
        registry,
        &|_| {},
    )
}

pub fn transcode_proxy_with_progress(
    input_path: &Path,
    output_path: &Path,
    target_fps: Rational,
    throttle: Option<&ScrubThrottle>,
    registry: &HardwareEncoderRegistry,
    on_time: &dyn Fn(TimeUs),
) -> Result<ExportStats, MediaError> {
    ensure_ffmpeg_init();
    if let Some(t) = throttle {
        t.wait_if_scrubbing();
    }

    let mut ictx = format::input(input_path)?;
    let stream = ictx
        .streams()
        .best(MediaType::Video)
        .ok_or(MediaError::Ffmpeg(ffmpeg_next::Error::StreamNotFound))?;
    let stream_idx = stream.index();
    let dec_ctx = Context::from_parameters(stream.parameters())?;
    let mut decoder = dec_ctx.decoder().video()?;
    if decoder.width() == 0 || decoder.height() == 0 {
        return Err(MediaError::Ffmpeg(ffmpeg_next::Error::InvalidData));
    }
    let src_width = decoder.width().max(16);
    let src_height = decoder.height().max(16);
    let (width, height) = proxy_dimensions(src_width, src_height);

    let time_base = stream.time_base();
    let mut exporter = StreamingVideoExporter::open(
        output_path,
        VideoExportSpec {
            width,
            height,
            fps: target_fps,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Draft,
            gop_size: Some(PROXY_MAX_GOP_SIZE),
        },
        None,
        registry,
    )?;

    let mut decoded = VideoFrame::empty();
    let mut first_pts = None;
    let mut last_source_us = 0;
    let mut consume = |decoder: &mut ffmpeg_next::decoder::Video,
                       exporter: &mut StreamingVideoExporter|
     -> Result<(), MediaError> {
        while decoder.receive_frame(&mut decoded).is_ok() {
            let source_us = decoded.timestamp().map_or(last_source_us, |ts| {
                let origin = *first_pts.get_or_insert(ts);
                pts_to_us(ts.saturating_sub(origin), time_base)
            });
            const MAX_PROXY_DUP_FRAMES: usize = 120;
            let mut dups = 0usize;
            while exporter.encoded_frames > 0
                && dups < MAX_PROXY_DUP_FRAMES
                && target_fps
                    .frames_to_us(exporter.encoded_frames)
                    .saturating_add(1)
                    < source_us
            {
                exporter.encode_converted_frame()?;
                dups += 1;
            }
            if exporter.encoded_frames == 0
                || dups == MAX_PROXY_DUP_FRAMES
                || target_fps.frames_to_us(exporter.encoded_frames) <= source_us.saturating_add(1)
            {
                exporter.converter.convert(
                    &decoded,
                    ColorProfile::of(&decoded),
                    &mut exporter.dst_frame,
                )?;
                exporter.encode_converted_frame()?;
            }
            last_source_us = source_us;
            on_time(source_us);
        }
        Ok(())
    };

    for (packet_stream, packet) in ictx.packets() {
        if packet_stream.index() != stream_idx {
            continue;
        }
        if let Some(t) = throttle {
            t.wait_if_scrubbing();
        }
        if decoder.send_packet(&packet).is_ok() {
            consume(&mut decoder, &mut exporter)?;
        }
    }
    let _ = decoder.send_eof();
    consume(&mut decoder, &mut exporter)?;

    exporter.finish()
}

fn proxy_dimensions(src_width: u32, src_height: u32) -> (u32, u32) {
    let max_w = 1920u32;
    let max_h = 1080u32;
    if src_width <= max_w && src_height <= max_h {
        return ((src_width & !1).max(16), (src_height & !1).max(16));
    }
    let scale =
        (f64::from(max_w) / f64::from(src_width)).min(f64::from(max_h) / f64::from(src_height));
    let w = ((f64::from(src_width) * scale).round() as u32 & !1).max(16);
    let h = ((f64::from(src_height) * scale).round() as u32 & !1).max(16);
    (w, h)
}

fn next_packet(
    encoder: &mut ffmpeg_next::encoder::Encoder,
    packet: &mut Packet,
) -> Result<bool, MediaError> {
    match encoder.receive_packet(packet) {
        Ok(()) => Ok(true),
        Err(ffmpeg_next::Error::Eof) => Ok(false),
        Err(ffmpeg_next::Error::Other { errno }) if errno == ffmpeg_next::error::EAGAIN => {
            Ok(false)
        }
        Err(err) => Err(MediaError::Ffmpeg(err)),
    }
}

fn copy_rgba_into_frame(rgba: &[u8], width: u32, height: u32, frame: &mut VideoFrame) {
    let stride = frame.stride(0);
    let row_bytes = (width as usize).saturating_mul(4);
    let dst = frame.data_mut(0);
    for y in 0..height as usize {
        let src_start = y.saturating_mul(row_bytes);
        let dst_start = y.saturating_mul(stride);
        if dst_start >= dst.len() {
            break;
        }
        let dst_end = dst_start.saturating_add(row_bytes).min(dst.len());
        let dst_row = &mut dst[dst_start..dst_end];
        if src_start < rgba.len() {
            let src_end = src_start.saturating_add(dst_row.len()).min(rgba.len());
            let copy_len = src_end - src_start;
            dst_row[..copy_len].copy_from_slice(&rgba[src_start..src_end]);
            dst_row[copy_len..].fill(0);
        } else {
            dst_row.fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_rejects_zero_dimensions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = HardwareEncoderRegistry::probe();
        let res = StreamingVideoExporter::open(
            &dir.path().join("zero.mp4"),
            VideoExportSpec {
                width: 0,
                height: 1080,
                fps: Rational::FPS_60,
                codec: ExportCodec::H264,
                quality: ExportQualityPreset::Draft,
                gop_size: None,
            },
            None,
            &registry,
        );
        assert!(res.is_err());
    }
}
