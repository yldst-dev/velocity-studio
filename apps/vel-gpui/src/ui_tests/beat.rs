use std::time::Duration;

use gpui_kit::{Modifiers, SharedString, TestAppContext, point, px};
use vel_engine::edit_ops::sfx_track;
use vel_schema::{BeatKind, BeatMarker, BeatSyncSettings};

use super::{SECOND, Studio, right_of};
use crate::state::{SnapMode, WorkspaceTab};

fn open(cx: &mut TestAppContext) -> Studio {
    let studio = Studio::open(cx);
    studio.show(WorkspaceTab::BeatSync, cx);
    studio
}

fn sync(studio: &Studio) -> BeatSyncSettings {
    studio.engine.committed_project().audio_sync.sync.clone()
}

fn bpm(studio: &Studio) -> f32 {
    studio.engine.committed_project().audio_sync.bpm
}

fn markers(studio: &Studio) -> Vec<BeatMarker> {
    studio.engine.committed_project().audio_sync.markers.clone()
}

fn mark(studio: &Studio, at: &[(u64, BeatKind)]) {
    studio
        .engine
        .edit_beats("Markers", false, |beats| beats.markers.clear())
        .expect("clear markers");
    for (time_us, kind) in at {
        studio
            .engine
            .add_beat_marker(*time_us, *kind)
            .expect("add marker");
    }
}

#[gpui_kit::test]
fn tempo_fields_and_tapping_set_the_grid(cx: &mut TestAppContext) {
    let studio = open(cx);
    studio.type_into("bpm", "150.5", cx);
    studio.type_into("grid-offset", "-35", cx);
    studio.type_into("grid-division", "7", cx);
    assert_eq!(bpm(&studio), 150.5);
    assert_eq!(sync(&studio).grid_offset_ms, -35);
    assert_eq!(sync(&studio).grid_division, 8);
    studio.click("grid-select", cx);
    studio.choose("1/16 Bar", cx);
    assert_eq!(sync(&studio).grid_division, 16);

    let started = std::time::Instant::now();
    studio.with(cx, |ws, _, cx| {
        for beat in 0..8 {
            ws.tap_tempo(started + Duration::from_millis(500 * beat), cx);
        }
    });
    assert_eq!(bpm(&studio), 120.0);
    let before = bpm(&studio);
    studio.press("t", cx);
    std::thread::sleep(Duration::from_millis(300));
    studio.click("tap-tempo", cx);
    assert_ne!(bpm(&studio), before);
}

#[gpui_kit::test]
fn analysis_listens_to_the_chosen_bands(cx: &mut TestAppContext) {
    let studio = open(cx);
    let analyze = |studio: &Studio, cx: &mut TestAppContext| {
        studio.click("analyze-fft", cx);
        cx.run_until_parked();
        markers(studio)
            .iter()
            .map(|marker| (marker.kind, marker.energy))
            .collect::<Vec<_>>()
    };
    studio.type_into("bpm", "60", cx);
    let heard = analyze(&studio, cx);
    let kicks = heard
        .iter()
        .filter(|(kind, _)| *kind == BeatKind::Kick)
        .count();
    assert!(kicks >= 15, "{heard:?}");
    assert!((bpm(&studio) - 142.0).abs() < 0.5, "{}", bpm(&studio));

    for (field, text) in [
        ("kick-high", "400"),
        ("kick-low", "390"),
        ("kick-sens", "5"),
        ("snare-low", "200"),
        ("snare-high", "1800"),
        ("drop-threshold", "0.9"),
    ] {
        studio.type_into(field, text, cx);
    }
    let detection = sync(&studio).detection;
    assert_eq!(
        [detection.kick_low_hz, detection.kick_high_hz],
        [390.0, 400.0]
    );
    assert_eq!(
        [detection.snare_low_hz, detection.snare_high_hz],
        [200.0, 1_800.0]
    );
    assert_eq!(
        [detection.kick_sensitivity, detection.drop_threshold],
        [0.05, 0.9]
    );
    assert_ne!(analyze(&studio, cx), heard);
    studio.click("detection-reset", cx);
    assert_eq!(sync(&studio).detection, Default::default());
}

#[gpui_kit::test]
fn markers_are_added_moved_retyped_and_deleted(cx: &mut TestAppContext) {
    let studio = open(cx);
    mark(
        &studio,
        &[(SECOND, BeatKind::Kick), (2 * SECOND, BeatKind::Snare)],
    );
    studio.with(cx, |ws, _, cx| ws.go_to(3 * SECOND, cx));
    studio.press("m", cx);
    assert_eq!(markers(&studio).len(), 3);
    assert_eq!(markers(&studio)[2].kind, BeatKind::Custom);

    let first = markers(&studio)[0].id.clone();
    studio.click(SharedString::from(format!("marker-{first}")), cx);
    assert_eq!(studio.engine.current_time_us(), SECOND);
    studio.click(SharedString::from(format!("kind-{first}")), cx);
    studio.choose("Drop", cx);
    assert_eq!(markers(&studio)[0].kind, BeatKind::Drop);

    studio.press("shift-m", cx);
    assert_eq!(studio.engine.current_time_us(), 2 * SECOND);
    studio.click("next-marker", cx);
    assert_eq!(studio.engine.current_time_us(), 3 * SECOND);
    studio.press("secondary-shift-m", cx);
    studio.click("previous-marker", cx);
    assert_eq!(studio.engine.current_time_us(), SECOND);

    let flag = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        area.origin + point(px(ws.view.x_of(2 * SECOND)), px(20.0))
    });
    let seq = studio.engine.committed_project().last_seq;
    studio.drag(
        flag,
        &[
            (right_of(flag, 10.0), Modifiers::default()),
            (right_of(flag, 25.0), Modifiers::default()),
        ],
        cx,
        |_| {},
    );
    let moved = markers(&studio)[1].clone();
    assert!(moved.time_us > 2 * SECOND + 50_000, "{moved:?}");
    assert_eq!(studio.engine.committed_project().last_seq, seq + 1);

    studio.press("delete", cx);
    assert_eq!(markers(&studio).len(), 2);
    let row = SharedString::from(format!("marker-{first}"));
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.right_click(row, cx);
    });
    studio.choose("Delete Marker", cx);
    assert_eq!(markers(&studio).len(), 1);
    studio.press("secondary-z", cx);
    studio.press("secondary-z", cx);
    assert_eq!(markers(&studio).len(), 3);
}

#[gpui_kit::test]
fn pressing_m_in_beat_sync_adds_global_beat_marker_even_with_clip_selected(
    cx: &mut TestAppContext,
) {
    let studio = Studio::open(cx);
    mark(&studio, &[]);
    studio.select(&studio.clip, cx);
    studio.show(WorkspaceTab::BeatSync, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));

    studio.press("m", cx);
    let added = markers(&studio);
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].time_us, SECOND);
    assert_eq!(added[0].kind, BeatKind::Custom);
    assert!(
        studio
            .engine
            .committed_project()
            .find_clip(&studio.clip)
            .expect("clip")
            .markers
            .is_empty()
    );
    studio.with(cx, |ws, _, _| {
        assert!(ws.selected_markers.contains(&added[0].id));
    });

    studio.show(WorkspaceTab::Edit, cx);
    let a1_marker_pt = studio.with(cx, |ws, _, _| {
        let project = ws.engine.project();
        let bgm_id = vel_engine::edit_ops::bgm_track(&project)
            .expect("A1")
            .id
            .clone();
        let row = ws
            .lane_rows()
            .into_iter()
            .find(|r| r.track_id == bgm_id)
            .expect("A1 row");
        let area = ws.areas.timeline.get();
        point(
            area.left() + px(ws.view.x_of(SECOND)),
            px(ws.rows_origin_y() + row.top + 8.0),
        )
    });
    let hit = studio.with(cx, |ws, _, _| ws.marker_at(a1_marker_pt));
    assert_eq!(
        hit.as_ref(),
        Some(&added[0].id),
        "music marker placed in Beat Sync must live on the single A1 music layer in Edit"
    );
    let ruler_pt = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        point(
            area.left() + px(ws.view.x_of(SECOND)),
            area.top() + px(crate::gestures::RULER_HEIGHT - 4.0),
        )
    });
    assert_eq!(
        studio.with(cx, |ws, _, _| ws.marker_at(ruler_pt)),
        None,
        "music marker must not clutter the global ruler in Edit"
    );
}

#[gpui_kit::test]
fn cuts_snap_to_visible_beats_only(cx: &mut TestAppContext) {
    let studio = open(cx);
    for at_us in [SECOND, 2 * SECOND, 3 * SECOND] {
        studio.with(cx, |ws, _, cx| ws.go_to(at_us, cx));
        studio.press("secondary-k", cx);
    }
    mark(
        &studio,
        &[
            (SECOND + 60_000, BeatKind::Kick),
            (2 * SECOND - 60_000, BeatKind::Snare),
            (3 * SECOND + 50_000, BeatKind::Drop),
        ],
    );
    let starts = |studio: &Studio| -> Vec<u64> {
        studio
            .cuts()
            .iter()
            .map(|clip| clip.timeline_start_us)
            .collect()
    };
    let before = studio.cuts();
    studio.click("filter-Drop", cx);
    studio.click("snap-clips", cx);
    assert_eq!(
        starts(&studio),
        [0, SECOND + 60_000, 2 * SECOND, 3 * SECOND]
    );
    studio.with(cx, |ws, _, _| {
        let toast = ws.toasts.last().expect("toast");
        assert_eq!(toast.detail, "1 cut moved");
    });
    studio.press("secondary-z", cx);
    assert_eq!(studio.cuts(), before);

    studio.click("filter-Drop", cx);
    studio.click("snap-clips", cx);
    assert_eq!(
        starts(&studio),
        [0, SECOND + 60_000, 2 * SECOND, 3 * SECOND + 50_000]
    );
}

#[gpui_kit::test]
fn impact_sounds_are_placed_on_the_chosen_hits(cx: &mut TestAppContext) {
    let studio = open(cx);
    mark(
        &studio,
        &[
            (SECOND, BeatKind::Kick),
            (2 * SECOND, BeatKind::Drop),
            (3 * SECOND, BeatKind::Kill),
        ],
    );
    studio.with(cx, |ws, _, _| {
        ws.selected_asset = Some(studio.impact.clone())
    });
    studio.click("align-sfx", cx);
    let sounds = studio.clips_on(sfx_track);
    assert_eq!(sounds.len(), 1);
    let peak_us = sounds[0].timeline_start_us + 100_000;
    assert!(peak_us.abs_diff(3 * SECOND) < 30_000, "{sounds:?}");

    let drop = markers(&studio)[1].id.clone();
    studio.click(SharedString::from(format!("marker-{drop}")), cx);
    studio.click("align-sfx", cx);
    let sounds = studio.clips_on(sfx_track);
    assert!(
        sounds
            .iter()
            .any(|clip| (clip.timeline_start_us + 100_000).abs_diff(2 * SECOND) < 30_000),
        "{sounds:?}"
    );
}

#[gpui_kit::test]
fn bindings_and_snap_choices_reach_the_project(cx: &mut TestAppContext) {
    let studio = open(cx);
    let before = sync(&studio).fx_bindings;
    assert_eq!(before.len(), 3);
    for index in 0..3usize {
        studio.click(("binding", index), cx);
        studio.type_into(("binding-gain", index), "2.25", cx);
    }
    let after = sync(&studio).fx_bindings;
    for (old, new) in before.iter().zip(&after) {
        assert_ne!(old.enabled, new.enabled);
        assert_eq!(new.gain, 2.25);
    }
    studio.click(("binding-kind", 0usize), cx);
    studio.choose("Drop", cx);
    assert_eq!(sync(&studio).fx_bindings[0].marker_kind, BeatKind::Drop);
    studio.click("bindings-reset", cx);
    assert_eq!(
        sync(&studio).fx_bindings,
        BeatSyncSettings::default().fx_bindings
    );

    for (name, mode) in [
        ("Beat", SnapMode::Beat),
        ("Frame", SnapMode::Frame),
        ("Off", SnapMode::Off),
    ] {
        studio.click("snap-select", cx);
        studio.choose(name, cx);
        studio.with(cx, |ws, _, _| assert_eq!(ws.snap, mode));
    }
}

#[gpui_kit::test]
fn selective_marker_deletion_removes_only_chosen_kinds_and_clips(cx: &mut TestAppContext) {
    let studio = open(cx);
    mark(
        &studio,
        &[
            (SECOND / 2, BeatKind::Kick),
            (SECOND, BeatKind::Kick),
            (2 * SECOND, BeatKind::Drop),
            (3 * SECOND, BeatKind::Custom),
        ],
    );
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    let clip_a = studio.cuts()[0].id.clone();
    let clip_b = studio.cuts()[1].id.clone();
    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&clip_a), SECOND)
        .expect("clip a marker");
    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&clip_b), 2 * SECOND + 500_000)
        .expect("clip b marker");

    let kick_id = markers(&studio)[0].id.clone();
    let kick_row = SharedString::from(format!("marker-{kick_id}"));
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestWindowExt as _;
        window.right_click(kick_row, cx);
    });
    studio.choose("Delete All Kick Markers", cx);
    let after_kick_wipe = markers(&studio);
    assert_eq!(after_kick_wipe.len(), 2);
    assert!(after_kick_wipe.iter().all(|m| m.kind != BeatKind::Kick));
    assert!(after_kick_wipe.iter().any(|m| m.kind == BeatKind::Drop));
    assert!(after_kick_wipe.iter().any(|m| m.kind == BeatKind::Custom));

    studio.press("secondary-z", cx);
    assert_eq!(markers(&studio).len(), 4);

    studio.click("clear-markers-modal", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.modal, Some(crate::state::Modal::ClearMarkers));
    });
    studio.click("clear-kind-Music", cx);
    studio.click(SharedString::from(format!("clear-clip-{clip_b}")), cx);
    studio.click("confirm-clear-markers", cx);

    studio.with(cx, |ws, _, _| assert_eq!(ws.modal, None));
    let remaining_global = markers(&studio);
    assert_eq!(
        remaining_global.len(),
        1,
        "only unchecked Music marker must survive: {remaining_global:?}"
    );
    assert_eq!(remaining_global[0].kind, BeatKind::Custom);
    let proj = studio.engine.committed_project();
    assert!(proj.find_clip(&clip_a).unwrap().markers.is_empty());
    assert_eq!(proj.find_clip(&clip_b).unwrap().markers.len(), 1);

    studio.press("secondary-z", cx);
    assert_eq!(markers(&studio).len(), 4);
    assert_eq!(
        studio
            .engine
            .committed_project()
            .find_clip(&clip_a)
            .unwrap()
            .markers
            .len(),
        1
    );
}
