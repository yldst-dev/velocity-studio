use std::sync::Arc;

use vel_engine::edit_ops::{
    ClipEdge, DEFAULT_BEAT_TOLERANCE_US, Timeline, beat_times, linked_audio_id, primary_video_track,
};
use vel_engine::velocity_ops::{
    KeyframeEasing, ease_keyframes, insert_keyframe, kill_dip, move_keyframe, restore_pins,
    source_us_at, speed_at,
};
use vel_schema::{
    AssetStorageMode, BeatKind, BeatMarker, BeatPin, BeatSource, Clip, ClipParam, EntityId,
    MediaAsset, MediaKind, ProjectSchema, ProjectTransaction, ProxyStatus, Rational, TimeUs,
    VelocityConfig, VelocityKeyframe, VelocityStyleTemplate, VelocityTimeLut,
};

const SECOND: TimeUs = 1_000_000;

fn asset(id: &str, seconds: TimeUs) -> MediaAsset {
    MediaAsset {
        id: id.to_string(),
        name: id.to_string(),
        kind: MediaKind::Video,
        storage_mode: AssetStorageMode::CopyToBundle,
        original_path: String::new(),
        bundle_rel_path: None,
        proxy_rel_path: None,
        waveform_rel_path: None,
        thumbnail_rel_path: None,
        content_hash_xxh3: String::new(),
        file_size_bytes: 0,
        duration_us: seconds * SECOND,
        width: Some(1920),
        height: Some(1080),
        fps: Some(Rational::FPS_60),
        is_vfr: false,
        proxy_status: ProxyStatus::None,
        is_offline: false,
        corrupt_intervals: Vec::new(),
        game_profile: None,
        highlights: Vec::new(),
        clip_role: Default::default(),
        footage_segments: Vec::new(),
        scene_cuts_us: Vec::new(),
    }
}

fn clip(id: &str, start_us: TimeUs, duration_us: TimeUs, source_in_us: TimeUs) -> Clip {
    Clip {
        id: id.to_string(),
        asset_id: Some("asset".to_string()),
        name: id.to_string(),
        timeline_start_us: start_us,
        duration_us,
        source_in_us,
        velocity: VelocityConfig::default(),
        motion_blur: Default::default(),
        effects: Vec::new(),
        volume_db: 0.0,
        muted: false,
        audio_muted: false,
        opacity: 1.0,
        blend_mode: Default::default(),
        markers: Vec::new(),
        anchors: Vec::new(),
        beat_pins: Vec::new(),
        connected_to_beat_id: None,
        adjust: Default::default(),
    }
}

fn project_with(clips: Vec<Clip>) -> (Arc<ProjectSchema>, EntityId) {
    let mut project =
        ProjectSchema::new("test", 1920, 1080, Rational::FPS_60).with_editing_tracks();
    project
        .assets
        .insert("asset".to_string(), asset("asset", 60));
    let track_id = primary_video_track(&project)
        .expect("video track")
        .id
        .clone();
    let track = project
        .tracks
        .iter_mut()
        .find(|track| track.id == track_id)
        .expect("track");
    track.clips = clips;
    (Arc::new(project), track_id)
}

fn applied(project: &Arc<ProjectSchema>, timeline: Timeline) -> ProjectSchema {
    let expected = timeline.project().clone();
    let mut result = (**project).clone();
    ProjectTransaction {
        seq: 1,
        label: String::new(),
        operations: timeline.into_ops(),
    }
    .apply(&mut result);
    assert_eq!(
        result.tracks, expected.tracks,
        "ops must reproduce the edit"
    );
    result
}

fn video_clips<'p>(project: &'p ProjectSchema, track_id: &str) -> &'p [Clip] {
    &project
        .tracks
        .iter()
        .find(|track| track.id == track_id)
        .expect("track")
        .clips
}

fn layout(clips: &[Clip]) -> Vec<(TimeUs, TimeUs, TimeUs)> {
    clips
        .iter()
        .map(|clip| (clip.timeline_start_us, clip.duration_us, clip.source_in_us))
        .collect()
}

fn ramped(id: &str) -> Clip {
    let mut ramped = clip(id, SECOND, 4 * SECOND, 2 * SECOND);
    ramped.velocity = VelocityConfig {
        enabled: true,
        keyframes: kill_dip(4 * SECOND, 2 * SECOND),
        ..VelocityConfig::default()
    };
    ramped
}

#[test]
fn splitting_a_ramped_clip_keeps_every_source_frame_in_place() {
    let original = ramped("ramp");
    let (project, track_id) = project_with(vec![original.clone()]);
    let mut timeline = Timeline::new(Arc::clone(&project), true);
    timeline.split("ramp", 2_700_000).expect("split");
    let result = applied(&project, timeline);
    let pieces = video_clips(&result, &track_id);
    assert_eq!(pieces.len(), 2);
    for time_us in (SECOND..5 * SECOND).step_by(37_000) {
        let piece = pieces
            .iter()
            .find(|piece| time_us >= piece.timeline_start_us && time_us < piece.end_us())
            .expect("covered");
        let expected = source_us_at(&original, time_us - original.timeline_start_us);
        let actual = source_us_at(piece, time_us - piece.timeline_start_us);
        assert!(
            (expected - actual).abs() < 60.0,
            "{time_us}: {expected} vs {actual}"
        );
    }
}

#[test]
fn ripple_delete_closes_the_gap_and_lift_delete_keeps_it() {
    let clips = vec![
        clip("a", 0, SECOND, 0),
        clip("b", SECOND, 2 * SECOND, 5 * SECOND),
        clip("c", 3 * SECOND, SECOND, 9 * SECOND),
    ];
    let (project, track_id) = project_with(clips);
    let ids = ["b".to_string()];

    let mut ripple = Timeline::new(Arc::clone(&project), true);
    ripple.ripple_delete(&ids);
    assert_eq!(
        layout(video_clips(&applied(&project, ripple), &track_id)),
        [(0, SECOND, 0), (SECOND, SECOND, 9 * SECOND)]
    );

    let mut lift = Timeline::new(Arc::clone(&project), true);
    lift.delete(&ids);
    assert_eq!(
        layout(video_clips(&applied(&project, lift), &track_id)),
        [(0, SECOND, 0), (3 * SECOND, SECOND, 9 * SECOND)]
    );
}

#[test]
fn slip_moves_only_the_source_and_stops_at_the_media_ends() {
    let (project, track_id) = project_with(vec![clip("a", SECOND, 2 * SECOND, 5 * SECOND)]);
    for (delta_us, expected_in_us) in [
        (1_500_000, 6_500_000),
        (-90 * SECOND as i64, 0),
        (90 * SECOND as i64, 58 * SECOND),
    ] {
        let mut timeline = Timeline::new(Arc::clone(&project), true);
        timeline.slip("a", delta_us);
        assert_eq!(
            layout(video_clips(&applied(&project, timeline), &track_id)),
            [(SECOND, 2 * SECOND, expected_in_us)]
        );
    }
}

#[test]
fn trimming_respects_neighbours_and_ripple_trim_pushes_them() {
    let clips = vec![
        clip("a", 0, SECOND, 5 * SECOND),
        clip("b", SECOND, SECOND, 10 * SECOND),
        clip("c", 2 * SECOND, SECOND, 20 * SECOND),
    ];
    let (project, track_id) = project_with(clips);

    let mut trim = Timeline::new(Arc::clone(&project), true);
    trim.trim("b", ClipEdge::End, 9 * SECOND);
    assert_eq!(
        video_clips(trim.project(), &track_id)[1].duration_us,
        SECOND
    );
    trim.trim("b", ClipEdge::End, 1_500_000);
    assert_eq!(
        video_clips(trim.project(), &track_id)[1].duration_us,
        500_000
    );

    let mut ripple_end = Timeline::new(Arc::clone(&project), true);
    ripple_end.ripple_trim("b", ClipEdge::End, 2_500_000);
    assert_eq!(
        layout(video_clips(&applied(&project, ripple_end), &track_id)),
        [
            (0, SECOND, 5 * SECOND),
            (SECOND, 1_500_000, 10 * SECOND),
            (2_500_000, SECOND, 20 * SECOND)
        ]
    );

    let mut ripple_start = Timeline::new(Arc::clone(&project), true);
    ripple_start.ripple_trim("b", ClipEdge::Start, 1_400_000);
    assert_eq!(
        layout(video_clips(&applied(&project, ripple_start), &track_id)),
        [
            (0, SECOND, 5 * SECOND),
            (SECOND, 600_000, 10_400_000),
            (1_600_000, SECOND, 20 * SECOND)
        ]
    );
}

#[test]
fn placing_or_moving_overlapping_clips_preserves_existing_and_uses_free_or_new_tracks() {
    let (project, track_id) = project_with(vec![clip("long", 0, 10 * SECOND, 0)]);
    let mut timeline = Timeline::new(Arc::clone(&project), true);
    assert!(timeline.place(
        &track_id,
        clip("second", 4 * SECOND, 2 * SECOND, 30 * SECOND)
    ));
    let after_second = applied(&project, timeline);
    assert_eq!(
        layout(video_clips(&after_second, &track_id)),
        [(0, 10 * SECOND, 0)],
        "existing video clip must never be overwritten"
    );
    let v2 = after_second
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Video && t.id != track_id)
        .expect("existing V2");
    assert_eq!(layout(&v2.clips), [(4 * SECOND, 2 * SECOND, 30 * SECOND)]);

    let after_second = Arc::new(after_second);
    let mut timeline = Timeline::new(Arc::clone(&after_second), true);
    assert!(timeline.place(
        &track_id,
        clip("third", 4 * SECOND, 2 * SECOND, 10 * SECOND)
    ));
    let after_third = applied(&after_second, timeline);
    let video_tracks: Vec<_> = after_third
        .tracks
        .iter()
        .filter(|t| t.kind == vel_schema::TrackKind::Video)
        .collect();
    assert_eq!(
        video_tracks.len(),
        3,
        "when all video tracks overlap, a new video track must be inserted"
    );
    assert!(video_tracks.iter().any(
        |t| t.name == "Video 3" && layout(&t.clips) == [(4 * SECOND, 2 * SECOND, 10 * SECOND)]
    ));
    assert_eq!(
        layout(video_clips(&after_third, &track_id)),
        [(0, 10 * SECOND, 0)]
    );

    let mut with_audio = after_third.clone();
    with_audio.assets.insert(
        "bgm".to_string(),
        MediaAsset {
            kind: MediaKind::Audio,
            ..asset("bgm", 20)
        },
    );
    with_audio.audio_sync.bgm_asset_id = Some("bgm".to_string());
    let a1_id = with_audio
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("A1")
        .id
        .clone();
    let with_audio = Arc::new(with_audio);
    let mut timeline = Timeline::new(Arc::clone(&with_audio), true);
    assert!(timeline.place(&a1_id, clip("aud1", SECOND, 2 * SECOND, 0)));
    let after_aud1 = applied(&with_audio, timeline);
    assert!(!after_aud1.audio_sync.uses_track_clips);
    let a2 = after_aud1
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Audio && t.id != a1_id)
        .expect("existing A2");
    assert_eq!(layout(&a2.clips), [(SECOND, 2 * SECOND, 0)]);

    let after_aud1 = Arc::new(after_aud1);
    let mut timeline = Timeline::new(Arc::clone(&after_aud1), true);
    assert!(timeline.place(&a1_id, clip("aud2", SECOND, 2 * SECOND, 0)));
    let after_aud2 = applied(&after_aud1, timeline);
    let audio_tracks: Vec<_> = after_aud2
        .tracks
        .iter()
        .filter(|t| t.kind == vel_schema::TrackKind::Audio)
        .collect();
    assert_eq!(
        audio_tracks.len(),
        3,
        "when all audio tracks overlap, a new audio track must be inserted"
    );
    assert!(
        audio_tracks
            .iter()
            .any(|t| t.clips.iter().any(|c| c.id == "aud2"))
    );

    let (move_proj, v1_id) = project_with(vec![
        clip("first", 0, 4 * SECOND, 0),
        clip("mover", 4 * SECOND, 2 * SECOND, 5 * SECOND),
    ]);
    let mut move_tl = Timeline::new(Arc::clone(&move_proj), true);
    move_tl.move_clips(&["mover".to_string()], -(3 * SECOND as i64), 0);
    let after_move = applied(&move_proj, move_tl);
    assert_eq!(
        layout(video_clips(&after_move, &v1_id)),
        [(0, 4 * SECOND, 0)],
        "moving a clip over an existing clip must not overwrite it"
    );
    let v2_move = after_move
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Video && t.id != v1_id)
        .expect("V2");
    assert_eq!(layout(&v2_move.clips), [(SECOND, 2 * SECOND, 5 * SECOND)]);
}

#[test]
fn moving_linked_clips_shifts_only_dragged_track_kind_and_bgm_moves_across_audio_lanes() {
    let (base, v1_id) = project_with(vec![clip("v1", 0, 2 * SECOND, 0)]);
    let mut proj = (*base).clone();
    let a1_id = proj
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("A1")
        .id
        .clone();
    let a2_idx = proj
        .tracks
        .iter()
        .rposition(|t| t.kind == vel_schema::TrackKind::Audio)
        .expect("A2");
    let a2_id = proj.tracks[a2_idx].id.clone();
    proj.tracks[a2_idx]
        .clips
        .push(clip("v1-audio", 0, 2 * SECOND, 0));
    let proj = Arc::new(proj);

    let mut tl = Timeline::new(Arc::clone(&proj), true);
    tl.move_clips(
        &["v1".to_string(), "v1-audio".to_string()],
        SECOND as i64,
        -1,
    );
    let up = applied(&proj, tl);
    let v2_id = up
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Video && t.id != v1_id)
        .expect("V2")
        .id
        .clone();
    assert_eq!(
        up.tracks
            .iter()
            .find(|t| t.id == v2_id)
            .unwrap()
            .clips
            .len(),
        1,
        "video must move from V1 to V2"
    );
    assert_eq!(
        up.tracks.iter().find(|t| t.id == a2_id).unwrap().clips[0].timeline_start_us,
        SECOND,
        "linked audio must follow horizontally on A2 without jumping to A1"
    );

    let up = Arc::new(up);
    let mut tl = Timeline::new(Arc::clone(&up), true);
    tl.move_clips(&["v1".to_string(), "v1-audio".to_string()], 0, 1);
    let down = applied(&up, tl);
    assert_eq!(
        down.tracks
            .iter()
            .find(|t| t.id == v1_id)
            .unwrap()
            .clips
            .len(),
        1,
        "video must move back down from V2 to V1 even when linked audio is on bottom A2"
    );
    assert_eq!(
        down.tracks
            .iter()
            .find(|t| t.id == a2_id)
            .unwrap()
            .clips
            .len(),
        1
    );

    let down = Arc::new(down);
    let mut tl = Timeline::new(Arc::clone(&down), true);
    tl.move_clips(&["v1-audio".to_string(), "v1".to_string()], 0, -1);
    let audio_up = applied(&down, tl);
    assert_eq!(
        audio_up
            .tracks
            .iter()
            .find(|t| t.id == a1_id)
            .unwrap()
            .clips
            .len(),
        1,
        "dragging linked audio first must move audio to A1"
    );
    assert_eq!(
        audio_up
            .tracks
            .iter()
            .find(|t| t.id == v1_id)
            .unwrap()
            .clips
            .len(),
        1,
        "parent video must remain on V1 when dragging linked audio"
    );

    let mut blocked = (*down).clone();
    let v2_idx = blocked
        .tracks
        .iter()
        .position(|t| t.id == v2_id)
        .expect("V2");
    blocked.tracks[v2_idx]
        .clips
        .push(clip("blocker", 0, 4 * SECOND, 0));
    let blocked = Arc::new(blocked);
    let mut tl = Timeline::new(Arc::clone(&blocked), true);
    tl.move_clips(&["v1".to_string(), "v1-audio".to_string()], 0, -1);
    let stacked = applied(&blocked, tl);
    assert!(
        stacked
            .tracks
            .iter()
            .any(|t| t.name == "Video 3" && t.clips.iter().any(|c| c.id == "v1")),
        "dragging onto occupied V2 must place clip on a new Video 3 instead of bouncing back to V1"
    );

    let mut with_bgm = (*base).clone();
    with_bgm.assets.insert(
        "bgm".to_string(),
        MediaAsset {
            kind: MediaKind::Audio,
            ..asset("bgm", 12)
        },
    );
    with_bgm.audio_sync.bgm_asset_id = Some("bgm".to_string());
    with_bgm.audio_sync.markers.push(vel_schema::BeatMarker {
        id: "b1".to_string(),
        time_us: SECOND,
        kind: vel_schema::BeatKind::Drop,
        energy: 1.0,
        source: vel_schema::BeatSource::AutoFft,
    });
    let with_bgm = Arc::new(with_bgm);
    let mut tl = Timeline::new(Arc::clone(&with_bgm), false);
    let moved_id = tl
        .move_bgm_with_lane(2 * SECOND, 1)
        .expect("materialized bgm clip");
    let bgm_moved = applied(&with_bgm, tl);
    assert!(bgm_moved.audio_sync.uses_track_clips);
    assert_eq!(bgm_moved.audio_sync.markers[0].time_us, 3 * SECOND);
    let a2_after = bgm_moved.tracks.iter().find(|t| t.id == a2_id).expect("A2");
    assert_eq!(a2_after.clips.len(), 1);
    assert_eq!(a2_after.clips[0].id, moved_id);
    assert_eq!(a2_after.clips[0].timeline_start_us, 2 * SECOND);
}

#[test]
fn linked_audio_follows_only_while_linked_selection_is_on() {
    let (project, _) = project_with(vec![clip("v", 0, 2 * SECOND, SECOND)]);
    let mut project = (*project).clone();
    let audio_track = project.tracks.len() - 1;
    project.tracks[audio_track]
        .clips
        .push(clip(&linked_audio_id("v"), 0, 2 * SECOND, SECOND));
    let project = Arc::new(project);
    let audio_start = |timeline: &Timeline| {
        timeline
            .clip(&linked_audio_id("v"))
            .map(|clip| clip.timeline_start_us)
    };

    let mut linked = Timeline::new(Arc::clone(&project), true);
    linked.move_clips(&["v".to_string()], SECOND as i64, 0);
    assert_eq!(audio_start(&linked), Some(SECOND));

    let mut unlinked = Timeline::new(Arc::clone(&project), false);
    unlinked.move_clips(&["v".to_string()], SECOND as i64, 0);
    assert_eq!(audio_start(&unlinked), Some(0));

    let mut split = Timeline::new(Arc::clone(&project), true);
    let right = split.split("v", SECOND).expect("split");
    let result = applied(&project, split);
    assert!(result.find_clip(&linked_audio_id(&right)).is_some());
}

#[test]
fn locked_tracks_ignore_edits() {
    let (project, track_id) = project_with(vec![clip("a", 0, SECOND, 0)]);
    let mut project = (*project).clone();
    for track in &mut project.tracks {
        track.locked = track.id == track_id;
    }
    let mut timeline = Timeline::new(Arc::new(project), true);
    timeline.delete(&["a".to_string()]);
    timeline.move_clips(&["a".to_string()], 500_000, 0);
    assert!(timeline.split("a", 500_000).is_none());
    assert!(timeline.into_ops().is_empty());
}

#[test]
fn speed_changes_keep_the_same_footage_and_the_curve_shape() {
    let (project, track_id) = project_with(vec![ramped("ramp")]);
    let before = ramped("ramp");
    let span_us = source_us_at(&before, before.duration_us) - before.source_in_us as f64;
    let mut timeline = Timeline::new(Arc::clone(&project), true);
    timeline.set_average_speed("ramp", span_us / before.duration_us as f64 * 2.0);
    let after = &video_clips(&applied(&project, timeline), &track_id)[0].clone();
    assert!(
        after.duration_us.abs_diff(2 * SECOND) < 17_000,
        "{}",
        after.duration_us
    );
    let next_span_us = source_us_at(after, after.duration_us) - after.source_in_us as f64;
    assert!(
        (next_span_us - span_us).abs() < 90_000.0,
        "{next_span_us} vs {span_us}"
    );
    assert!((speed_at(&after.velocity, SECOND) - 0.30).abs() < 0.02);
}

#[test]
fn param_keyframes_survive_a_split() {
    let mut animated = clip("a", 0, 4 * SECOND, 0);
    animated.start_param_animation(ClipParam::Scale, 0);
    animated.set_param_at(ClipParam::Scale, 4 * SECOND, 200.0);
    let (project, track_id) = project_with(vec![animated]);
    let mut timeline = Timeline::new(Arc::clone(&project), true);
    timeline.split("a", SECOND).expect("split");
    let result = applied(&project, timeline);
    let pieces = video_clips(&result, &track_id);
    assert!((pieces[0].param_at(ClipParam::Scale, SECOND) - 125.0).abs() < 0.1);
    assert!((pieces[1].param_at(ClipParam::Scale, 0) - 125.0).abs() < 0.1);
    assert!((pieces[1].param_at(ClipParam::Scale, 3 * SECOND) - 200.0).abs() < 0.1);
}

#[test]
fn cuts_snap_to_the_nearest_active_beat_without_moving_later_clips() {
    let clips = vec![
        clip("a", 0, 1_030_000, 5 * SECOND),
        clip("b", 1_030_000, 1_970_000, 20 * SECOND),
        clip("c", 3 * SECOND, SECOND, 40 * SECOND),
    ];
    let (project, track_id) = project_with(clips);
    let marker = |time_us, kind| BeatMarker {
        id: format!("m{time_us}"),
        time_us,
        kind,
        energy: 1.0,
        source: BeatSource::AutoFft,
    };
    let markers = [
        marker(1_000_000, BeatKind::Kick),
        marker(1_035_000, BeatKind::Snare),
        marker(3_050_000, BeatKind::Drop),
        marker(8_000_000, BeatKind::Kick),
    ];
    let beats = beat_times(&markers, |marker| {
        matches!(marker.kind, BeatKind::Kick | BeatKind::Drop)
    });
    let mut timeline = Timeline::new(Arc::clone(&project), true);
    let moved = timeline.snap_track_to_beats(&track_id, &beats, DEFAULT_BEAT_TOLERANCE_US);
    assert_eq!(moved, 2);
    assert_eq!(
        layout(video_clips(&applied(&project, timeline), &track_id)),
        [
            (0, SECOND, 5 * SECOND),
            (SECOND, 2_050_000, 19_970_000),
            (3_050_000, 950_000, 40_050_000)
        ]
    );
}

#[test]
fn impact_sounds_land_their_peak_on_the_beat_and_fill_missing_hits() {
    let (project, _) = project_with(Vec::new());
    let mut project = (*project).clone();
    let track = project.tracks.last_mut().expect("sfx track");
    track.clips.push(clip("boom", 1_900_000, 500_000, 0));
    let track_id = track.id.clone();
    let template = track.clips[0].clone();
    let project = Arc::new(project);
    let mut timeline = Timeline::new(Arc::clone(&project), true);
    let aligned = timeline.align_impacts(
        &track_id,
        &[2 * SECOND, 6 * SECOND],
        Some(&template),
        400_000,
        &|_| 120_000,
    );
    assert_eq!(aligned, 2);
    let result = applied(&project, timeline);
    let starts: Vec<TimeUs> = video_clips(&result, &track_id)
        .iter()
        .map(|clip| clip.timeline_start_us)
        .collect();
    assert_eq!(starts, [1_880_000, 5_880_000]);
}

fn assert_forward_only(clip: &Clip) {
    let lut = VelocityTimeLut::build(
        &clip.velocity,
        clip.duration_us,
        clip.source_in_us,
        Rational::FPS_60,
    );
    let mut previous = f64::MIN;
    for local_us in (0..=clip.duration_us).step_by(4_000) {
        let source_us = lut.sample(local_us).source_time_us;
        assert!(source_us >= previous, "source ran backwards at {local_us}");
        previous = source_us;
    }
}

#[test]
fn every_easing_keeps_source_time_moving_forward() {
    for easing in [
        KeyframeEasing::EasyEase,
        KeyframeEasing::Linear,
        KeyframeEasing::Whip,
    ] {
        let mut clip = ramped("ramp");
        ease_keyframes(&mut clip.velocity, &[0, 1, 2, 3, 4], easing);
        assert_forward_only(&clip);
    }
    let mut linear = ramped("ramp");
    ease_keyframes(
        &mut linear.velocity,
        &[0, 1, 2, 3, 4],
        KeyframeEasing::Linear,
    );
    let (a, b) = (&linear.velocity.keyframes[1], &linear.velocity.keyframes[2]);
    let middle = speed_at(&linear.velocity, (a.local_time_us + b.local_time_us) / 2);
    assert!((middle - (a.speed + b.speed) / 2.0).abs() < 0.01);
}

#[test]
fn inserting_a_keyframe_does_not_change_the_curve() {
    let before = ramped("ramp");
    let mut after = before.clone();
    let index = insert_keyframe(&mut after.velocity, after.duration_us, 1_720_000);
    assert_eq!(after.velocity.keyframes[index].local_time_us, 1_720_000);
    assert_eq!(
        after.velocity.keyframes.len(),
        before.velocity.keyframes.len() + 1
    );
    for local_us in (0..=before.duration_us).step_by(50_000) {
        let drift = source_us_at(&before, local_us) - source_us_at(&after, local_us);
        assert!(drift.abs() < 60.0, "{local_us}: {drift}");
    }
}

#[test]
fn pins_hold_their_source_frame_while_neighbours_change() {
    let mut clip = ramped("ramp");
    let pin_at = |clip: &Clip, local_us: TimeUs| BeatPin {
        id: format!("pin{local_us}"),
        anchor_id: "anchor".to_string(),
        beat_marker_id: None,
        local_time_us: local_us,
        source_time_us: source_us_at(clip, local_us).round() as TimeUs,
        style: VelocityStyleTemplate::PreKillSlowDip,
        locked: true,
    };
    let pins = vec![pin_at(&clip, SECOND), pin_at(&clip, 3 * SECOND)];
    clip.beat_pins = pins.clone();
    move_keyframe(&mut clip.velocity, 4 * SECOND, 2, 2 * SECOND, 1.1);
    let drift = |clip: &Clip| {
        pins.iter()
            .map(|pin| (source_us_at(clip, pin.local_time_us) - pin.source_time_us as f64).abs())
            .fold(0.0, f64::max)
    };
    assert!(drift(&clip) > 50_000.0);
    restore_pins(&mut clip, &pins);
    assert!(drift(&clip) < 200.0, "{}", drift(&clip));
    assert_forward_only(&clip);
}

#[test]
fn keyframes_cannot_cross_their_neighbours() {
    let mut velocity = VelocityConfig {
        enabled: true,
        keyframes: vec![
            VelocityKeyframe::linear(0, 1.0),
            VelocityKeyframe::linear(SECOND, 0.5),
            VelocityKeyframe::linear(2 * SECOND, 1.0),
        ],
        ..VelocityConfig::default()
    };
    move_keyframe(&mut velocity, 2 * SECOND, 1, 9 * SECOND, 99.0);
    assert_eq!(velocity.keyframes[1].local_time_us, 2 * SECOND - 10_000);
    assert_eq!(velocity.keyframes[1].speed, 20.0);
}

#[test]
fn velocity_ops_survive_duplicate_timestamps_nan_and_tiny_durations() {
    let mut velocity = VelocityConfig {
        enabled: true,
        keyframes: vec![
            VelocityKeyframe::linear(500_000, 1.0),
            VelocityKeyframe::linear(500_000, 2.5),
            VelocityKeyframe::linear(1_000_000, 1.0),
        ],
        ..VelocityConfig::default()
    };
    let s = speed_at(&velocity, 500_000);
    assert!(s.is_finite());
    let (l, r) = vel_engine::velocity_ops::split_keyframes(&velocity.keyframes, 500_000);
    assert!(l.iter().chain(&r).all(|kf| kf.speed.is_finite()
        && kf.handle_in.iter().all(|v| v.is_finite())
        && kf.handle_out.iter().all(|v| v.is_finite())));

    let before_times: Vec<TimeUs> = velocity.keyframes.iter().map(|k| k.local_time_us).collect();
    vel_engine::velocity_ops::rescale_curve(&mut velocity, 0.0);
    vel_engine::velocity_ops::rescale_curve(&mut velocity, f64::NAN);
    let after_times: Vec<TimeUs> = velocity.keyframes.iter().map(|k| k.local_time_us).collect();
    assert_eq!(before_times, after_times);

    let dip = vel_engine::velocity_ops::kill_dip(10, 5);
    assert!(
        dip.windows(2)
            .all(|w| w[0].local_time_us < w[1].local_time_us)
    );
}

#[test]
fn ripple_trim_pulls_staggered_layers_and_closes_gaps_without_touching_bgm_or_locked() {
    let mut project =
        ProjectSchema::new("multi-layer", 1920, 1080, Rational::FPS_60).with_editing_tracks();
    project
        .assets
        .insert("asset".to_string(), asset("asset", 60));

    let v1_id = primary_video_track(&project).expect("V1").id.clone();
    let v2_id = project
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Video && t.id != v1_id)
        .expect("V2")
        .id
        .clone();
    let mut v3 = vel_schema::Track::new("Video 3", vel_schema::TrackKind::Video);
    v3.locked = true;
    v3.clips.push(clip("v3_locked", 4 * SECOND, 3 * SECOND, 0));
    let v3_id = v3.id.clone();
    project.tracks.insert(0, v3);

    let bgm_id = vel_engine::edit_ops::bgm_track(&project)
        .expect("A1")
        .id
        .clone();
    let a2_id = project
        .tracks
        .iter()
        .find(|t| t.kind == vel_schema::TrackKind::Audio && t.id != bgm_id)
        .expect("A2")
        .id
        .clone();

    project
        .tracks
        .iter_mut()
        .find(|t| t.id == v1_id)
        .unwrap()
        .clips
        .push(clip("v1_c1", 0, 4 * SECOND, 0));
    project
        .tracks
        .iter_mut()
        .find(|t| t.id == v2_id)
        .unwrap()
        .clips
        .push(clip("v2_c2", 4 * SECOND, 4 * SECOND, 10 * SECOND));
    project
        .tracks
        .iter_mut()
        .find(|t| t.id == bgm_id)
        .unwrap()
        .clips
        .push(clip("bgm_clip", 0, 20 * SECOND, 0));
    let a2_track = project.tracks.iter_mut().find(|t| t.id == a2_id).unwrap();
    a2_track
        .clips
        .push(clip(&linked_audio_id("v1_c1"), 0, 4 * SECOND, 0));
    a2_track.clips.push(clip(
        &linked_audio_id("v2_c2"),
        4 * SECOND,
        4 * SECOND,
        10 * SECOND,
    ));

    let project = Arc::new(project);

    let mut trim_end = Timeline::new(Arc::clone(&project), true);
    let anchor = trim_end.ripple_trim_many(&["v1_c1".to_string()], ClipEdge::End, 2 * SECOND);
    assert_eq!(anchor, Some(2 * SECOND));
    let after_end = applied(&project, trim_end);
    assert_eq!(
        after_end.find_clip("v1_c1").unwrap().duration_us,
        2 * SECOND
    );
    assert_eq!(
        after_end
            .find_clip(&linked_audio_id("v1_c1"))
            .unwrap()
            .duration_us,
        2 * SECOND
    );
    assert_eq!(
        after_end.find_clip("v2_c2").unwrap().timeline_start_us,
        2 * SECOND
    );
    assert_eq!(
        after_end
            .find_clip(&linked_audio_id("v2_c2"))
            .unwrap()
            .timeline_start_us,
        2 * SECOND
    );
    assert_eq!(
        after_end.find_clip("v3_locked").unwrap().timeline_start_us,
        4 * SECOND
    );
    assert_eq!(
        after_end.find_clip("bgm_clip").unwrap().timeline_start_us,
        0
    );
    assert_eq!(
        after_end.find_clip("bgm_clip").unwrap().duration_us,
        20 * SECOND
    );
    assert!(
        after_end
            .tracks
            .iter()
            .find(|t| t.id == v3_id)
            .unwrap()
            .locked
    );

    let mut trim_start = Timeline::new(Arc::clone(&project), true);
    let anchor = trim_start.ripple_trim_many(&["v1_c1".to_string()], ClipEdge::Start, 1_500_000);
    assert_eq!(anchor, Some(0));
    let after_start = applied(&project, trim_start);
    let v1_c1 = after_start.find_clip("v1_c1").unwrap();
    assert_eq!(v1_c1.timeline_start_us, 0);
    assert_eq!(v1_c1.duration_us, 2_500_000);
    assert_eq!(v1_c1.source_in_us, 1_500_000);
    assert_eq!(
        after_start.find_clip("v2_c2").unwrap().timeline_start_us,
        2_500_000
    );
    assert_eq!(
        after_start
            .find_clip(&linked_audio_id("v2_c2"))
            .unwrap()
            .timeline_start_us,
        2_500_000
    );
    assert_eq!(
        after_start
            .find_clip("v3_locked")
            .unwrap()
            .timeline_start_us,
        4 * SECOND
    );

    let mut gap_proj = (*project).clone();
    gap_proj.find_clip_mut("v2_c2").unwrap().timeline_start_us = 6 * SECOND;
    gap_proj
        .find_clip_mut(&linked_audio_id("v2_c2"))
        .unwrap()
        .timeline_start_us = 6 * SECOND;
    let gap_proj = Arc::new(gap_proj);

    let mut close_fwd = Timeline::new(Arc::clone(&gap_proj), true);
    assert_eq!(
        close_fwd.ripple_close_gap(4 * SECOND, false),
        Some(4 * SECOND)
    );
    let after_fwd = applied(&gap_proj, close_fwd);
    assert_eq!(
        after_fwd.find_clip("v2_c2").unwrap().timeline_start_us,
        4 * SECOND
    );
    assert_eq!(
        after_fwd
            .find_clip(&linked_audio_id("v2_c2"))
            .unwrap()
            .timeline_start_us,
        4 * SECOND
    );

    let mut close_back = Timeline::new(Arc::clone(&gap_proj), true);
    assert_eq!(
        close_back.ripple_close_gap(5 * SECOND, true),
        Some(4 * SECOND)
    );
    let after_back = applied(&gap_proj, close_back);
    assert_eq!(
        after_back.find_clip("v2_c2").unwrap().timeline_start_us,
        5 * SECOND
    );
    assert_eq!(
        after_back.find_clip("bgm_clip").unwrap().timeline_start_us,
        0
    );
}
