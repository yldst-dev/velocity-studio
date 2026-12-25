use gpui_kit::{Context, Window};
use vel_engine::edit_ops::linked_audio_id;
use vel_engine::editing::audio_target_id;
use vel_engine::velocity_ops::{KeyframeEasing, VelocityPreset, is_retimed};
use vel_schema::{
    BeatKind, ClipParam, ClipRole, EntityId, GameProfile, MediaKind, TimeUs, TrackKind,
    TransitionKind,
};

use crate::commands::ImportTarget;
use crate::i18n::{self, StrKey};
use crate::panels::monitor::{quality_items, zoom_items};
use crate::state::{BGM_CLIP_ID, Modal, PanelId, SnapMode, StudioWorkspace, WorkspaceTab};
use crate::widgets::MenuItem;

fn opens(
    label: &'static str,
    items: impl Fn(&StudioWorkspace) -> Vec<MenuItem> + 'static,
) -> MenuItem {
    MenuItem::new(
        label,
        "",
        move |ws: &mut StudioWorkspace, window: &mut Window, cx: &mut Context<StudioWorkspace>| {
            let items = items(ws);
            ws.show_menu(window.mouse_position(), items, window, cx);
        },
    )
}

fn hide(loc: vel_schema::UiLocale, panel: PanelId) -> MenuItem {
    MenuItem::new(i18n::t(loc, StrKey::ClosePanel), "", move |ws, _, _| {
        ws.hide_panel(panel);
    })
}

fn with_panels(ws: &StudioWorkspace, mut items: Vec<MenuItem>, panel: PanelId) -> Vec<MenuItem> {
    let loc = ws.locale();
    if !panel.is_essential() {
        if !items.is_empty() {
            items.push(MenuItem::Separator);
        }
        items.push(hide(loc, panel));
    }
    if !items.is_empty() {
        items.push(MenuItem::Separator);
    }
    items.push(MenuItem::Heading(
        i18n::t(loc, StrKey::PanelsHeading).into(),
    ));
    items.extend(ws.panel_menu_items());
    items
}

pub fn browser(ws: &StudioWorkspace) -> Vec<MenuItem> {
    with_panels(ws, media_list(ws), PanelId::Browser)
}

pub fn media_list(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    vec![
        MenuItem::new(
            i18n::t(loc, StrKey::ImportMediaDots),
            "Cmd+I",
            |ws, window, cx| {
                ws.import_dialog(ImportTarget::Bin, window, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::ImportYoutubeMusicDots),
            "Shift+Cmd+Y",
            |ws, window, cx| {
                ws.open_modal(Modal::YoutubeBgm, window, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::RelinkMediaDots),
            "",
            |ws, window, cx| ws.relink_dialog(window, cx),
        ),
        MenuItem::new(i18n::t(loc, StrKey::RemoveUnusedMedia), "", |ws, _, cx| {
            let result = ws.engine.remove_unused_assets();
            if let Some(count) = ws.report("Remove Unused Media", result) {
                let loc = ws.locale();
                let detail = if loc == vel_schema::UiLocale::Ko {
                    format!("항목 {count}개를 정리했습니다")
                } else {
                    format!("{count} items removed")
                };
                ws.toast(i18n::t(loc, StrKey::RemoveUnusedMedia), detail, false);
            }
            cx.notify();
        })
        .enabled(!ws.engine.project().assets.is_empty()),
    ]
}

pub fn asset(ws: &StudioWorkspace, asset_id: &EntityId) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let Some(asset) = project.assets.get(asset_id) else {
        return Vec::new();
    };
    let is_music = project.audio_sync.bgm_asset_id.as_ref() == Some(asset_id);
    let with_id = |run: fn(&mut StudioWorkspace, &EntityId, &mut Context<StudioWorkspace>)| {
        let id = asset_id.clone();
        move |ws: &mut StudioWorkspace, _: &mut Window, cx: &mut Context<StudioWorkspace>| {
            run(ws, &id, cx);
        }
    };
    let rename_id = asset_id.clone();
    let mut items = vec![
        MenuItem::new(
            i18n::t(loc, StrKey::OpenInSourceMonitor),
            "",
            with_id(StudioWorkspace::open_source),
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::RenameAsset),
            "F2",
            move |ws, window, cx| {
                ws.begin_rename_asset(&rename_id, window, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::InsertAtPlayhead),
            "",
            with_id(|ws, id, cx| {
                let at_us = ws.playhead_us();
                ws.place_asset(id, None, at_us, None, cx);
            }),
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::AppendToTimeline),
            "",
            with_id(StudioWorkspace::append_asset),
        ),
    ];
    if ws.selected_assets.len() > 1 && ws.is_asset_selected(asset_id) {
        let batch_ids = ws.selected_assets.clone();
        let remove_ids = batch_ids.clone();
        let count = batch_ids.len();
        items.push(MenuItem::new(
            i18n::fmt_insert_selected(loc, count),
            "",
            move |ws, _, cx| {
                let at_us = ws.playhead_us();
                ws.place_assets_batch(&batch_ids, None, at_us, cx);
            },
        ));
        items.push(MenuItem::new(
            i18n::fmt_remove_selected(loc, count),
            "",
            move |ws, _, cx| ws.remove_assets(&remove_ids, cx),
        ));
    }
    items.push(MenuItem::Separator);
    if asset.kind == MediaKind::Audio {
        items.push(if is_music {
            MenuItem::new(
                i18n::t(loc, StrKey::RemoveFromMusicTrack),
                "",
                |ws, _, cx| ws.clear_bgm(cx),
            )
        } else {
            MenuItem::new(
                i18n::t(loc, StrKey::UseAsMusic),
                "",
                with_id(StudioWorkspace::set_bgm),
            )
        });
        items.push(MenuItem::Separator);
    } else {
        items.push(
            MenuItem::new(
                i18n::t(loc, StrKey::ConvertToCfrProxy),
                "",
                with_id(StudioWorkspace::convert_to_cfr),
            )
            .enabled(asset.kind == MediaKind::Video && !ws.proxy_progress.contains_key(asset_id)),
        );
        items.push(
            MenuItem::new(
                i18n::t(loc, StrKey::ScanForKills),
                "",
                with_id(StudioWorkspace::scan_highlights),
            )
            .enabled(ws.busy.is_none()),
        );
        items.push(MenuItem::Separator);
    }
    items.push(MenuItem::Heading(
        i18n::t(loc, StrKey::GameTagHeading).into(),
    ));
    items.extend(
        [
            (i18n::t(loc, StrKey::NoneLabel), None),
            (
                i18n::t(loc, StrKey::GameValorant),
                Some(GameProfile::Valorant),
            ),
            (
                i18n::t(loc, StrKey::GameOverwatch2),
                Some(GameProfile::Overwatch2),
            ),
            (i18n::t(loc, StrKey::GamePubg), Some(GameProfile::Pubg)),
            (
                i18n::t(loc, StrKey::GameCs2),
                Some(GameProfile::CounterStrike2),
            ),
            (
                i18n::t(loc, StrKey::GameApex),
                Some(GameProfile::ApexLegends),
            ),
        ]
        .map(|(label, profile)| {
            let is_current = asset.game_profile == profile;
            let id = asset_id.clone();
            MenuItem::new(label, "", move |ws, _, cx| {
                ws.tag_asset(&id, profile.clone(), cx)
            })
            .checked(is_current)
        }),
    );
    if asset.kind == MediaKind::Video {
        items.push(MenuItem::Separator);
        items.push(MenuItem::Heading(
            i18n::t(loc, StrKey::ClipRoleHeading).into(),
        ));
        items.extend(
            [
                (i18n::t(loc, StrKey::RoleAutoDetect), ClipRole::Auto),
                (i18n::t(loc, StrKey::RoleKillClip), ClipRole::KillClip),
                (i18n::t(loc, StrKey::RoleFootage), ClipRole::FootageClip),
            ]
            .map(|(label, role)| {
                let is_current = asset.clip_role == role;
                let id = asset_id.clone();
                MenuItem::new(label, "", move |ws, _, cx| ws.set_asset_role(&id, role, cx))
                    .checked(is_current)
            }),
        );
    }
    items.push(MenuItem::Separator);
    items.push(reveal(loc, asset_id));
    items.push(MenuItem::new(
        i18n::t(loc, StrKey::RemoveFromProject),
        "",
        with_id(StudioWorkspace::remove_asset),
    ));
    items
}

fn reveal(loc: vel_schema::UiLocale, asset_id: &EntityId) -> MenuItem {
    let id = asset_id.clone();
    MenuItem::new(
        i18n::t(loc, StrKey::RevealInFinder),
        "",
        move |ws, _, cx| {
            if let Some(path) = ws.engine.original_path(&id) {
                cx.reveal_path(&path);
            }
        },
    )
}

pub fn monitor(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let mut items = vec![MenuItem::Heading(i18n::t(loc, StrKey::ZoomHeading).into())];
    items.extend(zoom_items(ws));
    items.push(MenuItem::Separator);
    items.push(MenuItem::Heading(
        i18n::t(loc, StrKey::PreviewResolution).into(),
    ));
    items.extend(quality_items(ws));
    items.push(MenuItem::Separator);
    items.extend([
        MenuItem::new(i18n::t(loc, StrKey::MarkIn), "I", |ws, _, cx| {
            ws.mark_in(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::MarkOut), "O", |ws, _, cx| {
            ws.mark_out(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::ClearInOut), "Opt+X", |ws, _, cx| {
            ws.clear_in_out(cx)
        })
        .enabled(ws.in_us.is_some() || ws.out_us.is_some()),
        MenuItem::new(i18n::t(loc, StrKey::LoopPlayback), "Cmd+L", |ws, _, cx| {
            ws.toggle_loop(cx)
        })
        .checked(ws.is_looping),
        MenuItem::new(i18n::t(loc, StrKey::ShowHudZones), "", |ws, _, _| {
            ws.shows_hud_zones = !ws.shows_hud_zones;
        })
        .checked(ws.shows_hud_zones),
    ]);
    with_panels(ws, items, PanelId::Monitor)
}

pub fn inspector(ws: &StudioWorkspace) -> Vec<MenuItem> {
    with_panels(ws, Vec::new(), PanelId::Inspector)
}

pub fn graph(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let mut items = keyframe(ws);
    items.extend([
        MenuItem::Separator,
        MenuItem::new(
            i18n::t(loc, StrKey::FitClipInView),
            "U",
            |ws, window, cx| {
                ws.focus_speed_keyframes(window, cx);
            },
        ),
        MenuItem::new(i18n::t(loc, StrKey::PinFrameAtPlayhead), "", |ws, _, cx| {
            ws.pin_here(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::RemoveAllPins), "", |ws, _, cx| {
            ws.clear_pins(cx)
        })
        .enabled(
            ws.selected_video_clip()
                .is_some_and(|clip| !clip.beat_pins.is_empty()),
        ),
    ]);
    with_panels(ws, items, PanelId::Graph)
}

pub fn keyframe(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let has_keyframes = ws
        .selected_video_clip()
        .is_some_and(|clip| !clip.velocity.keyframes.is_empty());
    let ease = |label: &'static str, shortcut: &'static str, easing: KeyframeEasing| {
        MenuItem::new(label, shortcut, move |ws, _, cx| {
            ws.ease_selection(easing, cx)
        })
        .enabled(has_keyframes)
    };
    vec![
        ease(
            i18n::t(loc, StrKey::EasyEaseBtn),
            "F9",
            KeyframeEasing::EasyEase,
        ),
        ease(i18n::t(loc, StrKey::LinearBtn), "", KeyframeEasing::Linear),
        ease(i18n::t(loc, StrKey::Whip85Btn), "", KeyframeEasing::Whip),
        MenuItem::Separator,
        MenuItem::new(
            i18n::t(loc, StrKey::AddKeyframeAtPlayhead),
            "Shift+B",
            |ws, _, cx| {
                ws.add_speed_keyframe(cx);
            },
        ),
        MenuItem::new(i18n::t(loc, StrKey::SelectAllKeyframes), "", |ws, _, _| {
            let count = ws
                .selected_video_clip()
                .map_or(0, |clip| clip.velocity.keyframes.len());
            ws.selected_keyframes = (0..count).collect();
        })
        .enabled(has_keyframes),
        MenuItem::new(
            i18n::t(loc, StrKey::DeleteSelectedKeyframes),
            "Delete",
            |ws, _, cx| {
                ws.delete_keyframes(cx);
            },
        )
        .enabled(!ws.selected_keyframes.is_empty()),
    ]
}

pub fn snap_items(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    SnapMode::ALL
        .map(|snap| {
            MenuItem::new(i18n::snap_mode_label(loc, snap), "", move |ws, _, cx| {
                ws.set_snap(snap, cx)
            })
            .checked(ws.snap == snap)
        })
        .into()
}

pub fn timeline(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let mut items = vec![
        MenuItem::new(i18n::t(loc, StrKey::FitTimeline), "\\", |ws, _, cx| {
            ws.fit_timeline(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::Skimming), "Shift+S", |ws, _, cx| {
            ws.toggle_skimming(cx)
        })
        .checked(ws.is_skimming),
        MenuItem::new(i18n::t(loc, StrKey::PointerSnap), "", |ws, _, cx| {
            ws.pointer_snap = !ws.pointer_snap;
            ws.snap_line_us = None;
            cx.notify();
        })
        .checked(ws.pointer_snap),
        MenuItem::new(i18n::t(loc, StrKey::LinkedSelection), "", |ws, _, _| {
            ws.follows_links = !ws.follows_links;
        })
        .checked(ws.follows_links),
        opens(i18n::t(loc, StrKey::SnapToDots), snap_items),
        MenuItem::new(
            i18n::t(loc, StrKey::ResetAllTrackHeights),
            "",
            |ws, _, cx| {
                ws.reset_all_track_heights();
                cx.notify();
            },
        )
        .enabled(!ws.track_heights.is_empty()),
        MenuItem::Separator,
    ];
    items.extend(add_track_items(loc, TrackKind::Video));
    with_panels(ws, items, PanelId::Timeline)
}

pub fn add_track_numbers(ws: &StudioWorkspace, kind: TrackKind) -> Vec<MenuItem> {
    let loc = ws.locale();
    let available = ws.engine.project().available_track_numbers(kind, 8);
    let mut items: Vec<MenuItem> = available
        .into_iter()
        .map(|n| {
            let label = match kind {
                TrackKind::Video => format!("V{n}  Video {n}"),
                TrackKind::Audio => format!("A{n}  Audio {n}"),
                TrackKind::FxAdjustment if n == 1 => "FX  FX Adjustment".to_string(),
                TrackKind::FxAdjustment => format!("FX{n}  FX Adjustment {n}"),
            };
            MenuItem::new(label, "", move |ws, _, cx| {
                ws.add_track_numbered(kind, Some(n), cx);
            })
        })
        .collect();
    items.push(MenuItem::Separator);
    items.push(MenuItem::new(
        i18n::t(loc, StrKey::AddTrackWithNumber),
        "",
        move |ws, window, cx| {
            ws.open_add_track_modal(kind, window, cx);
        },
    ));
    items
}

fn add_track_items(loc: vel_schema::UiLocale, default_kind: TrackKind) -> [MenuItem; 5] {
    [
        MenuItem::new(i18n::t(loc, StrKey::AddVideoTrack), "", |ws, _, cx| {
            ws.add_track(TrackKind::Video, cx);
        }),
        MenuItem::new(i18n::t(loc, StrKey::AddAudioTrack), "", |ws, _, cx| {
            ws.add_track(TrackKind::Audio, cx);
        }),
        MenuItem::new(i18n::t(loc, StrKey::AddFxTrack), "", |ws, _, cx| {
            ws.add_track(TrackKind::FxAdjustment, cx);
        }),
        MenuItem::new(
            i18n::t(loc, StrKey::AddTrackWithNumber),
            "",
            move |ws, window, cx| {
                ws.open_add_track_modal(default_kind, window, cx);
            },
        ),
        MenuItem::new(i18n::t(loc, StrKey::AddAdjustmentClip), "", |ws, _, cx| {
            let result = ws.engine.add_adjustment_clip(ws.playhead_us());
            if let Some(id) = ws.report("Add Adjustment Clip", result) {
                ws.select_clips(vec![id]);
            }
            cx.notify();
        }),
    ]
}

pub fn lane(ws: &StudioWorkspace, at_us: TimeUs) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let has_global_markers = !project.audio_sync.markers.is_empty();
    let has_clip_markers = project
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .any(|clip| !clip.markers.is_empty());
    let mut items = vec![
        MenuItem::new(i18n::t(loc, StrKey::Paste), "Cmd+V", move |ws, _, cx| {
            ws.go_to(at_us, cx);
            ws.paste_clips(cx);
        })
        .enabled(!ws.clipboard.is_empty()),
        MenuItem::new(
            i18n::t(loc, StrKey::ImportMediaHere),
            "",
            move |ws, window, cx| {
                ws.import_dialog(ImportTarget::Track(None, at_us), window, cx);
            },
        ),
        MenuItem::Separator,
        MenuItem::new(i18n::t(loc, StrKey::AddMarkerHere), "", move |ws, _, cx| {
            ws.go_to(at_us, cx);
            ws.add_global_marker(cx);
        }),
        MenuItem::new(
            i18n::t(loc, StrKey::ClearMarkersModalMenu),
            "",
            |ws, window, cx| {
                ws.open_modal(Modal::ClearMarkers, window, cx);
            },
        )
        .enabled(has_global_markers || has_clip_markers),
        MenuItem::new(i18n::t(loc, StrKey::ClearAllMarkers), "", |ws, _, cx| {
            ws.clear_markers_scope("all", "Clear All Markers", cx);
        })
        .enabled(has_global_markers || has_clip_markers),
        MenuItem::new(
            i18n::t(loc, StrKey::ClearSequenceMarkers),
            "",
            |ws, _, cx| {
                ws.clear_markers_scope("audio", "Clear Sequence Markers", cx);
            },
        )
        .enabled(has_global_markers),
        MenuItem::new(i18n::t(loc, StrKey::ClearLayerMarkers), "", |ws, _, cx| {
            ws.clear_markers_scope("video", "Clear Layer Markers", cx);
        })
        .enabled(has_clip_markers),
        MenuItem::Separator,
    ];
    items.extend(add_track_items(loc, TrackKind::Video));
    items.push(MenuItem::Separator);
    items.push(MenuItem::new(
        i18n::t(loc, StrKey::FitTimeline),
        "\\",
        |ws, _, cx| ws.fit_timeline(cx),
    ));
    items
}

pub fn track(ws: &StudioWorkspace, track_id: &EntityId) -> Vec<MenuItem> {
    let project = ws.engine.project();
    let loc = ws.locale();
    if ws.selected_tracks.len() > 1 && ws.is_track_selected(track_id) {
        let selected_ids: Vec<EntityId> = project
            .tracks
            .iter()
            .filter(|t| ws.is_track_selected(&t.id))
            .map(|t| t.id.clone())
            .collect();
        if selected_ids.len() > 1 {
            let selected_tracks: Vec<&vel_schema::Track> = project
                .tracks
                .iter()
                .filter(|t| selected_ids.contains(&t.id))
                .collect();
            let count = selected_tracks.len();
            let all_locked = selected_tracks.iter().all(|t| t.locked);
            let visual_tracks: Vec<&vel_schema::Track> = selected_tracks
                .iter()
                .copied()
                .filter(|t| t.kind != TrackKind::Audio)
                .collect();
            let audio_tracks: Vec<&vel_schema::Track> = selected_tracks
                .iter()
                .copied()
                .filter(|t| t.kind == TrackKind::Audio)
                .collect();
            let has_clips = selected_tracks.iter().any(|t| !t.clips.is_empty());
            let has_custom_height = selected_ids
                .iter()
                .any(|id| ws.track_heights.contains_key(id));
            let removable = ws.removable_tracks(&selected_ids);
            let lock_ids = selected_ids.clone();
            let clips_ids = selected_ids.clone();
            let reset_ids = selected_ids.clone();
            let delete_ids = selected_ids.clone();
            let mut items = vec![
                MenuItem::Heading(i18n::fmt_tracks_selected(loc, count).into()),
                MenuItem::new(
                    i18n::fmt_lock_tracks(loc, count, !all_locked),
                    "",
                    move |ws, _, cx| ws.set_tracks_locked(&lock_ids, !all_locked, cx),
                )
                .checked(all_locked),
            ];
            if !visual_tracks.is_empty() {
                let vis_ids: Vec<EntityId> = visual_tracks.iter().map(|t| t.id.clone()).collect();
                let vis_count = vis_ids.len();
                let all_hidden = visual_tracks.iter().all(|t| t.muted);
                items.push(
                    MenuItem::new(
                        i18n::fmt_visible_tracks(loc, vis_count, all_hidden),
                        "",
                        move |ws, _, cx| ws.set_tracks_visible(&vis_ids, all_hidden, cx),
                    )
                    .checked(!all_hidden),
                );
            }
            if !audio_tracks.is_empty() {
                let aud_ids: Vec<EntityId> = audio_tracks.iter().map(|t| t.id.clone()).collect();
                let solo_ids = aud_ids.clone();
                let aud_count = aud_ids.len();
                let all_muted = audio_tracks.iter().all(|t| t.audio_muted);
                let all_solo = audio_tracks.iter().all(|t| t.solo);
                items.push(
                    MenuItem::new(
                        i18n::fmt_mute_tracks(loc, aud_count, !all_muted),
                        "",
                        move |ws, _, cx| ws.set_tracks_muted(&aud_ids, !all_muted, cx),
                    )
                    .checked(all_muted),
                );
                items.push(
                    MenuItem::new(
                        i18n::fmt_solo_tracks(loc, aud_count, !all_solo),
                        "",
                        move |ws, _, cx| ws.set_tracks_solo(&solo_ids, !all_solo, cx),
                    )
                    .checked(all_solo),
                );
            }
            items.extend([
                MenuItem::Separator,
                MenuItem::new(
                    i18n::fmt_select_clips_on_tracks(loc, count),
                    "",
                    move |ws, _, _| {
                        let project = ws.engine.project();
                        let ids = project
                            .tracks
                            .iter()
                            .filter(|t| clips_ids.contains(&t.id))
                            .flat_map(|t| t.clips.iter().map(|c| c.id.clone()))
                            .collect();
                        ws.select_clips(ids);
                    },
                )
                .enabled(has_clips),
                MenuItem::new(
                    i18n::fmt_reset_selected_track_heights(loc, count),
                    "",
                    move |ws, _, cx| ws.reset_tracks_heights(&reset_ids, cx),
                )
                .enabled(has_custom_height),
                MenuItem::new(
                    i18n::t(loc, StrKey::ResetAllTrackHeights),
                    "",
                    |ws, _, cx| {
                        ws.reset_all_track_heights();
                        cx.notify();
                    },
                )
                .enabled(!ws.track_heights.is_empty()),
                MenuItem::new(
                    i18n::fmt_delete_tracks(
                        loc,
                        if removable.is_empty() {
                            count
                        } else {
                            removable.len()
                        },
                    ),
                    "",
                    move |ws, _, cx| ws.remove_tracks(&delete_ids, cx),
                )
                .enabled(!removable.is_empty()),
                MenuItem::Separator,
            ]);
            items.extend(add_track_items(loc, TrackKind::Video));
            return items;
        }
    }
    let Some(index) = project
        .tracks
        .iter()
        .position(|track| track.id == *track_id)
    else {
        return Vec::new();
    };
    let track = &project.tracks[index];
    let is_same_kind = |other: Option<usize>| {
        other
            .and_then(|other| project.tracks.get(other))
            .is_some_and(|other| other.kind == track.kind)
    };
    let same_kind_count = project
        .tracks
        .iter()
        .filter(|other| other.kind == track.kind)
        .count();
    let with_id = |run: fn(&mut StudioWorkspace, &EntityId, &mut Context<StudioWorkspace>)| {
        let id = track_id.clone();
        move |ws: &mut StudioWorkspace, _: &mut Window, cx: &mut Context<StudioWorkspace>| {
            run(ws, &id, cx);
        }
    };
    let kind = track.kind;
    let target_id = track_id.clone();
    let reset_id = track_id.clone();
    let has_custom_height = ws.track_heights.contains_key(track_id);
    let mut items = vec![
        MenuItem::new(
            i18n::t(loc, StrKey::TargetTrackLabel),
            "",
            move |ws, _, cx| {
                ws.select_track(&target_id, kind);
                cx.notify();
            },
        )
        .checked(
            ws.effective_target_video_track(&project).as_ref() == Some(track_id)
                || ws.effective_target_audio_track(&project).as_ref() == Some(track_id),
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::LockTrack),
            "",
            with_id(StudioWorkspace::toggle_track_lock),
        )
        .checked(track.locked),
    ];
    if track.kind == TrackKind::Audio {
        items.extend([
            MenuItem::new(
                i18n::t(loc, StrKey::Mute),
                "",
                with_id(StudioWorkspace::toggle_track_mute),
            )
            .checked(track.audio_muted),
            MenuItem::new(
                i18n::t(loc, StrKey::Solo),
                "",
                with_id(StudioWorkspace::toggle_track_solo),
            )
            .checked(track.solo),
        ]);
    } else {
        items.push(
            MenuItem::new(
                i18n::t(loc, StrKey::Visible),
                "",
                with_id(StudioWorkspace::toggle_track_visibility),
            )
            .checked(!track.muted),
        );
    }
    items.extend([
        MenuItem::Separator,
        MenuItem::new(
            i18n::t(loc, StrKey::SelectClipsOnTrack),
            "",
            with_id(|ws, id, _| {
                let project = ws.engine.project();
                let ids = project
                    .tracks
                    .iter()
                    .filter(|track| track.id == *id)
                    .flat_map(|track| track.clips.iter().map(|clip| clip.id.clone()))
                    .collect();
                ws.select_clips(ids);
            }),
        )
        .enabled(!track.clips.is_empty()),
        MenuItem::new(
            i18n::t(loc, StrKey::MoveTrackUp),
            "",
            with_id(|ws, id, cx| ws.move_track(id, -1, cx)),
        )
        .enabled(is_same_kind(index.checked_sub(1))),
        MenuItem::new(
            i18n::t(loc, StrKey::MoveTrackDown),
            "",
            with_id(|ws, id, cx| ws.move_track(id, 1, cx)),
        )
        .enabled(is_same_kind(Some(index + 1))),
        MenuItem::new(
            i18n::t(loc, StrKey::ResetTrackHeight),
            "",
            move |ws, _, cx| {
                ws.reset_track_height(&reset_id);
                cx.notify();
            },
        )
        .enabled(has_custom_height),
        MenuItem::new(
            i18n::t(loc, StrKey::ResetAllTrackHeights),
            "",
            |ws, _, cx| {
                ws.reset_all_track_heights();
                cx.notify();
            },
        )
        .enabled(!ws.track_heights.is_empty()),
        MenuItem::new(
            i18n::t(loc, StrKey::DeleteTrack),
            "",
            with_id(StudioWorkspace::remove_track),
        )
        .enabled(same_kind_count > 1 && !track.locked),
        MenuItem::Separator,
    ]);
    items.extend(add_track_items(loc, kind));
    items
}

pub fn transitions(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let current = ws
        .selected_video_clip()
        .and_then(|clip| clip.adjust.transition_in);
    let mut items: Vec<MenuItem> = TransitionKind::ALL
        .map(|kind| {
            MenuItem::new(
                i18n::transition_kind_label(loc, kind),
                "",
                move |ws, _, cx| {
                    ws.apply_transition_to_selection(kind, cx);
                },
            )
            .checked(current.is_some_and(|transition| transition.kind == kind))
        })
        .into();
    items.push(MenuItem::Separator);
    items.extend(
        [200_000u64, 400_000, 700_000, 1_000_000].map(|duration_us| {
            MenuItem::new(
                format!("{:.1} s", duration_us as f64 / 1e6),
                "",
                move |ws, _, cx| {
                    if let Some(clip) = ws.selected_video_clip()
                        && let Some(transition) = clip.adjust.transition_in
                    {
                        let result = ws.engine.set_transition(
                            &clip.id,
                            Some(transition.kind),
                            Some(duration_us),
                            false,
                        );
                        ws.report("Transition Length", result);
                    }
                    cx.notify();
                },
            )
            .enabled(current.is_some())
            .checked(current.is_some_and(|transition| transition.duration_us == duration_us))
        }),
    );
    items.extend([
        MenuItem::Separator,
        MenuItem::new(i18n::t(loc, StrKey::RemoveTransition), "", |ws, _, cx| {
            if let Some(clip) = ws.selected_video_clip() {
                let result = ws.engine.set_transition(&clip.id, None, None, false);
                ws.report("Remove Transition", result);
            }
            cx.notify();
        })
        .enabled(current.is_some()),
    ]);
    items
}

fn presets(_: &StudioWorkspace) -> Vec<MenuItem> {
    VelocityPreset::ALL
        .map(|preset| {
            MenuItem::new(preset.label(), "", move |ws, _, cx| {
                ws.apply_preset(preset, None, cx);
            })
        })
        .into()
}

pub fn clip(ws: &StudioWorkspace, clip_id: &EntityId) -> Vec<MenuItem> {
    if clip_id == BGM_CLIP_ID {
        return music(ws);
    }
    let loc = ws.locale();
    let project = ws.engine.project();
    let Some((track, clip)) = project.tracks.iter().find_map(|track| {
        track
            .clips
            .iter()
            .find(|clip| clip.id == *clip_id)
            .map(|clip| (track, clip))
    }) else {
        return Vec::new();
    };
    let has_media = clip.asset_id.is_some();
    let mut items = vec![
        MenuItem::new(i18n::t(loc, StrKey::Cut), "Cmd+X", |ws, _, cx| {
            ws.cut_selection(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::Copy), "Cmd+C", |ws, _, cx| {
            ws.copy_selection(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::Paste), "Cmd+V", |ws, _, cx| {
            ws.paste_clips(cx)
        })
        .enabled(!ws.clipboard.is_empty()),
        MenuItem::new(i18n::t(loc, StrKey::Duplicate), "Cmd+D", |ws, _, cx| {
            ws.duplicate_selection(cx)
        }),
        MenuItem::Separator,
        MenuItem::new(
            i18n::t(loc, StrKey::SplitAtPlayhead),
            "Cmd+K",
            |ws, _, cx| ws.split_at_playhead(cx),
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::TrimStartToPlayhead),
            "Opt+[",
            |ws, _, cx| {
                ws.trim_to_playhead(true, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::TrimEndToPlayhead),
            "Opt+]",
            |ws, _, cx| {
                ws.trim_to_playhead(false, cx);
            },
        ),
        MenuItem::new(i18n::t(loc, StrKey::LiftDelete), "Delete", |ws, _, cx| {
            ws.delete_selection(false, cx)
        }),
        MenuItem::new(
            i18n::t(loc, StrKey::RippleDelete),
            "Shift+Delete",
            |ws, _, cx| {
                ws.delete_selection(true, cx);
            },
        ),
    ];
    if track.kind == TrackKind::Video {
        items.extend([
            MenuItem::Separator,
            opens(i18n::t(loc, StrKey::TransitionDots), transitions),
            opens(i18n::t(loc, StrKey::VelocityPresetDots), presets),
            MenuItem::new(
                i18n::t(loc, StrKey::ShowInSpeedGraph),
                "U",
                |ws, window, cx| {
                    ws.focus_speed_keyframes(window, cx);
                },
            ),
            MenuItem::new(
                i18n::t(loc, StrKey::AddSpeedKeyframe),
                "Shift+B",
                |ws, _, cx| {
                    ws.add_speed_keyframe(cx);
                },
            ),
            MenuItem::new(i18n::t(loc, StrKey::ResetSpeed), "", |ws, _, cx| {
                if let Some(clip) = ws.selected_clip() {
                    ws.set_clip_speed(&clip.id, 1.0, false, cx);
                }
            })
            .enabled(is_retimed(&clip.velocity)),
        ]);
        if let Some(ring) = ws
            .engine
            .clip_variant_ring(clip_id)
            .filter(|ring| ring.candidate_ids.len() > 1)
        {
            items.push(MenuItem::Heading(
                i18n::t(loc, StrKey::AlternateTakes).into(),
            ));
            items.extend((0..ring.candidate_ids.len().min(4)).map(|index| {
                const KEYS: [&str; 4] = ["Opt+1", "Opt+2", "Opt+3", "Opt+4"];
                let label = if loc == vel_schema::UiLocale::Ko {
                    format!("테이크 {}", index + 1)
                } else {
                    format!("Take {}", index + 1)
                };
                MenuItem::new(label, KEYS[index], move |ws, _, cx| {
                    ws.swap_variant(index, cx);
                })
                .checked(ring.active_variant == index)
            }));
        }
        let needs_audio_lane = clip
            .asset_id
            .as_ref()
            .is_some_and(|aid| ws.engine.has_embedded_audio(aid))
            && project.find_clip(&linked_audio_id(&clip.id)).is_none()
            && !clip.audio_muted;
        if needs_audio_lane {
            let id = clip.id.clone();
            items.extend([
                MenuItem::Separator,
                MenuItem::new(
                    i18n::t(loc, StrKey::ShowLinkedAudioTrack),
                    "",
                    move |ws, _, cx| {
                        ws.show_linked_audio(&id, cx);
                    },
                ),
            ]);
        }
    }
    items.extend([
        MenuItem::Separator,
        MenuItem::new(i18n::t(loc, StrKey::GroupLink), "Cmd+G", |ws, _, cx| {
            ws.group_selection(cx)
        })
        .enabled(ws.can_group_selection()),
        MenuItem::new(
            i18n::t(loc, StrKey::UnlinkUngroup),
            "Shift+Cmd+G",
            |ws, _, cx| {
                ws.ungroup_selection(cx);
            },
        )
        .enabled(ws.can_unlink_selection()),
        MenuItem::Separator,
        MenuItem::new(i18n::t(loc, StrKey::AddClipMarker), "M", {
            let id = clip.id.clone();
            move |ws, _, cx| ws.add_clip_marker(&id, cx)
        })
        .enabled({
            let t = ws.playhead_us();
            t >= clip.timeline_start_us && t <= clip.end_us()
        }),
        MenuItem::new(i18n::t(loc, StrKey::DeleteMarker), "Opt+M", {
            let id = clip.id.clone();
            let nearest_id = ws
                .selected_clip_marker
                .as_ref()
                .filter(|(cid, mid)| *cid == clip.id && clip.markers.iter().any(|m| m.id == *mid))
                .map(|(_, mid)| mid.clone())
                .or_else(|| {
                    let t = ws.playhead_us();
                    clip.markers
                        .iter()
                        .min_by_key(|marker| {
                            clip.timeline_start_us
                                .saturating_add(marker.local_time_us)
                                .abs_diff(t)
                        })
                        .map(|marker| marker.id.clone())
                });
            move |ws, _, cx| {
                if let Some(marker_id) = &nearest_id {
                    ws.remove_clip_marker(&id, marker_id, cx);
                }
            }
        })
        .enabled(!clip.markers.is_empty()),
        MenuItem::new(i18n::t(loc, StrKey::ClearClipMarkers), "", {
            let id = clip.id.clone();
            move |ws, _, cx| ws.clear_clip_markers(&id, cx)
        })
        .enabled(!clip.markers.is_empty()),
    ]);
    if has_media {
        let id = clip_id.clone();
        let target_audio = audio_target_id(&project, clip_id);
        let target_clip = project.find_clip(&target_audio);
        let volume_db = target_clip.map_or(clip.volume_db, |target| target.volume_db);
        let audio_muted = target_clip.map_or(clip.audio_muted, |target| target.audio_muted);
        items.push(MenuItem::Separator);
        items.push(
            MenuItem::new(i18n::t(loc, StrKey::ResetVolume), "", move |ws, _, cx| {
                ws.set_param(&target_audio, ClipParam::VolumeDb, 0.0, false, cx);
            })
            .enabled(!volume_db.is_finite() || volume_db.abs() >= 0.05),
        );
        items.push(
            MenuItem::new(i18n::t(loc, StrKey::MuteClipAudio), "", move |ws, _, cx| {
                let result = ws.engine.toggle_clip_audio_mute(&id);
                ws.report("Mute Clip Audio", result);
                cx.notify();
            })
            .checked(audio_muted),
        );
        items.push(MenuItem::Separator);
        let id = clip_id.clone();
        items.push(MenuItem::new(
            i18n::t(loc, StrKey::OpenInSourceMonitor),
            "",
            move |ws, _, cx| {
                ws.open_clip_source(&id, cx);
            },
        ));
        items.extend(clip.asset_id.as_ref().map(|id| reveal(loc, id)));
    }
    if ws.workspace == WorkspaceTab::BeatSync && track.kind == TrackKind::Video {
        items.push(MenuItem::Separator);
        items.push(MenuItem::new(
            i18n::t(loc, StrKey::SnapClipsToBeats),
            "",
            |ws, _, cx| {
                ws.snap_clips_to_beats(cx);
            },
        ));
    }
    items
}

fn music(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let sync = &project.audio_sync;
    let has_muffle = !sync.filter_curves.is_empty();
    let mut items = vec![
        MenuItem::new(
            i18n::t(loc, StrKey::SplitAtPlayhead),
            "Cmd+K",
            |ws, _, cx| {
                ws.split_at_playhead(cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::TrimStartToPlayhead),
            "Opt+[",
            |ws, _, cx| {
                ws.trim_to_playhead(true, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::TrimEndToPlayhead),
            "Opt+]",
            |ws, _, cx| {
                ws.trim_to_playhead(false, cx);
            },
        ),
        MenuItem::Separator,
        MenuItem::new(i18n::t(loc, StrKey::AnalyzeFft), "", |ws, _, cx| {
            ws.analyze_beats(cx)
        })
        .enabled(ws.busy.is_none()),
        MenuItem::new(i18n::t(loc, StrKey::MuteMusic), "", |ws, _, cx| {
            let result = ws.engine.toggle_bgm_mute();
            ws.report("Mute Music", result);
            cx.notify();
        })
        .checked(sync.muted),
        MenuItem::new(
            i18n::t(loc, StrKey::MuffleBeforeDrop),
            "",
            move |ws, _, cx| {
                let result = ws.engine.toggle_pre_drop_muffle(!has_muffle);
                ws.report("Muffle Before Drop", result);
                cx.notify();
            },
        )
        .checked(has_muffle),
        MenuItem::new(i18n::t(loc, StrKey::MoveToStart), "", |ws, _, cx| {
            let result = ws
                .engine
                .edit_timeline("Move Music", false, false, |timeline| timeline.move_bgm(0));
            ws.report("Move Music", result);
            cx.notify();
        })
        .enabled(sync.offset_us > 0),
        MenuItem::Separator,
    ];
    items.extend(sync.bgm_asset_id.as_ref().map(|id| reveal(loc, id)));
    items.push(MenuItem::new(
        i18n::t(loc, StrKey::RemoveMusic),
        "",
        |ws, _, cx| ws.clear_bgm(cx),
    ));
    items
}

pub fn music_choices(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let current = project.audio_sync.bgm_asset_id.clone();
    let mut items: Vec<MenuItem> = project
        .assets
        .values()
        .filter(|asset| asset.kind == MediaKind::Audio)
        .map(|asset| {
            let id = asset.id.clone();
            MenuItem::new(asset.name.clone(), "", move |ws, _, cx| ws.set_bgm(&id, cx))
                .checked(current.as_ref() == Some(&asset.id))
        })
        .collect();
    if !items.is_empty() {
        items.push(MenuItem::Separator);
    }
    items.extend([
        MenuItem::new(
            i18n::t(loc, StrKey::ImportMusicDots),
            "Cmd+I",
            |ws, window, cx| {
                ws.import_dialog(ImportTarget::Bin, window, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::ImportYoutubeMusicDots),
            "Shift+Cmd+Y",
            |ws, window, cx| {
                ws.open_modal(Modal::YoutubeBgm, window, cx);
            },
        ),
        MenuItem::new(i18n::t(loc, StrKey::RemoveMusic), "", |ws, _, cx| {
            ws.clear_bgm(cx)
        })
        .enabled(current.is_some()),
    ]);
    items
}

pub const MARKER_KINDS: [BeatKind; 5] = [
    BeatKind::Kick,
    BeatKind::Snare,
    BeatKind::Drop,
    BeatKind::Kill,
    BeatKind::Custom,
];

pub fn marker_kinds(ws: &StudioWorkspace, marker_id: &EntityId) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let current = project
        .audio_sync
        .markers
        .iter()
        .find(|marker| marker.id == *marker_id)
        .map(|marker| marker.kind);
    MARKER_KINDS
        .map(|kind| {
            let id = marker_id.clone();
            MenuItem::new(i18n::beat_kind_label(loc, kind), "", move |ws, _, cx| {
                ws.set_marker_kind(&id, kind, cx);
            })
            .checked(current == Some(kind))
        })
        .into()
}

pub fn marker(ws: &StudioWorkspace, marker_id: &EntityId) -> Vec<MenuItem> {
    let loc = ws.locale();
    let id = marker_id.clone();
    let marker_kind = ws
        .engine
        .project()
        .audio_sync
        .markers
        .iter()
        .find(|marker| marker.id == *marker_id)
        .map(|marker| marker.kind);
    let mut items = vec![
        MenuItem::new(i18n::t(loc, StrKey::GoToMarker), "", move |ws, _, cx| {
            ws.go_to_marker(&id, cx)
        }),
        MenuItem::Separator,
    ];
    items.extend(marker_kinds(ws, marker_id));
    items.extend([
        MenuItem::Separator,
        MenuItem::new(i18n::t(loc, StrKey::DeleteMarker), "Delete", |ws, _, cx| {
            ws.delete_markers(cx)
        }),
    ]);
    if let Some(kind) = marker_kind {
        items.push(MenuItem::new(
            i18n::fmt_delete_all_kind_markers(loc, kind),
            "",
            move |ws, _, cx| {
                ws.clear_markers_of_kind(kind, cx);
            },
        ));
    }
    items.push(MenuItem::new(
        i18n::t(loc, StrKey::ClearMarkersModalMenu),
        "",
        |ws, window, cx| {
            ws.open_modal(Modal::ClearMarkers, window, cx);
        },
    ));
    items
}

pub fn clip_marker(
    ws: &StudioWorkspace,
    clip_id: &EntityId,
    marker_id: &EntityId,
) -> Vec<MenuItem> {
    let loc = ws.locale();
    let (go_clip, go_marker) = (clip_id.clone(), marker_id.clone());
    let (del_clip, del_marker) = (clip_id.clone(), marker_id.clone());
    let clear_clip = clip_id.clone();
    vec![
        MenuItem::new(i18n::t(loc, StrKey::GoToMarker), "", move |ws, _, cx| {
            ws.go_to_clip_marker(&go_clip, &go_marker, cx);
        }),
        MenuItem::new(
            i18n::t(loc, StrKey::DeleteMarker),
            "Delete",
            move |ws, _, cx| {
                ws.remove_clip_marker(&del_clip, &del_marker, cx);
            },
        ),
        MenuItem::Separator,
        MenuItem::new(
            i18n::t(loc, StrKey::ClearClipMarkers),
            "",
            move |ws, _, cx| {
                ws.clear_clip_markers(&clear_clip, cx);
            },
        ),
        MenuItem::new(
            i18n::t(loc, StrKey::ClearMarkersModalMenu),
            "",
            |ws, window, cx| {
                ws.open_modal(Modal::ClearMarkers, window, cx);
            },
        ),
    ]
}

pub fn markers_panel(ws: &StudioWorkspace) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let has_markers = !project.audio_sync.markers.is_empty();
    let has_any_markers = has_markers
        || project
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .any(|c| !c.markers.is_empty());
    let items = vec![
        MenuItem::new(i18n::t(loc, StrKey::AddMarker), "M", |ws, _, cx| {
            ws.add_music_marker(cx)
        }),
        MenuItem::new(i18n::t(loc, StrKey::SelectAllMarkers), "", |ws, _, _| {
            let project = ws.engine.project();
            ws.selected_markers = project
                .audio_sync
                .markers
                .iter()
                .filter(|marker| ws.shows_beat(marker.kind))
                .map(|marker| marker.id.clone())
                .collect();
        })
        .enabled(has_markers),
        MenuItem::new(
            i18n::t(loc, StrKey::DeleteSelectedMarkers),
            "Delete",
            |ws, _, cx| ws.delete_markers(cx),
        )
        .enabled(!ws.selected_markers.is_empty()),
        MenuItem::new(
            i18n::t(loc, StrKey::ClearMarkersModalMenu),
            "",
            |ws, window, cx| {
                ws.open_modal(Modal::ClearMarkers, window, cx);
            },
        )
        .enabled(has_any_markers),
        MenuItem::new(i18n::t(loc, StrKey::DeleteAllMarkers), "", |ws, _, cx| {
            ws.clear_markers_scope("audio", "Delete All Markers", cx);
        })
        .enabled(has_markers),
        MenuItem::Separator,
        MenuItem::new(
            i18n::t(loc, StrKey::ImportYoutubeMusicDots),
            "Shift+Cmd+Y",
            |ws, window, cx| {
                ws.open_modal(Modal::YoutubeBgm, window, cx);
            },
        ),
    ];
    with_panels(ws, items, PanelId::Browser)
}

pub fn param(
    ws: &StudioWorkspace,
    clip_id: &EntityId,
    params: &'static [ClipParam],
) -> Vec<MenuItem> {
    let loc = ws.locale();
    let project = ws.engine.project();
    let is_animated = project.find_clip(clip_id).is_some_and(|clip| {
        params
            .iter()
            .any(|param| clip.param_track(*param).is_some())
    });
    let id = clip_id.clone();
    let mut items = vec![MenuItem::new(
        i18n::t(loc, StrKey::Reset),
        "",
        move |ws, _, cx| {
            ws.reset_params(&id, params, cx);
        },
    )];
    if params.iter().all(|param| param.is_animatable()) {
        let clip_opt = project.find_clip(clip_id);
        let local_us = clip_opt.map_or(0, |clip| {
            ws.playhead_us()
                .saturating_sub(clip.timeline_start_us)
                .min(clip.duration_us)
        });
        let tol_us = project.meta.fps.frame_duration_us() / 2;
        if is_animated {
            let kf_times: Vec<vel_schema::TimeUs> = clip_opt
                .into_iter()
                .flat_map(|clip| params.iter().filter_map(move |p| clip.param_track(*p)))
                .flat_map(|track| track.keyframes.iter().map(|kf| kf.local_time_us))
                .collect();
            let on_keyframe = kf_times
                .iter()
                .any(|at_us| at_us.abs_diff(local_us) <= tol_us);
            let clip_start = clip_opt.map_or(0, |c| c.timeline_start_us);
            if !on_keyframe {
                let id = clip_id.clone();
                items.push(MenuItem::new(
                    i18n::t(loc, StrKey::AddKeyframeAtPlayhead),
                    "",
                    move |ws, _, cx| {
                        let at_us = ws.playhead_us();
                        let result = ws.engine.edit_clip("Add Keyframe", &id, false, |clip| {
                            let local = at_us
                                .saturating_sub(clip.timeline_start_us)
                                .min(clip.duration_us);
                            for param in params {
                                let val = clip.param_at(*param, local);
                                clip.set_param_at(*param, local, val);
                            }
                        });
                        ws.report("Keyframe", result);
                        cx.notify();
                    },
                ));
            } else if kf_times.len() > params.len() {
                let id = clip_id.clone();
                items.push(MenuItem::new(
                    i18n::pick(loc, "Remove Keyframe", "현재 키프레임 삭제"),
                    "",
                    move |ws, _, cx| {
                        let at_us = ws.playhead_us();
                        let tol = ws.engine.project().meta.fps.frame_duration_us() / 2;
                        let result = ws.engine.edit_clip("Remove Keyframe", &id, false, |clip| {
                            let local = at_us
                                .saturating_sub(clip.timeline_start_us)
                                .min(clip.duration_us);
                            for param in params {
                                if let Some(track) = clip
                                    .adjust
                                    .param_tracks
                                    .iter_mut()
                                    .find(|t| t.param == *param)
                                    && track.keyframes.len() > 1
                                {
                                    track
                                        .keyframes
                                        .retain(|kf| kf.local_time_us.abs_diff(local) > tol);
                                }
                            }
                        });
                        ws.report("Keyframe", result);
                        cx.notify();
                    },
                ));
            }
            if let Some(&prev) = kf_times
                .iter()
                .filter(|&&t| t.saturating_add(tol_us) < local_us)
                .max()
            {
                items.push(MenuItem::new(
                    i18n::pick(loc, "Previous Keyframe", "이전 키프레임"),
                    "",
                    move |ws, _, cx| ws.go_to(clip_start.saturating_add(prev), cx),
                ));
            }
            if let Some(&next) = kf_times
                .iter()
                .filter(|&&t| t > local_us.saturating_add(tol_us))
                .min()
            {
                items.push(MenuItem::new(
                    i18n::pick(loc, "Next Keyframe", "다음 키프레임"),
                    "",
                    move |ws, _, cx| ws.go_to(clip_start.saturating_add(next), cx),
                ));
            }
        }
        let id = clip_id.clone();
        items.push(MenuItem::new(
            if is_animated {
                i18n::t(loc, StrKey::RemoveKeyframes)
            } else {
                i18n::t(loc, StrKey::AddKeyframeAtPlayhead)
            },
            "",
            move |ws, _, cx| ws.toggle_animation(&id, params, cx),
        ));
    }
    items
}

pub fn blur_samples(ws: &StudioWorkspace, clip_id: &EntityId) -> Vec<MenuItem> {
    let project = ws.engine.project();
    let current = project
        .find_clip(clip_id)
        .map(|clip| clip.base_param(ClipParam::BlurSamples));
    [8.0f32, 16.0, 32.0, 64.0]
        .map(|samples| {
            let id = clip_id.clone();
            MenuItem::new(format!("{samples:.0}"), "", move |ws, _, cx| {
                ws.set_param(&id, ClipParam::BlurSamples, samples, false, cx);
            })
            .checked(current == Some(samples))
        })
        .into()
}
