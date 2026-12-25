use std::f32::consts::TAU;
use std::path::Path;

use vel_media::{HardwareEncoderRegistry, StreamingVideoExporter, VideoExportSpec};
use vel_schema::{ExportCodec, ExportQualityPreset, Rational};

pub const WIDTH: usize = 640;
pub const HEIGHT: usize = 360;

pub fn write_video(
    path: &Path,
    frames: usize,
    has_sound: bool,
    paint: impl Fn(usize, usize, usize) -> [u8; 3],
) {
    let registry = HardwareEncoderRegistry::probe();
    let sound = has_sound.then(|| {
        (0..frames * 800)
            .flat_map(|index| {
                let value = (TAU * 220.0 * index as f32 / 48_000.0).sin() * 0.3;
                [value, value]
            })
            .collect::<Vec<f32>>()
    });
    let mut exporter = StreamingVideoExporter::open(
        path,
        VideoExportSpec {
            width: WIDTH as u32,
            height: HEIGHT as u32,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::High,
            gop_size: Some(12),
        },
        sound,
        &registry,
    )
    .expect("open test video");
    let mut rgba = vec![255u8; WIDTH * HEIGHT * 4];
    for frame in 0..frames {
        for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel[..3].copy_from_slice(&paint(frame, index % WIDTH, index / WIDTH));
        }
        exporter.push_frame_rgba8(&rgba).expect("push frame");
    }
    exporter.finish().expect("finish test video");
}

pub fn write_moving_bar(path: &Path, frames: usize) {
    write_video(path, frames, true, |frame, x, y| {
        let bar_x = frame * 6 % WIDTH;
        if x.abs_diff(bar_x) < 12 {
            [240, 240, 240]
        } else {
            [
                40,
                (60 + y * 100 / HEIGHT) as u8,
                (50 + x * 120 / WIDTH) as u8,
            ]
        }
    });
}
