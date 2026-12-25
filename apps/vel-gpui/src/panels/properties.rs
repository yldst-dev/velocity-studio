use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, FontWeight, IntoElement, MouseButton, MouseDownEvent,
    SharedString, div, px,
};
use vel_engine::edit_ops::ClipEdge;
use vel_engine::editing::audio_target_id;
use vel_engine::velocity_ops::average_speed;
use vel_schema::{
    Clip, ClipParam, EntityId, LayerBlendMode, MediaKind, ProjectSchema, TimeUs, TrackKind,
};

use crate::commands::ImportTarget;
use crate::format::{format_fps, format_timecode};
use crate::i18n;
use crate::icons::IconName;
use crate::panels::menus;
use crate::state::{BGM_CLIP_ID, PanelId, StudioWorkspace, WorkspaceTab};
use crate::theme::{THEME, tabular};
use crate::widgets::{
    FlatButton, HotText, IconButton, MenuItem, PanelFrame, PanelTab, ResetHandler, ScrubPhase,
    checkbox, checkbox_box, flat_select, property_row, section_header, stopwatch,
};

struct ParamStyle {
    step: f32,
    decimals: usize,
    suffix: &'static str,
}

fn param_style(param: ClipParam) -> ParamStyle {
    let (step, decimals, suffix) = match param {
        ClipParam::PositionX | ClipParam::PositionY => (1.0, 1, ""),
        ClipParam::Scale
        | ClipParam::Opacity
        | ClipParam::CropLeft
        | ClipParam::CropRight
        | ClipParam::CropTop
        | ClipParam::CropBottom => (0.5, 1, "%"),
        ClipParam::PunchZoom => (0.5, 1, "%"),
        ClipParam::Rotation | ClipParam::ShutterAngle => (1.0, 1, "°"),
        ClipParam::VolumeDb => (0.1, 1, " dB"),
        ClipParam::FadeIn | ClipParam::FadeOut => (0.01, 2, " s"),
        ClipParam::SceneCut | ClipParam::BlurSensitivity => (0.005, 2, ""),
        ClipParam::BlurAmount | ClipParam::Glow => (0.01, 2, ""),
        ClipParam::BlurSamples => (1.0, 0, ""),
        ClipParam::CameraShake | ClipParam::RgbSplit => (0.5, 1, " px"),
        ClipParam::ShutterFlicker => (0.5, 1, " Hz"),
    };
    ParamStyle {
        step,
        decimals,
        suffix,
    }
}

fn display_offset(param: ClipParam, project: &ProjectSchema) -> f32 {
    match param {
        ClipParam::PositionX => project.meta.width as f32 / 2.0,
        ClipParam::PositionY => project.meta.height as f32 / 2.0,
        _ => 0.0,
    }
}

pub fn param_value(
    ws: &StudioWorkspace,
    clip: &Clip,
    param: ClipParam,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let project = ws.engine.project();
    let audio_id = audio_target_id(&project, &clip.id);
    let shown = if param.is_audio() {
        project.find_clip(&audio_id).unwrap_or(clip)
    } else {
        clip
    };
    let local_us = ws.playhead_us().saturating_sub(shown.timeline_start_us);
    let offset = display_offset(param, &project);
    let (min, max) = param.range();
    let style = param_style(param);
    let clip_id = clip.id.clone();
    let entity = cx.entity().downgrade();
    HotText::new(
        SharedString::from(format!("param-{param:?}")),
        shown.param_at(param, local_us) + offset,
        (min + offset, max + offset),
        move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                ws.set_param(
                    &clip_id,
                    param,
                    value - offset,
                    phase == ScrubPhase::Preview,
                    cx,
                );
            });
        },
    )
    .default_value(param.default_value() + offset)
    .step(style.step)
    .decimals(style.decimals)
    .suffix(style.suffix)
    .into_any_element()
}

pub fn param_stopwatch(
    ws: &StudioWorkspace,
    clip: &Clip,
    params: &'static [ClipParam],
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let local_us = ws.playhead_us().saturating_sub(clip.timeline_start_us);
    let tolerance_us = ws.engine.project().meta.fps.frame_duration_us() / 2;
    let keyframes: Vec<TimeUs> = params
        .iter()
        .filter_map(|param| clip.param_track(*param))
        .flat_map(|track| track.keyframes.iter().map(|kf| kf.local_time_us))
        .collect();
    let count = keyframes.len();
    let clip_id = clip.id.clone();
    stopwatch(
        ws.locale(),
        SharedString::from(format!("stopwatch-{:?}", params[0])),
        count > 0,
        keyframes
            .iter()
            .any(|at_us| at_us.abs_diff(local_us) <= tolerance_us),
        cx.listener(move |ws, event: &gpui_kit::ClickEvent, window, cx| {
            if count == 0 {
                ws.toggle_animation(&clip_id, params, cx);
                return;
            }
            let id = clip_id.clone();
            let items = confirm_removal(ws.locale(), count, move |ws, cx| {
                ws.toggle_animation(&id, params, cx);
            });
            ws.show_menu(event.position(), items, window, cx);
        }),
    )
    .into_any_element()
}

pub fn confirm_removal(
    loc: vel_schema::UiLocale,
    count: usize,
    remove: impl Fn(&mut StudioWorkspace, &mut Context<StudioWorkspace>) + 'static,
) -> Vec<MenuItem> {
    let heading = if loc.resolve_locale() == vel_schema::UiLocale::Ko {
        format!("키프레임 {count}개를 삭제할까요?")
    } else if count == 1 {
        "Remove 1 keyframe?".to_string()
    } else {
        format!("Remove {count} keyframes?")
    };
    vec![
        MenuItem::Heading(heading.into()),
        MenuItem::new(
            i18n::pick(loc, "Remove Keyframes", "키프레임 삭제"),
            "",
            move |ws, _, cx| remove(ws, cx),
        ),
    ]
}

pub fn param_row(
    ws: &StudioWorkspace,
    clip: &Clip,
    params: &'static [ClipParam],
    checkbox: Option<AnyElement>,
    always_shows_stopwatch: bool,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let is_animated = params
        .iter()
        .any(|param| clip.param_track(*param).is_some());
    let has_stopwatch = params[0].is_animatable() && (always_shows_stopwatch || is_animated);
    let leading = has_stopwatch.then(|| param_stopwatch(ws, clip, params, cx));
    let leading = (checkbox.is_some() || leading.is_some()).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.0))
            .children(checkbox)
            .children(leading)
            .into_any_element()
    });
    let mut values: Vec<AnyElement> = params
        .iter()
        .map(|param| param_value(ws, clip, *param, cx))
        .collect();
    if params == [ClipParam::BlurSamples] {
        let clip_id = clip.id.clone();
        values.push(
            IconButton::new(
                "samples-menu",
                IconName::ChevronDown,
                i18n::pick(ws.locale(), "Choose Samples", "샘플 수 선택"),
                cx.listener(move |ws, event: &gpui_kit::ClickEvent, window, cx| {
                    let items = menus::blur_samples(ws, &clip_id);
                    ws.show_menu(event.position(), items, window, cx);
                }),
            )
            .size(10.0)
            .into_any_element(),
        );
    }
    let clip_id = clip.id.clone();
    property_row(
        SharedString::from(format!("row-{:?}", params[0])),
        leading,
        i18n::clip_param_label(ws.locale(), params[0]),
        values,
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let items = menus::param(ws, &clip_id, params);
            ws.show_menu(event.position, items, window, cx);
        }),
    )
    .into_any_element()
}

pub type SectionResetFn = Box<dyn Fn(&mut StudioWorkspace, &mut Context<StudioWorkspace>)>;

pub fn section(
    ws: &StudioWorkspace,
    id: &'static str,
    title: &'static str,
    opens_by_default: bool,
    reset: Option<SectionResetFn>,
    rows: impl IntoIterator<Item = AnyElement>,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let is_open = ws.is_section_open(id, opens_by_default);
    let on_reset = reset.map(|reset| {
        Box::new(cx.listener(move |ws, _: &gpui_kit::ClickEvent, _, cx| reset(ws, cx)))
            as ResetHandler
    });
    div()
        .flex_none()
        .w_full()
        .pt(px(3.0))
        .pb(px(if is_open { 7.0 } else { 3.0 }))
        .border_b_1()
        .border_color(THEME.gutter_bg)
        .child(section_header(
            ws.locale(),
            id,
            title,
            is_open,
            cx.listener(move |ws, _, _, cx| {
                ws.toggle_section(id);
                cx.notify();
            }),
            on_reset,
        ))
        .when(is_open, |this| this.children(rows))
        .into_any_element()
}

fn reset_section(clip_id: &EntityId, params: &'static [ClipParam]) -> Option<SectionResetFn> {
    let clip_id = clip_id.clone();
    Some(Box::new(move |ws, cx| {
        ws.reset_params(&clip_id, params, cx)
    }))
}

fn text_row(label: &'static str, value: impl Into<SharedString>) -> AnyElement {
    property_row(
        label,
        None,
        label,
        [div()
            .max_w(px(170.0))
            .truncate()
            .text_size(px(11.0))
            .font_features(tabular())
            .child(value.into())
            .into_any_element()],
    )
    .into_any_element()
}

pub fn render(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let tabs = vec![
        PanelTab::new(i18n::pick(loc, "Properties", "속성"), true).on_close(|ws, _| {
            ws.hide_panel(PanelId::Inspector);
        }),
    ];
    let content = if ws.is_bgm_selected() {
        render_music(ws, cx)
    } else {
        match ws.selected_clip() {
            Some(clip) => render_clip(ws, &clip, cx),
            None => render_sequence(ws, cx),
        }
    };
    let body = div()
        .id("properties-body")
        .size_full()
        .overflow_y_scroll()
        .children(content);
    PanelFrame::new(PanelId::Inspector, tabs, menus::inspector).render(ws, body, cx)
}

fn render_sequence(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> Vec<AnyElement> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let clip_count: usize = project.tracks.iter().map(|track| track.clips.len()).sum();
    let music = project
        .audio_sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id))
        .map_or_else(
            || i18n::t(loc, i18n::StrKey::NoneLabel).to_string(),
            |asset| asset.name.clone(),
        );
    vec![
        section(
            ws,
            "sequence",
            i18n::t(loc, i18n::StrKey::SequenceLabel),
            true,
            None,
            [
                text_row(
                    i18n::t(loc, i18n::StrKey::NameLabel),
                    project.meta.name.clone(),
                ),
                text_row(
                    i18n::t(loc, i18n::StrKey::FrameSizeLabel),
                    format!("{} x {}", project.meta.width, project.meta.height),
                ),
                text_row(
                    i18n::t(loc, i18n::StrKey::FrameRateLabel),
                    format!("{} fps", format_fps(project.meta.fps)),
                ),
                text_row(
                    i18n::t(loc, i18n::StrKey::DurationLabel),
                    format_timecode(project.timeline_end_us(), project.meta.fps),
                ),
                text_row(
                    i18n::t(loc, i18n::StrKey::ClipsLabel),
                    clip_count.to_string(),
                ),
                text_row(i18n::pick(loc, "Music", "음악"), music),
            ],
            cx,
        ),
        div()
            .flex_none()
            .p(px(10.0))
            .flex()
            .gap(px(6.0))
            .child(
                FlatButton::new(
                    "properties-import",
                    i18n::t(loc, i18n::StrKey::ImportBtn),
                    cx.listener(|ws, _, window, cx| {
                        ws.import_dialog(ImportTarget::Bin, window, cx);
                    }),
                )
                .icon(IconName::Plus)
                .grow(),
            )
            .child(
                FlatButton::new(
                    "properties-export",
                    i18n::t(loc, i18n::StrKey::ExportBtn),
                    cx.listener(|ws, _, window, cx| {
                        ws.show_workspace(WorkspaceTab::Export, window, cx);
                    }),
                )
                .grow(),
            )
            .into_any_element(),
    ]
}

fn render_music(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> Vec<AnyElement> {
    let project = ws.engine.project();
    let sync = &project.audio_sync;
    let name = sync
        .bgm_asset_id
        .as_ref()
        .and_then(|id| project.assets.get(id))
        .map_or(BGM_CLIP_ID.to_string(), |asset| asset.name.clone());
    let entity = cx.entity().downgrade();
    let volume = HotText::new(
        "music-volume",
        sync.volume_db,
        (-60.0, 12.0),
        move |value, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let result = ws.engine.edit_beats(
                    "Set Music Volume",
                    phase == ScrubPhase::Preview,
                    |beats| beats.volume_db = value,
                );
                ws.report("Volume", result);
                cx.notify();
            });
        },
    )
    .step(0.1)
    .suffix(" dB");
    let entity = cx.entity().downgrade();
    let start = HotText::timecode(
        "music-start",
        sync.offset_us,
        project.meta.fps,
        move |time_us, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                let result = ws.engine.edit_timeline(
                    "Move Music",
                    false,
                    phase == ScrubPhase::Preview,
                    |timeline| timeline.move_bgm(time_us),
                );
                ws.report("Start", result);
                cx.notify();
            });
        },
    );
    let loc = ws.locale();
    let has_muffle = !sync.filter_curves.is_empty();
    vec![
        clip_title(name),
        section(
            ws,
            "music",
            i18n::t(loc, i18n::StrKey::AudioHeading),
            true,
            None,
            [
                property_row(
                    "row-music-volume",
                    None,
                    i18n::clip_param_label(loc, ClipParam::VolumeDb),
                    [volume.into_any_element()],
                )
                .into_any_element(),
                property_row(
                    "row-music-start",
                    None,
                    i18n::pick(loc, "Start", "시작"),
                    [start.into_any_element()],
                )
                .into_any_element(),
                indented(checkbox(
                    "music-mute",
                    i18n::t(loc, i18n::StrKey::Mute),
                    sync.muted,
                    cx.listener(|ws, _, _, cx| {
                        let result = ws.engine.toggle_bgm_mute();
                        ws.report("Mute", result);
                        cx.notify();
                    }),
                )),
                indented(checkbox(
                    "music-muffle",
                    i18n::t(loc, i18n::StrKey::MuffleBeforeDrop),
                    has_muffle,
                    cx.listener(|ws, _, _, cx| {
                        let enable = ws
                            .engine
                            .committed_project()
                            .audio_sync
                            .filter_curves
                            .is_empty();
                        let result = ws.engine.toggle_pre_drop_muffle(enable);
                        ws.report("Muffle Before Drop", result);
                        cx.notify();
                    }),
                )),
            ],
            cx,
        ),
    ]
}

pub fn indented(content: impl IntoElement) -> AnyElement {
    div()
        .flex_none()
        .w_full()
        .px(px(11.0))
        .child(content)
        .into_any_element()
}

fn clip_title(name: impl Into<SharedString>) -> AnyElement {
    div()
        .flex_none()
        .w_full()
        .h(px(30.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(THEME.gutter_bg)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .child(name.into()),
        )
        .into_any_element()
}

fn render_clip(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> Vec<AnyElement> {
    const POSITION: &[ClipParam] = &[ClipParam::PositionX, ClipParam::PositionY];
    const TRANSFORM: &[ClipParam] = &[
        ClipParam::PositionX,
        ClipParam::PositionY,
        ClipParam::Scale,
        ClipParam::Rotation,
        ClipParam::Opacity,
    ];
    const CROP: &[ClipParam] = &[
        ClipParam::CropLeft,
        ClipParam::CropRight,
        ClipParam::CropTop,
        ClipParam::CropBottom,
    ];
    const AUDIO: &[ClipParam] = &[ClipParam::VolumeDb, ClipParam::FadeIn, ClipParam::FadeOut];
    let project = ws.engine.project();
    let kind = project
        .tracks
        .iter()
        .find(|track| track.clips.iter().any(|other| other.id == clip.id))
        .map_or(TrackKind::Video, |track| track.kind);
    let has_audio = clip.asset_id.as_ref().is_some_and(|id| {
        project
            .assets
            .get(id)
            .is_some_and(|asset| matches!(asset.kind, MediaKind::Video | MediaKind::Audio))
    });
    let loc = ws.locale();
    let mut sections = Vec::new();
    if kind == TrackKind::Video {
        let mut rows = vec![param_row(ws, clip, POSITION, None, false, cx)];
        for param in [
            &[ClipParam::Scale] as &'static [ClipParam],
            &[ClipParam::Rotation],
            &[ClipParam::Opacity],
        ] {
            rows.push(param_row(ws, clip, param, None, false, cx));
        }
        sections.push(section(
            ws,
            "transform",
            i18n::pick(loc, "Transform", "변형"),
            true,
            reset_section(&clip.id, TRANSFORM),
            rows,
            cx,
        ));
        let rows = [
            &[ClipParam::CropLeft] as &'static [ClipParam],
            &[ClipParam::CropRight],
            &[ClipParam::CropTop],
            &[ClipParam::CropBottom],
        ]
        .map(|param| param_row(ws, clip, param, None, false, cx));
        sections.push(section(
            ws,
            "crop",
            i18n::pick(loc, "Crop", "자르기"),
            true,
            reset_section(&clip.id, CROP),
            rows,
            cx,
        ));
    }
    if has_audio {
        let mut rows: Vec<AnyElement> = [
            &[ClipParam::VolumeDb] as &'static [ClipParam],
            &[ClipParam::FadeIn],
            &[ClipParam::FadeOut],
        ]
        .map(|param| param_row(ws, clip, param, None, false, cx))
        .into();
        rows.push(indented(checkbox(
            "pitch-lock",
            i18n::pick(loc, "Pitch Lock", "피치 고정"),
            clip.velocity.preserve_audio_pitch,
            cx.listener(|ws, _, _, cx| {
                let is_locked = ws
                    .selected_clip()
                    .is_some_and(|clip| clip.velocity.preserve_audio_pitch);
                ws.edit_selected("Pitch Lock", cx, |clip| {
                    clip.velocity.preserve_audio_pitch = !is_locked;
                });
            }),
        )));
        sections.push(section(
            ws,
            "audio",
            i18n::t(loc, i18n::StrKey::AudioHeading),
            true,
            reset_section(&clip.id, AUDIO),
            rows,
            cx,
        ));
    }
    let rows = timing_rows(ws, clip, kind, cx);
    let clip_id = clip.id.clone();
    let reset: Option<SectionResetFn> = (kind != TrackKind::FxAdjustment).then(|| {
        Box::new(
            move |ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>| {
                ws.set_clip_speed(&clip_id, 1.0, false, cx);
            },
        ) as SectionResetFn
    });
    sections.push(section(
        ws,
        "timing",
        i18n::pick(loc, "Clip Timing", "클립 타이밍"),
        true,
        reset,
        rows,
        cx,
    ));
    if kind != TrackKind::Audio {
        sections.push(shutter_flicker_section(ws, clip, cx));
        sections.push(compositing_section(ws, clip, cx));
    }
    sections
}

pub(crate) fn small_checkbox(
    id: impl Into<SharedString>,
    label: &'static str,
    is_checked: bool,
    on_click: impl Fn(&ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    use gpui_kit::base::TestSupportExt as _;
    div()
        .id(id.into())
        .test_support()
        .flex_none()
        .size(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .aria_label(format!("Enable {label}"))
        .aria_selected(is_checked)
        .on_click(on_click)
        .child(checkbox_box(is_checked))
        .into_any_element()
}

fn shutter_flicker_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    const SHUTTER: &[ClipParam] = &[ClipParam::ShutterFlicker];
    let is_enabled = clip.is_impact_enabled(ClipParam::ShutterFlicker);
    let toggle = small_checkbox(
        "enable-ShutterFlicker",
        ClipParam::ShutterFlicker.label(),
        is_enabled,
        cx.listener(|ws, _: &ClickEvent, _, cx| {
            ws.edit_selected(ClipParam::ShutterFlicker.label(), cx, |clip| {
                let next = !clip.is_impact_enabled(ClipParam::ShutterFlicker);
                clip.set_impact_enabled(ClipParam::ShutterFlicker, next);
            });
        }),
    );
    let loc = ws.locale();
    section(
        ws,
        "shutter-flicker",
        i18n::clip_param_label(loc, ClipParam::ShutterFlicker),
        true,
        reset_section(&clip.id, SHUTTER),
        [param_row(ws, clip, SHUTTER, Some(toggle), true, cx)],
        cx,
    )
}

fn timing_rows(
    ws: &StudioWorkspace,
    clip: &Clip,
    kind: TrackKind,
    cx: &mut Context<StudioWorkspace>,
) -> Vec<AnyElement> {
    let loc = ws.locale();
    let mut rows = Vec::new();
    let raw_speed = average_speed(clip);
    let speed = if raw_speed.is_finite() {
        raw_speed.clamp(0.05, 20.0)
    } else {
        1.0
    };
    if kind != TrackKind::FxAdjustment {
        let entity = cx.entity().downgrade();
        let clip_id = clip.id.clone();
        let field = HotText::new(
            "clip-speed",
            (speed * 100.0) as f32,
            (10.0, 1_000.0),
            move |value, phase, _, cx| {
                let _ = entity.update(cx, |ws, cx| {
                    ws.set_clip_speed(
                        &clip_id,
                        f64::from(value) / 100.0,
                        phase == ScrubPhase::Preview,
                        cx,
                    );
                });
            },
        )
        .default_value(100.0)
        .suffix("%");
        rows.push(
            property_row(
                "row-clip-speed",
                None,
                i18n::t(loc, i18n::StrKey::SpeedLabel),
                [field.into_any_element()],
            )
            .into_any_element(),
        );
    }
    let entity = cx.entity().downgrade();
    let clip_id = clip.id.clone();
    let field = HotText::timecode(
        "clip-duration",
        clip.duration_us,
        ws.engine.project().meta.fps,
        move |duration_us, phase, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                ws.set_clip_duration(
                    &clip_id,
                    duration_us,
                    kind != TrackKind::FxAdjustment,
                    phase == ScrubPhase::Preview,
                    cx,
                );
            });
        },
    );
    rows.push(
        property_row(
            "row-clip-duration",
            None,
            i18n::t(loc, i18n::StrKey::DurationLabel),
            [field.into_any_element()],
        )
        .into_any_element(),
    );
    rows
}

const BLEND_MODES: [(LayerBlendMode, &str); 5] = [
    (LayerBlendMode::Normal, "Normal"),
    (LayerBlendMode::Add, "Add"),
    (LayerBlendMode::Screen, "Screen"),
    (LayerBlendMode::Multiply, "Multiply"),
    (LayerBlendMode::Overlay, "Overlay"),
];

fn compositing_section(
    ws: &StudioWorkspace,
    clip: &Clip,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let label = BLEND_MODES
        .iter()
        .find(|(mode, _)| *mode == clip.blend_mode)
        .map_or("Normal", |(_, label)| label);
    let select = flat_select(
        "blend-mode",
        label,
        |ws| {
            let current = ws.selected_clip().map(|clip| clip.blend_mode);
            BLEND_MODES
                .map(|(mode, label)| {
                    MenuItem::new(label, "", move |ws, _, cx| {
                        ws.edit_selected("Blend Mode", cx, |clip| clip.blend_mode = mode);
                    })
                    .checked(current == Some(mode))
                })
                .into()
        },
        cx,
    );
    let loc = ws.locale();
    section(
        ws,
        "compositing",
        i18n::pick(loc, "Compositing", "합성"),
        false,
        None,
        [property_row(
            "row-blend",
            None,
            i18n::pick(loc, "Blend Mode", "블렌드 모드"),
            [select.into_any_element()],
        )
        .into_any_element()],
        cx,
    )
}

impl StudioWorkspace {
    pub fn set_clip_speed(
        &mut self,
        clip_id: &EntityId,
        speed: f64,
        is_preview: bool,
        cx: &mut Context<Self>,
    ) {
        if !speed.is_finite() {
            return;
        }
        let result = self
            .engine
            .edit_timeline("Change Speed", true, is_preview, |timeline| {
                timeline.set_average_speed(clip_id, speed);
            });
        self.report("Speed", result);
        cx.notify();
    }

    pub fn set_clip_duration(
        &mut self,
        clip_id: &EntityId,
        duration_us: TimeUs,
        is_retime: bool,
        is_preview: bool,
        cx: &mut Context<Self>,
    ) {
        let project = self.engine.committed_project();
        let Some(clip) = project.find_clip(clip_id) else {
            return;
        };
        let duration_us = duration_us.max(project.meta.fps.frame_duration_us().max(1));
        let result = self
            .engine
            .edit_timeline("Change Duration", true, is_preview, |timeline| {
                if is_retime {
                    let ratio = clip.duration_us as f64 / duration_us as f64;
                    let target = average_speed(clip) * ratio;
                    if target.is_finite() {
                        timeline.set_average_speed(clip_id, target);
                    }
                } else {
                    timeline.trim(
                        clip_id,
                        ClipEdge::End,
                        clip.timeline_start_us.saturating_add(duration_us),
                    );
                }
            });
        self.report("Duration", result);
        cx.notify();
    }
}
