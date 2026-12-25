use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Modifiers, Pixels, Point, TestAppContext, point, px};
use vel_engine::velocity_ops::{VelocityPreset, source_us_at, speed_at};
use vel_schema::{Clip, ClipParam, VelocityEngine, VelocityKeyframe};

use super::{SECOND, Studio, right_of};
use crate::state::WorkspaceTab;

fn open(cx: &mut TestAppContext) -> Studio {
    let studio = Studio::open(cx);
    studio.show(WorkspaceTab::Velocity, cx);
    studio.select(&studio.clip, cx);
    studio
}

fn keyframes(studio: &Studio) -> Vec<VelocityKeyframe> {
    studio.clip().velocity.keyframes
}

fn on_graph(studio: &Studio, time_us: u64, speed: f32, cx: &mut TestAppContext) -> Point<Pixels> {
    studio.with(cx, |ws, _, _| {
        let scale = ws.graph_scale();
        point(
            px(scale.left + ws.view.x_of(time_us)),
            px(scale.y_of(speed)),
        )
    })
}

fn click_at(studio: &Studio, at: Point<Pixels>, cx: &mut TestAppContext) {
    studio.drag(at, &[], cx, |_| {});
}

fn add_key(studio: &Studio, at_us: u64, cx: &mut TestAppContext) {
    studio.with(cx, |ws, _, cx| ws.go_to(at_us, cx));
    studio.press("shift-b", cx);
}

fn assert_plays_forward(clip: &Clip) {
    let steps: Vec<f64> = (0..=200)
        .map(|step| source_us_at(clip, clip.duration_us * step / 200))
        .collect();
    assert!(steps.windows(2).all(|pair| pair[1] >= pair[0]), "{steps:?}");
}

#[gpui_kit::test]
fn graph_and_timeline_share_one_time_axis(cx: &mut TestAppContext) {
    let studio = open(cx);
    studio.with(cx, |ws, _, cx| {
        ws.go_to(1_234_567, cx);
        ws.zoom_timeline(2.0, cx);
    });
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.areas.graph.get().left(), ws.areas.timeline.get().left());
        assert_eq!(
            ws.areas.graph.get().right(),
            ws.areas.timeline.get().right()
        );
        let project = ws.engine.project();
        let rows = crate::state::lane_rows(&project, WorkspaceTab::Velocity);
        assert!(
            rows.iter().any(|row| row.is_bgm && row.tag == "A1"),
            "music track A1 must remain visible in Velocity & Blur timeline"
        );
        assert!(crate::gestures::bgm_span(&project).is_some());
    });
}

#[gpui_kit::test]
fn keys_and_tangents_are_shaped_by_dragging(cx: &mut TestAppContext) {
    let studio = open(cx);
    add_key(&studio, 2 * SECOND, cx);
    assert_eq!(keyframes(&studio).len(), 3);
    let seq = studio.engine.committed_project().last_seq;

    let from = on_graph(&studio, 2 * SECOND, 1.0, cx);
    let to = on_graph(&studio, 2 * SECOND + 500_000, 3.0, cx);
    let middle = right_of(from, 20.0);
    studio.drag(
        from,
        &[(middle, Modifiers::default()), (to, Modifiers::default())],
        cx,
        |_| {},
    );
    let moved = keyframes(&studio);
    assert!(
        moved[1].local_time_us.abs_diff(2 * SECOND + 500_000) < 100_000,
        "{moved:?}"
    );
    assert!((moved[1].speed - 3.0).abs() < 0.1, "{moved:?}");
    assert_eq!(studio.engine.committed_project().last_seq, seq + 1);

    let kf = moved[1].clone();
    let next = moved[2].local_time_us;
    let reach_us = (f64::from(kf.handle_out[0]) * (next - kf.local_time_us) as f64) as u64;
    let handle = on_graph(
        &studio,
        kf.local_time_us + reach_us,
        kf.speed + kf.handle_out[1],
        cx,
    );
    studio.drag(
        handle,
        &[(right_of(handle, 2_000.0), Modifiers::default())],
        cx,
        |_| {},
    );
    assert_eq!(keyframes(&studio)[1].handle_out[0], 1.0);
    assert_plays_forward(&studio.clip());

    studio.press("secondary-z", cx);
    assert_eq!(keyframes(&studio), moved);
    studio.press("secondary-z", cx);
    assert_eq!(keyframes(&studio)[1].speed, 1.0);
}

#[gpui_kit::test]
fn double_clicking_the_graph_adds_a_key_and_delete_removes_it(cx: &mut TestAppContext) {
    let studio = open(cx);
    studio.press("u", cx);
    let center = studio.center("speed-graph", cx);
    let (time_us, speed) = studio.with(cx, |ws, _, _| {
        (
            ws.time_at_x(center.x),
            ws.graph_scale().speed_at(f32::from(center.y)),
        )
    });
    studio.drive(cx, |window, cx| window.double_click("speed-graph", cx));
    let added = keyframes(&studio);
    let index = added
        .iter()
        .position(|kf| kf.local_time_us.abs_diff(time_us) < 50_000)
        .expect("new keyframe");
    assert!((added[index].speed - speed).abs() < 0.05, "{added:?}");

    studio.type_into("kf-speed", "250", cx);
    assert_eq!(keyframes(&studio)[index].speed, 2.5);
    studio.click("del-kf", cx);
    assert_eq!(keyframes(&studio).len(), added.len() - 1);
}

#[gpui_kit::test]
fn easing_buttons_change_the_selected_key(cx: &mut TestAppContext) {
    let studio = open(cx);
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.click("add-kf", cx);
    studio.type_into("speed-here", "300", cx);
    let reaches = |studio: &Studio| {
        let kf = keyframes(studio)[1].clone();
        assert_eq!(kf.speed, 3.0);
        [kf.handle_in[0], kf.handle_out[0]]
    };
    studio.press("f9", cx);
    assert_eq!(reaches(&studio), [0.66, 0.66]);
    let kf = keyframes(&studio)[1].clone();
    assert_eq!([kf.handle_in[1], kf.handle_out[1]], [0.0, 0.0]);
    studio.click("whip", cx);
    assert!(reaches(&studio).contains(&0.85), "{:?}", reaches(&studio));
    studio.with(cx, |ws, _, _| ws.selected_keyframes.clear());
    studio.click("linear", cx);
    let clip = studio.clip();
    assert!((speed_at(&clip.velocity, SECOND / 2) - 2.0).abs() < 0.05);
    studio.click("f9-ease", cx);
    assert_eq!(reaches(&studio), [0.66, 0.66]);
    assert_plays_forward(&studio.clip());
}

#[gpui_kit::test]
fn a_pinned_frame_stays_on_its_beat_while_the_curve_changes(cx: &mut TestAppContext) {
    let studio = open(cx);
    add_key(&studio, SECOND, cx);
    add_key(&studio, 2 * SECOND, cx);
    add_key(&studio, 3 * SECOND, cx);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.click("pin-lock", cx);
    let pinned = studio.clip();
    assert_eq!(pinned.beat_pins.len(), 1);
    let pin = pinned.beat_pins[0].clone();
    let project = studio.engine.committed_project();
    let beat = project
        .audio_sync
        .markers
        .iter()
        .find(|marker| Some(&marker.id) == pin.beat_marker_id.as_ref())
        .expect("a beat next to the playhead");
    assert_eq!(pinned.timeline_start_us + pin.local_time_us, beat.time_us);

    let key = on_graph(&studio, SECOND, 1.0, cx);
    click_at(&studio, key, cx);
    studio.type_into("kf-speed", "160", cx);
    let clip = studio.clip();
    assert_ne!(clip.velocity.keyframes, pinned.velocity.keyframes);
    let source_us = source_us_at(&clip, pin.local_time_us);
    assert!(
        (source_us - pin.source_time_us as f64).abs() < 17_000.0,
        "{source_us} {pin:?}"
    );
    assert_plays_forward(&clip);
}

#[gpui_kit::test]
fn every_preset_applies_with_one_click(cx: &mut TestAppContext) {
    let studio = open(cx);
    for preset in VelocityPreset::ALL {
        studio.click(preset.label(), cx);
        let clip = studio.clip();
        assert!(
            clip.velocity.enabled && clip.velocity.keyframes.len() >= 3,
            "{preset:?}"
        );
        assert_plays_forward(&clip);
        studio.press("secondary-z", cx);
        assert!(keyframes(&studio).is_empty());
    }
    for (index, angle) in [180.0, 270.0, 360.0].into_iter().enumerate() {
        studio.click(("shutter", index), cx);
        assert_eq!(studio.clip().motion_blur.shutter_angle, angle);
        assert!(studio.clip().motion_blur.enabled);
    }
}

#[gpui_kit::test]
fn effect_controls_reach_the_clip(cx: &mut TestAppContext) {
    let studio = open(cx);
    for (index, engine) in [
        VelocityEngine::RifeV4,
        VelocityEngine::WgslOpticalFlow,
        VelocityEngine::FrameBlend,
        VelocityEngine::Nearest,
    ]
    .into_iter()
    .enumerate()
    {
        studio.click(("engine", index), cx);
        assert_eq!(studio.clip().velocity.engine, engine);
    }
    let before = studio.clip();
    for id in ["scene-cut-safe", "motion-blur", "couple-to-speed"] {
        studio.click(id, cx);
    }
    let after = studio.clip();
    assert_ne!(
        after.velocity.scene_cut_safe,
        before.velocity.scene_cut_safe
    );
    assert_ne!(after.motion_blur.enabled, before.motion_blur.enabled);
    assert_ne!(
        after.motion_blur.couple_to_speed,
        before.motion_blur.couple_to_speed
    );

    for (param, text, expected) in [
        (ClipParam::SceneCut, "0.4", 0.4),
        (ClipParam::ShutterAngle, "540", 540.0),
        (ClipParam::BlurAmount, "9", 4.0),
        (ClipParam::BlurSensitivity, "0.25", 0.25),
    ] {
        studio.type_into(
            gpui_kit::SharedString::from(format!("param-{param:?}")),
            text,
            cx,
        );
        let value = studio.clip().base_param(param);
        assert!((value - expected).abs() < 1e-3, "{param:?} {value}");
    }
    studio.click("samples-menu", cx);
    studio.choose("64", cx);
    assert_eq!(studio.clip().motion_blur.samples, 64);

    studio.with(cx, |ws, _, cx| {
        ws.toggled_sections.insert("velocity");
        cx.notify();
    });
    for (param, text, expected) in [
        (ClipParam::CameraShake, "80", 80.0),
        (ClipParam::PunchZoom, "35", 35.0),
        (ClipParam::Glow, "1.5", 1.5),
        (ClipParam::RgbSplit, "12", 12.0),
        (ClipParam::ShutterFlicker, "24", 24.0),
    ] {
        studio.type_into(
            gpui_kit::SharedString::from(format!("param-{param:?}")),
            text,
            cx,
        );
        let value = studio.clip().base_param(param);
        assert!((value - expected).abs() < 1e-3, "{param:?} {value}");
    }
    assert!(studio.clip().is_impact_enabled(ClipParam::ShutterFlicker));
    let was_enabled = studio.clip().is_impact_enabled(ClipParam::Glow);
    studio.click("enable-Glow", cx);
    assert_ne!(
        studio.clip().is_impact_enabled(ClipParam::Glow),
        was_enabled
    );
    studio.click("impact-reset", cx);
    for param in ClipParam::IMPACT {
        assert_eq!(studio.clip().base_param(param), param.default_value());
    }
}

#[gpui_kit::test]
fn the_stopwatch_records_changes_until_it_is_switched_off(cx: &mut TestAppContext) {
    let studio = open(cx);
    let track = |studio: &Studio| studio.clip().param_track(ClipParam::CameraShake).cloned();
    studio.with(cx, |ws, _, cx| ws.go_to(SECOND, cx));
    studio.click("stopwatch-CameraShake", cx);
    assert_eq!(track(&studio).expect("track").keyframes.len(), 1);
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.type_into("param-CameraShake", "50", cx);
    let recorded = track(&studio).expect("track");
    assert_eq!(recorded.keyframes.len(), 2);
    studio.type_into("param-CameraShake", "70", cx);
    assert_eq!(track(&studio).expect("track").keyframes.len(), 2);

    studio.click("stopwatch-CameraShake", cx);
    assert!(track(&studio).is_some());
    studio.choose("Remove Keyframes", cx);
    assert!(track(&studio).is_none());
    studio.press("secondary-z", cx);
    assert!(track(&studio).is_some());
}

#[gpui_kit::test]
fn marquee_box_selects_multiple_keyframes_for_batch_easing_and_delete(cx: &mut TestAppContext) {
    let studio = open(cx);
    add_key(&studio, SECOND, cx);
    add_key(&studio, 2 * SECOND, cx);
    add_key(&studio, 3 * SECOND, cx);
    assert_eq!(keyframes(&studio).len(), 5);

    studio.with(cx, |ws, _, _| ws.selected_keyframes.clear());
    let top_left = on_graph(&studio, SECOND / 2, 2.0, cx);
    let bottom_right = on_graph(&studio, 2 * SECOND + SECOND / 2, 0.2, cx);
    studio.drag(
        top_left,
        &[(bottom_right, Modifiers::default())],
        cx,
        |_| {},
    );
    studio.with(cx, |ws, _, _| {
        assert_eq!(
            ws.selected_keyframes.len(),
            2,
            "{:?}",
            ws.selected_keyframes
        );
        assert!(ws.selected_keyframes.contains(&1));
        assert!(ws.selected_keyframes.contains(&2));
    });

    studio.click("f9-ease", cx);
    let eased = keyframes(&studio);
    assert_eq!(eased[1].handle_in[0], 0.66);
    assert_eq!(eased[2].handle_in[0], 0.66);

    studio.click("linear", cx);
    let linear = keyframes(&studio);
    assert!(
        (linear[1].handle_in[0] - 1.0 / 3.0).abs() < 1e-4,
        "{linear:?}"
    );
    assert!(
        (linear[2].handle_in[0] - 1.0 / 3.0).abs() < 1e-4,
        "{linear:?}"
    );

    studio.click("del-kf", cx);
    assert_eq!(keyframes(&studio).len(), 3);
    studio.press("secondary-z", cx);
    assert_eq!(keyframes(&studio).len(), 5);
}

#[gpui_kit::test]
fn paint_loop_stays_within_frame_budget_across_workspaces_and_project_switch(
    cx: &mut TestAppContext,
) {
    let studio = open(cx);
    studio.click(VelocityPreset::SlowDip.label(), cx);
    for tab in WorkspaceTab::ALL {
        studio.show(tab, cx);
        let mut frame_ms = Vec::with_capacity(24);
        for step in 0..24u64 {
            let at_us = step * 100_000;
            let started = std::time::Instant::now();
            studio.with(cx, |ws, _, cx| ws.go_to(at_us, cx));
            frame_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        frame_ms.sort_by(|a, b| a.total_cmp(b));
        let median = frame_ms[frame_ms.len() / 2];
        let p95 = frame_ms[(frame_ms.len() * 95 / 100).min(frame_ms.len() - 1)];
        let budget = if cfg!(debug_assertions) {
            if std::env::var_os("CI").is_some() {
                150.0
            } else {
                60.0
            }
        } else {
            8.33
        };
        println!("UI_PAINT[{tab:?}]: median={median:.2}ms p95={p95:.2}ms budget={budget:.2}ms");
        assert!(
            median <= budget,
            "UI paint median exceeded budget on {tab:?}: {median:.2}ms > {budget:.2}ms"
        );
    }

    let fresh = studio.root.path().join("Switched.vproj");
    studio
        .engine
        .create_project("Switched", &fresh, 1920, 1080, vel_schema::Rational::FPS_60)
        .expect("switch project");
    studio.drive(cx, |window, cx| window.render_frame(cx));
    studio.with(cx, |ws, _, _| {
        assert!(ws.selected_clips.is_empty());
        assert!(ws.selected_keyframes.is_empty());
        assert!(ws.media.waveform(&studio.video).is_none());
    });
}

#[gpui_kit::test]
fn rsmb_profiles_fragmovie_recipes_impact_dip_and_marker_sync_work(cx: &mut TestAppContext) {
    let studio = open(cx);
    studio.click(("rsmb-profile", 2usize), cx);
    let blur = studio.clip().motion_blur;
    assert!(blur.enabled);
    assert_eq!(blur.shutter_angle, 270.0);
    assert!((blur.blur_amount - 1.15).abs() < 0.01);
    assert!(blur.couple_to_speed);
    assert!(blur.hud_protection.enabled);

    studio.click(("rsmb-profile", 0usize), cx);
    assert!(!studio.clip().motion_blur.enabled);

    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.click("impact-dip", cx);
    let dipped = studio.clip();
    assert!(dipped.velocity.enabled);
    assert!((speed_at(&dipped.velocity, 2 * SECOND) - 0.18).abs() < 0.06);
    assert_plays_forward(&dipped);

    studio.with(cx, |ws, _, cx| {
        ws.go_to(1_200_000, cx);
        ws.add_marker(cx);
        ws.go_to(2_800_000, cx);
        ws.add_marker(cx);
    });
    assert_eq!(studio.clip().markers.len(), 2);
    studio.click("sync-markers", cx);
    let synced = studio.clip();
    assert_eq!(synced.beat_pins.len(), 2);
    assert_plays_forward(&synced);

    let seq_before = studio.engine.committed_project().last_seq;
    studio.click("Valorant Flick", cx);
    let val = studio.clip();
    assert_eq!(studio.engine.committed_project().last_seq, seq_before + 1);
    assert!(val.velocity.enabled);
    assert!(val.motion_blur.enabled && val.motion_blur.couple_to_speed);
    assert_eq!(val.motion_blur.shutter_angle, 270.0);
    assert!(!val.effects.is_empty());
    assert_plays_forward(&val);

    studio.click("PUBG Sniper", cx);
    assert_eq!(studio.clip().motion_blur.shutter_angle, 180.0);

    studio.click("Overwatch Rush", cx);
    assert_eq!(studio.clip().motion_blur.shutter_angle, 360.0);
    assert_plays_forward(&studio.clip());
}

fn wait_idle(studio: &Studio, cx: &mut TestAppContext) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let busy = studio.with(cx, |ws, _, _| ws.busy.is_some());
        if !busy {
            studio.drive(cx, |window, cx| window.render_frame(cx));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for background auto-twixtor scan");
}

#[gpui_kit::test]
fn auto_twixtor_one_button_macros_and_collapsible_advanced_graph(cx: &mut TestAppContext) {
    let studio = open(cx);
    studio
        .engine
        .set_asset_role(&studio.video, vel_schema::ClipRole::KillClip)
        .expect("set kill role");
    let seq_before = studio.engine.committed_project().last_seq;
    studio.click("auto-twixtor-assemble", cx);
    wait_idle(&studio, cx);
    assert!(studio.engine.committed_project().last_seq > seq_before);
    let clips = studio.cuts();
    assert!(!clips.is_empty());
    assert!(clips[0].velocity.enabled);
    assert!(clips[0].motion_blur.enabled && clips[0].motion_blur.couple_to_speed);

    let seq_after_assemble = studio.engine.committed_project().last_seq;
    studio.type_into("macro-twixtor-depth", "90", cx);
    assert!(studio.engine.committed_project().last_seq > seq_after_assemble);
    studio.with(cx, |ws, _, _| {
        assert!((ws.twixtor_depth - 0.90).abs() < 0.01);
        assert!(ws.is_advanced_graph_open());
    });

    studio.click("toggle-advanced-graph", cx);
    studio.with(cx, |ws, _, _| assert!(!ws.is_advanced_graph_open()));
    studio.click("toggle-advanced-graph", cx);
    studio.with(cx, |ws, _, _| assert!(ws.is_advanced_graph_open()));
}

#[gpui_kit::test]
fn en_ko_bidirectional_audit_zero_overflow_and_zero_rescan_macros(cx: &mut TestAppContext) {
    use gpui_kit::base::test_support::snapshots;
    use vel_schema::UiLocale;

    assert_eq!(
        UiLocale::resolve_from_tag(Some("ko_KR.UTF-8")),
        UiLocale::Ko
    );
    assert_eq!(UiLocale::resolve_from_tag(Some("ko-KR")), UiLocale::Ko);
    assert_eq!(
        UiLocale::resolve_from_tag(Some("en_US.UTF-8")),
        UiLocale::En
    );
    assert_eq!(UiLocale::resolve_from_tag(None), UiLocale::En);

    for &key in crate::i18n::ALL_STR_KEYS {
        let en = crate::i18n::t(UiLocale::En, key);
        let ko = crate::i18n::t(UiLocale::Ko, key);
        assert!(!en.trim().is_empty(), "empty EN string for {key:?}");
        assert!(!ko.trim().is_empty(), "empty KO string for {key:?}");
    }

    let studio = open(cx);
    studio
        .engine
        .set_asset_role(&studio.video, vel_schema::ClipRole::KillClip)
        .expect("set kill role");
    studio.click("auto-twixtor-assemble", cx);
    wait_idle(&studio, cx);
    let scans_after_initial = studio.engine.vod_scan_count();

    for (id, val) in [
        ("macro-twixtor-depth", "82"),
        ("macro-whip-snap", "88"),
        ("macro-footage-mix", "45"),
        ("macro-impact-intensity", "75"),
    ] {
        studio.type_into(id, val, cx);
    }
    assert_eq!(
        studio.engine.vod_scan_count(),
        scans_after_initial,
        "all 4 macro dials must reuse cached scan data with 0 vod rescans"
    );
    studio.with(cx, |ws, _, _| {
        assert!((ws.twixtor_depth - 0.82).abs() < 0.01);
        assert!((ws.whip_snap - 0.88).abs() < 0.01);
        assert!((ws.footage_mix - 0.45).abs() < 0.01);
        assert!((ws.impact_intensity - 0.75).abs() < 0.01);
    });
    let assembled = studio.cuts().into_iter().next().expect("assembled clip");
    assert!(
        (assembled.adjust.impact_intensity - 0.75).abs() < 0.01,
        "macro impact intensity must propagate to assembled clips"
    );

    let verify_layout = |studio: &Studio, expected_locale: UiLocale, cx: &mut TestAppContext| {
        studio.drive(cx, |window, _| {
            let viewport = window.viewport_size();
            let vw = f32::from(viewport.width);
            let vh = f32::from(viewport.height);
            let snaps = snapshots(window);
            let find_box = |needle: &str| {
                snaps
                    .iter()
                    .find(|s| {
                        s.visible()
                            && s.path()
                                .iter()
                                .any(|id| id.to_string() == needle)
                    })
                    .map(|s| {
                        let b = s.bounds();
                        (
                            f32::from(b.left()),
                            f32::from(b.top()),
                            f32::from(b.right()),
                            f32::from(b.bottom()),
                            s.label().unwrap_or_default().to_string(),
                        )
                    })
            };
            let check_row_no_overlap = |ids: &[&str], row_name: &str| {
                let mut boxes: Vec<(&str, f32, f32, f32, f32)> = Vec::new();
                for &id in ids {
                    let (l, t, r, b, label) = find_box(id)
                        .unwrap_or_else(|| panic!("[{expected_locale:?}] missing {id} in {row_name}"));
                    assert!(
                        l >= -0.5 && t >= -0.5 && r <= vw + 0.5 && b <= vh + 0.5,
                        "[{expected_locale:?}] {id} ({label}) out of viewport ({l},{t},{r},{b}) vs {vw}x{vh}"
                    );
                    assert!(
                        r > l && b > t,
                        "[{expected_locale:?}] {id} collapsed bounds ({l},{t},{r},{b})"
                    );
                    boxes.push((id, l, t, r, b));
                }
                boxes.sort_by(|a, b| a.1.total_cmp(&b.1));
                for pair in boxes.windows(2) {
                    let overlap_x = pair[0].3 - pair[1].1;
                    let overlap_y = pair[0].4.min(pair[1].4) - pair[0].2.max(pair[1].2);
                    assert!(
                        overlap_x <= 1.0 || overlap_y <= 1.0,
                        "[{expected_locale:?}] overlap in {row_name}: {} ({:?}) vs {} ({:?})",
                        pair[0].0,
                        pair[0],
                        pair[1].0,
                        pair[1]
                    );
                }
            };

            check_row_no_overlap(
                &[
                    "app-menu",
                    "edit",
                    "velocity",
                    "beat",
                    "export",
                    "aspect-toggle",
                    "locale-toggle",
                    "top-export",
                ],
                "top-bar",
            );
            check_row_no_overlap(
                &[
                    "drop-kill-zone",
                    "drop-footage-zone",
                    "drop-bgm-zone",
                    "auto-twixtor-assemble",
                    "macro-twixtor-depth",
                    "macro-whip-snap",
                    "macro-footage-mix",
                    "macro-impact-intensity",
                ],
                "auto-twixtor-bar",
            );

            let assemble_label = find_box("auto-twixtor-assemble").unwrap().4;
            let expected_assemble = crate::i18n::t(expected_locale, crate::i18n::StrKey::AutoTwixtorBtn);
            assert_eq!(assemble_label, expected_assemble);
        });
    };

    verify_layout(&studio, UiLocale::En, cx);

    let timeline_before = studio.cuts().len();
    studio.click("locale-toggle", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.locale(), UiLocale::Ko);
    });
    assert_eq!(
        studio.cuts().len(),
        timeline_before,
        "switching locale must never reset the timeline"
    );
    verify_layout(&studio, UiLocale::Ko, cx);

    studio.click("aspect-toggle", cx);
    assert_eq!(
        studio.engine.committed_project().meta.output_aspect,
        vel_schema::OutputAspect::Vertical9x16
    );
    verify_layout(&studio, UiLocale::Ko, cx);

    studio.click("locale-toggle", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.locale(), UiLocale::En);
    });
}

#[gpui_kit::test]
fn rapid_aspect_and_locale_toggle_storm_preserves_state_and_bounds(cx: &mut TestAppContext) {
    use vel_schema::{OutputAspect, UiLocale};

    let studio = open(cx);
    let tabs = ["edit", "velocity", "beat", "export"];
    for step in 0..8usize {
        studio.click(tabs[step % tabs.len()], cx);
        studio.click("aspect-toggle", cx);
        studio.click("locale-toggle", cx);
        let expected_aspect = if step.is_multiple_of(2) {
            OutputAspect::Vertical9x16
        } else {
            OutputAspect::Landscape16x9
        };
        let expected_locale = if step.is_multiple_of(2) {
            UiLocale::Ko
        } else {
            UiLocale::En
        };
        assert_eq!(
            studio.engine.committed_project().meta.output_aspect,
            expected_aspect
        );
        studio.with(cx, |ws, _, _| {
            assert_eq!(ws.locale(), expected_locale);
            assert_eq!(
                ws.export.fill_frame,
                expected_aspect == OutputAspect::Vertical9x16
            );
        });
    }
}

#[gpui_kit::test]
fn velocity_workspace_shows_all_layers_and_moves_clips_across_tracks(cx: &mut TestAppContext) {
    let studio = open(cx);
    let v3_id = studio
        .engine
        .add_track(vel_schema::TrackKind::Video)
        .expect("Video 3");
    let a3_id = studio
        .engine
        .add_track(vel_schema::TrackKind::Audio)
        .expect("Audio 3");
    let v1_id = vel_engine::edit_ops::primary_video_track(&studio.engine.committed_project())
        .expect("V1")
        .id
        .clone();
    let a2_id = studio
        .engine
        .committed_project()
        .tracks
        .iter()
        .filter(|t| t.kind == vel_schema::TrackKind::Audio)
        .nth(1)
        .expect("A2")
        .id
        .clone();
    let linked_audio_id = vel_engine::edit_ops::linked_audio_id(&studio.clip);
    studio
        .engine
        .edit_timeline("Attach Linked Audio", false, false, |tl| {
            let mut audio = studio.clip();
            audio.id = linked_audio_id.clone();
            audio.asset_id = Some(studio.impact.clone());
            tl.place(&a2_id, audio);
        })
        .expect("linked audio");

    studio.drive(cx, |window, cx| window.render_frame(cx));
    studio.with(cx, |ws, _, _| {
        let project = ws.engine.project();
        let tags: Vec<String> = crate::state::lane_rows(&project, WorkspaceTab::Velocity)
            .into_iter()
            .map(|r| r.tag)
            .collect();
        assert_eq!(tags, ["FX", "V3", "V2", "V1", "A1", "A2", "A3"]);
    });

    let lane_center_y = |studio: &Studio, track_id: &str, cx: &mut TestAppContext| -> Pixels {
        studio.with(cx, |ws, _, _| {
            let row = ws
                .lane_rows()
                .into_iter()
                .find(|r| r.track_id == track_id)
                .expect("lane row");
            px(ws.rows_origin_y() + row.top + row.height * 0.5)
        })
    };

    let grab_v1 = studio.spot(&studio.clip, 0.4, cx);
    let overshoot_above_v3 = point(grab_v1.x, lane_center_y(&studio, &v3_id, cx) - px(40.0));
    studio.drag(
        grab_v1,
        &[(overshoot_above_v3, Modifiers::default())],
        cx,
        |_| {},
    );
    let after_up = studio.engine.committed_project();
    assert!(
        after_up
            .tracks
            .iter()
            .find(|t| t.id == v3_id)
            .unwrap()
            .clips
            .iter()
            .any(|c| c.id == studio.clip),
        "video clip with linked audio must move up to V3 even when cursor overshoots"
    );
    assert!(
        after_up
            .tracks
            .iter()
            .find(|t| t.id == a2_id)
            .unwrap()
            .clips
            .iter()
            .any(|c| c.id == linked_audio_id),
        "linked audio must stay on A2 when video moves to V3"
    );

    let grab_v3 = studio.spot(&studio.clip, 0.4, cx);
    let overshoot_below_v1 = point(grab_v3.x, lane_center_y(&studio, &a2_id, cx));
    studio.drag(
        grab_v3,
        &[(overshoot_below_v1, Modifiers::default())],
        cx,
        |_| {},
    );
    let after_down = studio.engine.committed_project();
    assert!(
        after_down
            .tracks
            .iter()
            .find(|t| t.id == v1_id)
            .unwrap()
            .clips
            .iter()
            .any(|c| c.id == studio.clip),
        "video clip with linked audio must move back down to V1"
    );

    let grab_a2 = studio.spot(&linked_audio_id, 0.4, cx);
    let overshoot_below_a3 = point(grab_a2.x, lane_center_y(&studio, &a3_id, cx) + px(40.0));
    studio.drag(
        grab_a2,
        &[(overshoot_below_a3, Modifiers::default())],
        cx,
        |_| {},
    );
    let after_audio_down = studio.engine.committed_project();
    assert!(
        after_audio_down
            .tracks
            .iter()
            .find(|t| t.id == a3_id)
            .unwrap()
            .clips
            .iter()
            .any(|c| c.id == linked_audio_id),
        "linked audio clip must move down to A3 while video stays on V1"
    );
    assert!(
        after_audio_down
            .tracks
            .iter()
            .find(|t| t.id == v1_id)
            .unwrap()
            .clips
            .iter()
            .any(|c| c.id == studio.clip)
    );

    let a1_id = vel_engine::edit_ops::bgm_track(&after_audio_down)
        .expect("A1")
        .id
        .clone();
    let grab_bgm = point(
        studio.spot(&studio.clip, 0.4, cx).x,
        lane_center_y(&studio, &a1_id, cx),
    );
    let drop_bgm_a2 = point(grab_bgm.x, lane_center_y(&studio, &a2_id, cx));
    studio.drag(grab_bgm, &[(drop_bgm_a2, Modifiers::default())], cx, |_| {});
    let after_bgm_move = studio.engine.committed_project();
    assert!(after_bgm_move.audio_sync.uses_track_clips);
    assert_eq!(
        after_bgm_move
            .tracks
            .iter()
            .find(|t| t.id == a2_id)
            .unwrap()
            .clips
            .len(),
        1,
        "virtual BGM must move from A1 to A2 when dragged across audio layers"
    );

    studio.press("secondary-z", cx);
    let undone_bgm = studio.engine.committed_project();
    assert!(!undone_bgm.audio_sync.uses_track_clips);
    assert!(
        undone_bgm
            .tracks
            .iter()
            .find(|t| t.id == a2_id)
            .unwrap()
            .clips
            .is_empty()
    );
}

#[gpui_kit::test]
fn presets_and_fragmovie_recipes_never_emit_procedural_sfx_sound(cx: &mut TestAppContext) {
    let studio = open(cx);
    assert_eq!(
        studio.engine.committed_project().audio_sync.sfx_punch_gain,
        0.0
    );
    studio.with(cx, |ws, _, _| assert!(!ws.sfx_punch_enabled));

    studio
        .engine
        .edit_beats("Legacy SFX Gain", false, |beats| {
            beats.sfx_punch_gain = 0.75
        })
        .expect("legacy sfx");
    studio.click(VelocityPreset::FreezeWhip.label(), cx);
    assert_eq!(
        studio.engine.committed_project().audio_sync.sfx_punch_gain,
        0.0
    );
    studio.with(cx, |ws, _, _| assert!(!ws.sfx_punch_enabled));

    studio
        .engine
        .edit_beats("Legacy SFX Gain 2", false, |beats| {
            beats.sfx_punch_gain = 0.75
        })
        .expect("legacy sfx");
    studio.with(cx, |ws, _, cx| {
        ws.apply_fragmovie_recipe(vel_engine::velocity_ops::FragmovieRecipe::ValorantFlick, cx);
    });
    assert_eq!(
        studio.engine.committed_project().audio_sync.sfx_punch_gain,
        0.0
    );
    studio.with(cx, |ws, _, _| assert!(!ws.sfx_punch_enabled));
}
