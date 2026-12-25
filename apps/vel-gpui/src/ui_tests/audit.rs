use std::collections::BTreeSet;

use gpui_kit::base::test_support::snapshots;
use gpui_kit::{
    AppContext as _, ElementId, InputEvent as _, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, TestAppContext, point, px,
};
use vel_engine::velocity_ops::VelocityPreset;
use vel_schema::{BeatKind, ClipParam, ProjectSchema, TimeUs};

use super::{SECOND, Studio};
use crate::state::{BGM_CLIP_ID, BrowserTab, Modal, WorkspaceTab};

type Setup = fn(&Studio, &mut TestAppContext);
type Spot = (
    &'static str,
    fn(&Studio, &mut TestAppContext) -> Point<Pixels>,
);

struct Page {
    enter: Setup,
    scope: &'static str,
    spots: &'static [Spot],
}

#[derive(Clone, PartialEq)]
struct Seen {
    committed: ProjectSchema,
    shown: ProjectSchema,
    ui: String,
}

struct Control {
    key: String,
    label: String,
    at: Point<Pixels>,
    is_current: bool,
    is_disabled: bool,
}

fn without_seq(project: &ProjectSchema) -> ProjectSchema {
    ProjectSchema {
        last_seq: 0,
        ..project.clone()
    }
}

fn look(studio: &Studio, cx: &mut TestAppContext) -> Seen {
    let has_prompt = cx.did_prompt_for_paths() || cx.did_prompt_for_new_path();
    cx.update_window(studio.window.into(), |_, window, cx| {
        let ws = studio.ws.read(cx);
        let engine = &ws.engine;
        let inputs = [
            &ws.search,
            &ws.export.name,
            &ws.sequence_form.name,
            &ws.director_input,
        ]
        .map(|input| input.read(cx).value().to_string());
        let toasts: Vec<_> = ws
            .toasts
            .iter()
            .map(|toast| format!("{} {}", toast.title, toast.detail))
            .collect();
        let view = (
            ws.workspace,
            ws.browser_tab,
            ws.media_view_size,
            &ws.hidden_panels,
            &ws.toggled_sections,
        );
        let tools = (
            ws.tool,
            ws.snap,
            ws.pointer_snap,
            ws.follows_links,
            ws.is_skimming,
            ws.is_pin_locked,
            ws.auto_trim_bgm,
            ws.sfx_punch_enabled,
        );
        let picks = (
            &ws.selected_clips,
            &ws.selected_keyframes,
            &ws.selected_markers,
            (&ws.selected_asset, &ws.selected_assets, &ws.renaming_asset),
            (
                &ws.target_video_track,
                &ws.target_audio_track,
                &ws.selected_track,
                &ws.selected_tracks,
                &ws.track_heights,
            ),
            &ws.pinned_source_asset,
            ws.clipboard.len(),
            &ws.hidden_beats,
        );
        let monitor = (
            ws.monitor_zoom,
            ws.shows_hud_zones,
            ws.in_us,
            ws.out_us,
            ws.is_looping,
            ws.play_rate,
        );
        let form = &ws.export;
        let export = (
            (
                form.preset,
                form.width,
                form.height,
                form.fps,
                form.codec,
                form.quality,
            ),
            (
                form.use_rife,
                form.samples,
                form.include_audio,
                form.fill_frame,
            ),
            (form.uses_range, ws.export_run.is_active),
        );
        let sequence = &ws.sequence_form;
        let playback = (
            engine.current_playback_state(),
            engine.current_playback_rate(),
            engine.state.current_playback_quality(),
            engine.current_time_us(),
            engine.get_master_audio(),
        );
        let focus = window.focused(cx);
        let menu = ws.menu.as_ref().map(|_| "menu");
        let ui = format!(
            "{view:?}{tools:?}{picks:?}{monitor:?}{export:?}{playback:?}{inputs:?}{toasts:?}\
             {menu:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}{has_prompt}",
            ws.modal,
            ws.busy,
            ws.preferences,
            (ws.view, &ws.layout),
            focus,
            (sequence.width, sequence.height, sequence.fps, sequence.bpm),
            ws.is_source_open(),
            engine.list_backups().len(),
        );
        Seen {
            committed: without_seq(&engine.committed_project()),
            shown: without_seq(&engine.project()),
            ui,
        }
    })
    .expect("window")
}

fn controls(studio: &Studio, scope: &str, cx: &mut TestAppContext) -> Vec<Control> {
    let mut found: Vec<Control> = studio.drive(cx, |window, _| {
        snapshots(window)
            .iter()
            .filter(|element| element.visible())
            .map(|element| Control {
                key: element
                    .path()
                    .iter()
                    .filter(|id| !matches!(id, ElementId::View(_)))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("/"),
                label: element.label().unwrap_or_default().to_string(),
                at: element.bounds().center(),
                is_current: element.selected() == Some(true) || element.checked() == Some(true),
                is_disabled: element.disabled() == Some(true),
            })
            .filter(|control| control.key.contains(scope))
            .collect()
    });
    found.sort_by(|a, b| a.key.cmp(&b.key));
    found.dedup_by(|a, b| a.key == b.key);
    found
}

fn is_passive(key: &str) -> bool {
    let name = key.rsplit('/').next().unwrap_or_default();
    let parts = ["panel-", "lane-", "input-"];
    let names = [
        "dialog",
        "export-status",
        "music-header",
        "project-name",
        "scroll-x",
        "scroll-y",
        "stage",
        "top-bar",
        "velocity-root",
        "vu-meter",
    ];
    names.contains(&name)
        || (parts.iter().any(|part| name.starts_with(part)) && !name.contains("menu"))
}

fn press_at(
    studio: &Studio,
    position: Point<Pixels>,
    button: MouseButton,
    click_count: usize,
    cx: &mut TestAppContext,
) {
    let modifiers = Modifiers::default();
    studio.drive(cx, |window, cx| {
        let events = [
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }
            .to_platform_input(),
            MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            }
            .to_platform_input(),
            MouseUpEvent {
                button,
                position,
                modifiers,
                click_count,
            }
            .to_platform_input(),
        ];
        for event in events {
            window.dispatch_event(event, cx);
        }
    });
}

fn answer_prompts(cx: &mut TestAppContext) {
    while cx.did_prompt_for_paths() {
        cx.simulate_path_prompt_response(|_| None);
    }
    while cx.did_prompt_for_new_path() {
        cx.simulate_new_path_selection(|_| None);
    }
    cx.run_until_parked();
}

struct Audit {
    page: Page,
    studio: Studio,
    baseline: ProjectSchema,
    menus: BTreeSet<String>,
    silent: Vec<String>,
    is_dirty: bool,
}

impl Audit {
    fn new(page: Page, cx: &mut TestAppContext) -> Self {
        let studio = Studio::open(cx);
        arrange(&studio, cx);
        let baseline = without_seq(&studio.engine.committed_project());
        Self {
            page,
            studio,
            baseline,
            menus: BTreeSet::new(),
            silent: Vec::new(),
            is_dirty: true,
        }
    }

    fn reset(&mut self, cx: &mut TestAppContext) {
        if !std::mem::replace(&mut self.is_dirty, false) {
            return;
        }
        answer_prompts(cx);
        let engine = &self.studio.engine;
        engine.cancel_export();
        for _ in 0..40 {
            if without_seq(&engine.committed_project()) == self.baseline || !engine.undo() {
                break;
            }
        }
        if without_seq(&engine.committed_project()) == self.baseline && engine.can_undo() {
            let mut prefs = engine.load_preferences();
            if prefs.locale != vel_schema::UiLocale::En {
                prefs.locale = vel_schema::UiLocale::En;
                let _ = engine.save_preferences(prefs);
            }
            self.studio.reopen(cx);
        } else {
            self.studio = Studio::open(cx);
            arrange(&self.studio, cx);
            self.baseline = without_seq(&self.studio.engine.committed_project());
        }
        (self.page.enter)(&self.studio, cx);
        cx.run_until_parked();
    }

    fn press(
        &mut self,
        control: &Control,
        button: MouseButton,
        click_count: usize,
        cx: &mut TestAppContext,
    ) -> bool {
        self.reset(cx);
        let before = look(&self.studio, cx);
        press_at(&self.studio, control.at, button, click_count, cx);
        let has_changed = before != look(&self.studio, cx);
        self.is_dirty = has_changed;
        has_changed
    }

    fn check(&mut self, control: &Control, button: MouseButton, cx: &mut TestAppContext) {
        let has_changed = self.press(control, button, 1, cx);
        if !self.studio.with(cx, |ws, _, _| ws.menu.is_some()) {
            let needs_answer =
                button == MouseButton::Left && !control.is_current && !is_passive(&control.key);
            if needs_answer && !has_changed && !self.press(control, button, 2, cx) {
                self.silent
                    .push(format!("{} [{}]", control.key, control.label));
            }
            return;
        }
        let items = controls(&self.studio, "menu-item", cx);
        let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        if !self.menus.insert(labels.join("|")) {
            return;
        }
        for item in &items {
            if item.is_disabled || item.label == "Reveal in Finder" {
                continue;
            }
            self.is_dirty = true;
            self.reset(cx);
            let before = look(&self.studio, cx);
            press_at(&self.studio, control.at, button, 1, cx);
            press_at(&self.studio, item.at, MouseButton::Left, 1, cx);
            let after = look(&self.studio, cx);
            if before == after && !item.is_current {
                self.silent
                    .push(format!("{} > {}", control.key, item.label));
            }
        }
        self.is_dirty = true;
    }

    fn run(mut self, cx: &mut TestAppContext) {
        self.reset(cx);
        let mut targets = controls(&self.studio, self.page.scope, cx);
        assert!(!targets.is_empty(), "nothing under {}", self.page.scope);
        targets.retain(|control| !control.is_disabled);
        for control in &targets {
            self.check(control, MouseButton::Left, cx);
            self.check(control, MouseButton::Right, cx);
        }
        for (name, spot) in self.page.spots {
            self.reset(cx);
            let control = Control {
                key: name.to_string(),
                label: String::new(),
                at: spot(&self.studio, cx),
                is_current: false,
                is_disabled: false,
            };
            self.check(&control, MouseButton::Right, cx);
        }
        assert!(
            self.silent.is_empty(),
            "no response from\n{}",
            self.silent.join("\n")
        );
    }
}

fn arrange(studio: &Studio, cx: &mut TestAppContext) {
    let engine = &studio.engine;
    studio.with(cx, |ws, _, cx| ws.go_to(2 * SECOND, cx));
    studio.press("secondary-k", cx);
    engine
        .edit_beats("Markers", false, |beats| {
            beats.markers.clear();
            beats.sync.detection.kick_sensitivity = 0.2;
            for binding in &mut beats.sync.fx_bindings {
                binding.gain = 0.3;
            }
        })
        .expect("beats");
    for (at_us, kind) in [
        (SECOND / 2, BeatKind::Drop),
        (SECOND, BeatKind::Kick),
        (2 * SECOND + 60_000, BeatKind::Kick),
        (3 * SECOND, BeatKind::Kill),
    ] {
        engine.add_beat_marker(at_us, kind).expect("marker");
    }
    let last = studio.cuts()[1].id.clone();
    engine
        .apply_velocity_preset(&studio.clip, VelocityPreset::DoubleBounce)
        .expect("preset");
    for clip_id in [&studio.clip, &last] {
        engine
            .edit_clip("Dress", clip_id, false, |clip| {
                let params = [
                    ClipParam::SceneCut,
                    ClipParam::ShutterAngle,
                    ClipParam::BlurAmount,
                    ClipParam::BlurSensitivity,
                ]
                .into_iter()
                .chain([ClipParam::PositionX, ClipParam::PositionY, ClipParam::Scale])
                .chain([ClipParam::Rotation, ClipParam::Opacity])
                .chain([ClipParam::CropLeft, ClipParam::CropRight])
                .chain([ClipParam::CropTop, ClipParam::CropBottom])
                .chain(ClipParam::IMPACT)
                .chain([
                    ClipParam::VolumeDb,
                    ClipParam::FadeIn,
                    ClipParam::FadeOut,
                ]);
                for param in params {
                    let (min, max) = param.range();
                    clip.set_base_param(param, min + (max - min) * 0.37);
                }
            })
            .expect("dress");
    }
    engine
        .place_asset(&studio.impact, None, 3 * SECOND, None)
        .expect("impact");
}

fn enter(studio: &Studio, workspace: WorkspaceTab, cx: &mut TestAppContext) {
    studio.show(workspace, cx);
    studio.select(&studio.clip, cx);
    studio.with(cx, |ws, _, cx| {
        ws.go_to(SECOND, cx);
        ws.fit_timeline(cx);
        ws.zoom_timeline(1.1, cx);
        ws.in_us = Some(SECOND / 4);
        ws.out_us = Some(3 * SECOND);
        for page in ["edit", "velocity", "beat", "export"] {
            for (side, share) in [
                ("left", 0.22),
                ("right", 0.72),
                ("top", 0.58),
                ("graph", 0.52),
            ] {
                ws.layout.insert(format!("{page}.{side}"), share);
            }
        }
    });
}

fn at_time(studio: &Studio, time_us: TimeUs, y: f32, cx: &mut TestAppContext) -> Point<Pixels> {
    studio.with(cx, |ws, _, _| {
        ws.areas.timeline.get().origin + point(px(ws.view.x_of(time_us)), px(y))
    })
}

const CLIP: Spot = ("clip", |studio, cx| studio.spot(&studio.clip, 0.3, cx));
const LANE: Spot = ("lane", |studio, cx| {
    let clip = studio.spot(&studio.clip, 0.3, cx);
    let empty = at_time(studio, 6 * SECOND, 0.0, cx);
    point(empty.x, clip.y)
});
const FLAG: Spot = ("marker flag", |studio, cx| {
    at_time(studio, SECOND, 20.0, cx)
});
const KEYFRAME: Spot = ("keyframe", |studio, cx| {
    let kf = studio.clip().velocity.keyframes[1].clone();
    studio.with(cx, |ws, _, _| {
        let scale = ws.graph_scale();
        point(
            px(scale.left + ws.view.x_of(kf.local_time_us)),
            px(scale.y_of(kf.speed)),
        )
    })
});

fn on_edit(studio: &Studio, cx: &mut TestAppContext) {
    enter(studio, WorkspaceTab::Edit, cx);
}

fn on_velocity(studio: &Studio, cx: &mut TestAppContext) {
    enter(studio, WorkspaceTab::Velocity, cx);
    studio.with(cx, |ws, _, _| ws.selected_keyframes = BTreeSet::from([1]));
}

fn on_beat(studio: &Studio, cx: &mut TestAppContext) {
    enter(studio, WorkspaceTab::BeatSync, cx);
}

fn on_export(studio: &Studio, cx: &mut TestAppContext) {
    enter(studio, WorkspaceTab::Export, cx);
}

fn on_transitions(studio: &Studio, cx: &mut TestAppContext) {
    on_edit(studio, cx);
    studio.with(cx, |ws, _, _| ws.browser_tab = BrowserTab::Transitions);
}

fn with_nothing_selected(studio: &Studio, cx: &mut TestAppContext) {
    on_edit(studio, cx);
    studio.with(cx, |ws, _, _| ws.select_clips(Vec::new()));
}

fn with_music_selected(studio: &Studio, cx: &mut TestAppContext) {
    on_edit(studio, cx);
    studio.with(cx, |ws, _, _| {
        ws.select_clips(vec![BGM_CLIP_ID.to_string()])
    });
}

fn with_source_open(studio: &Studio, cx: &mut TestAppContext) {
    on_edit(studio, cx);
    studio.with(cx, |ws, _, cx| {
        ws.open_source(&studio.video, cx);
        ws.go_to(SECOND, cx);
    });
}

fn in_dialog(modal: Modal, studio: &Studio, cx: &mut TestAppContext) {
    on_edit(studio, cx);
    studio.with(cx, |ws, window, cx| ws.open_modal(modal, window, cx));
}

#[gpui_kit::test]
fn every_shortcut_in_the_matrix_responds(cx: &mut TestAppContext) {
    let page = Page {
        enter: on_edit,
        scope: "",
        spots: &[],
    };
    let mut audit = Audit::new(page, cx);
    for keys in [
        "secondary-2",
        "secondary-3",
        "secondary-4",
        "secondary-2 secondary-1",
        "space",
        "space space",
        "j",
        "l",
        "l k",
        "left",
        "right",
        "shift-left",
        "shift-right",
        "i",
        "o",
        "alt-x",
        "home",
        "end",
        "a",
        "shift-a",
        "c",
        "c v",
        "b",
        "y",
        "h",
        "z",
        "secondary-k",
        "secondary-b",
        "q",
        "w",
        "e",
        "alt-[",
        "alt-]",
        "backspace",
        "delete",
        "shift-backspace",
        "shift-delete",
        "s",
        "secondary-d",
        "secondary-c",
        "secondary-c secondary-v",
        "shift-b",
        "secondary-2 f9",
        "u",
        "m",
        "shift-m",
        "secondary-shift-m",
        "secondary-3 t t",
        "=",
        "-",
        "\\",
        "shift-z",
        "secondary-i",
        "secondary-e",
        "secondary-z",
        "secondary-z secondary-shift-z",
        "secondary-n",
        "secondary-o",
        "secondary-s",
        "secondary-,",
        "secondary-f",
    ] {
        audit.is_dirty = true;
        audit.reset(cx);
        let (first, last) = keys.rsplit_once(' ').unwrap_or(("", keys));
        for key in first.split_whitespace() {
            audit.studio.press(key, cx);
        }
        let before = look(&audit.studio, cx);
        audit.studio.press(last, cx);
        if before == look(&audit.studio, cx) {
            audit.silent.push(keys.to_string());
        }
    }
    assert!(audit.silent.is_empty(), "no response to {:?}", audit.silent);
}

macro_rules! audits {
    ($($name:ident: $enter:expr, $scope:literal, $spots:expr;)+) => {
        $(
            #[gpui_kit::test]
            fn $name(cx: &mut TestAppContext) {
                let page = Page { enter: $enter, scope: $scope, spots: $spots };
                Audit::new(page, cx).run(cx);
            }
        )+
    };
}

audits! {
    top_bar: on_edit, "/top-bar", &[];
    edit_browser: on_edit, "/panel-browser", &[];
    edit_transitions: on_transitions, "/panel-browser", &[];
    edit_monitor: on_edit, "/panel-monitor", &[];
    edit_source: with_source_open, "/panel-monitor", &[];
    edit_properties: on_edit, "/panel-inspector", &[];
    edit_sequence: with_nothing_selected, "/panel-inspector", &[];
    edit_music: with_music_selected, "/panel-inspector", &[];
    edit_timeline: on_edit, "/panel-timeline", &[];
    edit_clip_menu: on_edit, "/split-", &[CLIP];
    edit_lane_menu: on_edit, "/split-edit.left", &[LANE];
    velocity_browser: on_velocity, "/panel-browser", &[];
    velocity_monitor: on_velocity, "/panel-monitor", &[];
    velocity_effects: on_velocity, "/panel-inspector", &[];
    velocity_graph: on_velocity, "/panel-graph", &[KEYFRAME];
    velocity_timeline: on_velocity, "/panel-timeline", &[];
    velocity_edges: on_velocity, "/split-", &[];
    beat_browser: on_beat, "/panel-browser", &[];
    beat_monitor: on_beat, "/panel-monitor", &[];
    beat_detection: on_beat, "/panel-inspector", &[];
    beat_timeline: on_beat, "/panel-timeline", &[FLAG];
    beat_edges: on_beat, "/split-", &[];
    export_presets: on_export, "/panel-browser", &[];
    export_preview: on_export, "/panel-monitor", &[];
    export_settings: on_export, "/panel-inspector", &[];
    export_footer: on_export, "/export-footer", &[];
    export_edges: on_export, "/split-", &[];
    new_project: |studio, cx| in_dialog(Modal::NewProject, studio, cx), "/dialog/", &[];
    project_settings: |studio, cx| in_dialog(Modal::ProjectSettings, studio, cx), "/dialog/", &[];
    preferences: |studio, cx| in_dialog(Modal::Preferences, studio, cx), "/dialog/", &[];
    youtube: |studio, cx| in_dialog(Modal::YoutubeBgm, studio, cx), "/dialog/", &[];
    director: |studio, cx| in_dialog(Modal::Director, studio, cx), "/dialog/", &[];
}
