use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{Modifiers, TestAppContext, point, px};
use vel_engine::edit_ops::{bgm_track, primary_video_track, sfx_track};
use vel_schema::{ClipParam, PlaybackState, TrackKind, TransitionKind};

use super::{SECOND, Studio, right_of};
use crate::state::{BrowserTab, Tool};

const FRAME_US: u64 = 16_667;

#[gpui_kit::test]
fn cutting_and_deleting_from_the_keyboard(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.press("secondary-k", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-b", cx);
    let cuts = studio.cuts();
    let starts: Vec<_> = cuts.iter().map(|clip| clip.timeline_start_us).collect();
    assert_eq!(starts, [0, SECOND, 2 * SECOND]);
    assert_eq!(cuts[1].source_in_us, SECOND);

    studio.select(&cuts[1].id, cx);
    studio.press("shift-backspace", cx);
    assert_eq!(
        studio
            .cuts()
            .iter()
            .map(|clip| clip.timeline_start_us)
            .collect::<Vec<_>>(),
        [0, SECOND]
    );
    studio.press("secondary-z", cx);
    assert_eq!(studio.cuts(), cuts);

    studio.select(&cuts[1].id, cx);
    studio.press("backspace", cx);
    assert_eq!(
        studio
            .cuts()
            .iter()
            .map(|clip| clip.timeline_start_us)
            .collect::<Vec<_>>(),
        [0, 2 * SECOND]
    );
    for _ in 0..3 {
        studio.press("secondary-z", cx);
    }
    assert_eq!(studio.cuts().len(), 1);
    for _ in 0..3 {
        studio.press("secondary-shift-z", cx);
    }
    assert_eq!(studio.cuts().len(), 2);
}

#[gpui_kit::test]
fn the_razor_splits_where_it_is_clicked(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.press("c", cx);
    let middle = studio.spot(&studio.clip, 0.5, cx);
    studio.drag(middle, &[], cx, |_| {});
    let cuts = studio.cuts();
    assert_eq!(cuts.len(), 2);
    assert!(cuts[1].timeline_start_us.abs_diff(2 * SECOND) <= 2 * FRAME_US);
    assert_eq!(cuts[0].end_us(), cuts[1].timeline_start_us);
}

#[gpui_kit::test]
fn edges_trim_and_the_ripple_tool_pulls_the_rest_along(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    studio.press("s", cx);
    let [left, right] = [0, 1].map(|index| studio.cuts()[index].id.clone());

    let edge = studio.spot(&right, 1.0, cx) - point(px(2.0), px(0.0));
    studio.drag(
        edge,
        &[(right_of(edge, -60.0), Modifiers::default())],
        cx,
        |_| {},
    );
    let trimmed = studio.cuts();
    assert!(trimmed[1].duration_us < 2 * SECOND - 10 * FRAME_US);
    assert_eq!(trimmed[1].timeline_start_us, 2 * SECOND);

    studio.press("b", cx);
    let edge = studio.spot(&left, 1.0, cx) - point(px(2.0), px(0.0));
    studio.drag(
        edge,
        &[(right_of(edge, -60.0), Modifiers::default())],
        cx,
        |_| {},
    );
    let rippled = studio.cuts();
    assert!(rippled[0].duration_us < 2 * SECOND - 10 * FRAME_US);
    assert_eq!(rippled[0].end_us(), rippled[1].timeline_start_us);
    assert_eq!(rippled[1].duration_us, trimmed[1].duration_us);
    studio.press("secondary-z", cx);
    assert_eq!(studio.cuts(), trimmed);
}

#[gpui_kit::test]
fn slip_moves_only_the_source_window(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    for (at_us, is_start) in [(SECOND, true), (2 * SECOND, false)] {
        studio.with(cx, |ws, _, cx| ws.go_to(at_us, cx));
        studio.press(if is_start { "q" } else { "w" }, cx);
    }
    let before = studio.cuts()[0].clone();
    assert!(before.source_in_us > 0);
    studio.press("y", cx);
    let grab = studio.spot(&before.id, 0.5, cx);
    studio.drag(
        grab,
        &[(right_of(grab, 40.0), Modifiers::default())],
        cx,
        |_| {},
    );
    let after = studio.cuts()[0].clone();
    assert_ne!(after.source_in_us, before.source_in_us);
    assert_eq!(after.timeline_start_us, before.timeline_start_us);
    assert_eq!(after.duration_us, before.duration_us);
}

#[gpui_kit::test]
fn dragging_a_clip_snaps_and_can_change_tracks(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    let right = studio.cuts()[1].id.clone();
    studio.with(cx, |ws, _, cx| {
        ws.go_to(3 * SECOND, cx);
        ws.zoom_timeline(0.5, cx);
    });
    let grab = studio.spot(&right, 0.5, cx);
    let dx = studio.with(cx, |ws, _, _| ws.view.width_of(SECOND)) + 3.0;
    studio.drag(
        grab,
        &[(right_of(grab, dx), Modifiers::default())],
        cx,
        |_| {},
    );
    assert_eq!(studio.cuts()[1].timeline_start_us, 3 * SECOND);

    let grab = studio.spot(&right, 0.5, cx);
    studio.drag(
        grab,
        &[(grab - point(px(0.0), px(60.0)), Modifiers::default())],
        cx,
        |_| {},
    );
    assert_eq!(studio.cuts().len(), 1);
    let project = studio.engine.committed_project();
    let upper = project
        .tracks
        .iter()
        .find(|track| track.clips.iter().any(|clip| clip.id == right))
        .expect("moved clip");
    assert_eq!(upper.kind, TrackKind::Video);
    assert_ne!(
        Some(&upper.id),
        primary_video_track(&project).map(|track| &track.id)
    );
}

#[gpui_kit::test]
fn properties_edit_transform_crop_audio_and_timing(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.select(&studio.clip, cx);
    for (field, text) in [
        ("param-PositionX", "1060"),
        ("param-PositionY", "440"),
        ("param-Scale", "80"),
        ("param-Rotation", "15"),
        ("param-Opacity", "55"),
        ("param-CropLeft", "10"),
        ("param-CropBottom", "25"),
        ("param-VolumeDb", "-6"),
        ("param-FadeIn", "0.5"),
        ("param-FadeOut", "99"),
    ] {
        studio.type_into(field, text, cx);
    }
    let clip = studio.clip();
    let read = |params: &[ClipParam]| -> Vec<f32> {
        params.iter().map(|param| clip.base_param(*param)).collect()
    };
    assert_eq!(
        read(&[
            ClipParam::PositionX,
            ClipParam::PositionY,
            ClipParam::Scale,
            ClipParam::Rotation,
            ClipParam::Opacity,
            ClipParam::CropLeft,
            ClipParam::CropBottom,
            ClipParam::VolumeDb,
            ClipParam::FadeIn,
        ]),
        [100.0, -100.0, 80.0, 15.0, 55.0, 10.0, 25.0, -6.0, 0.5]
    );
    assert!(clip.adjust.fade_out_us.abs_diff(clip.duration_us) <= 10_000);
    let had_pitch_lock = clip.velocity.preserve_audio_pitch;
    studio.click("pitch-lock", cx);
    assert_eq!(studio.clip().velocity.preserve_audio_pitch, !had_pitch_lock);

    studio.click("transform-reset", cx);
    let reset = studio.clip();
    assert_eq!(reset.base_param(ClipParam::Scale), 100.0);
    assert_eq!(reset.base_param(ClipParam::PositionX), 0.0);
    assert_eq!(reset.base_param(ClipParam::CropLeft), 10.0);

    studio.type_into("clip-speed", "200", cx);
    assert!(studio.clip().duration_us.abs_diff(2 * SECOND) <= FRAME_US);
    studio.click("transform", cx);
    studio.drive(cx, |window, _| {
        assert!(window.try_find("param-Scale").is_none())
    });
}

#[gpui_kit::test]
fn track_buttons_reach_the_project(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    for id in ["mute-A1", "solo-A2", "eye-V1", "lock-V1"] {
        studio.click(id, cx);
    }
    let project = studio.engine.committed_project();
    let video = primary_video_track(&project).expect("V1");
    assert!(video.muted && video.locked);
    assert!(bgm_track(&project).expect("A1").audio_muted);
    assert!(sfx_track(&project).expect("A2").solo);
    studio.drive(cx, |window, _| {
        assert_eq!(window.find("lock-V1").selected(), Some(true));
    });

    let grab = studio.spot(&studio.clip, 0.5, cx);
    studio.drive(cx, |window, cx| {
        window.pointer_move(grab, None, cx);
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.cursor, gpui_kit::CursorStyle::OperationNotAllowed);
    });
    studio.drag(
        grab,
        &[(right_of(grab, 80.0), Modifiers::default())],
        cx,
        |_| {},
    );
    assert_eq!(studio.clip().timeline_start_us, 0);

    let count = project.tracks.len();
    for id in ["Add Video Track", "Add Audio Track", "Add FX Track"] {
        studio.click(id, cx);
    }
    assert_eq!(studio.engine.committed_project().tracks.len(), count + 3);
}

#[gpui_kit::test]
fn media_can_be_dragged_from_the_bin_onto_a_track(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let row = gpui_kit::SharedString::from(format!("asset-{}", studio.impact));
    let from = studio.drive(cx, |window, _| window.find(row).bounds().center());
    let to = studio.with(cx, |ws, _, _| {
        let project = ws.engine.project();
        let area = ws.areas.timeline.get();
        let row = lane_row(ws, sfx_track(&project).expect("A2").id.clone());
        point(
            area.left() + px(ws.view.x_of(SECOND)),
            px(ws.rows_origin_y() + row),
        )
    });
    studio.drag(
        from,
        &[
            (right_of(from, 12.0), Modifiers::default()),
            (to, Modifiers::default()),
            (to, Modifiers::default()),
        ],
        cx,
        |_| {},
    );
    let sounds = studio.clips_on(sfx_track);
    assert_eq!(sounds.len(), 1);
    assert!(
        sounds[0].timeline_start_us.abs_diff(SECOND) < 200_000,
        "{sounds:?}"
    );
}

fn lane_row(ws: &crate::state::StudioWorkspace, track_id: String) -> f32 {
    crate::state::lane_rows(&ws.engine.project(), ws.workspace)
        .into_iter()
        .find(|row| row.track_id == track_id)
        .map(|row| row.top + row.height / 2.0)
        .expect("lane")
}

#[gpui_kit::test]
fn the_source_monitor_marks_a_range_and_inserts_it(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let row = gpui_kit::SharedString::from(format!("asset-{}", studio.video));
    studio.drive(cx, |window, cx| window.double_click(row, cx));
    studio.with(cx, |ws, _, cx| {
        assert!(ws.is_source_open());
        ws.go_to(SECOND, cx);
    });
    studio.press("i", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(3 * SECOND, cx));
    studio.press("o", cx);
    studio.with(cx, |ws, _, cx| ws.insert_source(cx));
    let original = studio.cuts();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].source_in_us, 0);
    let inserted_id = studio.with(cx, |ws, _, _| {
        ws.selected_clips
            .first()
            .cloned()
            .expect("selected inserted clip")
    });
    let project = studio.engine.committed_project();
    let inserted = project.find_clip(&inserted_id).expect("inserted clip");
    assert_eq!(inserted.source_in_us, SECOND);
    assert!(
        inserted.duration_us.abs_diff(2 * SECOND) <= 2 * FRAME_US,
        "{inserted:?}"
    );
}

#[gpui_kit::test]
fn transitions_and_presets_apply_to_the_selected_clip(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    let right = studio.cuts()[1].id.clone();
    studio.with(cx, |ws, _, _| {
        ws.browser_tab = BrowserTab::Transitions;
        ws.select_clips(vec![right.clone()]);
    });
    studio.drive(cx, |window, cx| {
        window.double_click(TransitionKind::WhipPan.label(), cx);
    });
    let transition = studio.cuts()[1].adjust.transition_in;
    assert_eq!(
        transition.map(|transition| transition.kind),
        Some(TransitionKind::WhipPan)
    );

    studio.with(cx, |ws, _, _| ws.is_skimming = true);
    let from = studio.center(TransitionKind::GlitchCut.label(), cx);
    let cut = studio.spot(&right, 0.02, cx);
    let mid = point((from.x + cut.x) * 0.5, cut.y);
    studio.drag(
        from,
        &[(mid, Modifiers::default()), (cut, Modifiers::default())],
        cx,
        |engine| {
            assert!(
                engine.current_skim_us().is_none(),
                "dragging a transition must not trigger skimming"
            );
        },
    );
    assert!(studio.engine.current_skim_us().is_none());
    assert_eq!(
        studio.cuts()[1].adjust.transition_in.map(|t| t.kind),
        Some(TransitionKind::GlitchCut)
    );

    studio.with(cx, |ws, _, _| ws.browser_tab = BrowserTab::Project);
    studio.drive(cx, |window, cx| window.double_click("Slow Dip", cx));
    assert!(studio.cuts()[1].velocity.keyframes.len() >= 3);
}

#[gpui_kit::test]
fn transport_keys_drive_the_engine(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let state = |studio: &Studio| {
        (
            studio.engine.current_playback_state(),
            studio.engine.current_playback_rate(),
        )
    };
    studio.press("l", cx);
    assert_eq!(state(&studio), (PlaybackState::Playing, 1.0));
    studio.press("l", cx);
    assert_eq!(state(&studio), (PlaybackState::Playing, 2.0));
    studio.press("k", cx);
    assert_eq!(state(&studio).0, PlaybackState::Stopped);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("j", cx);
    assert_eq!(state(&studio), (PlaybackState::Playing, -1.0));
    studio.press("space", cx);
    assert_eq!(state(&studio).0, PlaybackState::Stopped);

    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    let start = studio.engine.current_time_us();
    studio.press("right", cx);
    assert_eq!(studio.engine.current_time_us(), start + FRAME_US);
    studio.press("shift-left", cx);
    assert!(
        studio
            .engine
            .current_time_us()
            .abs_diff(start - 9 * FRAME_US)
            < 10
    );
    studio.press("i", cx);
    studio.press("end", cx);
    studio.press("o", cx);
    studio.with(cx, |ws, _, _| {
        let range = ws.marked_range().expect("marked range");
        assert!(range.end_us > range.start_us && range.start_us > 0);
    });
    studio.press("alt-x", cx);
    studio.press("home", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.marked_range(), None));
    assert_eq!(studio.engine.current_time_us(), 0);
    for (key, tool) in [
        ("a", Tool::TrackSelectForward),
        ("shift-a", Tool::TrackSelectBackward),
        ("c", Tool::Razor),
        ("b", Tool::Ripple),
        ("y", Tool::Slip),
        ("h", Tool::Hand),
        ("z", Tool::Zoom),
        ("v", Tool::Select),
    ] {
        studio.press(key, cx);
        studio.with(cx, |ws, _, _| assert_eq!(ws.tool, tool));
    }
}

#[gpui_kit::test]
fn snap_guide_engages_during_snapped_drag_and_clears_on_release(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    let right = studio.cuts()[1].id.clone();
    studio.with(cx, |ws, _, cx| {
        ws.go_to(3 * SECOND, cx);
        ws.zoom_timeline(0.5, cx);
    });
    let grab = studio.spot(&right, 0.5, cx);
    let dx = studio.with(cx, |ws, _, _| ws.view.width_of(SECOND)) + 2.0;
    let target = right_of(grab, dx);

    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(grab, None, cx);
        window.render_frame(cx);
        window.pointer_down(grab, gpui_kit::MouseButton::Left, cx);
        window.render_frame(cx);
        window.pointer_move(target, Some(gpui_kit::MouseButton::Left), cx);
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.snap_line_us, Some(3 * SECOND));
    });
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_up(target, gpui_kit::MouseButton::Left, cx);
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.snap_line_us, None);
    });
}

#[gpui_kit::test]
fn zoom_buttons_and_keys_zoom_in_and_out(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let pps =
        |studio: &Studio, cx: &mut TestAppContext| studio.with(cx, |ws, _, _| ws.view.px_per_sec);
    let initial = pps(&studio, cx);

    studio.click("zoom-out", cx);
    let after_minus_btn = pps(&studio, cx);
    assert!(after_minus_btn < initial, "{after_minus_btn} < {initial}");

    studio.click("zoom-in", cx);
    let after_plus_btn = pps(&studio, cx);
    assert!(
        after_plus_btn > after_minus_btn,
        "{after_plus_btn} > {after_minus_btn}"
    );

    studio.press("-", cx);
    let after_minus_key = pps(&studio, cx);
    assert!(after_minus_key < after_plus_btn);

    studio.press("shift-=", cx);
    let after_plus_key = pps(&studio, cx);
    assert!(after_plus_key > after_minus_key);

    studio.press("secondary--", cx);
    let after_cmd_minus = pps(&studio, cx);
    assert!(after_cmd_minus < after_plus_key);

    studio.press("secondary-=", cx);
    let after_cmd_plus = pps(&studio, cx);
    assert!(after_cmd_plus > after_cmd_minus);
}

#[gpui_kit::test]
fn linked_video_audio_volume_line_and_group_ungroup_workflow(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let video_id = studio.video.clone();
    studio.with(cx, |ws, _, cx| {
        ws.place_asset(&video_id, None, 5 * SECOND, None, cx);
    });

    let project = studio.engine.committed_project();
    let placed_video = primary_video_track(&project)
        .expect("V1")
        .clips
        .iter()
        .find(|clip| clip.timeline_start_us == 5 * SECOND)
        .expect("placed video")
        .id
        .clone();
    let linked_audio = vel_engine::edit_ops::linked_audio_id(&placed_video);
    assert!(
        project.find_clip(&linked_audio).is_some(),
        "video placement should auto-create linked audio clip like Premiere Pro"
    );
    studio.with(cx, |ws, _, _| {
        assert!(ws.is_clip_selected(&placed_video));
        assert!(ws.is_clip_selected(&linked_audio));
    });

    let vol_point = studio.with(cx, |ws, _, _| {
        let project = ws.engine.project();
        let row = crate::state::lane_rows(&project, ws.workspace)
            .into_iter()
            .find(|row| {
                project.tracks[row.track_index]
                    .clips
                    .iter()
                    .any(|clip| clip.id == linked_audio)
            })
            .expect("audio row");
        let clip = project.find_clip(&linked_audio).expect("audio clip");
        let top = ws.rows_origin_y() + row.top + 1.0;
        let bottom = ws.rows_origin_y() + row.bottom() - 1.0;
        let (vt, vb) = crate::panels::timeline_scene::volume_band_for_clip(
            &project, &row, clip, top, bottom, true,
        )
        .expect("volume band");
        let y = crate::panels::timeline_scene::volume_y(clip.volume_db, vt, vb);
        let x = f32::from(ws.areas.timeline.get().left())
            + ws.view.x_of(clip.timeline_start_us + clip.duration_us / 2);
        point(px(x), px(y))
    });
    studio.drag(
        vol_point,
        &[(vol_point + point(px(0.0), px(12.0)), Modifiers::default())],
        cx,
        |_| {},
    );
    let lowered = studio
        .engine
        .committed_project()
        .find_clip(&linked_audio)
        .expect("audio clip")
        .volume_db;
    assert!(
        lowered < -5.0,
        "expected dragging volume line down to lower dB, got {lowered}"
    );

    studio.press("secondary-shift-g", cx);
    let unlinked_project = studio.engine.committed_project();
    assert!(unlinked_project.find_clip(&linked_audio).is_none());
    assert!(
        unlinked_project
            .find_clip(&placed_video)
            .expect("video")
            .audio_muted
    );
    let detached_audio = unlinked_project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio)
        .flat_map(|track| &track.clips)
        .find(|clip| clip.timeline_start_us == 5 * SECOND)
        .expect("detached audio clip")
        .id
        .clone();

    studio.with(cx, |ws, _, _| {
        ws.select_clips(vec![placed_video.clone(), detached_audio.clone()]);
    });
    studio.press("secondary-g", cx);
    let grouped_project = studio.engine.committed_project();
    let v_gid = grouped_project
        .find_clip(&placed_video)
        .expect("video")
        .adjust
        .group_id
        .clone();
    let a_gid = grouped_project
        .find_clip(&detached_audio)
        .expect("audio")
        .adjust
        .group_id
        .clone();
    assert!(
        v_gid.is_some() && v_gid == a_gid,
        "expected shared group_id"
    );

    studio
        .engine
        .edit_timeline("Move Grouped", true, false, |timeline| {
            timeline.move_clips(std::slice::from_ref(&placed_video), SECOND as i64, 0);
        })
        .expect("move grouped");
    let moved_project = studio.engine.committed_project();
    assert_eq!(
        moved_project
            .find_clip(&detached_audio)
            .expect("grouped audio")
            .timeline_start_us,
        6 * SECOND
    );

    studio.with(cx, |ws, _, _| ws.select_clips(vec![placed_video.clone()]));
    studio.press("secondary-shift-g", cx);
    let ungrouped_project = studio.engine.committed_project();
    assert_eq!(
        ungrouped_project
            .find_clip(&placed_video)
            .expect("video")
            .adjust
            .group_id,
        None
    );
    assert_eq!(
        ungrouped_project
            .find_clip(&detached_audio)
            .expect("audio")
            .adjust
            .group_id,
        None
    );
}

#[gpui_kit::test]
fn youtube_import_blocks_duplicate_triggers_and_closes_modal_on_finish(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, window, cx| {
        ws.open_modal(crate::state::Modal::YoutubeBgm, window, cx);
        ws.youtube_url.update(cx, |input, cx| {
            input.set_value("https://www.youtube.com/watch?v=dQw4w9WgXcQ", window, cx);
        });
        ws.youtube_info = Some(vel_schema::YoutubeTrackInfoDto {
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            video_id: "dQw4w9WgXcQ".to_string(),
            title: "Test Track".to_string(),
            channel: "Channel".to_string(),
            duration_secs: 60,
            thumbnail_url: None,
        });
        ws.engine
            .state
            .youtube_active
            .store(true, std::sync::atomic::Ordering::Release);
        ws.youtube_status = Some((true, 20.0, "Downloading".to_string()));
    });

    studio.drive(cx, |window, _| {
        assert!(window.try_find("import-youtube").is_none());
        assert!(window.try_find("stop-youtube").is_some());
    });
    assert!(!studio.engine.import_youtube_bgm_async(
        "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
        None,
        None,
    ));

    studio
        .engine
        .state
        .events
        .emit(vel_engine::EngineEvent::YoutubeStatus {
            active: false,
            percent: 100.0,
            detail: "Imported test.wav".to_string(),
        });
    studio.drive(cx, |window, cx| window.render_frame(cx));
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.modal, None);
        assert!(ws.youtube_status.is_none());
        assert!(ws.youtube_info.is_none());
    });
}

#[gpui_kit::test]
fn skimming_works_on_timeline_speed_graph_and_starts_playback_at_skimmer(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, _| assert!(ws.is_skimming));
    studio.click("skimming", cx);
    studio.with(cx, |ws, _, _| assert!(!ws.is_skimming));
    studio.press("shift-s", cx);
    studio.with(cx, |ws, _, _| assert!(ws.is_skimming));

    let hover_pt = studio.spot(&studio.clip, 0.5, cx);
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(hover_pt, None, cx);
        window.render_frame(cx);
    });
    let skimmed = studio
        .engine
        .current_skim_us()
        .expect("timeline skim active");
    assert!(skimmed.abs_diff(2 * SECOND) < 250_000, "{skimmed}");

    studio.with(cx, |ws, _, _| ws.view.px_per_sec = 600.0);
    let fps = studio.engine.project().meta.fps;
    let base_us = fps.frames_to_us(30);
    let step_us = fps.frames_to_us(31);
    let (pt0, pt_same, pt1) = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let y = area.top() + px(crate::gestures::RULER_HEIGHT + 24.0);
        let x0 = area.left() + px(ws.view.x_of(base_us));
        let x_same = x0 + px(1.0);
        let x1 = area.left() + px(ws.view.x_of(step_us));
        (point(x0, y), point(x_same, y), point(x1, y))
    });
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(pt0, None, cx);
        window.render_frame(cx);
    });
    assert_eq!(studio.engine.current_skim_us(), Some(base_us));
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(pt_same, None, cx);
        window.render_frame(cx);
    });
    assert_eq!(studio.engine.current_skim_us(), Some(base_us));
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(pt1, None, cx);
        window.render_frame(cx);
    });
    assert_eq!(studio.engine.current_skim_us(), Some(step_us));
    let skimmed = step_us;

    studio.press("space", cx);
    assert_eq!(
        studio.engine.current_playback_state(),
        PlaybackState::Playing
    );
    assert!(
        studio.engine.current_time_us().abs_diff(skimmed) < 250_000,
        "playback should start from skimmer position"
    );
    studio.press("space", cx);

    studio.show(crate::state::WorkspaceTab::Velocity, cx);
    studio.select(&studio.clip, cx);
    let graph_pt = studio.with(cx, |ws, _, _| {
        let scale = ws.graph_scale();
        point(
            px(scale.left + ws.view.x_of(SECOND)),
            px((scale.top + scale.bottom) * 0.5),
        )
    });
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(graph_pt, None, cx);
        window.render_frame(cx);
    });
    let graph_skim = studio
        .engine
        .current_skim_us()
        .expect("speed graph skim active");
    assert!(graph_skim.abs_diff(SECOND) < 250_000, "{graph_skim}");
    studio.press("space", cx);
    assert!(studio.engine.current_time_us().abs_diff(graph_skim) < 250_000);
    studio.press("space", cx);
}

#[gpui_kit::test]
fn shift_scrub_snaps_rock_solid_to_markers_without_jitter(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let marker_us = 2 * SECOND;
    let clip_marker_us = 3 * SECOND;
    studio
        .engine
        .edit_beats("Clear", false, |beats| beats.markers.clear())
        .expect("clear markers");
    studio
        .engine
        .add_beat_marker(marker_us, vel_schema::BeatKind::Drop)
        .expect("add drop marker");
    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&studio.clip), clip_marker_us)
        .expect("add clip marker");
    studio.with(cx, |ws, _, cx| {
        ws.set_snap(crate::state::SnapMode::Off, cx);
    });

    let ruler_point = |target_us: u64, dx_px: f32, cx: &mut TestAppContext| {
        studio.with(cx, |ws, _, _| {
            let area = ws.areas.timeline.get();
            point(
                area.left() + px(ws.view.x_of(target_us) + dx_px),
                area.top() + px(10.0),
            )
        })
    };
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    for target_us in [marker_us, clip_marker_us] {
        let start = ruler_point(target_us, -30.0, cx);
        let path: Vec<_> = [-9.0, -6.0, -3.0, -1.0, 0.0, 2.0, 5.0, 8.0]
            .into_iter()
            .map(|dx| (ruler_point(target_us, dx, cx), shift))
            .collect();
        let mut observed = Vec::new();
        studio.drag(start, &path, cx, |engine| {
            observed.push(engine.current_time_us());
        });
        assert!(
            observed.iter().all(|&t| t == target_us),
            "Shift+Scrub should lock steadily to marker {target_us} without oscillation: {observed:?}"
        );
    }

    studio.with(cx, |ws, _, _| ws.view.px_per_sec = 100.0);
    let near_marker = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        point(
            area.left() + px(ws.view.x_of(marker_us) + 5.0),
            area.top() + px(crate::gestures::RULER_HEIGHT + 24.0),
        )
    });
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(near_marker, None, cx);
        window.render_frame(cx);
    });
    assert_eq!(studio.engine.current_skim_us(), Some(marker_us));

    studio.click("pointer-snap", cx);
    studio.with(cx, |ws, _, _| assert!(!ws.pointer_snap));
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(near_marker, None, cx);
        window.render_frame(cx);
    });
    let free_skim = studio.engine.current_skim_us().expect("free skim");
    assert_ne!(
        free_skim, marker_us,
        "pointer-snap off must stop skimmer from sticking to markers or layers"
    );

    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.change_modifiers(shift, cx);
        window.pointer_move(near_marker, None, cx);
        window.render_frame(cx);
        window.change_modifiers(Modifiers::default(), cx);
    });
    assert_eq!(
        studio.engine.current_skim_us(),
        Some(marker_us),
        "Shift must re-enable magnetic snap even while pointer-snap toggle is off"
    );

    let start_off = ruler_point(marker_us, -30.0, cx);
    let path_off: Vec<_> = [-6.0, -2.0, 2.0, 6.0]
        .into_iter()
        .map(|dx| (ruler_point(marker_us, dx, cx), shift))
        .collect();
    let mut off_observed = Vec::new();
    studio.drag(start_off, &path_off, cx, |engine| {
        off_observed.push(engine.current_time_us());
    });
    assert!(
        off_observed.iter().all(|&t| t == marker_us),
        "Shift+Scrub must still snap to marker when pointer-snap is off: {off_observed:?}"
    );

    studio.click("pointer-snap", cx);
    studio.with(cx, |ws, _, _| assert!(ws.pointer_snap));
}

#[gpui_kit::test]
fn layer_markers_on_selected_clips_and_global_marker_when_none_selected(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio
        .engine
        .edit_beats("Clear", false, |beats| beats.markers.clear())
        .expect("clear markers");
    let audio_id = studio
        .engine
        .place_asset(&studio.impact, None, SECOND, None)
        .expect("place audio clip");

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(Vec::new());
        ws.go_to(500_000, cx);
    });
    studio.press("m", cx);
    let project = studio.engine.committed_project();
    assert_eq!(project.audio_sync.markers.len(), 1);
    assert_eq!(project.audio_sync.markers[0].time_us, 500_000);
    assert!(
        project
            .find_clip(&studio.clip)
            .expect("video")
            .markers
            .is_empty()
    );
    assert!(
        project
            .find_clip(&audio_id)
            .expect("audio")
            .markers
            .is_empty()
    );

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone()]);
        ws.go_to(1_500_000, cx);
    });
    studio.press("m", cx);
    let project = studio.engine.committed_project();
    assert_eq!(project.audio_sync.markers.len(), 1);
    let video_markers = &project.find_clip(&studio.clip).expect("video").markers;
    assert_eq!(video_markers.len(), 1);
    assert_eq!(video_markers[0].local_time_us, 1_500_000);
    assert!(
        project
            .find_clip(&audio_id)
            .expect("audio")
            .markers
            .is_empty()
    );

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![audio_id.clone()]);
        ws.go_to(1_200_000, cx);
    });
    studio.press("m", cx);
    let project = studio.engine.committed_project();
    assert_eq!(project.audio_sync.markers.len(), 1);
    let audio_markers = &project.find_clip(&audio_id).expect("audio").markers;
    assert_eq!(audio_markers.len(), 1);
    assert_eq!(audio_markers[0].local_time_us, 200_000);

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone(), audio_id.clone()]);
        ws.go_to(1_300_000, cx);
    });
    let seq_before = studio.engine.committed_project().last_seq;
    studio.press("m", cx);
    let project = studio.engine.committed_project();
    assert_eq!(project.last_seq, seq_before + 1);
    assert_eq!(
        project
            .find_clip(&studio.clip)
            .expect("video")
            .markers
            .len(),
        2
    );
    assert_eq!(
        project.find_clip(&audio_id).expect("audio").markers.len(),
        2
    );

    studio.with(cx, |ws, _, cx| ws.go_to(0, cx));
    studio.press("shift-m", cx);
    assert_eq!(studio.engine.current_time_us(), 500_000);
    studio.press("shift-m", cx);
    assert_eq!(studio.engine.current_time_us(), 1_200_000);
    studio.press("shift-m", cx);
    assert_eq!(studio.engine.current_time_us(), 1_300_000);
    studio.press("shift-m", cx);
    assert_eq!(studio.engine.current_time_us(), 1_500_000);

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone()]);
        ws.go_to(1_500_000, cx);
    });
    studio.press("alt-m", cx);
    let project = studio.engine.committed_project();
    assert_eq!(
        project
            .find_clip(&studio.clip)
            .expect("video")
            .markers
            .len(),
        1
    );
    assert_eq!(project.audio_sync.markers.len(), 1);

    let empty_spot = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        point(area.right() - px(24.0), area.bottom() - px(24.0))
    });
    studio.drive(cx, |window, cx| {
        window.pointer_down(empty_spot, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(empty_spot, gpui_kit::MouseButton::Right, cx);
    });
    studio.choose("Clear All Markers", cx);
    let cleared = studio.engine.committed_project();
    assert!(cleared.audio_sync.markers.is_empty());
    assert!(
        cleared
            .find_clip(&studio.clip)
            .expect("video")
            .markers
            .is_empty()
    );
    assert!(
        cleared
            .find_clip(&audio_id)
            .expect("audio")
            .markers
            .is_empty()
    );

    studio.press("secondary-z", cx);
    let restored = studio.engine.committed_project();
    assert_eq!(restored.audio_sync.markers.len(), 1);
    assert_eq!(
        restored
            .find_clip(&studio.clip)
            .expect("video")
            .markers
            .len(),
        1
    );
}

#[gpui_kit::test]
fn opt_brackets_cleanly_trim_start_and_end_without_leftover_clips(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.select(&studio.clip, cx);
    let initial = studio.clip();
    let initial_dur = initial.duration_us;
    assert_eq!(initial.timeline_start_us, 0);
    assert!(initial_dur >= 4 * SECOND);

    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.press("alt-[", cx);
    assert_eq!(studio.cuts().len(), 1);
    let trimmed_start = studio.clip();
    assert_eq!(trimmed_start.timeline_start_us, SECOND);
    assert_eq!(trimmed_start.source_in_us, SECOND);
    assert_eq!(trimmed_start.duration_us, initial_dur - SECOND);

    studio.press("secondary-z", cx);
    assert_eq!(studio.clip().timeline_start_us, 0);
    assert_eq!(studio.clip().duration_us, initial_dur);

    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND + 500_000, cx));
    studio.press("alt-]", cx);
    assert_eq!(studio.cuts().len(), 1);
    let trimmed_end = studio.clip();
    assert_eq!(trimmed_end.timeline_start_us, 0);
    assert_eq!(trimmed_end.duration_us, 2 * SECOND + 500_000);

    studio.press("secondary-z", cx);
    assert_eq!(studio.clip().duration_us, initial_dur);
}

#[gpui_kit::test]
fn track_header_scroll_targeting_and_height_resize_and_reset(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    for _ in 0..6 {
        studio.with(cx, |ws, _, cx| ws.add_track(TrackKind::Video, cx));
    }
    let header_pt = studio.center("target-V8", cx);
    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::ScrollEvent {
                position: header_pt,
                delta: gpui_kit::ScrollDelta::Pixels(point(px(0.0), px(-80.0))),
                modifiers: Modifiers::default(),
                touch_phase: gpui_kit::TouchPhase::Moved,
                source: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    let scrolled = studio.with(cx, |ws, _, _| ws.scroll_y);
    assert!(
        scrolled > 0.0,
        "scrolling over track headers must scroll tracks vertically"
    );

    studio.with(cx, |ws, _, _| ws.scroll_y = 0.0);
    let v7_id = studio.with(cx, |ws, _, _| {
        ws.lane_rows()
            .into_iter()
            .find(|r| r.tag == "V7")
            .expect("V7 row")
            .track_id
    });
    studio.click("target-V7", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.target_video_track.as_ref(), Some(&v7_id));
        assert_eq!(ws.selected_track.as_ref(), Some(&v7_id));
    });
    let video_id = studio.video.clone();
    studio.with(cx, |ws, _, cx| ws.place_asset(&video_id, None, 0, None, cx));
    let on_v7 = studio
        .engine
        .committed_project()
        .tracks
        .iter()
        .find(|t| t.id == v7_id)
        .expect("V7")
        .clips
        .len();
    assert_eq!(
        on_v7, 1,
        "inserting with V7 targeted must place the clip on V7"
    );

    let v1_id = studio.with(cx, |ws, _, _| {
        ws.lane_rows()
            .into_iter()
            .find(|r| r.tag == "V1")
            .expect("V1 row")
            .track_id
    });
    studio.with(cx, |ws, _, _| ws.set_track_height(v1_id.clone(), 124.0));
    let resized_h = studio.with(cx, |ws, _, _| {
        ws.lane_rows()
            .into_iter()
            .find(|r| r.track_id == v1_id)
            .expect("V1")
            .height
    });
    assert!((resized_h - 124.0).abs() < 0.5, "{resized_h}");

    studio.with(cx, |ws, _, _| ws.reset_track_height(&v1_id));
    let reset_h = studio.with(cx, |ws, _, _| {
        ws.lane_rows()
            .into_iter()
            .find(|r| r.track_id == v1_id)
            .expect("V1")
            .height
    });
    assert!((reset_h - 72.0).abs() < 0.5, "{reset_h}");
}

#[gpui_kit::test]
fn modals_menus_and_toasts_block_click_through_and_scroll(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| {
        ws.select_clips(Vec::new());
        ws.go_to(SECOND, cx);
    });
    let clip_pt = studio.spot(&studio.clip, 0.5, cx);

    studio.with(cx, |ws, window, cx| {
        ws.open_modal(crate::state::Modal::Preferences, window, cx);
    });
    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(clip_pt, None, cx);
        window.pointer_down(clip_pt, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(clip_pt, gpui_kit::MouseButton::Right, cx);
        window.dispatch_event(
            gpui_kit::ScrollEvent {
                position: clip_pt,
                delta: gpui_kit::ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
                modifiers: Modifiers::default(),
                touch_phase: gpui_kit::TouchPhase::Moved,
                source: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.modal, Some(crate::state::Modal::Preferences));
        assert!(ws.menu.is_none());
        assert!(ws.selected_clips.is_empty());
        assert_eq!(ws.engine.current_skim_us(), None);
        assert_eq!(ws.engine.current_time_us(), SECOND);
    });
    studio.press("escape", cx);

    studio.with(cx, |ws, _, _| {
        ws.toast("Saved", "Blocking click-through check", false);
    });
    let toast_pt = studio.center(("toast", 0usize), cx);
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_down(toast_pt, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(toast_pt, gpui_kit::MouseButton::Left, cx);
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert!(ws.toasts.is_empty());
        assert!(ws.selected_clips.is_empty());
    });
}

#[gpui_kit::test]
fn multi_select_batch_insert_and_loading_spinner_hud(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let ids = vec![studio.video.clone(), studio.impact.clone()];
    studio.with(cx, |ws, _, _| {
        ws.select_single_asset(ids[0].clone());
        ws.toggle_asset_selection(ids[1].clone());
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.selected_assets.len(), 2);
        assert!(ws.is_asset_selected(&ids[0]));
        assert!(ws.is_asset_selected(&ids[1]));
    });
    studio.with(cx, |ws, _, cx| {
        ws.place_assets_batch(&ids, None, 5 * SECOND, cx);
    });
    assert_eq!(studio.cuts().len(), 2);

    studio
        .engine
        .state
        .events
        .emit(vel_engine::EngineEvent::IngestProgress(
            vel_schema::IngestProgressEvent::FileProgress {
                path: "frag_02.mp4".to_string(),
                completed_files: 2,
                total_files: 5,
                progress: 0.4,
            },
        ));
    studio.drive(cx, |window, cx| window.render_frame(cx));
    studio.with(cx, |ws, _, _| {
        let hud = ws.ingest_progress.as_ref().expect("loading hud state");
        assert_eq!((hud.completed, hud.total), (2, 5));
        assert_eq!(hud.current_name, "frag_02.mp4");
    });
    studio
        .engine
        .state
        .events
        .emit(vel_engine::EngineEvent::IngestProgress(
            vel_schema::IngestProgressEvent::Completed { ingested_count: 5 },
        ));
    studio.drive(cx, |window, cx| window.render_frame(cx));
    studio.with(cx, |ws, _, _| {
        assert!(ws.ingest_progress.is_none());
    });
}

#[gpui_kit::test]
fn master_volume_bar_gives_fine_perceptual_control_and_resets(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let bar = studio.drive(cx, |window, _| window.find("monitor-volume-bar").bounds());
    let left_25 = point(bar.left() + bar.size.width * 0.25, bar.center().y);
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_down(left_25, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(left_25, gpui_kit::MouseButton::Left, cx);
        window.render_frame(cx);
    });
    let low_vol = studio.engine.get_master_audio().volume;
    assert!(
        low_vol > 0.02 && low_vol < 0.12,
        "25% on perceptual volume bar should give fine low gain, got {low_vol}"
    );
    studio.with(cx, |ws, _, cx| {
        ws.engine.set_master_audio(0.0125, false);
        cx.notify();
    });
    let (bar_after, readout_after) = studio.drive(cx, |window, _| {
        (
            window.find("monitor-volume-bar").bounds(),
            window.find("monitor-volume").bounds(),
        )
    });
    assert!(
        bar_after.right() < readout_after.left(),
        "volume bar ({:?}) must not overlap -38.0 dB readout ({:?})",
        bar_after,
        readout_after
    );
    studio.with(cx, |ws, _, cx| {
        ws.engine.set_master_audio(low_vol, false);
        cx.notify();
    });

    let shift_drag_end = point(left_25.x + bar.size.width * 0.20, bar.center().y);
    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        let mods = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: left_25,
                modifiers: mods,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position: shift_drag_end,
                pressed_button: Some(gpui_kit::MouseButton::Left),
                modifiers: mods,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position: shift_drag_end,
                modifiers: mods,
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    let fine_vol = studio.engine.get_master_audio().volume;
    assert!(
        fine_vol > low_vol && fine_vol < 0.18,
        "shift fine drag should nudge gain subtly from {low_vol}, got {fine_vol}"
    );

    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::ScrollEvent {
                position: bar.center(),
                delta: gpui_kit::ScrollDelta::Lines(point(0.0, 2.0)),
                modifiers: Modifiers::default(),
                touch_phase: gpui_kit::TouchPhase::Moved,
                source: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    let scrolled_vol = studio.engine.get_master_audio().volume;
    assert!(
        scrolled_vol > fine_vol,
        "wheel up should raise volume smoothly"
    );

    studio.click("monitor-mute", cx);
    assert!(studio.engine.get_master_audio().muted);

    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: bar.center(),
                modifiers: Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    let reset = studio.engine.get_master_audio();
    assert!(!reset.muted);
    assert!((reset.volume - 1.0).abs() < 1e-4);
}

#[gpui_kit::test]
fn media_pool_skim_does_not_move_timeline_playbar(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| {
        ws.go_to(1_500_000, cx);
    });
    studio.drive(cx, |window, cx| window.render_frame(cx));
    let row_id = gpui_kit::SharedString::from(format!("asset-{}", studio.video));
    let row_bounds = studio.drive(cx, |window, _| window.find(row_id).bounds());
    let hover_pt = point(
        row_bounds.left() + row_bounds.size.width * 0.45,
        row_bounds.center().y,
    );
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(hover_pt, None, cx);
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        let asset_skim = ws
            .engine
            .current_asset_skim()
            .expect("media pool asset skim active");
        assert_eq!(asset_skim.0, studio.video);
        assert!(asset_skim.1 > 0);
        assert_eq!(ws.engine.current_skim_us(), None);
        assert_eq!(ws.engine.program_time_us(), 1_500_000);
        assert_eq!(ws.playhead_us(), 1_500_000);
    });
}

#[gpui_kit::test]
fn track_headers_multi_select_bulk_menu_and_double_click_height_reset(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| {
        ws.add_track(TrackKind::Video, cx);
        ws.add_track(TrackKind::Video, cx);
        ws.add_track(TrackKind::Video, cx);
    });
    studio.drive(cx, |window, cx| window.render_frame(cx));
    let video_tracks: Vec<String> = studio
        .engine
        .project()
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Video)
        .map(|t| t.id.clone())
        .collect();
    assert!(video_tracks.len() >= 4);
    let t0 = video_tracks[0].clone();
    let t1 = video_tracks[1].clone();
    let t2 = video_tracks[2].clone();

    studio.with(cx, |ws, _, cx| {
        ws.set_track_height(t0.clone(), 92.0);
        ws.set_track_height(t1.clone(), 84.0);
        cx.notify();
    });
    studio.drive(cx, |window, cx| window.render_frame(cx));
    let lane0_bounds = studio.drive(cx, |window, _| {
        window
            .find(gpui_kit::SharedString::from(format!("lane-{t0}")))
            .bounds()
    });
    let lane0_mid = point(
        lane0_bounds.left() + lane0_bounds.size.width * 0.45,
        lane0_bounds.center().y,
    );
    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: lane0_mid,
                modifiers: Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert!(!ws.track_heights.contains_key(&t0));
        assert_eq!(ws.track_heights.get(&t1), Some(&84.0));
    });

    let lane0_pt = studio.center(gpui_kit::SharedString::from(format!("lane-{t0}")), cx);
    let lane2_pt = studio.center(gpui_kit::SharedString::from(format!("lane-{t2}")), cx);
    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: lane0_pt,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: lane2_pt,
                modifiers: Modifiers {
                    platform: true,
                    ..Modifiers::default()
                },
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.selected_tracks.len(), 2);
        assert!(ws.is_track_selected(&t0));
        assert!(ws.is_track_selected(&t2));
    });

    let lane1_pt = studio.center(gpui_kit::SharedString::from(format!("lane-{t1}")), cx);
    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: lane0_pt,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: lane2_pt,
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Right,
                position: lane1_pt,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.selected_tracks.len(), 3);
        assert!(ws.menu.is_some());
    });
    let loc = studio.with(cx, |ws, _, _| ws.locale());
    studio.choose(&crate::i18n::fmt_lock_tracks(loc, 3, true), cx);
    let project = studio.engine.project();
    for id in [&t0, &t1, &t2] {
        assert!(
            project
                .tracks
                .iter()
                .find(|t| t.id == *id)
                .expect("track")
                .locked
        );
    }
    studio.press("secondary-z", cx);
    let project = studio.engine.project();
    for id in [&t0, &t1, &t2] {
        assert!(
            !project
                .tracks
                .iter()
                .find(|t| t.id == *id)
                .expect("track")
                .locked
        );
    }

    studio.drive(cx, |window, cx| {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Right,
                position: lane1_pt,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    let before_count = studio.engine.project().tracks.len();
    studio.choose(&crate::i18n::fmt_delete_tracks(loc, 3), cx);
    assert_eq!(studio.engine.project().tracks.len(), before_count - 3);
}

#[gpui_kit::test]
fn media_pool_view_sizes_inline_rename_and_youtube_bar(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.drive(cx, |window, _| {
        assert!(window.try_find(("tag-filter", 0usize)).is_none());
        assert!(window.try_find("browser-youtube-url").is_some());
        assert!(window.try_find("browser-youtube-import").is_some());
    });

    let asset_el = gpui_kit::SharedString::from(format!("asset-{}", studio.video));
    let medium_h = f32::from(
        studio
            .drive(cx, |window, _| window.find(asset_el.clone()).bounds())
            .size
            .height,
    );
    studio.click("media-size-compact", cx);
    let compact_h = f32::from(
        studio
            .drive(cx, |window, _| window.find(asset_el.clone()).bounds())
            .size
            .height,
    );
    studio.click("media-size-large", cx);
    let large_h = f32::from(
        studio
            .drive(cx, |window, _| window.find(asset_el.clone()).bounds())
            .size
            .height,
    );
    studio.click("media-size-grid", cx);
    let grid_w = f32::from(
        studio
            .drive(cx, |window, _| window.find(asset_el.clone()).bounds())
            .size
            .width,
    );
    assert!(compact_h < medium_h && medium_h < large_h);
    assert!(grid_w <= 125.0);

    studio.click("media-size-medium", cx);
    studio.with(cx, |ws, window, cx| {
        ws.begin_rename_asset(&studio.video, window, cx);
    });
    studio.drive(cx, |window, cx| {
        window.input("Clutch_Ace.mp4", cx);
    });
    studio.press("enter", cx);
    let renamed = studio.engine.committed_project();
    assert_eq!(renamed.assets[&studio.video].name, "Clutch_Ace.mp4");
    assert_eq!(studio.clip().name, "Clutch_Ace.mp4");

    studio.press("secondary-z", cx);
    assert_ne!(
        studio.engine.committed_project().assets[&studio.video].name,
        "Clutch_Ace.mp4"
    );

    studio.click("browser-youtube-import", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.modal, Some(crate::state::Modal::YoutubeBgm));
    });
}

#[gpui_kit::test]
fn source_monitor_stays_open_until_user_closes_it(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let row = gpui_kit::SharedString::from(format!("asset-{}", studio.video));
    studio.drive(cx, |window, cx| window.double_click(row, cx));
    studio.with(cx, |ws, _, _| {
        assert!(ws.is_source_open());
        assert_eq!(
            ws.pinned_source_asset.as_deref(),
            Some(studio.video.as_str())
        );
    });

    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.press("i", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("o", cx);
    studio.with(cx, |ws, _, cx| ws.insert_source(cx));
    studio.with(cx, |ws, _, _| {
        assert!(ws.is_source_open());
        assert_eq!(
            ws.pinned_source_asset.as_deref(),
            Some(studio.video.as_str())
        );
    });

    studio.with(cx, |ws, _, cx| ws.show_program_monitor(cx));
    studio.show(crate::state::WorkspaceTab::Velocity, cx);
    studio.show(crate::state::WorkspaceTab::Edit, cx);
    studio.with(cx, |ws, _, _| {
        assert!(!ws.is_source_open());
        assert_eq!(
            ws.pinned_source_asset.as_deref(),
            Some(studio.video.as_str())
        );
    });

    studio.with(cx, |ws, _, cx| ws.close_source(cx));
    studio.with(cx, |ws, _, _| {
        assert!(!ws.is_source_open());
        assert!(ws.pinned_source_asset.is_none());
    });
}

#[gpui_kit::test]
fn essential_panels_cannot_be_closed_and_closed_panels_reopen(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, _| {
        ws.hide_panel(crate::state::PanelId::Monitor);
        ws.hide_panel(crate::state::PanelId::Timeline);
        assert!(ws.hidden_panels.is_empty());
        ws.hide_panel(crate::state::PanelId::Browser);
        ws.hide_panel(crate::state::PanelId::Inspector);
        assert_eq!(ws.hidden_panels.len(), 2);
    });
    studio.drive(cx, |window, _| {
        assert!(window.try_find("panel-monitor").is_some());
        assert!(window.try_find("panel-timeline").is_some());
        assert!(window.try_find("panel-browser").is_none());
        assert!(window.try_find("panel-inspector").is_none());
    });

    studio.click("panels-menu", cx);
    let loc = studio.with(cx, |ws, _, _| ws.locale());
    studio.choose(crate::i18n::t(loc, crate::i18n::StrKey::ShowAllPanels), cx);
    studio.with(cx, |ws, _, _| {
        assert!(ws.hidden_panels.is_empty());
    });
    studio.drive(cx, |window, _| {
        assert!(window.try_find("panel-browser").is_some());
        assert!(window.try_find("panel-inspector").is_some());
    });
}

#[gpui_kit::test]
fn add_track_modal_specifies_numbers_and_excludes_existing(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.click("Add Track Number", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.modal, Some(crate::state::Modal::AddTrack));
    });
    studio.drive(cx, |window, _| {
        assert!(window.try_find("add-track-chip-1").is_none());
        assert!(window.try_find("add-track-chip-2").is_none());
        assert!(window.try_find("add-track-chip-3").is_some());
        assert!(window.try_find("add-track-chip-5").is_some());
    });

    studio.with(cx, |ws, window, cx| {
        ws.add_track_form
            .number
            .update(cx, |input, cx| input.set_value("2", window, cx));
        cx.notify();
    });
    studio.drive(cx, |window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("add-track-error").is_some());
    });
    let before = studio.engine.committed_project().tracks.len();
    studio.with(cx, |ws, window, cx| ws.submit_add_track_modal(window, cx));
    assert_eq!(studio.engine.committed_project().tracks.len(), before);

    studio.click("add-track-chip-5", cx);
    studio.click("confirm-add-track", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.modal, None));
    let tags = studio.with(cx, |ws, _, _| {
        crate::state::lane_rows(&ws.engine.project(), ws.workspace)
            .into_iter()
            .map(|r| r.tag)
            .collect::<Vec<_>>()
    });
    assert_eq!(tags, vec!["FX", "V5", "V2", "V1", "A1", "A2"]);

    studio.click("Add Track Number", cx);
    studio.click("add-track-kind-audio", cx);
    studio.drive(cx, |window, _| {
        assert!(window.try_find("add-track-chip-1").is_none());
        assert!(window.try_find("add-track-chip-2").is_none());
        assert!(window.try_find("add-track-chip-4").is_some());
    });
    studio.click("add-track-chip-4", cx);
    studio.click("confirm-add-track", cx);
    let tags_after = studio.with(cx, |ws, _, _| {
        crate::state::lane_rows(&ws.engine.project(), ws.workspace)
            .into_iter()
            .map(|r| r.tag)
            .collect::<Vec<_>>()
    });
    assert_eq!(tags_after, vec!["FX", "V5", "V2", "V1", "A1", "A2", "A4"]);

    studio.click("Add Track Number", cx);
    studio.click("add-track-kind-audio", cx);
    studio.drive(cx, |window, _| {
        assert!(window.try_find("add-track-chip-4").is_none());
        assert!(window.try_find("add-track-chip-3").is_some());
    });
}

#[gpui_kit::test]
fn bgm_clip_splits_with_shortcut_razor_and_trims_to_playhead(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![crate::state::BGM_CLIP_ID.to_string()]);
        ws.go_to(SECOND + SECOND / 2, cx);
    });
    studio.press("secondary-k", cx);
    let after_first = studio.engine.committed_project();
    assert!(after_first.audio_sync.uses_track_clips);
    assert_eq!(bgm_track(&after_first).expect("A1").clips.len(), 2);
    studio.with(cx, |ws, _, _| {
        assert!(
            ws.toasts.iter().all(|t| !t.is_error),
            "unexpected error toast: {:?}",
            ws.toasts
        );
    });

    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND + SECOND / 2, cx));
    studio.press("secondary-k", cx);
    assert_eq!(
        bgm_track(&studio.engine.committed_project())
            .expect("A1")
            .clips
            .len(),
        3
    );

    studio.press("backspace", cx);
    assert_eq!(
        bgm_track(&studio.engine.committed_project())
            .expect("A1")
            .clips
            .len(),
        2
    );

    for _ in 0..3 {
        studio.press("secondary-z", cx);
    }
    let restored = studio.engine.committed_project();
    assert!(!restored.audio_sync.uses_track_clips);
    assert!(bgm_track(&restored).expect("A1").clips.is_empty());

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![crate::state::BGM_CLIP_ID.to_string()]);
        ws.go_to(SECOND, cx);
    });
    studio.press("alt-[", cx);
    assert_eq!(
        studio.engine.committed_project().audio_sync.offset_us,
        SECOND
    );
    assert_eq!(
        studio.engine.committed_project().audio_sync.trim_start_us,
        SECOND
    );

    studio.with(cx, |ws, _, cx| ws.go_to(3 * SECOND, cx));
    studio.press("alt-]", cx);
    assert_eq!(
        studio.engine.committed_project().audio_sync.trim_end_us,
        Some(3 * SECOND)
    );

    studio.press("c", cx);
    let bgm_mid = studio.with(cx, |ws, _, _| {
        let project = ws.engine.project();
        let area = ws.areas.timeline.get();
        let row = lane_row(ws, bgm_track(&project).expect("A1").id.clone());
        point(
            area.left() + px(ws.view.x_of(2 * SECOND)),
            px(ws.rows_origin_y() + row),
        )
    });
    studio.drag(bgm_mid, &[], cx, |_| {});
    let after_razor = studio.engine.committed_project();
    assert!(after_razor.audio_sync.uses_track_clips);
    assert_eq!(bgm_track(&after_razor).expect("A1").clips.len(), 2);
}

#[gpui_kit::test]
fn audio_can_be_dropped_and_dragged_onto_audio_1_track(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let bgm_asset = studio
        .engine
        .committed_project()
        .audio_sync
        .bgm_asset_id
        .clone()
        .expect("bgm asset");
    let a1_id = bgm_track(&studio.engine.committed_project())
        .expect("A1")
        .id
        .clone();
    let a2_id = sfx_track(&studio.engine.committed_project())
        .expect("A2")
        .id
        .clone();

    studio
        .engine
        .edit_timeline("Shift BGM", false, false, |timeline| {
            timeline.move_bgm(4 * SECOND)
        })
        .expect("shift bgm");

    let sfx_on_a2 = studio
        .engine
        .place_asset(&studio.impact, Some(&a2_id), SECOND, None)
        .expect("place on A2");

    let (from_a2, to_a1) = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let a2_y = lane_row(ws, a2_id.clone());
        let a1_y = lane_row(ws, a1_id.clone());
        let x = area.left() + px(ws.view.x_of(SECOND + 100_000));
        (
            point(x, px(ws.rows_origin_y() + a2_y)),
            point(x, px(ws.rows_origin_y() + a1_y)),
        )
    });
    studio.drag(from_a2, &[(to_a1, Modifiers::default())], cx, |_| {});

    let after_move = studio.engine.committed_project();
    let a1_after_move = bgm_track(&after_move).expect("A1");
    assert!(after_move.audio_sync.uses_track_clips);
    assert!(
        a1_after_move.clips.iter().any(|c| c.id == sfx_on_a2),
        "audio clip dragged from A2 into open space on A1 must land on A1"
    );
    assert!(
        a1_after_move
            .clips
            .iter()
            .any(|c| c.asset_id.as_ref() == Some(&bgm_asset)),
        "existing BGM must materialize cleanly on A1 without overlapping"
    );

    let drop_open_a1 = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let a1_y = lane_row(ws, a1_id.clone());
        point(
            area.left() + px(ws.view.x_of(2 * SECOND)),
            px(ws.rows_origin_y() + a1_y),
        )
    });
    let drag_bin = studio.center(
        gpui_kit::SharedString::from(format!("asset-{}", studio.impact)),
        cx,
    );
    let a1_count_before = bgm_track(&studio.engine.committed_project())
        .expect("A1")
        .clips
        .len();
    studio.drag(
        drag_bin,
        &[(drop_open_a1, Modifiers::default())],
        cx,
        |_| {},
    );
    let after_drop = studio.engine.committed_project();
    assert_eq!(
        bgm_track(&after_drop).expect("A1").clips.len(),
        a1_count_before + 1,
        "dropping an audio asset onto open space on A1 must add it to A1"
    );

    let drop_occupied_a1 = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let a1_y = lane_row(ws, a1_id.clone());
        point(
            area.left() + px(ws.view.x_of(5 * SECOND)),
            px(ws.rows_origin_y() + a1_y),
        )
    });
    let a1_count_occupied = bgm_track(&studio.engine.committed_project())
        .expect("A1")
        .clips
        .len();
    studio.drag(
        drag_bin,
        &[(drop_occupied_a1, Modifiers::default())],
        cx,
        |_| {},
    );
    let after_occupied_drop = studio.engine.committed_project();
    assert_eq!(
        bgm_track(&after_occupied_drop).expect("A1").clips.len(),
        a1_count_occupied,
        "dropping over an occupied BGM segment on A1 must not overlap onto A1"
    );
    assert!(
        after_occupied_drop
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio && t.id != a1_id)
            .flat_map(|t| &t.clips)
            .any(|c| c.timeline_start_us.abs_diff(5 * SECOND) < 250_000),
        "audio dropped over occupied A1 must land on a non-overlapping audio track"
    );

    let v1_before = studio.clip().duration_us;
    let video_id = studio.video.clone();
    studio.with(cx, |ws, _, cx| {
        let v1_id = primary_video_track(&ws.engine.committed_project())
            .expect("V1")
            .id
            .clone();
        ws.place_asset(&video_id, Some(&v1_id), SECOND, None, cx);
        ws.place_asset(&video_id, Some(&v1_id), SECOND, None, cx);
    });
    let after_video_stack = studio.engine.committed_project();
    assert_eq!(
        after_video_stack
            .find_clip(&studio.clip)
            .expect("V1 clip")
            .duration_us,
        v1_before,
        "overlapping video insert must never overwrite existing V1 clip"
    );
    let video_track_count = after_video_stack
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Video)
        .count();
    assert_eq!(
        video_track_count, 3,
        "3 overlapping videos must reuse V2 and add Video 3"
    );
    studio.press("secondary-z", cx);
    assert_eq!(
        studio
            .engine
            .committed_project()
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .count(),
        2,
        "Cmd+Z must atomically undo both the clip and the newly added track"
    );
}

#[gpui_kit::test]
fn clip_markers_on_video_and_audio_can_be_dragged_and_deleted_individually(
    cx: &mut TestAppContext,
) {
    let studio = Studio::open(cx);
    let a2_id = sfx_track(&studio.engine.committed_project())
        .expect("A2")
        .id
        .clone();
    let audio_id = studio
        .engine
        .place_asset(&studio.impact, Some(&a2_id), 0, None)
        .expect("place audio on A2");

    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&studio.clip), SECOND)
        .expect("video marker 1");
    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&studio.clip), 2 * SECOND)
        .expect("video marker 2");
    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&audio_id), 100_000)
        .expect("audio marker 1");
    studio
        .engine
        .add_clip_markers(std::slice::from_ref(&audio_id), 300_000)
        .expect("audio marker 2");

    let video_track_id = primary_video_track(&studio.engine.committed_project())
        .expect("V1")
        .id
        .clone();
    let video_flag = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let row = ws
            .lane_rows()
            .into_iter()
            .find(|r| r.track_id == video_track_id)
            .expect("V1 row");
        point(
            area.left() + px(ws.view.x_of(SECOND)),
            px(ws.rows_origin_y() + row.top + 5.0),
        )
    });
    let seq = studio.engine.committed_project().last_seq;
    studio.drag(
        video_flag,
        &[
            (right_of(video_flag, 15.0), Modifiers::default()),
            (right_of(video_flag, 40.0), Modifiers::default()),
        ],
        cx,
        |_| {},
    );
    let after_video_move = studio.engine.committed_project();
    let v_markers = &after_video_move.find_clip(&studio.clip).expect("v").markers;
    assert_eq!(v_markers.len(), 2);
    assert!(
        v_markers[0].local_time_us > SECOND + 50_000,
        "video clip marker must move right: {v_markers:?}"
    );
    assert_eq!(after_video_move.last_seq, seq + 1);

    studio.press("delete", cx);
    let after_video_delete = studio.engine.committed_project();
    assert!(
        after_video_delete.find_clip(&studio.clip).is_some(),
        "deleting a selected clip marker must keep the clip"
    );
    assert_eq!(
        after_video_delete
            .find_clip(&studio.clip)
            .expect("v")
            .markers
            .len(),
        1
    );

    let audio_flag = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let row = ws
            .lane_rows()
            .into_iter()
            .find(|r| r.track_id == a2_id)
            .expect("A2 row");
        point(
            area.left() + px(ws.view.x_of(100_000)),
            px(ws.rows_origin_y() + row.top + 5.0),
        )
    });
    studio.drag(
        audio_flag,
        &[(right_of(audio_flag, 20.0), Modifiers::default())],
        cx,
        |_| {},
    );
    let after_audio_move = studio.engine.committed_project();
    let a_markers = &after_audio_move.find_clip(&audio_id).expect("a").markers;
    assert_eq!(a_markers.len(), 2);
    assert!(
        a_markers[0].local_time_us > 100_000,
        "audio clip marker must move right: {a_markers:?}"
    );

    let moved_audio_flag = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let row = ws
            .lane_rows()
            .into_iter()
            .find(|r| r.track_id == a2_id)
            .expect("A2 row");
        point(
            area.left() + px(ws.view.x_of(a_markers[0].local_time_us)),
            px(ws.rows_origin_y() + row.top + 5.0),
        )
    });
    studio.drive(cx, |window, cx| {
        window.pointer_down(moved_audio_flag, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(moved_audio_flag, gpui_kit::MouseButton::Right, cx);
    });
    studio.choose("Delete Marker", cx);
    let after_audio_delete = studio.engine.committed_project();
    assert!(after_audio_delete.find_clip(&audio_id).is_some());
    assert_eq!(
        after_audio_delete
            .find_clip(&audio_id)
            .expect("a")
            .markers
            .len(),
        1
    );

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone()]);
        ws.go_to(3 * SECOND, cx);
    });
    studio.press("m", cx);
    assert_eq!(
        studio
            .engine
            .committed_project()
            .find_clip(&studio.clip)
            .expect("v")
            .markers
            .len(),
        2
    );
    studio.press("delete", cx);
    let after_immediate_delete = studio.engine.committed_project();
    assert!(
        after_immediate_delete.find_clip(&studio.clip).is_some(),
        "Delete right after M on a clip must remove only the new clip marker"
    );
    assert_eq!(
        after_immediate_delete
            .find_clip(&studio.clip)
            .expect("v")
            .markers
            .len(),
        1
    );

    let remaining_us = after_immediate_delete
        .find_clip(&studio.clip)
        .expect("v")
        .markers[0]
        .local_time_us;
    let stem_mid = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let row = ws
            .lane_rows()
            .into_iter()
            .find(|r| r.track_id == video_track_id)
            .expect("V1 row");
        point(
            area.left() + px(ws.view.x_of(remaining_us)),
            px(ws.rows_origin_y() + row.top + 42.0),
        )
    });
    studio.drive(cx, |window, cx| {
        window.pointer_down(stem_mid, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(stem_mid, gpui_kit::MouseButton::Right, cx);
    });
    studio.choose("Delete Marker", cx);
    let after_stem_delete = studio.engine.committed_project();
    assert!(after_stem_delete.find_clip(&studio.clip).is_some());
    assert!(
        after_stem_delete
            .find_clip(&studio.clip)
            .expect("v")
            .markers
            .is_empty(),
        "right-clicking the vertical stem of a single clip marker must delete it"
    );

    studio
        .engine
        .edit_beats("Clear", false, |beats| beats.markers.clear())
        .expect("clear markers");
    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone()]);
        ws.go_to(SECOND, cx);
    });
    studio.press("m", cx);
    studio.with(cx, |ws, _, cx| {
        ws.select_clips(Vec::new());
        ws.go_to(0, cx);
    });
    studio.press("shift-m", cx);
    studio.press("delete", cx);
    studio.press("shift-m", cx);
    studio.press("delete", cx);
    let after_jump_delete = studio.engine.committed_project();
    assert!(after_jump_delete.find_clip(&studio.clip).is_some());
    assert!(after_jump_delete.find_clip(&audio_id).is_some());
    assert!(
        after_jump_delete
            .find_clip(&audio_id)
            .expect("a")
            .markers
            .is_empty()
            && after_jump_delete
                .find_clip(&studio.clip)
                .expect("v")
                .markers
                .is_empty(),
        "Shift+M followed by Delete must remove each jumped-to clip marker without deleting clips"
    );

    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone()]);
        ws.go_to(2 * SECOND, cx);
    });
    studio.press("m", cx);
    let _ = studio
        .engine
        .add_beat_marker(2 * SECOND + 50_000, vel_schema::BeatKind::Kick);
    studio.with(cx, |ws, _, cx| {
        ws.select_clips(Vec::new());
        ws.go_to(2 * SECOND, cx);
    });
    studio.press("alt-m", cx);
    let after_opt_m = studio.engine.committed_project();
    assert!(
        after_opt_m
            .find_clip(&studio.clip)
            .expect("v")
            .markers
            .is_empty(),
        "Opt+M on an unselected clip marker must remove the clip marker instead of a hidden Kick beat"
    );

    studio
        .engine
        .edit_beats("Clear", false, |beats| beats.markers.clear())
        .expect("clear markers");
    studio.with(cx, |ws, _, cx| {
        ws.select_clips(vec![studio.clip.clone()]);
        ws.go_to(SECOND, cx);
    });
    studio.press("m", cx);
    let body_away = studio.with(cx, |ws, _, _| {
        let area = ws.areas.timeline.get();
        let row = ws
            .lane_rows()
            .into_iter()
            .find(|r| r.track_id == video_track_id)
            .expect("V1 row");
        point(
            area.left() + px(ws.view.x_of(3 * SECOND)),
            px(ws.rows_origin_y() + row.top + 42.0),
        )
    });
    studio.drive(cx, |window, cx| {
        window.pointer_down(body_away, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(body_away, gpui_kit::MouseButton::Right, cx);
    });
    studio.choose("Delete Marker", cx);
    let after_clip_menu_delete = studio.engine.committed_project();
    assert!(after_clip_menu_delete.find_clip(&studio.clip).is_some());
    assert!(
        after_clip_menu_delete
            .find_clip(&studio.clip)
            .expect("v")
            .markers
            .is_empty(),
        "right-clicking clip body with a single clip marker must allow Delete Marker"
    );
}

#[gpui_kit::test]
fn track_select_forward_and_backward_select_and_move_all_or_single_track(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let v1_id = primary_video_track(&studio.engine.committed_project())
        .expect("V1")
        .id
        .clone();
    let v2_id = studio
        .engine
        .committed_project()
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Video && t.id != v1_id)
        .expect("V2")
        .id
        .clone();
    let a2_id = sfx_track(&studio.engine.committed_project())
        .expect("A2")
        .id
        .clone();
    let locked_v3_id = studio.engine.add_track(TrackKind::Video).expect("V3");

    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.press("secondary-k", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    let v1_cuts = studio.cuts();
    assert_eq!(v1_cuts.len(), 3);
    let [v1_c0, v1_c1, v1_c2] = [
        v1_cuts[0].id.clone(),
        v1_cuts[1].id.clone(),
        v1_cuts[2].id.clone(),
    ];

    let v2_mid = studio
        .engine
        .place_asset(&studio.video, Some(&v2_id), SECOND + 500_000, None)
        .expect("v2 clip");
    let a2_early = studio
        .engine
        .place_asset(&studio.impact, Some(&a2_id), 200_000, None)
        .expect("a2 early");
    let a2_late = studio
        .engine
        .place_asset(&studio.impact, Some(&a2_id), 2 * SECOND, None)
        .expect("a2 late");
    let v3_locked = studio
        .engine
        .place_asset(&studio.video, Some(&locked_v3_id), 2 * SECOND, None)
        .expect("v3 clip");
    studio.with(cx, |ws, _, cx| {
        ws.toggle_track_lock(&locked_v3_id, cx);
        ws.fit_timeline(cx);
    });

    studio.press("a", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.tool, Tool::TrackSelectForward));
    studio.drive(cx, |window, _| {
        assert_eq!(
            window.find("Track Select Forward Tool (A)").selected(),
            Some(true)
        );
    });

    let click_v1_c1 = studio.spot(&v1_c1, 0.5, cx);
    studio.drag(click_v1_c1, &[], cx, |_| {});
    let selected_fwd = studio.with(cx, |ws, _, _| ws.selected_clips.clone());
    assert!(selected_fwd.contains(&v1_c1), "{selected_fwd:?}");
    assert!(selected_fwd.contains(&v1_c2), "{selected_fwd:?}");
    assert!(selected_fwd.contains(&v2_mid), "{selected_fwd:?}");
    assert!(selected_fwd.contains(&a2_late), "{selected_fwd:?}");
    assert!(!selected_fwd.contains(&v1_c0), "{selected_fwd:?}");
    assert!(!selected_fwd.contains(&a2_early), "{selected_fwd:?}");
    assert!(!selected_fwd.contains(&v3_locked), "{selected_fwd:?}");

    studio.drive(cx, |window, cx| {
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        window.change_modifiers(shift, cx);
        window.pointer_move(click_v1_c1, None, cx);
        window.pointer_down(click_v1_c1, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(click_v1_c1, gpui_kit::MouseButton::Left, cx);
        window.change_modifiers(Modifiers::default(), cx);
        window.render_frame(cx);
    });
    let selected_single_fwd = studio.with(cx, |ws, _, _| ws.selected_clips.clone());
    assert_eq!(selected_single_fwd.len(), 2, "{selected_single_fwd:?}");
    assert!(selected_single_fwd.contains(&v1_c1));
    assert!(selected_single_fwd.contains(&v1_c2));

    let dx = studio.with(cx, |ws, _, _| ws.view.width_of(SECOND));
    studio.drag(
        click_v1_c1,
        &[(right_of(click_v1_c1, dx), Modifiers::default())],
        cx,
        |_| {},
    );
    let moved = studio.engine.committed_project();
    assert!(
        moved
            .find_clip(&v1_c1)
            .unwrap()
            .timeline_start_us
            .abs_diff(2 * SECOND)
            <= 2 * FRAME_US
    );
    assert!(
        moved
            .find_clip(&v1_c2)
            .unwrap()
            .timeline_start_us
            .abs_diff(3 * SECOND)
            <= 2 * FRAME_US
    );
    assert!(
        moved
            .find_clip(&v2_mid)
            .unwrap()
            .timeline_start_us
            .abs_diff(2 * SECOND + 500_000)
            <= 2 * FRAME_US
    );
    assert!(
        moved
            .find_clip(&a2_late)
            .unwrap()
            .timeline_start_us
            .abs_diff(3 * SECOND)
            <= 2 * FRAME_US
    );
    assert_eq!(moved.find_clip(&v1_c0).unwrap().timeline_start_us, 0);
    assert_eq!(
        moved.find_clip(&v3_locked).unwrap().timeline_start_us,
        2 * SECOND
    );

    studio.press("secondary-z", cx);
    let restored = studio.engine.committed_project();
    assert_eq!(
        restored.find_clip(&v1_c1).unwrap().timeline_start_us,
        SECOND
    );
    assert_eq!(
        restored.find_clip(&v2_mid).unwrap().timeline_start_us,
        SECOND + 500_000
    );

    studio.press("shift-a", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.tool, Tool::TrackSelectBackward)
    });
    studio.drive(cx, |window, _| {
        assert_eq!(
            window
                .find("Track Select Backward Tool (Shift+A)")
                .selected(),
            Some(true)
        );
    });

    let click_v1_c1 = studio.spot(&v1_c1, 0.5, cx);
    studio.drag(click_v1_c1, &[], cx, |_| {});
    let selected_bwd = studio.with(cx, |ws, _, _| ws.selected_clips.clone());
    assert!(selected_bwd.contains(&v1_c0), "{selected_bwd:?}");
    assert!(selected_bwd.contains(&v1_c1), "{selected_bwd:?}");
    assert!(selected_bwd.contains(&a2_early), "{selected_bwd:?}");
    assert!(!selected_bwd.contains(&v1_c2), "{selected_bwd:?}");
    assert!(!selected_bwd.contains(&v2_mid), "{selected_bwd:?}");
    assert!(!selected_bwd.contains(&a2_late), "{selected_bwd:?}");
}

#[gpui_kit::test]
fn q_w_and_e_ripple_trim_pull_layers_forward_and_close_gaps(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let bgm_before = studio.engine.committed_project().audio_sync.offset_us;

    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-shift-d", cx);
    let after_split = studio.engine.committed_project();
    let v1_id = primary_video_track(&after_split).unwrap().id.clone();
    let v1_clip = after_split
        .tracks
        .iter()
        .find(|t| t.id == v1_id)
        .unwrap()
        .clips[0]
        .id
        .clone();
    let v2_clip = after_split
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Video && t.id != v1_id && !t.clips.is_empty())
        .expect("lifted V2 clip")
        .clips[0]
        .id
        .clone();
    let v2_orig_dur = after_split.find_clip(&v2_clip).unwrap().duration_us;
    assert_eq!(
        after_split.find_clip(&v2_clip).unwrap().timeline_start_us,
        2 * SECOND
    );

    studio.select(&v1_clip, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.press("e", cx);

    let after_e = studio.engine.committed_project();
    assert_eq!(after_e.find_clip(&v1_clip).unwrap().duration_us, SECOND);
    assert_eq!(
        after_e.find_clip(&v2_clip).unwrap().timeline_start_us,
        SECOND
    );
    assert_eq!(after_e.audio_sync.offset_us, bgm_before);
    assert_eq!(studio.engine.current_time_us(), SECOND);

    studio.press("secondary-z", cx);
    let restored_e = studio.engine.committed_project();
    assert_eq!(
        restored_e.find_clip(&v1_clip).unwrap().duration_us,
        2 * SECOND
    );
    assert_eq!(
        restored_e.find_clip(&v2_clip).unwrap().timeline_start_us,
        2 * SECOND
    );

    studio.select(&v2_clip, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND + 500_000, cx));
    studio.press("m", cx);
    studio.with(cx, |ws, _, cx| ws.go_to(3 * SECOND, cx));
    studio.press("q", cx);

    let after_q = studio.engine.committed_project();
    let v2_after_q = after_q.find_clip(&v2_clip).unwrap();
    assert_eq!(v2_after_q.timeline_start_us, 2 * SECOND);
    assert_eq!(v2_after_q.duration_us, v2_orig_dur - SECOND);
    assert_eq!(studio.engine.current_time_us(), 2 * SECOND);

    studio.press("secondary-z", cx);
    studio.press("secondary-z", cx);
    studio.select(&v1_clip, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.press("alt-]", cx);
    let with_gap = studio.engine.committed_project();
    assert_eq!(with_gap.find_clip(&v1_clip).unwrap().duration_us, SECOND);
    assert_eq!(
        with_gap.find_clip(&v2_clip).unwrap().timeline_start_us,
        2 * SECOND
    );

    studio.with(cx, |ws, _, _| ws.select_clips(Vec::new()));
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND + 500_000, cx));
    studio.press("e", cx);
    let after_gap_e = studio.engine.committed_project();
    assert_eq!(
        after_gap_e.find_clip(&v2_clip).unwrap().timeline_start_us,
        SECOND + 500_000
    );

    studio.press("q", cx);
    let after_gap_q = studio.engine.committed_project();
    assert_eq!(
        after_gap_q.find_clip(&v2_clip).unwrap().timeline_start_us,
        SECOND
    );
    assert_eq!(studio.engine.current_time_us(), SECOND);

    studio.select(&v2_clip, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("w", cx);
    let after_w = studio.engine.committed_project();
    assert_eq!(after_w.find_clip(&v2_clip).unwrap().duration_us, SECOND);
}

#[gpui_kit::test]
fn shutter_flicker_controls_and_new_transitions_work_in_edit_workspace(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    let right = studio.cuts()[1].id.clone();

    studio.with(cx, |ws, _, _| {
        ws.browser_tab = BrowserTab::Transitions;
        ws.select_clips(vec![right.clone()]);
    });
    for kind in [
        TransitionKind::DipToWhite,
        TransitionKind::ZoomIn,
        TransitionKind::SpinCut,
        TransitionKind::ShutterCut,
        TransitionKind::SplitOpen,
    ] {
        studio.drive(cx, |window, cx| {
            window.double_click(kind.label(), cx);
        });
        assert_eq!(
            studio.cuts()[1].adjust.transition_in.map(|t| t.kind),
            Some(kind)
        );
    }

    studio.select(&studio.clip, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.click("stopwatch-ShutterFlicker", cx);
    assert!(studio.clip().is_impact_enabled(ClipParam::ShutterFlicker));
    assert_eq!(
        studio
            .clip()
            .param_track(ClipParam::ShutterFlicker)
            .expect("shutter track")
            .keyframes
            .len(),
        1
    );
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND + 500_000, cx));
    studio.type_into("param-ShutterFlicker", "30", cx);
    let clip = studio.clip();
    let track = clip
        .param_track(ClipParam::ShutterFlicker)
        .expect("shutter track");
    assert_eq!(track.keyframes.len(), 2);
    assert!((clip.param_at(ClipParam::ShutterFlicker, SECOND + 500_000) - 30.0).abs() < 1e-3);
}
