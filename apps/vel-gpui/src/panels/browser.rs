use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, Context, Entity, ExternalPaths, FontWeight, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Render, SharedString, Window, canvas, div,
    img, px,
};
use vel_engine::edit_ops::snap_to_frame;
use vel_engine::velocity_ops::{FragmovieRecipe, VelocityPreset, speed_at};
use vel_schema::{
    Clip, EntityId, MediaAsset, MediaKind, ProxyStatus, TimeUs, TransitionKind, VelocityEngine,
};

use crate::commands::ImportTarget;
use crate::format::{format_fps, format_short_time};
use crate::i18n::{self, StrKey};
use crate::icons::{IconName, icon};
use crate::paint::{block, line, measure, spinner};
use crate::panels::menus;
use crate::state::{BrowserTab, MediaViewSize, PanelId, StudioWorkspace, WorkspaceTab};
use crate::theme::{THEME, tabular};
use crate::widgets::{
    FlatButton, IconButton, PanelFrame, PanelTab, editing_input, segmented, tooltip,
};

#[derive(Debug, Clone)]
pub struct AssetDrag {
    pub id: EntityId,
    pub ids: Vec<EntityId>,
    pub name: SharedString,
    pub kind: MediaKind,
    pub duration_us: TimeUs,
}

#[derive(Debug, Clone, Copy)]
pub struct PresetDrag(pub VelocityPreset);

#[derive(Debug, Clone, Copy)]
pub struct TransitionDrag(pub TransitionKind);

struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(22.0))
            .px(px(8.0))
            .rounded(px(2.0))
            .bg(THEME.control_active)
            .border_1()
            .border_color(THEME.accent_blue)
            .flex()
            .items_center()
            .text_size(px(11.0))
            .text_color(THEME.text_primary)
            .child(self.0.clone())
    }
}

fn drag_label(label: impl Into<SharedString>, cx: &mut App) -> Entity<DragLabel> {
    let label = label.into();
    cx.new(|_| DragLabel(label))
}

pub fn render(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let second = if ws.workspace == WorkspaceTab::Velocity {
        (
            i18n::t(loc, StrKey::TabVelocityPresets),
            BrowserTab::VelocityPresets,
        )
    } else {
        (
            i18n::t(loc, StrKey::TabTransitions),
            BrowserTab::Transitions,
        )
    };
    let tab = ws.browser_tab;
    let tabs = vec![
        PanelTab::new(i18n::t(loc, StrKey::TabProject), tab == BrowserTab::Project)
            .on_select(|ws, _| ws.browser_tab = BrowserTab::Project)
            .on_close(|ws, _| {
                ws.hide_panel(PanelId::Browser);
            }),
        PanelTab::new(second.0, tab == second.1).on_select(move |ws, _| ws.browser_tab = second.1),
    ];
    let search = IconButton::new(
        "browser-search",
        IconName::Search,
        i18n::t(loc, StrKey::FindMediaHint),
        cx.listener(|ws, _, window, cx| {
            ws.browser_tab = BrowserTab::Project;
            ws.search.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }),
    )
    .size(12.0);
    let body = match tab {
        BrowserTab::Project => render_project(ws, cx),
        BrowserTab::Transitions => render_transitions(ws, loc, cx),
        BrowserTab::VelocityPresets => render_velocity_presets(ws, cx),
    };
    PanelFrame::new(PanelId::Browser, tabs, menus::browser)
        .trailing(search)
        .render(ws, body, cx)
}

fn render_project(ws: &mut StudioWorkspace, cx: &mut Context<StudioWorkspace>) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let query = ws.search.read(cx).value().trim().to_lowercase();
    let assets: Vec<MediaAsset> = project
        .assets
        .values()
        .filter(|asset| query.is_empty() || asset.name.to_lowercase().contains(&query))
        .cloned()
        .collect();
    for asset in &assets {
        if asset.kind == MediaKind::Audio {
            ws.load_audio_format(&asset.id, cx);
        }
    }
    let is_empty = assets.is_empty();
    let has_media = !project.assets.is_empty();
    let visible_ids: Vec<EntityId> = assets.iter().map(|asset| asset.id.clone()).collect();
    let view_size = ws.media_view_size;
    let rows: Vec<AnyElement> = assets
        .iter()
        .map(|asset| render_asset_row(ws, &project, &visible_ids, asset, view_size, cx))
        .collect();
    let multi_count = ws.selected_assets.len();
    let has_loading =
        ws.busy.is_some() || ws.ingest_progress.is_some() || !ws.proxy_progress.is_empty();
    let yt_active =
        ws.youtube_status.as_ref().is_some_and(|s| s.0) || ws.engine.is_youtube_import_active();
    let yt_pct = ws.youtube_status.as_ref().map(|s| s.1);
    let size_hint = |size: MediaViewSize| match size {
        MediaViewSize::Compact => i18n::t(loc, StrKey::MediaSizeCompact),
        MediaViewSize::Medium => i18n::t(loc, StrKey::MediaSizeMedium),
        MediaViewSize::Large => i18n::t(loc, StrKey::MediaSizeLarge),
        MediaViewSize::Grid => i18n::t(loc, StrKey::MediaSizeGrid),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .p(px(7.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    FlatButton::new(
                        "import",
                        i18n::t(loc, StrKey::ImportBtn),
                        cx.listener(|ws, _, window, cx| {
                            ws.import_dialog(ImportTarget::Bin, window, cx);
                        }),
                    )
                    .icon(IconName::Plus),
                )
                .when(multi_count > 1, |this| {
                    let batch = ws.selected_assets.clone();
                    this.child(
                        FlatButton::new(
                            "insert-selected",
                            i18n::fmt_insert_selected(loc, multi_count),
                            cx.listener(move |ws, _, _, cx| {
                                ws.append_assets_batch(&batch, cx);
                            }),
                        )
                        .primary(),
                    )
                })
                .child(
                    div()
                        .id("media-search")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(
                            Input::new(&ws.search)
                                .appearance(false)
                                .cleanable(true)
                                .h(px(22.0))
                                .px(px(6.0))
                                .py_0()
                                .text_size(px(11.0))
                                .bg(THEME.well_bg)
                                .border_1()
                                .border_color(THEME.border_hairline)
                                .rounded(px(3.0)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .rounded(px(3.0))
                        .border_1()
                        .border_color(THEME.border_hairline)
                        .bg(THEME.well_bg)
                        .overflow_hidden()
                        .children(MediaViewSize::ALL.into_iter().map(|size| {
                            let is_active = view_size == size;
                            let hint = size_hint(size);
                            div()
                                .id(size.key())
                                .test_support()
                                .w(px(19.0))
                                .h(px(20.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .bg(if is_active {
                                    THEME.control_active
                                } else {
                                    THEME.well_bg
                                })
                                .text_color(if is_active {
                                    THEME.accent_blue
                                } else {
                                    THEME.text_secondary
                                })
                                .hover(|style| {
                                    style.bg(THEME.control_hover).text_color(THEME.text_primary)
                                })
                                .aria_label(hint)
                                .aria_selected(is_active)
                                .tooltip(tooltip(hint))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.media_view_size = size;
                                    cx.notify();
                                }))
                                .child(size.short_label())
                        })),
                ),
        )
        .when(has_loading, |this| {
            this.child(render_browser_loading_banner(ws))
        })
        .child(
            div()
                .flex_none()
                .px(px(7.0))
                .pb(px(7.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .id("browser-youtube-url")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(
                            Input::new(&ws.youtube_url)
                                .appearance(false)
                                .cleanable(true)
                                .h(px(22.0))
                                .px(px(6.0))
                                .py_0()
                                .text_size(px(11.0))
                                .bg(THEME.well_bg)
                                .border_1()
                                .border_color(THEME.border_hairline)
                                .rounded(px(3.0)),
                        ),
                )
                .child(
                    FlatButton::new(
                        "browser-youtube-import",
                        if yt_active {
                            let pct = yt_pct
                                .filter(|v| v.is_finite())
                                .unwrap_or(0.0)
                                .clamp(0.0, 100.0);
                            format!("{pct:.0}%")
                        } else {
                            i18n::t(loc, StrKey::YoutubeFetchBtn).to_string()
                        },
                        cx.listener(|ws, _, window, cx| {
                            ws.submit_browser_youtube(window, cx);
                        }),
                    )
                    .icon(IconName::Link2)
                    .active(yt_active),
                ),
        )
        .child(
            div()
                .id("media-list")
                .test_support()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .border_t_1()
                .border_color(THEME.border_subtle)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|ws, event: &MouseDownEvent, window, cx| {
                        let items = menus::media_list(ws);
                        ws.show_menu(event.position, items, window, cx);
                    }),
                )
                .on_drop(cx.listener(|ws, paths: &ExternalPaths, _, cx| {
                    ws.import_files(paths.paths().to_vec(), ImportTarget::Bin, cx);
                }))
                .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(THEME.control_bg))
                .map(|this| {
                    if is_empty {
                        this.child(
                            div()
                                .p(px(14.0))
                                .text_size(px(11.0))
                                .text_color(THEME.text_secondary)
                                .child(if has_media {
                                    i18n::t(loc, StrKey::EmptyMediaFiltered)
                                } else {
                                    i18n::t(loc, StrKey::EmptyMediaPool)
                                }),
                        )
                    } else if view_size == MediaViewSize::Grid {
                        this.child(
                            div()
                                .w_full()
                                .p(px(6.0))
                                .flex()
                                .flex_wrap()
                                .gap(px(6.0))
                                .children(rows),
                        )
                    } else {
                        this.children(rows)
                    }
                }),
        )
        .when(ws.workspace == WorkspaceTab::Edit, |this| {
            this.child(render_preset_folder(ws, cx))
        })
        .into_any_element()
}

fn asset_details(ws: &StudioWorkspace, asset: &MediaAsset) -> String {
    let loc = ws.locale();
    if asset.is_offline {
        return i18n::t(loc, StrKey::OfflineTag).to_string();
    }
    match asset.kind {
        MediaKind::Video => {
            let mut parts = Vec::new();
            if let (Some(width), Some(height)) = (asset.width, asset.height) {
                parts.push(format!("{width}x{height}"));
            }
            if let Some(fps) = asset.fps {
                parts.push(format!("{} fps", format_fps(fps)));
            }
            parts.join("  ")
        }
        MediaKind::Audio => match ws.media.format(&asset.id) {
            Some(format) => format!(
                "{:.1} kHz  {}",
                format.sample_rate as f32 / 1_000.0,
                channel_label(ws.locale(), format.channels)
            ),
            None => format_short_time(asset.duration_us),
        },
    }
}

pub fn channel_label(locale: vel_schema::UiLocale, channels: usize) -> String {
    match channels {
        1 => i18n::t(locale, StrKey::MonoLabel).to_string(),
        2 => i18n::t(locale, StrKey::StereoLabel).to_string(),
        count => format!("{count} ch"),
    }
}

fn render_browser_loading_banner(ws: &StudioWorkspace) -> impl IntoElement {
    let loc = ws.locale();
    let (title, detail, ratio) = if let Some(progress) = &ws.ingest_progress {
        let total = progress.total.max(1);
        (
            i18n::fmt_importing(loc, progress.completed, progress.total),
            progress.current_name.clone(),
            Some((progress.completed as f32 / total as f32).clamp(0.06, 1.0)),
        )
    } else if let Some(busy) = &ws.busy {
        (format!("{busy}..."), String::new(), None)
    } else {
        let count = ws.proxy_progress.len();
        let avg = (ws
            .proxy_progress
            .values()
            .copied()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0))
            .sum::<f32>()
            / count.max(1) as f32)
            .clamp(0.0, 100.0);
        (
            i18n::fmt_building_proxies(loc, count, avg),
            String::new(),
            Some((avg / 100.0).clamp(0.04, 1.0)),
        )
    };
    div()
        .flex_none()
        .mx(px(7.0))
        .mb(px(6.0))
        .px(px(9.0))
        .py(px(7.0))
        .rounded(px(3.0))
        .bg(THEME.control_bg)
        .border_1()
        .border_color(THEME.accent_blue)
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(spinner(16.0, THEME.accent_blue, ws.launched_at))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .font_features(tabular())
                                .child(title),
                        )
                        .when(!detail.is_empty(), |this| {
                            this.child(
                                div()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(THEME.text_secondary)
                                    .child(detail),
                            )
                        }),
                ),
        )
        .when_some(ratio, |this, ratio| {
            this.child(
                div()
                    .w_full()
                    .h(px(2.5))
                    .rounded(px(1.0))
                    .bg(THEME.well_bg)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui_kit::relative(ratio))
                            .bg(THEME.accent_blue),
                    ),
            )
        })
}

fn render_asset_row(
    ws: &StudioWorkspace,
    project: &vel_schema::ProjectSchema,
    visible_ids: &[EntityId],
    asset: &MediaAsset,
    view_size: MediaViewSize,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    let is_selected = ws.is_asset_selected(&asset.id);
    let is_music = project.audio_sync.bgm_asset_id.as_ref() == Some(&asset.id);
    let progress = ws.proxy_progress.get(&asset.id).copied();
    let is_proxy_pending = progress.is_some();
    let poster = (asset.kind == MediaKind::Video && !asset.is_offline)
        .then(|| ws.media.thumbnail(&ws.engine, &asset.id, 0))
        .flatten();
    let drag_ids: Vec<EntityId> = if is_selected && ws.selected_assets.len() > 1 {
        let mut ordered: Vec<EntityId> = visible_ids
            .iter()
            .filter(|id| ws.is_asset_selected(id))
            .cloned()
            .collect();
        for id in &ws.selected_assets {
            if !ordered.contains(id) {
                ordered.push(id.clone());
            }
        }
        ordered
    } else {
        vec![asset.id.clone()]
    };
    let drag_duration_us: TimeUs = drag_ids
        .iter()
        .filter_map(|id| project.assets.get(id))
        .fold(0u64, |acc, a| acc.saturating_add(a.duration_us));
    let drag_name: SharedString = if drag_ids.len() > 1 {
        if loc == vel_schema::UiLocale::Ko {
            format!("클립 {}개", drag_ids.len()).into()
        } else {
            format!("{} clips", drag_ids.len()).into()
        }
    } else {
        asset.name.clone().into()
    };
    let drag = AssetDrag {
        id: asset.id.clone(),
        ids: drag_ids,
        name: drag_name,
        kind: asset.kind,
        duration_us: drag_duration_us.max(asset.duration_us),
    };
    let press_id = asset.id.clone();
    let range_ids = visible_ids.to_vec();
    let open_id = asset.id.clone();
    let menu_id = asset.id.clone();
    let skim_id = asset.id.clone();
    let skim_duration = asset.duration_us;
    let skim_fps = asset.fps.unwrap_or(project.meta.fps);
    let is_skimmable =
        matches!(asset.kind, MediaKind::Video | MediaKind::Audio) && !asset.is_offline;
    let is_renaming = ws.renaming_asset.as_deref() == Some(asset.id.as_str());
    let row_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let measured = Rc::clone(&row_bounds);
    let is_grid = view_size == MediaViewSize::Grid;
    let is_compact = view_size == MediaViewSize::Compact;
    let (row_h, thumb_w, thumb_h, icon_sz, name_px) = match view_size {
        MediaViewSize::Compact => (30.0, 36.0, 20.0, 12.0, 11.0),
        MediaViewSize::Medium => (50.0, 60.0, 34.0, 15.0, 11.0),
        MediaViewSize::Large => (76.0, 106.0, 60.0, 20.0, 12.0),
        MediaViewSize::Grid => (108.0, 112.0, 64.0, 20.0, 11.0),
    };
    let name_view: AnyElement = if is_renaming {
        div()
            .id(SharedString::from(format!("rename-asset-{}", asset.id)))
            .w_full()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(editing_input(&ws.rename_input, name_px))
            .into_any_element()
    } else {
        div()
            .truncate()
            .text_size(px(name_px))
            .text_color(if asset.is_offline {
                THEME.vu_red
            } else {
                THEME.text_primary
            })
            .child(SharedString::from(asset.name.clone()))
            .into_any_element()
    };
    let thumb = div()
        .flex_none()
        .relative()
        .when(is_grid, |this| this.w_full().h(px(thumb_h)))
        .when(!is_grid, |this| this.w(px(thumb_w)).h(px(thumb_h)))
        .bg(THEME.well_bg)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .map(|this| match poster {
            Some(image) => this.child(img(image).size_full()),
            None => this.child(icon(
                match asset.kind {
                    MediaKind::Video => IconName::Film,
                    MediaKind::Audio => IconName::Volume2,
                },
                icon_sz,
                THEME.text_secondary,
            )),
        })
        .when(is_grid || view_size == MediaViewSize::Large, |this| {
            this.child(
                div()
                    .absolute()
                    .right(px(3.0))
                    .bottom(px(3.0))
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(2.0))
                    .bg(THEME.gutter_bg)
                    .text_size(px(9.5))
                    .font_features(tabular())
                    .text_color(THEME.text_primary)
                    .child(format_short_time(asset.duration_us)),
            )
        });
    let base = div()
        .id(SharedString::from(format!("asset-{}", asset.id)))
        .test_support()
        .relative()
        .flex_none()
        .aria_label(SharedString::from(asset.name.clone()))
        .aria_selected(is_selected)
        .when(is_grid, |this| {
            this.w(px(116.0))
                .p(px(5.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(if is_selected {
                    THEME.accent_blue
                } else {
                    THEME.border_subtle
                })
                .flex()
                .flex_col()
                .gap(px(4.0))
        })
        .when(!is_grid, |this| {
            this.w_full()
                .h(px(row_h))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(if is_compact { 7.0 } else { 9.0 }))
                .border_b_1()
                .border_color(THEME.border_subtle)
        })
        .when(is_selected, |this| this.bg(THEME.control_active))
        .when(!is_selected, |this| {
            this.hover(|style| style.bg(THEME.control_bg))
        })
        .when(is_skimmable && !is_renaming, |this| {
            this.child(measure(measured))
                .on_mouse_move(cx.listener(move |ws, event: &MouseMoveEvent, _, cx| {
                    if ws.modal.is_some()
                        || ws.menu.is_some()
                        || ws.renaming_asset.is_some()
                        || !ws.is_skimming
                        || ws.is_source_open()
                        || ws.gesture.is_some()
                        || cx.has_active_drag()
                        || event.pressed_button.is_some()
                    {
                        return;
                    }
                    let bounds = row_bounds.get();
                    let width = f32::from(bounds.size.width).max(1.0);
                    let ratio =
                        (f32::from(event.position.x - bounds.left()) / width).clamp(0.0, 1.0);
                    let raw_us = (f64::from(ratio) * skim_duration as f64).round() as TimeUs;
                    let time_us = snap_to_frame(raw_us, skim_fps).min(skim_duration);
                    let target = Some((skim_id.clone(), time_us));
                    if ws.engine.current_asset_skim() != target {
                        ws.engine.skim_asset(Some(skim_id.clone()), Some(time_us));
                        cx.notify();
                    }
                }))
                .on_hover(cx.listener(|ws, is_hovered: &bool, _, cx| {
                    if !is_hovered && ws.engine.is_asset_skim_active() {
                        ws.engine.skim_asset(None, None);
                        cx.notify();
                    }
                }))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ws, event: &MouseDownEvent, _, cx| {
                ws.focused_panel = PanelId::Browser;
                if event.modifiers.platform || event.modifiers.control {
                    ws.toggle_asset_selection(press_id.clone());
                } else if event.modifiers.shift {
                    ws.select_asset_range(&range_ids, &press_id);
                } else if !ws.is_asset_selected(&press_id) || ws.selected_assets.len() <= 1 {
                    ws.select_single_asset(press_id.clone());
                }
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                ws.focused_panel = PanelId::Browser;
                if !ws.is_asset_selected(&menu_id) {
                    ws.select_single_asset(menu_id.clone());
                }
                let items = menus::asset(ws, &menu_id);
                ws.show_menu(event.position, items, window, cx);
            }),
        )
        .on_click(cx.listener(move |ws, event: &ClickEvent, _, cx| {
            if ws.renaming_asset.as_deref() == Some(open_id.as_str()) {
                return;
            }
            if event.click_count() >= 2 {
                ws.open_source(&open_id, cx);
            } else if !event.modifiers().platform
                && !event.modifiers().control
                && !event.modifiers().shift
                && ws.selected_assets.len() > 1
            {
                ws.select_single_asset(open_id.clone());
                cx.notify();
            }
        }))
        .when(!is_renaming, |this| {
            this.on_drag(drag, |drag, _, _, cx| drag_label(drag.name.clone(), cx))
        })
        .child(thumb);

    if is_grid {
        base.child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(name_view)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.0))
                                .text_color(THEME.text_secondary)
                                .font_features(tabular())
                                .child(asset_details(ws, asset)),
                        )
                        .when(is_music, |this| {
                            this.child(icon(IconName::Music, 11.0, THEME.wave_audio))
                        }),
                ),
        )
        .when(is_proxy_pending, |this| {
            let percent = progress
                .filter(|p| p.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 100.0);
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .h(px(2.0))
                    .w(gpui_kit::relative((percent / 100.0).clamp(0.05, 1.0)))
                    .bg(THEME.accent_blue),
            )
        })
        .into_any_element()
    } else {
        base.child(div().flex_1().min_w_0().map(|this| {
            if is_compact {
                this.flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w_0().child(name_view))
                    .when(!is_renaming, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(THEME.text_secondary)
                                .font_features(tabular())
                                .child(format_short_time(asset.duration_us)),
                        )
                    })
            } else {
                this.child(name_view).child(
                    div()
                        .truncate()
                        .mt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(THEME.text_secondary)
                        .font_features(tabular())
                        .child(asset_details(ws, asset)),
                )
            }
        }))
        .when(is_music, |this| {
            this.child(
                div()
                    .id(SharedString::from(format!("music-{}", asset.id)))
                    .tooltip(tooltip(i18n::pick(
                        loc,
                        "Music track of this project",
                        "이 프로젝트의 음악 트랙",
                    )))
                    .child(icon(IconName::Music, 12.0, THEME.wave_audio)),
            )
        })
        .when(is_proxy_pending, |this| {
            let percent = progress
                .filter(|p| p.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 100.0);
            this.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(spinner(11.0, THEME.accent_blue, ws.launched_at))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_features(tabular())
                            .text_color(THEME.text_secondary)
                            .child(format!("{percent:.0}%")),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .h(px(2.0))
                    .w(gpui_kit::relative((percent / 100.0).clamp(0.05, 1.0)))
                    .bg(THEME.accent_blue),
            )
        })
        .when(asset.is_vfr && !is_proxy_pending, |this| {
            this.child(render_vfr_tag(loc, asset, cx))
        })
        .when(
            !asset.is_vfr && asset.proxy_status == ProxyStatus::Ready && !is_proxy_pending,
            |this| this.child(render_proxy_tag(loc, asset, cx)),
        )
        .into_any_element()
    }
}

fn render_proxy_tag(
    loc: vel_schema::UiLocale,
    asset: &MediaAsset,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let id = asset.id.clone();
    div()
        .id(SharedString::from(format!("proxy-{}", asset.id)))
        .test_support()
        .flex_none()
        .h(px(17.0))
        .px(px(5.0))
        .rounded(px(2.0))
        .border_1()
        .border_color(THEME.border_hairline)
        .bg(THEME.control_bg)
        .hover(|style| style.bg(THEME.control_hover))
        .flex()
        .items_center()
        .text_size(px(10.0))
        .text_color(THEME.accent_blue)
        .aria_label(i18n::t(loc, StrKey::ProxyReadyTag))
        .tooltip(tooltip(if loc == vel_schema::UiLocale::Ko {
            "고화질·고프레임 자동 프록시 사용 중 (클릭해 재생성)"
        } else {
            "Auto proxy active for smooth playback (click to rebuild)"
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |ws, _, _, cx| {
            cx.stop_propagation();
            ws.convert_to_cfr(&id, cx);
        }))
        .child(i18n::t(loc, StrKey::ProxyReadyTag))
}

fn render_vfr_tag(
    loc: vel_schema::UiLocale,
    asset: &MediaAsset,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let id = asset.id.clone();
    let is_ready = asset.proxy_status == ProxyStatus::Ready;
    div()
        .id(SharedString::from(format!("vfr-{}", asset.id)))
        .test_support()
        .flex_none()
        .h(px(17.0))
        .px(px(5.0))
        .rounded(px(2.0))
        .border_1()
        .border_color(THEME.border_hairline)
        .bg(THEME.control_bg)
        .hover(|style| style.bg(THEME.control_hover))
        .flex()
        .items_center()
        .text_size(px(10.0))
        .text_color(if is_ready {
            THEME.text_disabled
        } else {
            THEME.text_primary
        })
        .aria_label("VFR")
        .tooltip(tooltip(if is_ready {
            i18n::pick(
                loc,
                "Variable frame rate. A constant frame rate proxy is in use; click to rebuild it.",
                "가변 프레임레이트 영상입니다. 고정 프레임 프록시를 사용 중이며 클릭해 재생성할 수 있습니다.",
            )
        } else {
            i18n::pick(
                loc,
                "Variable frame rate. Click to convert to a constant frame rate proxy.",
                "가변 프레임레이트 영상입니다. 클릭해 고정 프레임 프록시로 변환하세요.",
            )
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |ws, _, _, cx| {
            cx.stop_propagation();
            ws.convert_to_cfr(&id, cx);
        }))
        .child("VFR")
}

fn render_preset_folder(
    ws: &StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let loc = ws.locale();
    let is_open = ws.is_section_open("presets", true);
    let heading = i18n::t(loc, StrKey::PresetsTab);
    div()
        .flex_none()
        .w_full()
        .border_t_1()
        .border_color(THEME.gutter_bg)
        .pb(px(4.0))
        .child(
            div()
                .id("presets")
                .test_support()
                .h(px(26.0))
                .w_full()
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .aria_label(heading)
                .aria_expanded(is_open)
                .on_click(cx.listener(|ws, _, _, cx| {
                    ws.toggle_section("presets");
                    cx.notify();
                }))
                .child(icon(
                    if is_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    12.0,
                    THEME.text_secondary,
                ))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(heading),
                ),
        )
        .when(is_open, |this| {
            this.children(
                VelocityPreset::ALL[..5]
                    .iter()
                    .map(|preset| render_preset(ws, *preset, false, cx)),
            )
        })
}

fn render_preset(
    ws: &StudioWorkspace,
    preset: VelocityPreset,
    is_velocity_page: bool,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let label = preset.label();
    let is_open = ws.is_section_open(label, false);
    let row = div()
        .id(label)
        .test_support()
        .h(px(if is_velocity_page { 28.0 } else { 23.0 }))
        .w_full()
        .pl(px(6.0))
        .pr(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .hover(|style| style.bg(THEME.control_bg))
        .active(|style| style.bg(THEME.control_active))
        .aria_label(label)
        .tooltip(tooltip(if is_velocity_page {
            i18n::pick(
                ws.locale(),
                "Click to apply to the selected clip, or drag onto a clip",
                "클릭해 선택한 클립에 적용하거나 타임라인 클립에 드래그하세요",
            )
        } else {
            i18n::pick(
                ws.locale(),
                "Drag onto a clip, or double-click to apply to the selected clip",
                "클립 위로 드래그하거나 더블 클릭해 선택한 클립에 적용하세요",
            )
        }))
        .on_click(cx.listener(move |ws, event: &ClickEvent, _, cx| {
            if is_velocity_page || event.click_count() >= 2 {
                ws.apply_preset(preset, None, cx);
            }
        }))
        .on_drag(PresetDrag(preset), |drag, _, _, cx| {
            drag_label(drag.0.label(), cx)
        })
        .child(
            div()
                .id(SharedString::from(format!("{label}-curve")))
                .test_support()
                .flex_none()
                .size(px(16.0))
                .rounded(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|style| style.bg(THEME.control_hover))
                .aria_label(format!("Show {label} Curve"))
                .aria_expanded(is_open)
                .on_click(cx.listener(move |ws, _, _, cx| {
                    cx.stop_propagation();
                    ws.toggle_section(label);
                    cx.notify();
                }))
                .child(icon(
                    if is_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    12.0,
                    THEME.text_secondary,
                )),
        )
        .child(if is_velocity_page {
            render_sparkline(preset, 24.0, 18.0).into_any_element()
        } else {
            icon(IconName::Folder, 13.0, THEME.text_secondary).into_any_element()
        })
        .child(div().text_size(px(11.0)).child(label));
    div()
        .flex_none()
        .w_full()
        .child(row)
        .when(is_open, |this| {
            this.child(
                div()
                    .pl(px(28.0))
                    .pr(px(10.0))
                    .pb(px(6.0))
                    .child(render_sparkline(preset, 150.0, 44.0))
                    .child(
                        div()
                            .mt(px(3.0))
                            .text_size(px(10.0))
                            .text_color(THEME.text_secondary)
                            .font_features(tabular())
                            .child(speed_summary(preset)),
                    ),
            )
        })
        .into_any_element()
}

fn speed_summary(preset: VelocityPreset) -> String {
    let mut clip = blank_clip();
    preset.apply(&mut clip, SPARK_SPAN_US * 10, None);
    clip.velocity
        .keyframes
        .iter()
        .map(|kf| format!("{:.0}%", kf.speed * 100.0))
        .collect::<Vec<_>>()
        .join("  ")
}

fn render_transitions(
    ws: &StudioWorkspace,
    loc: vel_schema::UiLocale,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let glyph = |kind| match kind {
        TransitionKind::CrossDissolve => IconName::Blend,
        TransitionKind::DipToBlack => IconName::Moon,
        TransitionKind::DipToWhite => IconName::Sun,
        TransitionKind::FlashCut => IconName::Zap,
        TransitionKind::WhipPan => IconName::Wind,
        TransitionKind::WhipUp => IconName::MoveUp,
        TransitionKind::ZoomIn => IconName::ZoomIn,
        TransitionKind::ZoomOut => IconName::ZoomOut,
        TransitionKind::SpinCut => IconName::RotateCw,
        TransitionKind::GlitchCut => IconName::ScanLine,
        TransitionKind::ShutterCut => IconName::Aperture,
        TransitionKind::SlideLeft => IconName::ArrowLeftRight,
        TransitionKind::LinearWipe => IconName::Columns2,
        TransitionKind::SplitOpen => IconName::Split,
    };
    let query = ws.search.read(cx).value().trim().to_lowercase();
    let visible: Vec<TransitionKind> = TransitionKind::ALL
        .into_iter()
        .filter(|kind| {
            query.is_empty()
                || kind.label().to_lowercase().contains(&query)
                || i18n::transition_kind_label(loc, *kind)
                    .to_lowercase()
                    .contains(&query)
        })
        .collect();
    div()
        .id("transitions-list")
        .size_full()
        .overflow_y_scroll()
        .py(px(4.0))
        .children(visible.into_iter().map(|kind| {
            let shown_label = i18n::transition_kind_label(loc, kind);
            div()
                .id(kind.label())
                .test_support()
                .h(px(26.0))
                .w_full()
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(9.0))
                .hover(|style| style.bg(THEME.control_bg))
                .aria_label(kind.label())
                .tooltip(tooltip(i18n::pick(
                    loc,
                    "Drag onto a cut, or double-click to add it before the selected clip",
                    "컷 경계로 드래그하거나 더블 클릭해 선택한 클립 앞에 추가하세요",
                )))
                .on_click(cx.listener(move |ws, event: &ClickEvent, _, cx| {
                    if event.click_count() >= 2 {
                        ws.apply_transition_to_selection(kind, cx);
                    }
                }))
                .on_drag(TransitionDrag(kind), move |_, _, _, cx| {
                    drag_label(shown_label, cx)
                })
                .child(icon(glyph(kind), 14.0, THEME.text_secondary))
                .child(div().flex_1().child(shown_label))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(THEME.text_secondary)
                        .font_features(tabular())
                        .child(format!("{:.2} s", kind.default_duration_us() as f64 / 1e6)),
                )
        }))
        .into_any_element()
}

pub fn engine_label(engine: VelocityEngine) -> &'static str {
    match engine {
        VelocityEngine::RifeV4 => "RIFE v4",
        VelocityEngine::WgslOpticalFlow => "Optical Flow",
        VelocityEngine::FrameBlend => "Frame Blend",
        VelocityEngine::Nearest => "Nearest",
    }
}

fn render_velocity_presets(
    ws: &mut StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> AnyElement {
    let loc = ws.locale();
    let project = ws.engine.project();
    let clip = ws.selected_video_clip();
    let asset = clip
        .as_ref()
        .and_then(|clip| project.assets.get(clip.asset_id.as_ref()?));
    let details = match (&clip, asset) {
        (Some(clip), Some(asset)) => format!(
            "{}x{}  {} fps  {}",
            asset.width.unwrap_or(project.meta.width),
            asset.height.unwrap_or(project.meta.height),
            format_fps(asset.fps.unwrap_or(project.meta.fps)),
            engine_label(clip.velocity.engine)
        ),
        (Some(_), None) => i18n::pick(loc, "Adjustment clip", "조정 클립").to_string(),
        _ => i18n::pick(
            loc,
            "Click a clip in the timeline",
            "타임라인에서 클립을 선택하세요",
        )
        .to_string(),
    };
    let shutter = clip
        .as_ref()
        .map_or(-1.0, |clip| clip.motion_blur.shutter_angle);
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .px(px(10.0))
                .py(px(9.0))
                .border_b_1()
                .border_color(THEME.gutter_bg)
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(clip.as_ref().map_or_else(
                            || i18n::pick(loc, "No clip selected", "선택된 클립 없음").to_string(),
                            |clip| clip.name.clone(),
                        ))),
                )
                .child(
                    div()
                        .truncate()
                        .mt(px(3.0))
                        .text_size(px(11.0))
                        .text_color(THEME.text_secondary)
                        .font_features(tabular())
                        .child(details),
                ),
        )
        .child(
            div()
                .id("velocity-preset-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py(px(4.0))
                .children(VelocityPreset::ALL.map(|preset| render_preset(ws, preset, true, cx))),
        )
        .child(
            div()
                .flex_none()
                .px(px(10.0))
                .py(px(8.0))
                .border_t_1()
                .border_color(THEME.gutter_bg)
                .child(
                    div()
                        .mb(px(6.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(i18n::pick(
                            ws.locale(),
                            "Fragmovie Recipes",
                            "프랙무비 레시피",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .children(FragmovieRecipe::ALL.map(|recipe| {
                            let short = match recipe {
                                FragmovieRecipe::ValorantFlick => "Valorant",
                                FragmovieRecipe::PubgSniper => "PUBG",
                                FragmovieRecipe::OverwatchRush => "Overwatch",
                            };
                            div()
                                .id(recipe.label())
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .h(px(24.0))
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .bg(THEME.control_bg)
                                .border_1()
                                .border_color(THEME.border_hairline)
                                .hover(|style| style.bg(THEME.control_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .aria_label(recipe.label())
                                .tooltip(tooltip(format!(
                                    "{}: {}",
                                    recipe.label(),
                                    recipe.summary()
                                )))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.apply_fragmovie_recipe(recipe, cx);
                                }))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(THEME.text_primary)
                                        .child(short),
                                )
                        })),
                ),
        )
        .child(
            div()
                .flex_none()
                .p(px(10.0))
                .border_t_1()
                .border_color(THEME.gutter_bg)
                .child(
                    div()
                        .mb(px(7.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(i18n::pick(loc, "Shutter Presets", "셔터 프리셋")),
                )
                .child(segmented(
                    "shutter",
                    &[("180°", 180.0), ("270°", 270.0), ("360°", 360.0)],
                    shutter,
                    {
                        let entity = cx.entity().downgrade();
                        move |angle: f32, _, cx| {
                            let _ = entity.update(cx, |ws, cx| ws.set_shutter(angle, cx));
                        }
                    },
                )),
        )
        .into_any_element()
}

impl StudioWorkspace {
    pub fn set_shutter(&mut self, angle: f32, cx: &mut Context<Self>) {
        let has_visual = self.selected_video_clip().is_some();
        if !has_visual {
            self.select_clip_under_playhead();
        }
        if self.selected_video_clip().is_none() {
            let loc = self.locale();
            self.toast(
                i18n::pick(loc, "Shutter", "셔터"),
                i18n::pick(
                    loc,
                    "Select a video clip first",
                    "먼저 비디오 클립을 선택하세요",
                ),
                true,
            );
            cx.notify();
            return;
        }
        self.edit_selected("Set Shutter Angle", cx, |clip| {
            clip.motion_blur.enabled = true;
            clip.motion_blur.shutter_angle = angle;
            clip.adjust
                .param_tracks
                .retain(|track| track.param != vel_schema::ClipParam::ShutterAngle);
        });
    }
}

const SPARK_SPAN_US: TimeUs = 3_000_000;
const SPARK_STEPS: u64 = 36;

fn preset_curve(preset: VelocityPreset) -> Vec<f32> {
    let mut clip = blank_clip();
    preset.apply(&mut clip, SPARK_SPAN_US * 10, None);
    (0..=SPARK_STEPS)
        .map(|step| speed_at(&clip.velocity, clip.duration_us * step / SPARK_STEPS))
        .collect()
}

fn blank_clip() -> Clip {
    Clip {
        id: String::new(),
        asset_id: None,
        name: String::new(),
        timeline_start_us: 0,
        duration_us: SPARK_SPAN_US,
        source_in_us: SPARK_SPAN_US,
        velocity: Default::default(),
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

fn render_sparkline(preset: VelocityPreset, width: f32, height: f32) -> impl IntoElement {
    static CURVES: std::sync::LazyLock<Vec<Vec<f32>>> =
        std::sync::LazyLock::new(|| VelocityPreset::ALL.map(preset_curve).to_vec());
    let curve = &CURVES[VelocityPreset::ALL
        .iter()
        .position(|other| *other == preset)
        .unwrap_or(0)];
    div()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .bg(THEME.graph_bg)
        .border_1()
        .border_color(THEME.border_subtle)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds: Bounds<Pixels>, _, window, _| paint_sparkline(bounds, curve, window),
            )
            .size_full(),
        )
}

fn paint_sparkline(bounds: Bounds<Pixels>, curve: &[f32], window: &mut Window) {
    let (left, top) = (
        f32::from(bounds.left()) + 2.0,
        f32::from(bounds.top()) + 3.0,
    );
    let width = f32::from(bounds.size.width) - 4.0;
    let height = f32::from(bounds.size.height) - 6.0;
    if width <= 0.0 || height <= 0.0 || curve.len() < 2 {
        return;
    }
    let highest = curve.iter().copied().fold(1.0f32, f32::max);
    let y_of = |speed: f32| top + (1.0 - speed / highest) * height;
    block(
        left,
        y_of(1.0),
        left + width,
        y_of(1.0) + 1.0,
        THEME.graph_grid,
        window,
    );
    let points: Vec<(f32, f32)> = curve
        .iter()
        .enumerate()
        .map(|(step, speed)| {
            (
                left + width * step as f32 / (curve.len() - 1) as f32,
                y_of(*speed),
            )
        })
        .collect();
    line(&points, 1.3, THEME.curve_blue, window);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_icon_shows_its_own_curve() {
        let curves = VelocityPreset::ALL.map(preset_curve);
        for (index, curve) in curves.iter().enumerate() {
            let low = curve.iter().copied().fold(f32::MAX, f32::min);
            let high = curve.iter().copied().fold(f32::MIN, f32::max);
            assert!(high - low > 0.2, "{:?} is flat", VelocityPreset::ALL[index]);
            assert!(curves[..index].iter().all(|other| other != curve));
        }
    }
}
