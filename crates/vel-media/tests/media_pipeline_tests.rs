use std::f32::consts::TAU;

use tempfile::TempDir;
use vel_cli::generate_synthetic_120fps_sequence;
use vel_media::{
    CachedFrame, FrameRingCache, FreezeFallbackTracker, HardwareEncoderRegistry, ScrubThrottle,
    StreamingVideoDecoder, compute_frame_cache_budget, decode_video_to_rgba8, export_rgba8_video,
    export_rgba8_video_with_audio, extract_audio_pcm_48k_stereo, probe_video_file,
    scan_kill_highlights, transcode_cfr_short_gop_proxy,
};
use vel_schema::{ExportCodec, ExportQualityPreset, NormalizedRect, Rational};

#[test]
fn hardware_encoder_probe_and_end_to_end_mp4_mov_export_and_proxy_work() {
    let registry = HardwareEncoderRegistry::probe();
    let h264 = registry
        .best_for(ExportCodec::H264)
        .expect("probed h264 encoder");
    let prores = registry
        .best_for(ExportCodec::ProRes)
        .expect("probed prores encoder");
    assert!(!h264.name.is_empty());
    assert!(!prores.name.is_empty());

    #[cfg(target_os = "macos")]
    {
        assert!(
            h264.name.contains("videotoolbox") || h264.name == "mpeg4",
            "unexpected macOS H264 encoder: {}",
            h264.name
        );
        assert!(
            prores.name.contains("prores")
                || prores.name == "hevc_videotoolbox"
                || prores.name == "mpeg4",
            "unexpected macOS ProRes encoder: {}",
            prores.name
        );
    }

    let width = 256u32;
    let height = 144u32;
    let seq = generate_synthetic_120fps_sequence(width, height, 24, 12);
    let dir = TempDir::new().expect("temp dir");

    let mp4_path = dir.path().join("frag_export.mp4");
    let mp4_stats = export_rgba8_video(
        &mp4_path,
        vel_media::VideoExportSpec {
            width,
            height,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: None,
        },
        &seq.frames,
        &registry,
    )
    .expect("export mp4");
    assert_eq!(mp4_stats.encoded_frames, 24);
    assert!(mp4_stats.output_bytes > 1024);

    let probed = probe_video_file(&mp4_path).expect("probe exported mp4");
    assert_eq!(probed.width, width);
    assert_eq!(probed.height, height);
    assert!(!probed.is_vfr);

    let decoded = decode_video_to_rgba8(&mp4_path, None).expect("decode exported mp4");
    assert_eq!(decoded.width, width);
    assert_eq!(decoded.height, height);
    assert!(decoded.frames.len() >= 20);
    assert!(decoded.corrupt_intervals.is_empty());

    let mov_path = dir.path().join("frag_master.mov");
    let mov_stats = export_rgba8_video(
        &mov_path,
        vel_media::VideoExportSpec {
            width,
            height,
            fps: Rational::FPS_60,
            codec: ExportCodec::ProRes,
            quality: ExportQualityPreset::High,
            gop_size: None,
        },
        &seq.frames[..8],
        &registry,
    )
    .expect("export prores mov");
    assert_eq!(mov_stats.encoded_frames, 8);
    assert!(mov_stats.output_bytes > 2048);

    let throttle = ScrubThrottle::new();
    let proxy_path = dir.path().join("short_gop_proxy.mp4");
    let proxy_stats = transcode_cfr_short_gop_proxy(
        &mp4_path,
        &proxy_path,
        Rational::FPS_60,
        Some(&throttle),
        &registry,
    )
    .expect("transcode short-gop proxy");
    assert!(proxy_stats.encoded_frames >= 20);
    assert!(proxy_stats.output_bytes > 1024);
}

#[test]
fn ring_cache_budget_freeze_fallback_and_scrub_throttle_work() {
    let budget = compute_frame_cache_budget(1920, 1080);
    assert!(budget.frame_cache_budget_bytes > 0);
    assert!((4..=48).contains(&budget.max_cached_rgba16f_frames));

    let mut ring = FrameRingCache::with_capacity(6);
    for idx in 0..12u64 {
        ring.insert(
            10,
            CachedFrame {
                frame_index: idx,
                pts_us: idx * 16_667,
                width: 64,
                height: 36,
                rgba8: vec![idx as u8; 64 * 36 * 4],
            },
        );
    }
    assert_eq!(ring.len(), 6);
    assert!(ring.get(10).is_some());
    assert!(ring.get(0).is_none());

    let mut tracker = FreezeFallbackTracker::new(16_667);
    let good = vec![77u8; 32 * 32 * 4];
    tracker.record_valid(&good);
    let frozen = tracker.recover_corrupt_frame(5, 83_335, 32, 32);
    assert!(frozen.was_freeze_fallback);
    assert_eq!(frozen.rgba8, good);
    assert_eq!(tracker.corrupt_intervals.len(), 1);
    assert_eq!(tracker.corrupt_intervals[0].start_us, 83_335);

    let throttle = ScrubThrottle::new();
    throttle.begin_scrub();
    assert!(throttle.is_scrubbing());
    throttle.end_scrub();
    assert!(!throttle.is_scrubbing());
    throttle.wait_if_scrubbing();
}

#[test]
fn streaming_nv12_random_seek_and_muxed_aac_audio_roundtrip_work() {
    let registry = HardwareEncoderRegistry::probe();
    let width = 256u32;
    let height = 144u32;
    let seq = generate_synthetic_120fps_sequence(width, height, 30, 15);

    let sr = 48_000usize;
    let audio_frames = sr / 2;
    let mut stereo_pcm = Vec::with_capacity(audio_frames * 2);
    for i in 0..audio_frames {
        let s = (TAU * 440.0 * (i as f32 / sr as f32)).sin() * 0.45;
        stereo_pcm.push(s);
        stereo_pcm.push(s);
    }

    let dir = TempDir::new().expect("temp dir");
    let muxed_path = dir.path().join("muxed_av.mp4");
    let stats = export_rgba8_video_with_audio(
        &muxed_path,
        vel_media::VideoExportSpec {
            width,
            height,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: Some(8),
        },
        &seq.frames,
        Some(&stereo_pcm),
        &registry,
    )
    .expect("export muxed av mp4");
    assert!(stats.has_audio_stream);
    assert!(stats.output_bytes > 2048);

    let extracted_audio = extract_audio_pcm_48k_stereo(&muxed_path)
        .expect("extract audio")
        .expect("audio stream present");
    assert!(extracted_audio.len() > 20_000);
    let peak = extracted_audio
        .iter()
        .fold(0.0f32, |acc, &v| acc.max(v.abs()));
    assert!(
        peak > 0.15,
        "extracted audio must not be silent, peak={peak}"
    );

    let mut streamer = StreamingVideoDecoder::open(&muxed_path).expect("open streaming decoder");
    assert_eq!(streamer.width, width);
    assert_eq!(streamer.height, height);
    assert!(streamer.total_frames >= 24);

    for target in [20u64, 4, 15, 0, 23, 15] {
        let nv12 = streamer.decode_nv12_at(target).expect("decode nv12 frame");
        assert_eq!(nv12.y_plane.len(), (width * height) as usize);
        assert_eq!(
            nv12.uv_plane.len(),
            ((width / 2) * (height / 2) * 2) as usize
        );
    }

    let sampled = streamer.sampled_keyframe_targets(8);
    assert!(!sampled.is_empty());
    let mut scrub = streamer.open_shared_scrub_decoder();
    let fast_kf = scrub
        .decode_nv12_scrub_fast(sampled[0])
        .expect("decode fast scrub keyframe via decoupled scrub decoder");
    assert_eq!(fast_kf.y_plane.len(), (width * height) as usize);
    assert!(streamer.frame_cache().keyframe_count() >= 1);
    assert!(scrub.frame_cache().get(sampled[0]).is_some());

    let mut fresh = StreamingVideoDecoder::open(&muxed_path).expect("reopen streaming decoder");
    let cancel = std::sync::atomic::AtomicU64::new(7);
    let aborted = fresh.decode_nv12_arc_at_interruptible(12, &cancel, 6);
    assert!(matches!(aborted, Err(vel_media::MediaError::Aborted)));
}

fn numbered_luma_frames(width: u32, height: u32, count: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|i| {
            let level = (30 + i * 3) as u8;
            [level, level, level, 255].repeat((width * height) as usize)
        })
        .collect()
}

#[test]
fn every_seek_pattern_returns_the_exact_requested_frame() {
    let (width, height, count) = (320u32, 180u32, 60usize);
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("numbered.mp4");
    export_rgba8_video(
        &path,
        vel_media::VideoExportSpec {
            width,
            height,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::VisuallyLossless,
            gop_size: None,
        },
        &numbered_luma_frames(width, height, count),
        &HardwareEncoderRegistry::probe(),
    )
    .expect("export numbered video");

    let index_dir = dir.path().join("index");
    let mut decoder =
        StreamingVideoDecoder::open_with_index_cache(&path, Some(&index_dir)).expect("open");
    assert_eq!(decoder.total_frames, count as u64);
    let luma = |frame: &vel_media::Nv12Frame| f32::from(frame.y_plane[frame.y_plane.len() / 2]);
    let reference: Vec<f32> = (0..count as u64)
        .map(|i| luma(&decoder.decode_nv12_arc_at(i).expect("sequential decode")))
        .collect();
    assert!(reference.windows(2).all(|w| w[1] > w[0]), "{reference:?}");

    let cancel = std::sync::atomic::AtomicU64::new(0);
    let mut decoder =
        StreamingVideoDecoder::open_with_index_cache(&path, Some(&index_dir)).expect("reopen");
    let order = [59u64, 3, 3, 40, 41, 12, 58, 59, 0, 30, 29, 57, 1, 44];
    for (step, &target) in order.iter().enumerate() {
        decoder.frame_cache().clear_ring();
        if step % 3 == 2 {
            assert!(!decoder.release_if_idle(std::time::Duration::from_secs(60)));
            assert!(decoder.release_if_idle(std::time::Duration::ZERO));
        }
        let frame = decoder
            .decode_nv12_arc_at_interruptible(target, &cancel, 0)
            .expect("decode");
        assert_eq!(frame.frame_index, target);
        assert!(!frame.was_freeze_fallback);
        assert!(
            (luma(&frame) - reference[target as usize]).abs() <= 1.0,
            "target {target}: expected {} got {}",
            reference[target as usize],
            luma(&frame)
        );
    }

    let mut skim_dec =
        StreamingVideoDecoder::open_with_index_cache(&path, Some(&index_dir)).expect("reopen skim");
    let forward_then_back: Vec<u64> = (10..=26).chain((10..26).rev()).collect();
    for target in forward_then_back {
        let (frame, is_exact) = skim_dec
            .decode_nv12_skim_frame(target, &cancel, 0)
            .expect("1-frame skim decode");
        assert!(is_exact, "1-frame skim step {target} must be exact");
        assert_eq!(frame.frame_index, target);
        assert!(
            (luma(&frame) - reference[target as usize]).abs() <= 1.0,
            "skim target {target}: expected {} got {}",
            reference[target as usize],
            luma(&frame)
        );
    }
}

#[test]
fn auto_kill_highlight_scanner_detects_killfeed_flash_events() {
    let registry = HardwareEncoderRegistry::probe();
    let width = 320u32;
    let height = 180u32;
    let total_frames = 96usize;
    let mut frames = Vec::with_capacity(total_frames);

    for f in 0..total_frames {
        let mut rgba = vec![24u8; (width * height * 4) as usize];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let is_kill_flash = (30..36).contains(&f) || (72..78).contains(&f);
        if is_kill_flash {
            for y in 12..46 {
                for x in 235..310 {
                    let idx = ((y * width + x) * 4) as usize;
                    rgba[idx] = 235;
                    rgba[idx + 1] = 42;
                    rgba[idx + 2] = 42;
                    rgba[idx + 3] = 255;
                }
            }
        }
        frames.push(rgba);
    }

    let dir = TempDir::new().expect("temp dir");
    let clip_path = dir.path().join("killfeed_clip.mp4");
    export_rgba8_video(
        &clip_path,
        vel_media::VideoExportSpec {
            width,
            height,
            fps: Rational::FPS_24,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Draft,
            gop_size: Some(8),
        },
        &frames,
        &registry,
    )
    .expect("export killfeed test clip");

    let roi = NormalizedRect {
        x: 0.72,
        y: 0.05,
        width: 0.27,
        height: 0.26,
    };
    let markers = scan_kill_highlights(&clip_path, roi, 8).expect("scan kill highlights");
    assert!(
        !markers.is_empty(),
        "expected at least 1 detected kill highlight marker"
    );
}

#[test]
fn exported_colors_survive_the_round_trip_in_bt709() {
    let registry = HardwareEncoderRegistry::probe();
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("red.mp4");
    let red = [220u8, 30, 30, 255].repeat(320 * 180);
    export_rgba8_video(
        &path,
        vel_media::VideoExportSpec {
            width: 320,
            height: 180,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::VisuallyLossless,
            gop_size: None,
        },
        &vec![red; 6],
        &registry,
    )
    .expect("export red clip");

    let mut decoder = StreamingVideoDecoder::open(&path).expect("open red clip");
    let frame = decoder.decode_nv12_at(2).expect("decode red frame");
    let [r, g, b] = [220.0f32, 30.0, 30.0];
    let expected_luma = 16.0 + (0.2126 * r + 0.7152 * g + 0.0722 * b) * 219.0 / 255.0;
    let luma = f32::from(frame.y_plane[90 * 320 + 160]);
    assert!(
        (luma - expected_luma).abs() <= 3.0,
        "luma {luma}, expected {expected_luma}"
    );

    let decoded = decode_video_to_rgba8(&path, Some(1)).expect("decode rgba");
    let center = &decoded.frames[0].rgba8[(90 * 320 + 160) * 4..][..3];
    for (actual, expected) in center.iter().zip([220i32, 30, 30]) {
        assert!(
            (i32::from(*actual) - expected).abs() <= 6,
            "decoded {center:?}"
        );
    }
}

#[test]
fn proxy_follows_source_timestamps_when_the_frame_rate_changes() {
    let registry = HardwareEncoderRegistry::probe();
    let dir = TempDir::new().expect("temp dir");
    let source = dir.path().join("source_30.mp4");
    let frames: Vec<Vec<u8>> = (0..20)
        .map(|i| [20 + i * 10, 20 + i * 10, 20 + i * 10, 255].repeat(160 * 96))
        .collect();
    export_rgba8_video(
        &source,
        vel_media::VideoExportSpec {
            width: 160,
            height: 96,
            fps: Rational::new(30, 1),
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::VisuallyLossless,
            gop_size: None,
        },
        &frames,
        &registry,
    )
    .expect("export 30 fps source");

    let proxy = dir.path().join("proxy_60.mp4");
    let stats = transcode_cfr_short_gop_proxy(&source, &proxy, Rational::FPS_60, None, &registry)
        .expect("transcode proxy");
    assert!(
        (39..=40).contains(&stats.encoded_frames),
        "{}",
        stats.encoded_frames
    );

    let mut original = StreamingVideoDecoder::open(&source).expect("open source");
    let mut converted = StreamingVideoDecoder::open(&proxy).expect("open proxy");
    for index in [0u64, 7, 12, 18] {
        let a = original
            .decode_nv12_at(index)
            .expect("source frame")
            .y_plane[0];
        let b = converted
            .decode_nv12_at(index * 2)
            .expect("proxy frame")
            .y_plane[0];
        assert!(a.abs_diff(b) <= 5, "frame {index}: source {a}, proxy {b}");
    }
}

#[test]
fn recently_requested_frames_outlive_a_jump_to_another_cut() {
    let registry = HardwareEncoderRegistry::probe();
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("two_cuts.mp4");
    export_rgba8_video(
        &path,
        vel_media::VideoExportSpec {
            width: 64,
            height: 64,
            fps: Rational::FPS_60,
            codec: ExportCodec::H264,
            quality: ExportQualityPreset::Balanced,
            gop_size: Some(10),
        },
        &numbered_luma_frames(64, 64, 70),
        &registry,
    )
    .expect("export numbered clip");
    let mut decoder = StreamingVideoDecoder::open(&path).expect("open numbered clip");
    let cache = decoder.frame_cache();
    for index in 45..69 {
        decoder.decode_nv12_arc_at(index).expect("decode first cut");
    }
    for index in 0..40 {
        for upcoming in 57..69 {
            assert!(
                cache.get(upcoming).is_some(),
                "frame {upcoming} evicted at {index}"
            );
        }
        decoder
            .decode_nv12_arc_at(index)
            .expect("decode second cut");
    }
}

#[test]
fn write_wav_sanitizes_nan_odd_samples_and_zero_rate() {
    let dir = TempDir::new().expect("temp dir");
    let wav = dir.path().join("edge.wav");
    let samples = [0.5f32, f32::NAN, f32::INFINITY, -2.5, 0.1];
    vel_media::write_wav_stereo_16bit(&wav, 0, &samples).expect("write wav");
    let bytes = std::fs::read(&wav).expect("read wav");
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(bytes.len(), 44 + 4 * 2);
}
