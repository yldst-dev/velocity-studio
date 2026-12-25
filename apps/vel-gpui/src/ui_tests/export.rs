use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use vel_media::StreamingVideoDecoder;
use vel_schema::{ExportCodec, ExportQualityPreset, Rational};

use super::{SECOND, Studio};
use crate::state::{ExportRun, Modal, StudioWorkspace, WorkspaceTab};

fn wait_for(
    studio: &Studio,
    cx: &mut TestAppContext,
    is_done: impl Fn(&ExportRun) -> bool,
) -> ExportRun {
    let deadline = Instant::now() + Duration::from_secs(240);
    loop {
        cx.run_until_parked();
        let run = studio.with(cx, |ws, _, cx| {
            ws.poll_engine(cx);
            ws.export_run.clone()
        });
        if is_done(&run) {
            return run;
        }
        assert!(Instant::now() < deadline, "{run:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_check(studio: &Studio, cx: &mut TestAppContext) {
    cx.run_until_parked();
    studio.with(cx, |ws, _, _| assert!(ws.export_check.is_some()));
}

fn probe(path: &Path, stream: &str, entries: &str) -> Option<String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            stream,
            "-show_entries",
            entries,
        ])
        .args(["-of", "csv=p=0"])
        .arg(path)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn export_path(studio: &Studio, cx: &mut TestAppContext) -> std::path::PathBuf {
    let path = studio.with(cx, |ws, _, cx| ws.export_path(cx));
    assert!(path.starts_with(studio.root.path()));
    path
}

#[gpui_kit::test]
fn an_edited_montage_is_exported_from_the_page(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    studio.press("secondary-2", cx);
    studio.select(&studio.clip, cx);
    studio.click("Slow Dip", cx);
    studio.click(("shutter", 1usize), cx);
    studio.press("secondary-3", cx);
    studio.click(("binding", 0usize), cx);
    studio.click("snap-clips", cx);
    studio.press("secondary-1", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND / 2, cx));
    studio.press("i", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(5 * SECOND / 2, cx));
    studio.press("o", cx);

    studio.press("secondary-e", cx);
    studio.click(("export-preset", 0usize), cx);
    studio.click("export-size", cx);
    studio.choose("1280 x 720", cx);
    studio.click("export-fps", cx);
    studio.choose("30 fps", cx);
    studio.click("export-quality", cx);
    studio.choose("Balanced", cx);
    studio.click(("export-range", 1usize), cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.workspace, WorkspaceTab::Export);
        assert_eq!((ws.export.width, ws.export.height), (1280, 720));
        assert_eq!(ws.export.quality, ExportQualityPreset::Balanced);
    });
    wait_for_check(&studio, cx);
    let output = export_path(&studio, cx);
    studio.click("start-export", cx);
    let run = wait_for(&studio, cx, |run| !run.is_active);
    assert_eq!(run.error, None);
    assert_eq!(run.output.as_deref(), Some(output.as_path()));
    studio.drive(cx, |window, _| {
        assert!(window.try_find("reveal-output").is_some());
        assert!(window.try_find("start-export").is_some());
    });

    let info = vel_media::probe_video_file(&output).expect("probe");
    assert_eq!((info.width, info.height), (1280, 720));
    assert_eq!(info.avg_fps, Rational::FPS_30);
    assert!(info.duration_us.abs_diff(2 * SECOND) < 100_000, "{info:?}");
    if let Some(video) = probe(
        &output,
        "v:0",
        "stream=codec_name,width,height,r_frame_rate",
    ) {
        assert!(
            video == "h264,1280,720,30/1" || video == "mpeg4,1280,720,30/1",
            "unexpected video stream: {video}"
        );
        let sound = probe(&output, "a:0", "stream=codec_name,sample_rate,channels");
        assert_eq!(sound.as_deref(), Some("aac,48000,2"));
    }
    let mut decoder = StreamingVideoDecoder::open(&output).expect("open");
    for frame in [2, 30, 57] {
        let picture = decoder.decode_nv12_at(frame).expect("decode");
        let total: u64 = picture.y_plane.iter().map(|value| u64::from(*value)).sum();
        assert!(
            total / picture.y_plane.len() as u64 > 25,
            "frame {frame} is black"
        );
    }
    studio.with(cx, |ws, _, _| ws.export_run = ExportRun::default());
    studio.drive(cx, |window, _| {
        let status = window
            .find("export-status")
            .label()
            .unwrap_or_default()
            .to_string();
        assert!(status.contains("replaces"), "{status}");
    });
}

#[gpui_kit::test]
fn cancelling_leaves_nothing_behind(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.show(WorkspaceTab::Export, cx);
    studio.click(("export-preset", 2usize), cx);
    studio.click(("export-samples", 1usize), cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(
            (ws.export.width, ws.export.codec),
            (3840, ExportCodec::Hevc)
        );
        assert_eq!(ws.export.samples, 64);
    });
    wait_for_check(&studio, cx);
    let output = export_path(&studio, cx);
    studio.click("start-export", cx);
    wait_for(&studio, cx, |run| run.total_frames > 0);
    studio.click("cancel-export", cx);
    let run = wait_for(&studio, cx, |run| !run.is_active);
    assert!(run.output.is_none() && run.error.is_none(), "{run:?}");
    let videos: Vec<_> = std::fs::read_dir(output.parent().expect("folder"))
        .expect("read")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension() == output.extension())
        .collect();
    assert!(videos.is_empty(), "{videos:?}");
}

#[gpui_kit::test]
fn projects_are_created_changed_and_restored_from_dialogs(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let rename = |studio: &Studio, name: &str, cx: &mut TestAppContext| {
        studio.with(cx, |ws: &mut StudioWorkspace, window, cx| {
            let input = ws.sequence_form.name.clone();
            input.update(cx, |input, cx| {
                input.set_value(name.to_string(), window, cx)
            });
        });
    };
    studio.press("secondary-n", cx);
    rename(&studio, "Clutch Reel", cx);
    studio.click("sequence-size", cx);
    studio.choose("1080 x 1920", cx);
    studio.click("sequence-fps", cx);
    studio.choose("120 fps", cx);
    studio.click("create-project", cx);
    let meta = studio.engine.committed_project().meta.clone();
    assert_eq!(meta.name, "Clutch Reel");
    assert_eq!(
        (meta.width, meta.height, meta.fps),
        (1080, 1920, Rational::FPS_120)
    );
    studio.with(cx, |ws, _, _| assert_eq!(ws.modal, None));

    studio.press("secondary-s", cx);
    assert_eq!(studio.engine.list_backups().len(), 1);
    studio.click("project-settings", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.modal, Some(Modal::ProjectSettings))
    });
    rename(&studio, "Clutch Reel 2", cx);
    studio.type_into("settings-bpm", "142", cx);
    studio.click("save-settings", cx);
    let project = studio.engine.committed_project();
    assert_eq!(
        (project.meta.name.as_str(), project.audio_sync.bpm),
        ("Clutch Reel 2", 142.0)
    );

    studio.click("project-settings", cx);
    studio.click(("restore-backup", 0usize), cx);
    assert_eq!(studio.engine.committed_project().meta.name, "Clutch Reel");
    studio.with(cx, |ws, _, _| {
        assert_eq!(
            (
                ws.export.width,
                ws.export.height,
                ws.export.fps,
                ws.export.fill_frame
            ),
            (1080, 1920, Rational::FPS_120, true)
        );
    });

    studio.press("secondary-,", cx);
    let had_proxy = studio.engine.load_preferences().auto_vfr_proxy;
    studio.click("auto-vfr", cx);
    studio.click("auto-backup", cx);
    studio.choose("Every 5 min", cx);
    studio.click("close-preferences", cx);
    let saved = studio.engine.load_preferences();
    assert_eq!(
        (saved.auto_vfr_proxy, saved.auto_backup_minutes),
        (!had_proxy, 5)
    );
}
