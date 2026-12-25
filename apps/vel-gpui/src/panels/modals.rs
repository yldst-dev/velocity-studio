use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, SharedString, deferred, div, px,
    relative,
};
use vel_schema::{
    AudioDeviceChangePolicy, BeatKind, DirectorBackendConfig, IngestMode, LutConfig, Rational,
    TrackKind, UiLocale, VelocityEngine,
};

use crate::format::{format_bytes, format_eta, format_fps};
use crate::i18n::{self, StrKey};
use crate::icons::{IconName, icon};
use crate::panels::browser::engine_label;
use crate::panels::export_page::{RATES, SIZES, size_label};
use crate::state::{Modal, StudioWorkspace};
use crate::theme::{THEME, faded, tabular};
use crate::widgets::{
    FlatButton, HotText, IconButton, MenuItem, ScrubPhase, checkbox, field_row, flat_select,
    text_field,
};

const SHOWN_BACKUPS: usize = 6;
const QUICK_PROMPTS: [&str; 4] = [
    "드롭 직전 250Hz 머플하고 3D 스캔 켜줘",
    "전 클립 Freeze-Whip에 300도 모션 블러, 킬 플래시",
    "오토 러프컷 만들어줘",
    "강한 쉐이크에 림 글로우, 더블 바운스",
];

pub fn render(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> Option<AnyElement> {
    let modal = ws.modal?;
    let loc = ws.locale();
    let (title, width, body, actions) = match modal {
        Modal::NewProject => (
            i18n::t(loc, StrKey::NewProjectTitle),
            430.0,
            new_project(ws, cx),
            vec![
                FlatButton::new(
                    "create-project",
                    i18n::t(loc, StrKey::Create),
                    cx.listener(|ws, _, window, cx| ws.create_project(window, cx)),
                )
                .primary(),
            ],
        ),
        Modal::ProjectSettings => (
            i18n::t(loc, StrKey::ProjectSettingsTitle),
            470.0,
            project_settings(ws, cx),
            vec![
                FlatButton::new(
                    "save-settings",
                    i18n::t(loc, StrKey::Save),
                    cx.listener(|ws, _, window, cx| ws.save_project_settings(window, cx)),
                )
                .primary(),
            ],
        ),
        Modal::Preferences => (
            i18n::t(loc, StrKey::PreferencesTitle),
            560.0,
            preferences(ws, cx),
            vec![
                FlatButton::new(
                    "close-preferences",
                    i18n::t(loc, StrKey::Done),
                    cx.listener(|ws, _, window, cx| ws.close_modal(window, cx)),
                )
                .primary(),
            ],
        ),
        Modal::YoutubeBgm => (
            i18n::t(loc, StrKey::ImportYoutubeTitle),
            500.0,
            youtube(ws, cx),
            youtube_actions(ws, cx),
        ),
        Modal::Director => (
            i18n::t(loc, StrKey::AiDirectorTitle),
            560.0,
            director(ws, cx),
            vec![
                FlatButton::new(
                    "apply-director",
                    i18n::t(loc, StrKey::Apply),
                    cx.listener(|ws, _, window, cx| ws.commit_director(window, cx)),
                )
                .primary()
                .disabled(
                    ws.director_proposal
                        .as_ref()
                        .is_none_or(|proposal| proposal.operations.is_empty()),
                ),
            ],
        ),
        Modal::AddTrack => (
            i18n::t(loc, StrKey::AddTrackTitle),
            440.0,
            add_track_modal(ws, cx),
            vec![
                FlatButton::new(
                    "confirm-add-track",
                    i18n::t(loc, StrKey::AddBtn),
                    cx.listener(|ws, _, window, cx| ws.submit_add_track_modal(window, cx)),
                )
                .primary()
                .disabled(ws.parsed_add_track_number(cx).is_err()),
            ],
        ),
        Modal::ClearMarkers => {
            let selected_count = ws.clear_markers_selected_count();
            (
                i18n::t(loc, StrKey::ClearMarkersTitle),
                460.0,
                clear_markers_modal(ws, cx),
                vec![
                    FlatButton::new(
                        "confirm-clear-markers",
                        i18n::fmt_delete_selected_count(loc, selected_count),
                        cx.listener(|ws, _, window, cx| ws.submit_clear_markers_modal(window, cx)),
                    )
                    .primary()
                    .disabled(selected_count == 0),
                ],
            )
        }
    };
    let is_cancellable = modal != Modal::Preferences;
    let dialog = div()
        .id("dialog")
        .test_support()
        .occlude()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_move(|_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .w(px(width))
        .max_h(relative(0.90))
        .rounded(px(3.0))
        .bg(THEME.panel_bg)
        .border_1()
        .border_color(THEME.border_hairline)
        .flex()
        .flex_col()
        .aria_label(title)
        .child(
            div()
                .flex_none()
                .h(px(30.0))
                .w_full()
                .pl(px(14.0))
                .pr(px(5.0))
                .bg(THEME.chrome_bg)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    IconButton::new(
                        "close-dialog",
                        IconName::X,
                        i18n::t(loc, StrKey::Close),
                        cx.listener(|ws, _, window, cx| ws.close_modal(window, cx)),
                    )
                    .size(12.0),
                ),
        )
        .child(
            div()
                .id("dialog-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(body),
        )
        .child(
            div()
                .flex_none()
                .w_full()
                .h(px(42.0))
                .px(px(14.0))
                .border_t_1()
                .border_color(THEME.gutter_bg)
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .when(is_cancellable, |this| {
                    this.child(FlatButton::new(
                        "cancel-dialog",
                        i18n::t(loc, StrKey::Cancel),
                        cx.listener(|ws, _, window, cx| ws.close_modal(window, cx)),
                    ))
                })
                .children(actions),
        );
    Some(
        deferred(
            div()
                .id("dialog-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(faded(THEME.gutter_bg, 0.55))
                .flex()
                .justify_center()
                .items_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, window, cx| {
                        cx.stop_propagation();
                        ws.close_modal(window, cx);
                    }),
                )
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(dialog),
        )
        .with_priority(2)
        .into_any_element(),
    )
}

fn form(rows: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .children(rows)
        .into_any_element()
}

fn heading(text: &'static str) -> AnyElement {
    div()
        .w_full()
        .pt(px(6.0))
        .pb(px(2.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
        .into_any_element()
}

fn row(label: &'static str, control: impl IntoElement) -> AnyElement {
    field_row(label, control).into_any_element()
}

fn under_label(control: impl IntoElement) -> AnyElement {
    div()
        .pl(px(122.0))
        .w_full()
        .flex()
        .child(control)
        .into_any_element()
}

fn note(text: impl Into<SharedString>) -> AnyElement {
    div()
        .w_full()
        .text_size(px(11.0))
        .text_color(THEME.text_secondary)
        .child(text.into())
        .into_any_element()
}

fn sequence_rows(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> Vec<AnyElement> {
    let loc = ws.locale();
    let form = &ws.sequence_form;
    vec![
        row(i18n::t(loc, StrKey::NameLabel), text_field(&form.name)),
        row(
            i18n::t(loc, StrKey::FrameSizeLabel),
            flat_select(
                "sequence-size",
                size_label((form.width, form.height)),
                |ws| {
                    let current = (ws.sequence_form.width, ws.sequence_form.height);
                    SIZES
                        .map(|size| {
                            MenuItem::new(size_label(size), "", move |ws, _, _| {
                                (ws.sequence_form.width, ws.sequence_form.height) = size;
                            })
                            .checked(size == current)
                        })
                        .into()
                },
                cx,
            )
            .flex_1(),
        ),
        row(
            i18n::t(loc, StrKey::FrameRateLabel),
            flat_select(
                "sequence-fps",
                format!("{} fps", format_fps(form.fps)),
                |ws| {
                    let current = ws.sequence_form.fps;
                    RATES
                        .into_iter()
                        .filter(|fps| *fps != Rational::FPS_240)
                        .map(|fps| {
                            MenuItem::new(
                                format!("{} fps", format_fps(fps)),
                                "",
                                move |ws, _, _| {
                                    ws.sequence_form.fps = fps;
                                },
                            )
                            .checked(fps == current)
                        })
                        .collect()
                },
                cx,
            )
            .flex_1(),
        ),
    ]
}

fn folder_row(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    row(
        i18n::t(loc, StrKey::ProjectFolder),
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.0))
                    .child(ws.preferences.default_project_dir.clone()),
            )
            .child(FlatButton::new(
                "choose-folder",
                i18n::t(loc, StrKey::ChooseDots),
                cx.listener(|ws, _, window, cx| ws.choose_project_folder(window, cx)),
            )),
    )
}

fn new_project(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let mut rows = sequence_rows(ws, cx);
    rows.push(folder_row(ws, cx));
    form(rows)
}

fn backup_age(loc: UiLocale, created_unix_secs: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let is_ko = loc.resolve_locale() == UiLocale::Ko;
    match now.saturating_sub(created_unix_secs) {
        0..60 => i18n::pick(loc, "Just now", "방금 전").to_string(),
        seconds @ 60..3_600 => {
            let mins = seconds / 60;
            if is_ko {
                format!("{mins}분 전")
            } else {
                format!("{mins} min ago")
            }
        }
        seconds @ 3_600..86_400 => {
            let hours = seconds / 3_600;
            if is_ko {
                format!("{hours}시간 전")
            } else {
                format!("{hours} h ago")
            }
        }
        seconds => {
            let days = seconds / 86_400;
            if is_ko {
                format!("{days}일 전")
            } else {
                format!("{days} d ago")
            }
        }
    }
}

fn project_settings(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let mut rows = sequence_rows(ws, cx);
    let entity = cx.entity().downgrade();
    rows.push(row(
        i18n::t(loc, StrKey::TempoHeading),
        HotText::new(
            "settings-bpm",
            ws.sequence_form.bpm,
            (0.0, 240.0),
            move |bpm, _, _, cx| {
                let _ = entity.update(cx, |ws, cx| {
                    ws.sequence_form.bpm = bpm;
                    cx.notify();
                });
            },
        )
        .default_value(project.audio_sync.bpm)
        .step(0.1)
        .suffix(" BPM"),
    ));
    rows.push(heading(i18n::t(loc, StrKey::ColorLut)));
    let lut = &project.color_lut;
    let lut_name = lut
        .name
        .clone()
        .unwrap_or_else(|| i18n::t(loc, StrKey::NoneLabel).to_string());
    rows.push(row(
        i18n::t(loc, StrKey::FileLabel),
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.0))
                    .child(lut_name),
            )
            .when(lut.path.is_some(), |this| {
                this.child(FlatButton::new(
                    "clear-lut",
                    i18n::t(loc, StrKey::Remove),
                    cx.listener(|ws, _, _, cx| {
                        let result = ws.engine.set_project_lut(LutConfig::default());
                        ws.report("LUT", result);
                        cx.notify();
                    }),
                ))
            })
            .child(FlatButton::new(
                "pick-lut",
                i18n::t(loc, StrKey::ChooseDots),
                cx.listener(|ws, _, window, cx| ws.pick_lut(window, cx)),
            )),
    ));
    if lut.path.is_some() {
        let entity = cx.entity().downgrade();
        let lut_pct = if lut.intensity.is_finite() {
            (lut.intensity * 100.0).clamp(0.0, 100.0)
        } else {
            100.0
        };
        rows.push(row(
            i18n::t(loc, StrKey::IntensityLabel),
            HotText::new(
                "lut-intensity",
                lut_pct,
                (0.0, 100.0),
                move |value, phase, _, cx| {
                    let _ = entity.update(cx, |ws, cx| {
                        let current = ws.engine.committed_project().color_lut.clone();
                        if current.path.is_none() {
                            return;
                        }
                        let next = LutConfig {
                            intensity: value / 100.0,
                            ..current
                        };
                        if phase == ScrubPhase::Preview {
                            ws.engine
                                .set_preview(vec![vel_schema::ProjectOp::SetProjectLut {
                                    lut: next,
                                }]);
                        } else {
                            let result = ws.engine.set_project_lut(next);
                            ws.report("LUT", result);
                        }
                        cx.notify();
                    });
                },
            )
            .default_value(100.0)
            .decimals(0)
            .suffix("%"),
        ));
    }
    rows.push(heading(i18n::t(loc, StrKey::BackupsHeading)));
    let backups = ws.engine.list_backups();
    if backups.is_empty() {
        rows.push(note(i18n::t(loc, StrKey::NoSnapshotsHint)));
    }
    rows.extend(
        backups
            .into_iter()
            .take(SHOWN_BACKUPS)
            .enumerate()
            .map(|(index, backup)| {
                let filename = backup.filename.clone();
                div()
                    .w_full()
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(11.0))
                    .font_features(tabular())
                    .child(
                        div()
                            .w(px(90.0))
                            .child(backup_age(loc, backup.created_unix_secs)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(THEME.text_secondary)
                            .child(if loc.resolve_locale() == UiLocale::Ko {
                                format!(
                                    "편집 {}  {}",
                                    backup.last_seq,
                                    format_bytes(backup.size_bytes)
                                )
                            } else {
                                format!(
                                    "Edit {}  {}",
                                    backup.last_seq,
                                    format_bytes(backup.size_bytes)
                                )
                            }),
                    )
                    .child(FlatButton::new(
                        ("restore-backup", index),
                        i18n::t(loc, StrKey::Restore),
                        cx.listener(move |ws, _, window, cx| {
                            let result = ws.engine.restore_backup(&filename);
                            if ws.report("Restore Backup", result).is_some() {
                                let restored = ws.engine.project();
                                ws.forget_document(cx);
                                ws.sync_from_project(&restored);
                                ws.toast(
                                    i18n::pick(ws.locale(), "Restore Backup", "백업 복원"),
                                    filename.clone(),
                                    false,
                                );
                                ws.close_modal(window, cx);
                            }
                            cx.notify();
                        }),
                    ))
                    .into_any_element()
            }),
    );
    rows.push(
        div()
            .w_full()
            .pt(px(6.0))
            .flex()
            .gap(px(8.0))
            .child(FlatButton::new(
                "snapshot-now",
                i18n::t(loc, StrKey::SaveSnapshot),
                cx.listener(|ws, _, _, cx| ws.save_snapshot(cx)),
            ))
            .child(FlatButton::new(
                "relink-media",
                i18n::t(loc, StrKey::RelinkMediaDots),
                cx.listener(|ws, _, window, cx| ws.relink_dialog(window, cx)),
            ))
            .into_any_element(),
    );
    form(rows)
}

fn audio_rows(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> Vec<AnyElement> {
    let loc = ws.locale();
    let status = ws.engine.get_audio_output_status();
    let prefs = &ws.preferences;
    let policy = match prefs.audio_device_change_policy {
        AudioDeviceChangePolicy::AutoSwitchContinue => i18n::t(loc, StrKey::PolicyContinue),
        AudioDeviceChangePolicy::AutoSwitchAndPause => i18n::t(loc, StrKey::PolicyPause),
        AudioDeviceChangePolicy::ManualReconnect => i18n::t(loc, StrKey::PolicyManual),
    };
    let device = prefs
        .audio_output_device_id
        .as_ref()
        .and_then(|id| ws.audio_devices.iter().find(|device| device.id == *id))
        .map_or_else(
            || i18n::t(loc, StrKey::SystemDefault).to_string(),
            |device| device.name.clone(),
        );
    let detail = if status.hardware_active {
        format!("{} · {} Hz", status.active_device_name, status.sample_rate)
    } else {
        i18n::t(loc, StrKey::NoAudioDevice).to_string()
    };
    vec![
        heading(i18n::t(loc, StrKey::AudioHeading)),
        row(
            i18n::t(loc, StrKey::OutputDevice),
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .gap(px(8.0))
                .child(flat_select("audio-device", device, device_items, cx).flex_1())
                .child(FlatButton::new(
                    "reconnect-audio",
                    i18n::t(loc, StrKey::Reconnect),
                    cx.listener(|ws, _, _, cx| {
                        let status = ws.engine.reconnect_audio_output();
                        ws.audio_devices = ws.engine.list_audio_output_devices();
                        ws.toast(
                            i18n::pick(ws.locale(), "Audio Output", "오디오 출력"),
                            status.active_device_name,
                            !status.hardware_active,
                        );
                        cx.notify();
                    }),
                )),
        ),
        under_label(note(detail)),
        row(
            i18n::t(loc, StrKey::WhenItChanges),
            flat_select(
                "audio-policy",
                policy,
                |ws| {
                    let loc = ws.locale();
                    let current = ws.preferences.audio_device_change_policy;
                    [
                        (
                            AudioDeviceChangePolicy::AutoSwitchContinue,
                            i18n::t(loc, StrKey::PolicyContinue),
                        ),
                        (
                            AudioDeviceChangePolicy::AutoSwitchAndPause,
                            i18n::t(loc, StrKey::PolicyPause),
                        ),
                        (
                            AudioDeviceChangePolicy::ManualReconnect,
                            i18n::t(loc, StrKey::PolicyManual),
                        ),
                    ]
                    .map(|(policy, label)| {
                        MenuItem::new(label, "", move |ws, _, cx| {
                            ws.set_audio_policy(
                                policy,
                                ws.preferences.audio_notify_on_device_change,
                                cx,
                            );
                        })
                        .checked(policy == current)
                    })
                    .into()
                },
                cx,
            )
            .flex_1(),
        ),
        under_label(checkbox(
            "audio-notify",
            i18n::t(loc, StrKey::AudioNotifyToggle),
            prefs.audio_notify_on_device_change,
            cx.listener(|ws, _, _, cx| {
                ws.set_audio_policy(
                    ws.preferences.audio_device_change_policy,
                    !ws.preferences.audio_notify_on_device_change,
                    cx,
                );
            }),
        )),
    ]
}

fn device_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let current = ws.preferences.audio_output_device_id.clone();
    let choose = |label: String, id: Option<String>| {
        let is_current = id == current;
        MenuItem::new(label, "", move |ws, _, cx| {
            let result = ws.engine.set_audio_output_device(id.clone());
            ws.report("Output Device", result);
            ws.preferences = ws.engine.load_preferences();
            cx.notify();
        })
        .checked(is_current)
    };
    let mut items = vec![choose(
        i18n::t(ws.locale(), StrKey::SystemDefault).to_string(),
        None,
    )];
    items.extend(
        ws.audio_devices
            .iter()
            .map(|device| choose(device.name.clone(), Some(device.id.clone()))),
    );
    items
}

fn preferences(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let prefs = &ws.preferences;
    let locale_label = match prefs.locale {
        UiLocale::System => i18n::t(loc, StrKey::LangSystem),
        UiLocale::En => i18n::t(loc, StrKey::LangEnglish),
        UiLocale::Ko => i18n::t(loc, StrKey::LangKorean),
    };
    let mut rows = vec![
        heading(i18n::t(loc, StrKey::LanguageHeading)),
        row(
            i18n::t(loc, StrKey::LanguageLabel),
            flat_select(
                "pref-locale",
                locale_label,
                |ws| {
                    let loc = ws.locale();
                    let current = ws.preferences.locale;
                    [
                        (UiLocale::System, i18n::t(loc, StrKey::LangSystem)),
                        (UiLocale::En, i18n::t(loc, StrKey::LangEnglish)),
                        (UiLocale::Ko, i18n::t(loc, StrKey::LangKorean)),
                    ]
                    .map(|(choice, label)| {
                        MenuItem::new(label, "", move |ws, window, cx| {
                            ws.set_locale(choice, window, cx)
                        })
                        .checked(choice == current)
                    })
                    .into()
                },
                cx,
            )
            .flex_1(),
        ),
    ];
    rows.extend(audio_rows(ws, cx));
    rows.push(heading(i18n::t(loc, StrKey::ProjectsAndMedia)));
    rows.push(folder_row(ws, cx));
    let backup_label = |minutes: u32| {
        if loc.resolve_locale() == UiLocale::Ko {
            format!("{minutes}분마다")
        } else {
            format!("Every {minutes} min")
        }
    };
    rows.push(row(
        i18n::t(loc, StrKey::AutoBackup),
        flat_select(
            "auto-backup",
            backup_label(prefs.auto_backup_minutes.max(1)),
            |ws| {
                let loc = ws.locale();
                let current = ws.preferences.auto_backup_minutes;
                [5, 10, 15, 30, 60]
                    .map(|minutes| {
                        let text = if loc.resolve_locale() == UiLocale::Ko {
                            format!("{minutes}분마다")
                        } else {
                            format!("Every {minutes} min")
                        };
                        MenuItem::new(text, "", move |ws, _, cx| {
                            ws.preferences.auto_backup_minutes = minutes;
                            ws.save_preferences(cx);
                        })
                        .checked(minutes == current)
                    })
                    .into()
            },
            cx,
        )
        .flex_1(),
    ));
    rows.push(row(
        i18n::pick(loc, "Imported Media", "가져온 미디어"),
        flat_select(
            "ingest-mode",
            ingest_label(loc, prefs.default_ingest_mode),
            |ws| {
                let loc = ws.locale();
                let current = ws.preferences.default_ingest_mode;
                [IngestMode::CopyToBundle, IngestMode::LeaveInPlace]
                    .map(|mode| {
                        MenuItem::new(ingest_label(loc, mode), "", move |ws, _, cx| {
                            ws.preferences.default_ingest_mode = mode;
                            ws.save_preferences(cx);
                        })
                        .checked(mode == current)
                    })
                    .into()
            },
            cx,
        )
        .flex_1(),
    ));
    rows.push(under_label(checkbox(
        "auto-vfr",
        i18n::pick(
            loc,
            "Convert variable frame rate video on import",
            "가변 프레임레이트(VFR) 영상 가져오기 시 자동 변환",
        ),
        prefs.auto_vfr_proxy,
        cx.listener(|ws, _, _, cx| {
            ws.preferences.auto_vfr_proxy = !ws.preferences.auto_vfr_proxy;
            ws.save_preferences(cx);
        }),
    )));
    rows.push(heading(i18n::pick(loc, "New Clips", "새 클립 기본값")));
    rows.push(row(
        i18n::pick(loc, "Interpolation", "프레임 보간"),
        flat_select(
            "default-engine",
            engine_label(prefs.default_velocity_engine),
            |ws| {
                let current = ws.preferences.default_velocity_engine;
                [
                    VelocityEngine::RifeV4,
                    VelocityEngine::WgslOpticalFlow,
                    VelocityEngine::FrameBlend,
                    VelocityEngine::Nearest,
                ]
                .map(|engine| {
                    MenuItem::new(engine_label(engine), "", move |ws, _, cx| {
                        ws.preferences.default_velocity_engine = engine;
                        ws.save_preferences(cx);
                    })
                    .checked(engine == current)
                })
                .into()
            },
            cx,
        )
        .flex_1(),
    ));
    let entity = cx.entity().downgrade();
    rows.push(row(
        i18n::pick(loc, "4K Flow Scale", "4K 플로우 배율"),
        HotText::new(
            "uhd-scale",
            prefs.uhd_internal_scale * 100.0,
            (25.0, 100.0),
            move |value, phase, _, cx| {
                let _ = entity.update(cx, |ws, cx| {
                    ws.preferences.uhd_internal_scale = value / 100.0;
                    if phase == ScrubPhase::Commit {
                        ws.save_preferences(cx);
                    }
                    cx.notify();
                });
            },
        )
        .default_value(75.0)
        .decimals(0)
        .suffix("%"),
    ));
    rows.push(under_label(checkbox(
        "default-pitch",
        i18n::pick(
            loc,
            "Keep pitch when speed changes",
            "속도 변경 시 오디오 피치 유지",
        ),
        prefs.preserve_audio_pitch_default,
        cx.listener(|ws, _, _, cx| {
            ws.preferences.preserve_audio_pitch_default =
                !ws.preferences.preserve_audio_pitch_default;
            ws.save_preferences(cx);
        }),
    )));
    rows.push(heading(i18n::t(loc, StrKey::AiDirectorTitle)));
    rows.push(row(
        i18n::pick(loc, "Ollama Address", "Ollama 주소"),
        text_field(&ws.ollama_url),
    ));
    rows.push(row(
        i18n::pick(loc, "Ollama Model", "Ollama 모델"),
        text_field(&ws.ollama_model),
    ));
    rows.push(heading(i18n::pick(loc, "AI Models", "AI 모델")));
    rows.extend(ws.engine.model_catalog_status().into_iter().map(|model| {
        div()
            .w_full()
            .h(px(22.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(11.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(model.entry.display_name),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(THEME.text_secondary)
                    .child(format!(
                        "{}  {} MB",
                        model.entry.license, model.entry.fp16_size_mb
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(78.0))
                    .text_color(if model.installed {
                        THEME.telemetry_ok
                    } else {
                        THEME.text_disabled
                    })
                    .child(if model.installed {
                        i18n::pick(loc, "Installed", "설치됨")
                    } else {
                        i18n::pick(loc, "Not Installed", "미설치")
                    }),
            )
            .into_any_element()
    }));
    form(rows)
}

fn ingest_label(loc: UiLocale, mode: IngestMode) -> &'static str {
    match mode {
        IngestMode::CopyToBundle => {
            i18n::pick(loc, "Copy into the project", "프로젝트 내부로 복사")
        }
        IngestMode::LeaveInPlace => i18n::pick(loc, "Leave in place", "원본 위치 유지"),
    }
}

fn youtube(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let is_active = ws.youtube_status.as_ref().is_some_and(|status| status.0)
        || ws.engine.is_youtube_import_active();
    let mut rows = vec![row(
        i18n::pick(loc, "Link", "링크"),
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().child(text_field(&ws.youtube_url)))
            .child(
                FlatButton::new(
                    "check-youtube",
                    i18n::pick(loc, "Check", "확인"),
                    cx.listener(|ws, _, _, cx| ws.check_youtube(cx)),
                )
                .disabled(
                    ws.busy.is_some()
                        || is_active
                        || ws.youtube_url.read(cx).value().trim().is_empty(),
                ),
            ),
    )];
    if let Some(info) = &ws.youtube_info {
        rows.push(row(
            i18n::pick(loc, "Title", "제목"),
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(info.title.clone()),
        ));
        rows.push(row(
            i18n::pick(loc, "Channel", "채널"),
            div().flex_1().min_w_0().truncate().child(format!(
                "{}  {}",
                info.channel,
                format_eta(info.duration_secs.min(u64::from(u32::MAX)) as u32)
            )),
        ));
        let length = (info.duration_secs as f32).max(0.0);
        let edge =
            |id: &'static str, side: usize, default: f32, cx: &mut Context<StudioWorkspace>| {
                let entity = cx.entity().downgrade();
                HotText::new(
                    id,
                    ws.youtube_range[side],
                    (0.0, length),
                    move |value, _, _, cx| {
                        if !value.is_finite() {
                            return;
                        }
                        let _ = entity.update(cx, |ws, cx| {
                            ws.youtube_range[side] = value.clamp(0.0, length);
                            let [start, end] = &mut ws.youtube_range;
                            if start > end {
                                if side == 0 {
                                    *end = *start;
                                } else {
                                    *start = *end;
                                }
                            }
                            cx.notify();
                        });
                    },
                )
                .default_value(default)
                .step(0.5)
                .suffix(" s")
            };
        rows.push(row(
            i18n::pick(loc, "Range", "구간"),
            div()
                .flex()
                .gap(px(16.0))
                .child(edge("youtube-start", 0, 0.0, cx))
                .child(edge("youtube-end", 1, length, cx)),
        ));
    }
    if let Some((is_active, percent, detail)) = &ws.youtube_status {
        rows.push(note(detail.clone()));
        if *is_active {
            let frac = if percent.is_finite() {
                (percent / 100.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            rows.push(
                div()
                    .w_full()
                    .h(px(4.0))
                    .bg(THEME.control_bg)
                    .child(div().h_full().w(relative(frac)).bg(THEME.accent_blue))
                    .into_any_element(),
            );
        }
    }
    rows.push(note(i18n::pick(
        loc,
        "Import only music that may be used in this project.",
        "프로젝트에서 사용할 수 있는 음원만 가져오세요.",
    )));
    form(rows)
}

fn youtube_actions(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> Vec<FlatButton> {
    let loc = ws.locale();
    let is_active = ws.youtube_status.as_ref().is_some_and(|status| status.0)
        || ws.engine.is_youtube_import_active();
    if is_active {
        return vec![FlatButton::new(
            "stop-youtube",
            i18n::pick(loc, "Stop Download", "다운로드 중지"),
            cx.listener(|ws, _, _, cx| {
                ws.engine.cancel_youtube_import();
                cx.notify();
            }),
        )];
    }
    vec![
        FlatButton::new(
            "import-youtube",
            i18n::pick(loc, "Import as Music", "음악으로 가져오기"),
            cx.listener(|ws, _, _, cx| ws.import_youtube(cx)),
        )
        .primary()
        .disabled(ws.youtube_info.is_none() || ws.busy.is_some() || is_active),
    ]
}

fn director(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let mut rows = vec![text_field(&ws.director_input).into_any_element()];
    rows.push(
        div()
            .w_full()
            .pt(px(4.0))
            .children(QUICK_PROMPTS.iter().enumerate().map(|(index, prompt)| {
                div()
                    .id(("quick-prompt", index))
                    .test_support()
                    .w_full()
                    .h(px(24.0))
                    .px(px(7.0))
                    .rounded(px(2.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .hover(|style| style.bg(THEME.control_bg).text_color(THEME.text_primary))
                    .aria_label(*prompt)
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        let input = ws.director_input.clone();
                        input.update(cx, |input, cx| input.set_value(*prompt, window, cx));
                        ws.preview_director(prompt, cx);
                    }))
                    .child(*prompt)
            }))
            .into_any_element(),
    );
    if let Some(proposal) = &ws.director_proposal {
        rows.push(
            div()
                .w_full()
                .mt(px(6.0))
                .pt(px(9.0))
                .border_t_1()
                .border_color(THEME.border_hairline)
                .flex()
                .gap(px(8.0))
                .child(icon(IconName::Eye, 13.0, THEME.accent_blue))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(11.0)).child(proposal.summary.clone()))
                        .child(note(if ws.locale() == UiLocale::Ko {
                            format!(
                                "편집 {}개 ({}개 클립) · 적용 전까지 모니터에 미리보기 표시",
                                proposal.operations.len(),
                                proposal.affected_clips
                            )
                        } else {
                            format!(
                                "{} edits on {} clips, shown in the monitor until applied",
                                proposal.operations.len(),
                                proposal.affected_clips
                            )
                        })),
                )
                .into_any_element(),
        );
    }
    form(rows)
}

fn track_tag_for(kind: TrackKind, number: u32) -> String {
    match kind {
        TrackKind::Video => format!("V{number}"),
        TrackKind::Audio => format!("A{number}"),
        TrackKind::FxAdjustment if number == 1 => "FX".to_string(),
        TrackKind::FxAdjustment => format!("FX{number}"),
    }
}

fn track_preview_name(kind: TrackKind, number: u32) -> String {
    match kind {
        TrackKind::Video => format!("Video {number}"),
        TrackKind::Audio => format!("Audio {number}"),
        TrackKind::FxAdjustment if number == 1 => "FX Adjustment".to_string(),
        TrackKind::FxAdjustment => format!("FX Adjustment {number}"),
    }
}

fn add_track_modal(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let kind = ws.add_track_form.kind;
    let used = project.used_track_numbers(kind);
    let available = project.available_track_numbers(kind, 8);
    let parsed = ws.parsed_add_track_number(cx);
    let selected_num = parsed.ok();

    let kind_row = row(
        i18n::t(loc, StrKey::TrackTypeLabel),
        div().flex_1().flex().items_center().gap(px(4.0)).children(
            [
                (
                    "add-track-kind-video",
                    StrKey::TrackVideoKind,
                    TrackKind::Video,
                ),
                (
                    "add-track-kind-audio",
                    StrKey::TrackAudioKind,
                    TrackKind::Audio,
                ),
                (
                    "add-track-kind-fx",
                    StrKey::TrackFxKind,
                    TrackKind::FxAdjustment,
                ),
            ]
            .map(|(id, key, item_kind)| {
                let active = kind == item_kind;
                div()
                    .id(id)
                    .test_support()
                    .flex_1()
                    .h(px(24.0))
                    .rounded(px(3.0))
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .aria_selected(active)
                    .map(|this| {
                        if active {
                            this.bg(THEME.accent_blue)
                                .border_color(THEME.accent_blue)
                                .text_color(THEME.gutter_bg)
                        } else {
                            this.bg(THEME.control_bg)
                                .border_color(THEME.border_hairline)
                                .text_color(THEME.text_primary)
                                .hover(|style| style.bg(THEME.control_hover))
                        }
                    })
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.set_add_track_kind(item_kind, window, cx);
                    }))
                    .child(i18n::t(loc, key))
            }),
        ),
    );

    let step_btn = |id: &'static str, text: &'static str, delta: i32| {
        div()
            .id(id)
            .test_support()
            .flex_none()
            .size(px(24.0))
            .rounded(px(3.0))
            .bg(THEME.control_bg)
            .border_1()
            .border_color(THEME.border_hairline)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(THEME.text_primary)
            .hover(|style| style.bg(THEME.control_hover))
            .on_click(cx.listener(move |ws, _, window, cx| {
                ws.step_add_track_number(delta, window, cx);
            }))
            .child(text)
    };

    let number_row = row(
        i18n::t(loc, StrKey::TrackNumberLabel),
        div()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(step_btn("add-track-step-down", "-", -1))
            .child(
                div()
                    .w(px(76.0))
                    .font_features(tabular())
                    .child(text_field(&ws.add_track_form.number)),
            )
            .child(step_btn("add-track-step-up", "+", 1))
            .when_some(selected_num, |this, n| {
                this.child(
                    div()
                        .pl(px(4.0))
                        .text_size(px(11.0))
                        .text_color(THEME.text_secondary)
                        .child(format!(
                            "{}  {}",
                            track_tag_for(kind, n),
                            track_preview_name(kind, n)
                        )),
                )
            }),
    );

    let chips_row = row(
        i18n::t(loc, StrKey::AvailableNumbersLabel),
        div()
            .flex_1()
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .children(available.into_iter().map(|n| {
                let active = selected_num == Some(n);
                let tag = track_tag_for(kind, n);
                div()
                    .id(SharedString::from(format!("add-track-chip-{n}")))
                    .test_support()
                    .h(px(22.0))
                    .min_w(px(34.0))
                    .px(px(7.0))
                    .rounded(px(2.0))
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .aria_label(tag.clone())
                    .aria_selected(active)
                    .map(|this| {
                        if active {
                            this.bg(THEME.accent_blue)
                                .border_color(THEME.accent_blue)
                                .text_color(THEME.gutter_bg)
                        } else {
                            this.bg(THEME.control_bg)
                                .border_color(THEME.border_hairline)
                                .text_color(THEME.text_primary)
                                .hover(|style| style.bg(THEME.control_hover))
                        }
                    })
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.set_add_track_number(n, window, cx);
                    }))
                    .font_features(tabular())
                    .child(tag)
            })),
    );

    let mut rows = vec![kind_row, number_row, chips_row];
    if let Err(err_key) = parsed {
        rows.push(under_label(
            div()
                .id("add-track-error")
                .test_support()
                .text_size(px(11.0))
                .text_color(THEME.vu_amber)
                .child(i18n::t(loc, err_key)),
        ));
    }
    if !used.is_empty() {
        let used_list: String = used
            .iter()
            .map(|&n| track_tag_for(kind, n))
            .collect::<Vec<_>>()
            .join(", ");
        rows.push(under_label(
            div()
                .id("add-track-excluded")
                .test_support()
                .pt(px(2.0))
                .text_size(px(10.5))
                .text_color(THEME.text_disabled)
                .child(format!(
                    "{}: {used_list}",
                    i18n::t(loc, StrKey::UsedNumbersExcluded)
                )),
        ));
    }
    form(rows)
}

fn clear_markers_modal(ws: &StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    const ALL_KINDS: [BeatKind; 7] = [
        BeatKind::Custom,
        BeatKind::Kill,
        BeatKind::Drop,
        BeatKind::Kick,
        BeatKind::Snare,
        BeatKind::Downbeat,
        BeatKind::RiserPeak,
    ];
    let loc = ws.locale();
    let project = ws.engine.project();
    let video_nums = project.track_display_numbers(TrackKind::Video);
    let audio_nums = project.track_display_numbers(TrackKind::Audio);
    let fx_nums = project.track_display_numbers(TrackKind::FxAdjustment);

    let kind_counts: Vec<(BeatKind, usize)> = ALL_KINDS
        .into_iter()
        .filter_map(|kind| {
            let count = project
                .audio_sync
                .markers
                .iter()
                .filter(|m| m.kind == kind)
                .count();
            (count > 0).then_some((kind, count))
        })
        .collect();

    let clip_groups: Vec<(String, String, vel_schema::EntityId, usize)> = project
        .tracks
        .iter()
        .filter(|t| !t.locked)
        .flat_map(|track| {
            let tag = match track.kind {
                TrackKind::Video => format!("V{}", video_nums.get(&track.id).copied().unwrap_or(1)),
                TrackKind::Audio => format!("A{}", audio_nums.get(&track.id).copied().unwrap_or(1)),
                TrackKind::FxAdjustment => {
                    let n = fx_nums.get(&track.id).copied().unwrap_or(1);
                    if n == 1 {
                        "FX".to_string()
                    } else {
                        format!("FX{n}")
                    }
                }
            };
            track
                .clips
                .iter()
                .filter(|clip| !clip.markers.is_empty())
                .map(move |clip| {
                    (
                        tag.clone(),
                        clip.name.clone(),
                        clip.id.clone(),
                        clip.markers.len(),
                    )
                })
        })
        .collect();

    let quick_bar = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(FlatButton::new(
            "clear-markers-all",
            i18n::t(loc, StrKey::SelectAllLabel),
            cx.listener(|ws, _, _, cx| {
                ws.populate_clear_markers_form(true);
                cx.notify();
            }),
        ))
        .child(FlatButton::new(
            "clear-markers-none",
            i18n::t(loc, StrKey::SelectNoneLabel),
            cx.listener(|ws, _, _, cx| {
                ws.populate_clear_markers_form(false);
                cx.notify();
            }),
        ))
        .child(FlatButton::new(
            "clear-markers-auto-only",
            i18n::t(loc, StrKey::AutoBeatsOnlyLabel),
            cx.listener(|ws, _, _, cx| {
                ws.populate_clear_markers_form(false);
                let project = ws.engine.project();
                for marker in &project.audio_sync.markers {
                    if matches!(
                        marker.kind,
                        BeatKind::Kick
                            | BeatKind::Snare
                            | BeatKind::Drop
                            | BeatKind::Downbeat
                            | BeatKind::RiserPeak
                    ) {
                        ws.clear_markers_form.beat_kinds.insert(marker.kind);
                    }
                }
                cx.notify();
            }),
        ));

    let mut sections: Vec<AnyElement> = vec![quick_bar.into_any_element()];

    if kind_counts.is_empty() && clip_groups.is_empty() {
        sections.push(
            div()
                .py(px(12.0))
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(i18n::t(loc, StrKey::NoMarkersToDelete))
                .into_any_element(),
        );
    }

    if !kind_counts.is_empty() {
        sections.push(
            div()
                .pt(px(4.0))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(THEME.text_secondary)
                .child(i18n::t(loc, StrKey::SequenceAndMusicMarkers))
                .into_any_element(),
        );
        for (kind, count) in kind_counts {
            let is_checked = ws.clear_markers_form.beat_kinds.contains(&kind);
            let label = i18n::beat_kind_label(loc, kind);
            let key = crate::format::beat_label(kind);
            sections.push(
                div()
                    .w_full()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(2.0))
                    .bg(THEME.well_bg)
                    .border_1()
                    .border_color(THEME.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(checkbox(
                                SharedString::from(format!("clear-kind-{key}")),
                                label,
                                is_checked,
                                cx.listener(move |ws, _, _, cx| {
                                    if !ws.clear_markers_form.beat_kinds.remove(&kind) {
                                        ws.clear_markers_form.beat_kinds.insert(kind);
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(div().size(px(7.0)).rounded_full().bg(THEME.marker(kind))),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(THEME.text_secondary)
                            .font_features(tabular())
                            .child(count.to_string()),
                    )
                    .into_any_element(),
            );
        }
    }

    if !clip_groups.is_empty() {
        sections.push(
            div()
                .pt(px(6.0))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(THEME.text_secondary)
                .child(i18n::t(loc, StrKey::LayerClipMarkersHeading))
                .into_any_element(),
        );
        for (tag, name, clip_id, count) in clip_groups {
            let is_checked = ws.clear_markers_form.clip_ids.contains(&clip_id);
            let toggle_id = clip_id.clone();
            let row_label = format!("[{tag}] {name}");
            sections.push(
                div()
                    .w_full()
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(2.0))
                    .bg(THEME.well_bg)
                    .border_1()
                    .border_color(THEME.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w_0().child(checkbox(
                        SharedString::from(format!("clear-clip-{clip_id}")),
                        row_label,
                        is_checked,
                        cx.listener(move |ws, _, _, cx| {
                            if !ws.clear_markers_form.clip_ids.remove(&toggle_id) {
                                ws.clear_markers_form.clip_ids.insert(toggle_id.clone());
                            }
                            cx.notify();
                        }),
                    )))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(THEME.text_secondary)
                            .font_features(tabular())
                            .child(count.to_string()),
                    )
                    .into_any_element(),
            );
        }
    }

    div()
        .id("clear-markers-body")
        .w_full()
        .max_h(px(340.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(sections)
        .into_any_element()
}

impl StudioWorkspace {
    fn set_audio_policy(
        &mut self,
        policy: AudioDeviceChangePolicy,
        notifies: bool,
        cx: &mut Context<Self>,
    ) {
        let result = self.engine.set_audio_device_change_policy(policy, notifies);
        self.report("Audio Output", result);
        self.preferences = self.engine.load_preferences();
        cx.notify();
    }

    pub fn save_director_backend(&mut self, cx: &mut Context<Self>) {
        let typed = |input: &gpui_kit::Entity<gpui_kit::component::input::InputState>| {
            input.read(cx).value().trim().to_string()
        };
        let current = self.engine.get_director_backend_config();
        self.engine
            .set_director_backend_config(DirectorBackendConfig {
                ollama_url: typed(&self.ollama_url),
                ollama_model: typed(&self.ollama_model),
                ..current
            });
    }
}
