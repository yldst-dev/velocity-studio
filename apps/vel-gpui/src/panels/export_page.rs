use std::hash::{DefaultHasher, Hash, Hasher};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, IntoElement, SharedString, Window, div, px, relative};
use vel_schema::{ExportCodec, ExportPreflightDto, ExportQualityPreset, ProjectSchema, Rational};

use crate::format::{format_bytes, format_eta, format_fps, format_timecode};
use crate::i18n::{self, StrKey};
use crate::icons::{IconName, icon};
use crate::panels::menus;
use crate::panels::monitor::{render_range_bar, render_stage, render_transport};
use crate::panels::properties::{indented, section};
use crate::state::{PanelId, StudioWorkspace};
use crate::theme::{THEME, tabular};
use crate::widgets::{
    FlatButton, HotText, MenuItem, PanelFrame, PanelTab, checkbox, field_row, flat_select,
    property_row, segmented,
};

struct ExportPreset {
    label: &'static str,
    detail: &'static str,
    size: Option<(u32, u32)>,
    fps: Option<Rational>,
    codec: ExportCodec,
    quality: ExportQualityPreset,
    fills_frame: bool,
}

const PRESETS: [ExportPreset; 5] = [
    ExportPreset {
        label: "YouTube 1080p 60fps",
        detail: "H.264  1920 x 1080",
        size: Some((1920, 1080)),
        fps: Some(Rational::FPS_60),
        codec: ExportCodec::H264,
        quality: ExportQualityPreset::High,
        fills_frame: false,
    },
    ExportPreset {
        label: "YouTube 1440p 120fps",
        detail: "HEVC  2560 x 1440",
        size: Some((2560, 1440)),
        fps: Some(Rational::FPS_120),
        codec: ExportCodec::Hevc,
        quality: ExportQualityPreset::High,
        fills_frame: false,
    },
    ExportPreset {
        label: "4K UHD Master",
        detail: "HEVC  3840 x 2160",
        size: Some((3840, 2160)),
        fps: Some(Rational::FPS_60),
        codec: ExportCodec::Hevc,
        quality: ExportQualityPreset::VisuallyLossless,
        fills_frame: false,
    },
    ExportPreset {
        label: "Apple ProRes 422",
        detail: "For Final Cut Pro  Sequence size",
        size: None,
        fps: None,
        codec: ExportCodec::ProRes,
        quality: ExportQualityPreset::VisuallyLossless,
        fills_frame: false,
    },
    ExportPreset {
        label: "9:16 Shorts/Reels",
        detail: "H.264  1080 x 1920",
        size: Some((1080, 1920)),
        fps: Some(Rational::FPS_60),
        codec: ExportCodec::H264,
        quality: ExportQualityPreset::High,
        fills_frame: true,
    },
];

const CUSTOM: usize = PRESETS.len();

pub const SIZES: [(u32, u32); 5] = [
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
    (1080, 1920),
    (1280, 720),
];

pub const RATES: [Rational; 7] = [
    Rational::FPS_23_976,
    Rational::FPS_24,
    Rational::FPS_30,
    Rational::FPS_59_94,
    Rational::FPS_60,
    Rational::FPS_120,
    Rational::FPS_240,
];

pub fn render(
    ws: &mut StudioWorkspace,
    _: &mut Window,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    ws.refresh_export_check(cx);
    let presets = render_presets(ws, cx);
    let preview = render_preview(ws, cx);
    let settings = render_settings(ws, cx);
    let columns = ws.compose(
        [Some(presets), Some(preview), Some(settings)],
        None,
        [0.196, 0.70, 0.5],
        cx,
    );
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().w_full().child(columns))
        .child(div().flex_none().w_full().h(px(1.0)).bg(THEME.gutter_bg))
        .child(render_footer(ws, cx))
        .into_any_element()
}

fn render_presets(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let rows = PRESETS.iter().enumerate().map(|(index, preset)| {
        let is_current = ws.export.preset == index;
        let detail = if preset.codec == ExportCodec::ProRes {
            i18n::pick(
                loc,
                "For Final Cut Pro  Sequence size",
                "Final Cut Pro용  시퀀스 해상도",
            )
        } else {
            preset.detail
        };
        div()
            .id(("export-preset", index))
            .test_support()
            .flex_none()
            .w_full()
            .h(px(42.0))
            .px(px(12.0))
            .flex()
            .flex_col()
            .justify_center()
            .border_b_1()
            .border_color(THEME.border_subtle)
            .aria_label(preset.label)
            .aria_selected(is_current)
            .when(is_current, |this| this.bg(THEME.control_active))
            .when(!is_current, |this| {
                this.hover(|style| style.bg(THEME.control_bg))
            })
            .on_click(cx.listener(move |ws, _, _, cx| ws.apply_export_preset(index, cx)))
            .child(div().truncate().text_size(px(11.0)).child(preset.label))
            .child(
                div()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .child(detail),
            )
    });
    let rows: Vec<_> = rows.collect();
    let summary = section(
        ws,
        "export-source",
        i18n::t(loc, StrKey::SourceHeading),
        true,
        None,
        summary_rows(loc, &project),
        cx,
    );
    let body = div()
        .id("export-presets")
        .size_full()
        .overflow_y_scroll()
        .children(rows)
        .child(summary);
    PanelFrame::new(
        PanelId::Browser,
        vec![PanelTab::new(i18n::t(loc, StrKey::PresetsTab), true)],
        export_menu,
    )
    .render(ws, body, cx)
}

fn export_menu(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    vec![
        MenuItem::new(
            i18n::t(loc, StrKey::ExportFcpxmlDots),
            "",
            |ws, window, cx| {
                ws.export_fcpxml_dialog(window, cx);
            },
        ),
        MenuItem::new(i18n::t(loc, StrKey::BrowseDots), "", |ws, window, cx| {
            ws.browse_export_path(window, cx);
        }),
    ]
}

fn summary_row(id: &'static str, label: &'static str, value: String) -> AnyElement {
    property_row(
        id,
        None,
        label,
        [div()
            .max_w(px(150.0))
            .truncate()
            .text_size(px(11.0))
            .font_features(tabular())
            .child(value)
            .into_any_element()],
    )
    .into_any_element()
}

fn summary_rows(loc: vel_schema::UiLocale, project: &ProjectSchema) -> [AnyElement; 5] {
    let clip_count: usize = project.tracks.iter().map(|track| track.clips.len()).sum();
    [
        summary_row(
            "sum-seq",
            i18n::t(loc, StrKey::SequenceLabel),
            project.meta.name.clone(),
        ),
        summary_row(
            "sum-size",
            i18n::t(loc, StrKey::FrameSizeLabel),
            format!("{} x {}", project.meta.width, project.meta.height),
        ),
        summary_row(
            "sum-fps",
            i18n::t(loc, StrKey::FrameRateLabel),
            format!("{} fps", format_fps(project.meta.fps)),
        ),
        summary_row(
            "sum-dur",
            i18n::t(loc, StrKey::DurationLabel),
            format_timecode(project.timeline_end_us(), project.meta.fps),
        ),
        summary_row(
            "sum-clips",
            i18n::t(loc, StrKey::ClipsLabel),
            clip_count.to_string(),
        ),
    ]
}

fn render_preview(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let fps = project.meta.fps;
    let end_us = project.timeline_end_us();
    let entity = cx.entity().downgrade();
    let range_options = [
        (i18n::t(loc, StrKey::EntireSequence), false),
        (i18n::t(loc, StrKey::InToOut), true),
    ];
    let range = segmented(
        "export-range",
        &range_options,
        ws.export.uses_range,
        move |uses_range, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                ws.export.uses_range = uses_range;
                cx.notify();
            });
        },
    );
    let edge = |id: &'static str,
                time_us: u64,
                set: fn(&mut StudioWorkspace, u64),
                cx: &mut Context<StudioWorkspace>| {
        let entity = cx.entity().downgrade();
        HotText::timecode(id, time_us, fps, move |time_us, _, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                set(ws, time_us);
                ws.export.uses_range = true;
                ws.sync_loop_range();
                cx.notify();
            });
        })
    };
    let marked_in = edge(
        "export-in",
        ws.in_us.unwrap_or(0),
        |ws, time_us| {
            let max_us = ws.engine.project().timeline_end_us();
            let clamped = time_us.min(max_us);
            ws.in_us = Some(clamped);
            ws.out_us.take_if(|out_us| *out_us <= clamped);
        },
        cx,
    );
    let marked_out = edge(
        "export-out",
        ws.out_us.unwrap_or(end_us),
        |ws, time_us| {
            let max_us = ws.engine.project().timeline_end_us();
            let clamped = time_us.min(max_us);
            ws.out_us = Some(clamped);
            ws.in_us.take_if(|in_us| *in_us >= clamped);
        },
        cx,
    );
    let caption = |text: &'static str| {
        div()
            .text_size(px(11.0))
            .text_color(THEME.text_secondary)
            .child(text)
    };
    let body = div()
        .size_full()
        .flex()
        .flex_col()
        .child(render_stage(ws, cx))
        .child(render_range_bar(ws, cx))
        .child(render_transport(ws, false, cx))
        .child(
            div()
                .flex_none()
                .w_full()
                .h(px(36.0))
                .px(px(10.0))
                .bg(THEME.panel_bg)
                .border_t_1()
                .border_color(THEME.gutter_bg)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(230.0)).child(range))
                .child(div().flex_1())
                .child(caption(i18n::t(loc, StrKey::InLabel)))
                .child(marked_in)
                .child(div().w(px(6.0)))
                .child(caption(i18n::t(loc, StrKey::OutLabel)))
                .child(marked_out),
        );
    PanelFrame::new(
        PanelId::Monitor,
        vec![PanelTab::new(
            format!(
                "{}: {}",
                i18n::t(loc, StrKey::PreviewPrefix),
                project.meta.name
            ),
            true,
        )],
        menus::monitor,
    )
    .see_through()
    .render(ws, body, cx)
}

pub fn size_label((width, height): (u32, u32)) -> String {
    format!("{width} x {height}")
}

fn quality_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let current = ws.export.quality;
    let loc = ws.locale();
    QUALITIES
        .map(|(quality, key)| {
            MenuItem::new(i18n::t(loc, key), "", move |ws, _, _| {
                ws.export.quality = quality;
                ws.export.preset = CUSTOM;
            })
            .checked(current == quality)
        })
        .into()
}

const QUALITIES: [(ExportQualityPreset, StrKey); 4] = [
    (ExportQualityPreset::Draft, StrKey::QualityDraft),
    (ExportQualityPreset::Balanced, StrKey::QualityBalanced),
    (ExportQualityPreset::High, StrKey::QualityHigh),
    (
        ExportQualityPreset::VisuallyLossless,
        StrKey::QualityLossless,
    ),
];

fn encoder_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let mut seen = Vec::new();
    ws.export_check
        .iter()
        .flat_map(|check| &check.available_encoders)
        .filter(|encoder| {
            let is_new = !seen.contains(&encoder.codec);
            seen.push(encoder.codec);
            is_new
        })
        .map(|encoder| {
            let codec = encoder.codec;
            MenuItem::new(encoder.label.clone(), "", move |ws, _, _| {
                ws.export.codec = codec;
                ws.export.preset = CUSTOM;
            })
            .checked(ws.export.codec == codec)
        })
        .collect()
}

fn codec_label(ws: &StudioWorkspace) -> String {
    ws.export_check
        .as_ref()
        .and_then(|check| {
            check
                .available_encoders
                .iter()
                .find(|encoder| encoder.codec == ws.export.codec)
        })
        .map_or_else(
            || i18n::t(ws.locale(), StrKey::CheckingEncoders).to_string(),
            |encoder| encoder.label.clone(),
        )
}

fn render_settings(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let folder = ws.export.directory.to_string_lossy().into_owned();
    let output = [
        padded(field_row(
            i18n::t(loc, StrKey::FileNameLabel),
            div()
                .flex_1()
                .min_w_0()
                .child(crate::widgets::text_field(&ws.export.name)),
        )),
        padded(field_row(
            i18n::t(loc, StrKey::LocationLabel),
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.0))
                        .child(folder),
                )
                .child(FlatButton::new(
                    "browse-output",
                    i18n::t(loc, StrKey::BrowseDots),
                    cx.listener(|ws, _, window, cx| ws.browse_export_path(window, cx)),
                )),
        )),
    ];
    let size = (ws.export.width, ws.export.height);
    let quality = match ws.export.quality {
        ExportQualityPreset::Draft => i18n::t(loc, StrKey::QualityDraft),
        ExportQualityPreset::Balanced => i18n::t(loc, StrKey::QualityBalanced),
        ExportQualityPreset::High => i18n::t(loc, StrKey::QualityHigh),
        ExportQualityPreset::VisuallyLossless => i18n::t(loc, StrKey::QualityLossless),
    };
    let entity = cx.entity().downgrade();
    let samples = segmented(
        "export-samples",
        &[("32", 32u32), ("64", 64)],
        ws.export.samples,
        move |samples, _, cx| {
            let _ = entity.update(cx, |ws, cx| {
                ws.export.samples = samples;
                cx.notify();
            });
        },
    );
    let video = [
        padded(field_row(
            i18n::t(loc, StrKey::CodecLabel),
            flat_select("export-codec", codec_label(ws), encoder_items, cx).flex_1(),
        )),
        padded(field_row(
            i18n::t(loc, StrKey::ResolutionLabel),
            flat_select(
                "export-size",
                size_label(size),
                |ws| {
                    let sequence = ws.engine.project().meta.clone();
                    let current = (ws.export.width, ws.export.height);
                    let mut sizes = SIZES.to_vec();
                    if !sizes.contains(&(sequence.width, sequence.height)) {
                        sizes.push((sequence.width, sequence.height));
                    }
                    sizes
                        .into_iter()
                        .map(|size| {
                            MenuItem::new(size_label(size), "", move |ws, _, _| {
                                (ws.export.width, ws.export.height) = size;
                                ws.export.preset = CUSTOM;
                            })
                            .checked(size == current)
                        })
                        .collect()
                },
                cx,
            )
            .flex_1(),
        )),
        padded(field_row(
            i18n::t(loc, StrKey::FrameRateLabel),
            flat_select(
                "export-fps",
                format!("{} fps", format_fps(ws.export.fps)),
                |ws| {
                    let current = ws.export.fps;
                    RATES
                        .map(|fps| {
                            MenuItem::new(
                                format!("{} fps", format_fps(fps)),
                                "",
                                move |ws, _, _| {
                                    ws.export.fps = fps;
                                    ws.export.preset = CUSTOM;
                                },
                            )
                            .checked(fps == current)
                        })
                        .into()
                },
                cx,
            )
            .flex_1(),
        )),
        padded(field_row(
            i18n::t(loc, StrKey::QualityLabel),
            flat_select("export-quality", quality, quality_items, cx).flex_1(),
        )),
        indented(checkbox(
            "export-fill",
            i18n::t(loc, StrKey::FillFrame),
            ws.export.fill_frame,
            cx.listener(|ws, _, _, cx| {
                ws.export.fill_frame = !ws.export.fill_frame;
                ws.export.preset = CUSTOM;
                cx.notify();
            }),
        )),
    ];
    let render = [
        indented(checkbox(
            "export-rife",
            i18n::t(loc, StrKey::FrameInterpRife),
            ws.export.use_rife,
            cx.listener(|ws, _, _, cx| {
                ws.export.use_rife = !ws.export.use_rife;
                cx.notify();
            }),
        )),
        padded(field_row(i18n::t(loc, StrKey::RsmbSamples), samples)),
    ];
    let format = if ws.export.codec == ExportCodec::ProRes {
        "48 kHz Stereo PCM"
    } else {
        "48 kHz Stereo AAC"
    };
    let audio = [
        indented(checkbox(
            "export-audio",
            i18n::t(loc, StrKey::IncludeAudio),
            ws.export.include_audio,
            cx.listener(|ws, _, _, cx| {
                ws.export.include_audio = !ws.export.include_audio;
                cx.notify();
            }),
        )),
        padded(field_row(
            i18n::pick(loc, "Format", "포맷"),
            div()
                .text_size(px(11.0))
                .font_features(tabular())
                .child(if ws.export.include_audio {
                    format
                } else {
                    i18n::t(loc, StrKey::NoneLabel)
                }),
        )),
    ];
    let sections = [
        section(
            ws,
            "export-output",
            i18n::pick(loc, "Output", "출력"),
            true,
            None,
            output,
            cx,
        ),
        section(
            ws,
            "export-video",
            i18n::pick(loc, "Video", "비디오"),
            true,
            None,
            video,
            cx,
        ),
        section(
            ws,
            "export-render",
            i18n::pick(loc, "Rendering", "렌더링"),
            true,
            None,
            render,
            cx,
        ),
        section(
            ws,
            "export-audio-section",
            i18n::t(loc, StrKey::AudioHeading),
            true,
            None,
            audio,
            cx,
        ),
    ];
    let body = div()
        .id("export-settings")
        .size_full()
        .overflow_y_scroll()
        .children(sections);
    PanelFrame::new(
        PanelId::Inspector,
        vec![PanelTab::new(
            i18n::pick(loc, "Export Settings", "내보내기 설정"),
            true,
        )],
        export_menu,
    )
    .render(ws, body, cx)
}

fn padded(row: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .pl(px(24.0))
        .pr(px(12.0))
        .py(px(2.0))
        .child(row)
        .into_any_element()
}

fn blocker(ws: &StudioWorkspace, check: Option<&ExportPreflightDto>) -> Option<&'static str> {
    let loc = ws.locale();
    let check = check?;
    if !check.has_video_clips {
        return Some(i18n::pick(
            loc,
            "Add a video clip to the timeline first",
            "먼저 타임라인에 비디오 클립을 추가하세요",
        ));
    }
    if check.available_disk_bytes > 0 && check.available_disk_bytes < check.estimated_bytes {
        return Some(i18n::pick(
            loc,
            "Not enough free space at this location",
            "선택한 위치에 남은 저장 공간이 부족합니다",
        ));
    }
    let has_encoder = check
        .available_encoders
        .iter()
        .any(|encoder| encoder.codec == ws.export.codec);
    (!has_encoder).then_some(i18n::pick(
        loc,
        "No encoder for this codec on this computer",
        "이 컴퓨터에서 사용할 수 있는 코덱 인코더가 없습니다",
    ))
}

fn render_footer(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> impl IntoElement {
    let loc = ws.locale();
    let check = ws.export_check.as_ref();
    let run = &ws.export_run;
    let stat = |label: &'static str, value: String, is_alert: bool| {
        div()
            .flex_none()
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .font_features(tabular())
                    .text_color(if is_alert {
                        THEME.vu_amber
                    } else {
                        THEME.text_primary
                    })
                    .child(value),
            )
    };
    let is_short = check.is_some_and(|check| {
        check.available_disk_bytes > 0 && check.available_disk_bytes < check.estimated_bytes
    });
    let stats = check.map(|check| {
        div()
            .flex_none()
            .flex()
            .gap(px(22.0))
            .child(stat(
                i18n::pick(loc, "Frames", "프레임"),
                check.total_frames.to_string(),
                false,
            ))
            .child(stat(
                i18n::pick(loc, "Estimated Size", "예상 용량"),
                format_bytes(check.estimated_bytes),
                false,
            ))
            .child(stat(
                i18n::pick(loc, "Free Space", "남은 공간"),
                format_bytes(check.available_disk_bytes),
                is_short,
            ))
    });
    let blocked = blocker(ws, check);
    let fraction = if run.total_frames > 0 {
        (run.rendered_frames as f32 / run.total_frames as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let safe_fps = if run.fps.is_finite() && run.fps >= 0.0 {
        run.fps
    } else {
        0.0
    };
    let status: SharedString = if run.is_active && run.total_frames == 0 {
        i18n::pick(loc, "Preparing...", "준비 중...").into()
    } else if run.is_active {
        if loc.resolve_locale() == vel_schema::UiLocale::Ko {
            format!(
                "{} / {} 프레임   {:.0}%   {:.1} fps   남은 시간 {}   {}",
                run.rendered_frames,
                run.total_frames,
                fraction * 100.0,
                safe_fps,
                format_eta(run.eta_seconds),
                run.encoder
            )
            .into()
        } else {
            format!(
                "{} / {} frames   {:.0}%   {:.1} fps   ETA {}   {}",
                run.rendered_frames,
                run.total_frames,
                fraction * 100.0,
                safe_fps,
                format_eta(run.eta_seconds),
                run.encoder
            )
            .into()
        }
    } else if let Some(output) = &run.output {
        if loc.resolve_locale() == vel_schema::UiLocale::Ko {
            format!("저장됨 {}", output.to_string_lossy()).into()
        } else {
            format!("Saved {}", output.to_string_lossy()).into()
        }
    } else if let Some(error) = &run.error {
        error.clone().into()
    } else {
        blocked
            .unwrap_or(if ws.export_path_exists {
                i18n::pick(
                    loc,
                    "Ready to export. This replaces the file with the same name",
                    "내보낼 준비 완료. 같은 이름의 파일을 덮어씁니다",
                )
            } else {
                i18n::pick(loc, "Ready to export", "내보낼 준비 완료")
            })
            .into()
    };
    let finished = run.output.clone().filter(|_| !run.is_active);
    div()
        .id("export-footer")
        .flex_none()
        .w_full()
        .h(px(58.0))
        .px(px(14.0))
        .bg(THEME.panel_bg)
        .flex()
        .items_center()
        .gap(px(26.0))
        .children(stats)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .id("export-status")
                        .test_support()
                        .truncate()
                        .text_size(px(11.0))
                        .font_features(tabular())
                        .text_color(
                            if run.error.is_some() || (blocked.is_some() && !run.is_active) {
                                THEME.vu_amber
                            } else {
                                THEME.text_secondary
                            },
                        )
                        .aria_label(status.clone())
                        .child(status),
                )
                .child(
                    div().w_full().h(px(4.0)).bg(THEME.control_bg).child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .bg(if finished.is_some() {
                                THEME.telemetry_ok
                            } else {
                                THEME.accent_blue
                            }),
                    ),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .when_some(finished, |this, output| {
                    this.child(icon(IconName::Check, 14.0, THEME.telemetry_ok))
                        .child(FlatButton::new(
                            "reveal-output",
                            i18n::t(loc, StrKey::RevealInFinder),
                            cx.listener(move |_, _, _, cx| cx.reveal_path(&output)),
                        ))
                })
                .child(if run.is_active {
                    FlatButton::new(
                        "cancel-export",
                        i18n::t(ws.locale(), StrKey::Cancel),
                        cx.listener(|ws, _, _, cx| {
                            ws.engine.cancel_export();
                            cx.notify();
                        }),
                    )
                } else {
                    FlatButton::new(
                        "start-export",
                        i18n::t(ws.locale(), StrKey::ExportVideo),
                        cx.listener(|ws, _, _, cx| ws.start_export(cx)),
                    )
                    .primary()
                    .disabled(blocked.is_some() || check.is_none())
                }),
        )
}

impl StudioWorkspace {
    fn apply_export_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let preset = &PRESETS[index];
        let project = self.engine.project();
        let form = &mut self.export;
        form.preset = index;
        (form.width, form.height) = preset
            .size
            .unwrap_or((project.meta.width, project.meta.height));
        form.fps = preset.fps.unwrap_or(project.meta.fps);
        form.codec = preset.codec;
        form.quality = preset.quality;
        form.fill_frame = preset.fills_frame;
        cx.notify();
    }

    fn refresh_export_check(&mut self, cx: &mut Context<Self>) {
        let request = self.export_request(cx);
        let project = self.engine.project();
        let doc_id = project.meta.id.clone();
        let doc_epoch = self.document_epoch;
        let mut hasher = DefaultHasher::new();
        format!("{request:?}").hash(&mut hasher);
        project.meta.id.hash(&mut hasher);
        project.last_seq.hash(&mut hasher);
        doc_epoch.hash(&mut hasher);
        let key = hasher.finish();
        if key == self.export_check_key && self.export_check.is_some() {
            return;
        }
        if key == self.export_check_key && self.export_check_pending {
            return;
        }
        self.export_check_key = key;
        self.export_check_pending = true;
        let engine = self.engine.clone();
        let output_path = std::path::PathBuf::from(&request.output_path);
        let work = cx.background_spawn(async move {
            let check = engine.export_preflight(&request);
            let exists = output_path.exists();
            (check, exists)
        });
        cx.spawn(async move |this, cx| {
            let (check, exists) = work.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.export_check_key == key && ws.is_same_document(&doc_id, doc_epoch) {
                    ws.export_check = Some(check);
                    ws.export_path_exists = exists;
                    ws.export_check_pending = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
