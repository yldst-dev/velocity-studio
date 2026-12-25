use std::time::Instant;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, Font, FontWeight, IntoElement, MouseButton, MouseMoveEvent,
    MouseUpEvent, Render, SharedString, Window, WindowControlArea, canvas, deferred, div, px,
};
use vel_engine::velocity_ops::KeyframeEasing;
use vel_schema::{OutputAspect, UiLocale};

use crate::commands::ImportTarget;
use crate::i18n::{self, StrKey};
use crate::icons::{IconName, brand_mark, icon};
use crate::keymap::*;
use crate::paint::spinner;
use crate::panels;
use crate::state::{BrowserTab, Modal, PanelId, StudioWorkspace, Tool, WorkspaceTab};
use crate::theme::{THEME, tabular, ui_font_fallbacks};
use crate::widgets::{FlatButton, IconButton, MenuItem, Split, render_open_menu, tooltip};

pub const TOP_BAR_HEIGHT: f32 = 34.0;
const TRAFFIC_LIGHT_SPACE: f32 = 76.0;

macro_rules! bind_actions {
    ($element:expr, $cx:expr; $($action:ident => |$ws:ident, $window:ident, $inner:ident| $run:expr),* $(,)?) => {
        $element$(.on_action($cx.listener(|$ws, _: &$action, $window, $inner| { $run; })))*
    };
}

impl Render for StudioWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.poll_engine(cx);
        self.follow_pointer(cx);
        if window.focused(cx).is_none() && self.menu.is_none() {
            self.focus_handle.focus(window, cx);
        }
        if self.workspace != WorkspaceTab::Export {
            self.meter
                .update(self.engine.take_meter_levels(), Instant::now());
        }
        if self.is_playing()
            && self.gesture.is_none()
            && self.engine.current_skim_us().is_none()
            && !self.engine.is_asset_skim_active()
            && !self.is_source_open()
        {
            let width = self.lane_width();
            self.view.follow(self.engine.current_time_us(), width);
        }
        self.arm_frame_loop(window, cx);

        let body = match self.workspace {
            WorkspaceTab::Edit => self.render_edit(window, cx),
            WorkspaceTab::Velocity => self.render_velocity(window, cx),
            WorkspaceTab::BeatSync => self.render_beat_sync(window, cx),
            WorkspaceTab::Export => panels::export_page::render(self, window, cx),
        };
        let root = div()
            .id("velocity-root")
            .test_support()
            .key_context(self.key_context())
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, _, window, cx| {
                    if !window.default_prevented() && ws.modal.is_none() && ws.menu.is_none() {
                        ws.focus_handle.focus(window, cx);
                    }
                }),
            );
        self.bind_workspace_actions(root, cx)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .font(Font {
                family: ".SystemUIFont".into(),
                fallbacks: Some(ui_font_fallbacks()),
                ..Default::default()
            })
            .text_size(px(11.0))
            .text_color(THEME.text_primary)
            .child(self.render_pointer_tracker(cx))
            .child(self.render_top_bar(cx))
            .child(div().flex_none().w_full().h(px(1.0)).bg(THEME.gutter_bg))
            .child(div().flex_1().min_h_0().w_full().child(body))
            .children(panels::modals::render(self, cx))
            .children(self.render_status(cx))
            .children(render_open_menu(self, cx))
    }
}

impl StudioWorkspace {
    fn bind_workspace_actions<E: InteractiveElement>(&self, root: E, cx: &mut Context<Self>) -> E {
        let root = bind_actions!(root, cx;
            ShowEdit => |ws, window, cx| ws.show_workspace(WorkspaceTab::Edit, window, cx),
            ShowVelocity => |ws, window, cx| ws.show_workspace(WorkspaceTab::Velocity, window, cx),
            ShowBeatSync => |ws, window, cx| ws.show_workspace(WorkspaceTab::BeatSync, window, cx),
            ShowExport => |ws, window, cx| ws.show_workspace(WorkspaceTab::Export, window, cx),
            PlayPause => |ws, window, cx| ws.play_pause(window, cx),
            ShuttleReverse => |ws, window, cx| ws.shuttle(-1.0, window, cx),
            ShuttleForward => |ws, window, cx| ws.shuttle(1.0, window, cx),
            ShuttleStop => |ws, _window, cx| ws.stop_playback(cx),
            StepBack => |ws, _window, cx| ws.step(-1, cx),
            StepForward => |ws, _window, cx| ws.step(1, cx),
            StepBackTen => |ws, _window, cx| ws.step(-10, cx),
            StepForwardTen => |ws, _window, cx| ws.step(10, cx),
            MarkIn => |ws, _window, cx| ws.mark_in(cx),
            MarkOut => |ws, _window, cx| ws.mark_out(cx),
            ClearInOut => |ws, _window, cx| ws.clear_in_out(cx),
            GoToStart => |ws, _window, cx| ws.go_to(0, cx),
            GoToEnd => |ws, _window, cx| ws.go_to_end(cx),
            PreviousEdit => |ws, _window, cx| ws.jump_edit(false, cx),
            NextEdit => |ws, _window, cx| ws.jump_edit(true, cx),
            ToggleLoop => |ws, _window, cx| ws.toggle_loop(cx),
            ToggleMute => |ws, _window, cx| ws.toggle_master_mute(cx),
            SelectionTool => |ws, _window, cx| ws.pick_tool(Tool::Select, cx),
            TrackSelectForwardTool => |ws, _window, cx| ws.pick_tool(Tool::TrackSelectForward, cx),
            TrackSelectBackwardTool => |ws, _window, cx| ws.pick_tool(Tool::TrackSelectBackward, cx),
            RazorTool => |ws, _window, cx| ws.pick_tool(Tool::Razor, cx),
            RippleTool => |ws, _window, cx| ws.pick_tool(Tool::Ripple, cx),
            SlipTool => |ws, _window, cx| ws.pick_tool(Tool::Slip, cx),
            HandTool => |ws, _window, cx| ws.pick_tool(Tool::Hand, cx),
            ZoomTool => |ws, _window, cx| ws.pick_tool(Tool::Zoom, cx),
            SplitAtPlayhead => |ws, _window, cx| ws.split_at_playhead(cx),
            SplitAndLift => |ws, _window, cx| ws.split_and_lift(cx),
            LiftDelete => |ws, _window, cx| ws.delete_selection(false, cx),
            RippleDelete => |ws, _window, cx| ws.delete_selection(true, cx),
            RippleTrimStart => |ws, _window, cx| ws.ripple_trim_to_playhead(true, cx),
            RippleTrimEnd => |ws, _window, cx| ws.ripple_trim_to_playhead(false, cx),
            TrimStartToPlayhead => |ws, _window, cx| ws.trim_to_playhead(true, cx),
            TrimEndToPlayhead => |ws, _window, cx| ws.trim_to_playhead(false, cx),
        );
        bind_actions!(root, cx;
            ToggleSnap => |ws, _window, cx| ws.toggle_snap(cx),
            ToggleSkimming => |ws, _window, cx| ws.toggle_skimming(cx),
            DuplicateClips => |ws, _window, cx| ws.duplicate_selection(cx),
            CopyClips => |ws, _window, cx| ws.copy_selection(cx),
            CutClips => |ws, _window, cx| ws.cut_selection(cx),
            PasteClips => |ws, _window, cx| ws.paste_clips(cx),
            SelectAllClips => |ws, _window, cx| ws.select_all_clips(cx),
            GroupClips => |ws, _window, cx| ws.group_selection(cx),
            UngroupClips => |ws, _window, cx| ws.ungroup_selection(cx),
            ToggleLinkClips => |ws, _window, cx| ws.toggle_link_selection(cx),
            AddSpeedKeyframe => |ws, _window, cx| ws.add_speed_keyframe(cx),
            EaseKeyframes => |ws, _window, cx| ws.ease_selection(KeyframeEasing::EasyEase, cx),
            FocusSpeedKeyframes => |ws, window, cx| ws.focus_speed_keyframes(window, cx),
            AddMarker => |ws, _window, cx| ws.add_marker(cx),
            NextMarker => |ws, _window, cx| ws.jump_marker(true, cx),
            PreviousMarker => |ws, _window, cx| ws.jump_marker(false, cx),
            RemoveNearestMarker => |ws, _window, cx| ws.remove_nearest_marker(cx),
            TapTempoBeat => |ws, _window, cx| ws.tap_tempo(Instant::now(), cx),
            ZoomIn => |ws, _window, cx| ws.zoom_timeline(1.4, cx),
            ZoomOut => |ws, _window, cx| ws.zoom_timeline(1.0 / 1.4, cx),
            ZoomToFit => |ws, _window, cx| ws.fit_timeline(cx),
            ImportMedia => |ws, window, cx| ws.import_dialog(ImportTarget::Bin, window, cx),
            ImportYoutube => |ws, window, cx| ws.open_modal(Modal::YoutubeBgm, window, cx),
            UndoEdit => |ws, _window, cx| ws.undo(cx),
            RedoEdit => |ws, _window, cx| ws.redo(cx),
            NewProject => |ws, window, cx| ws.open_modal(Modal::NewProject, window, cx),
            OpenProject => |ws, window, cx| ws.open_project_dialog(window, cx),
            SaveSnapshot => |ws, _window, cx| ws.save_snapshot(cx),
            OpenPreferences => |ws, window, cx| ws.open_modal(Modal::Preferences, window, cx),
            OpenProjectSettings => |ws, window, cx| ws.open_modal(Modal::ProjectSettings, window, cx),
            OpenDirector => |ws, window, cx| ws.open_modal(Modal::Director, window, cx),
            AutoRoughCut => |ws, _window, cx| ws.auto_rough_cut(cx),
            FocusSearch => |ws, window, cx| ws.focus_search(window, cx),
            RenameSelected => |ws, window, cx| ws.rename_selected(window, cx),
            ToggleBrowserPanel => |ws, _window, cx| {
                ws.toggle_panel(PanelId::Browser);
                cx.notify();
            },
            ToggleInspectorPanel => |ws, _window, cx| {
                ws.toggle_panel(PanelId::Inspector);
                cx.notify();
            },
            ToggleGraphPanel => |ws, _window, cx| {
                ws.toggle_panel(PanelId::Graph);
                cx.notify();
            },
            RestoreAllPanels => |ws, _window, cx| {
                ws.restore_all_panels();
                cx.notify();
            },
            OptimizePackage => |ws, _window, cx| ws.compact_project_package(cx),
            SwapVariant1 => |ws, _window, cx| ws.swap_variant(0, cx),
            SwapVariant2 => |ws, _window, cx| ws.swap_variant(1, cx),
            SwapVariant3 => |ws, _window, cx| ws.swap_variant(2, cx),
            SwapVariant4 => |ws, _window, cx| ws.swap_variant(3, cx),
            DismissOverlay => |ws, window, cx| ws.dismiss(window, cx),
        )
    }

    fn key_context(&self) -> &'static str {
        match (self.modal, self.workspace) {
            (Some(_), _) => "VelocityStudio Modal",
            (None, WorkspaceTab::BeatSync) => "VelocityStudio BeatSync",
            (None, WorkspaceTab::Export) => "VelocityStudio ExportPage",
            _ => "VelocityStudio",
        }
    }

    pub fn pick_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        self.hover_us = None;
        cx.notify();
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.workspace,
            WorkspaceTab::BeatSync | WorkspaceTab::Export
        ) {
            self.show_workspace(WorkspaceTab::Edit, window, cx);
        }
        self.browser_tab = BrowserTab::Project;
        self.hidden_panels.remove(&PanelId::Browser);
        self.search.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_gesture(cx) {
            return;
        }
        if self.renaming_asset.is_some() {
            self.cancel_rename_asset(window, cx);
            return;
        }
        if self.modal.is_some() {
            self.close_modal(window, cx);
        } else if self.focus_handle.is_focused(window) {
            self.select_clips(Vec::new());
            self.selected_markers.clear();
            self.selected_clip_marker = None;
            self.tool = Tool::Select;
        } else {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    fn render_pointer_tracker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let on_move = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = on_move.update(cx, |ws, cx| {
                        if ws.gesture.is_none() {
                            return;
                        }
                        if event.pressed_button.is_some() {
                            ws.track_pointer(event.position, event.modifiers, cx);
                        } else {
                            ws.finish_gesture(event.position, event.modifiers, cx);
                        }
                    });
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = entity.update(cx, |ws, cx| {
                            ws.finish_gesture(event.position, event.modifiers, cx);
                        });
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn is_panel_shown(&self, panel: PanelId) -> bool {
        !self.hidden_panels.contains(&panel)
    }

    fn split(
        &self,
        split: Split,
        first: Option<AnyElement>,
        second: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match (first, second) {
            (Some(first), Some(second)) => Some(split.render(self, first, second, cx)),
            (first, second) => first.or(second),
        }
    }

    pub fn compose(
        &mut self,
        [browser, monitor, inspector]: [Option<AnyElement>; 3],
        lower: Option<AnyElement>,
        [left_ratio, right_ratio, top_ratio]: [f32; 3],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = self.split(
            Split {
                key: "right",
                is_vertical: false,
                ratio: right_ratio,
                min_px: [320.0, 236.0],
            },
            monitor,
            inspector,
            cx,
        );
        let upper = self.split(
            Split {
                key: "left",
                is_vertical: false,
                ratio: left_ratio,
                min_px: [210.0, 560.0],
            },
            browser,
            main,
            cx,
        );
        self.split(
            Split {
                key: "top",
                is_vertical: true,
                ratio: top_ratio,
                min_px: [190.0, 160.0],
            },
            upper,
            lower,
            cx,
        )
        .unwrap_or_else(|| div().size_full().bg(THEME.panel_bg).into_any_element())
    }

    fn render_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let browser = self
            .is_panel_shown(PanelId::Browser)
            .then(|| panels::browser::render(self, cx));
        let monitor = self
            .is_panel_shown(PanelId::Monitor)
            .then(|| panels::monitor::render(self, window, cx));
        let inspector = self
            .is_panel_shown(PanelId::Inspector)
            .then(|| panels::properties::render(self, cx));
        let timeline = self
            .is_panel_shown(PanelId::Timeline)
            .then(|| panels::timeline::render(self, cx));
        self.compose(
            [browser, monitor, inspector],
            timeline,
            [0.196, 0.75, 0.61],
            cx,
        )
    }

    fn render_velocity(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let browser = self
            .is_panel_shown(PanelId::Browser)
            .then(|| panels::browser::render(self, cx));
        let monitor = self
            .is_panel_shown(PanelId::Monitor)
            .then(|| panels::monitor::render(self, window, cx));
        let inspector = self
            .is_panel_shown(PanelId::Inspector)
            .then(|| panels::effect_controls::render(self, cx));
        let graph = self
            .is_panel_shown(PanelId::Graph)
            .then(|| panels::speed_graph::render(self, cx));
        let timeline = self
            .is_panel_shown(PanelId::Timeline)
            .then(|| panels::timeline::render(self, cx));
        let lower = self.split(
            Split {
                key: "graph",
                is_vertical: true,
                ratio: 0.44,
                min_px: [130.0, 140.0],
            },
            graph,
            timeline,
            cx,
        );
        self.compose(
            [browser, monitor, inspector],
            lower,
            [0.202, 0.75, 0.54],
            cx,
        )
    }

    fn render_beat_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let browser = self
            .is_panel_shown(PanelId::Browser)
            .then(|| panels::beat::render_markers(self, cx));
        let monitor = self
            .is_panel_shown(PanelId::Monitor)
            .then(|| panels::monitor::render(self, window, cx));
        let inspector = self
            .is_panel_shown(PanelId::Inspector)
            .then(|| panels::beat::render_detection(self, cx));
        let timeline = self
            .is_panel_shown(PanelId::Timeline)
            .then(|| panels::timeline::render(self, cx));
        self.compose(
            [browser, monitor, inspector],
            timeline,
            [0.199, 0.75, 0.6],
            cx,
        )
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let project = self.engine.project();
        let telemetry = self.engine.telemetry();
        let has_unsaved = self.engine.bundle_path().is_none();
        let loc = self.locale();
        let is_ko = loc == UiLocale::Ko;
        let aspect = project.meta.output_aspect;
        let is_vertical = aspect == OutputAspect::Vertical9x16;
        div()
            .id("top-bar")
            .test_support()
            .flex_none()
            .relative()
            .h(px(TOP_BAR_HEIGHT))
            .w_full()
            .bg(THEME.chrome_bg)
            .pl(px(TRAFFIC_LIGHT_SPACE))
            .pr(px(8.0))
            .flex()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, _, _, _| ws.is_title_bar_held = true),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ws, _, _, _| ws.is_title_bar_held = false),
            )
            .on_mouse_move(cx.listener(|ws, event: &MouseMoveEvent, window, _| {
                if std::mem::take(&mut ws.is_title_bar_held) && event.dragging() {
                    window.start_window_move();
                }
            }))
            .on_click(|event, window, _| {
                if event.click_count() >= 2 {
                    window.titlebar_double_click();
                }
            })
            .child(
                div()
                    .id("app-menu")
                    .test_support()
                    .h(px(24.0))
                    .px(px(6.0))
                    .rounded(px(3.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .occlude()
                    .hover(|style| style.bg(THEME.control_hover))
                    .aria_label(i18n::t(loc, StrKey::AppMenu))
                    .on_click(cx.listener(|ws, _: &ClickEvent, window, cx| {
                        let items = ws.app_menu();
                        ws.show_menu(
                            gpui_kit::point(px(TRAFFIC_LIGHT_SPACE), px(TOP_BAR_HEIGHT - 2.0)),
                            items,
                            window,
                            cx,
                        );
                    }))
                    .child(brand_mark(16.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Velocity Studio"),
                    ),
            )
            .child(
                div()
                    .id("project-name")
                    .test_support()
                    .ml(px(8.0))
                    .max_w(px(170.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .tooltip(tooltip(if has_unsaved {
                        i18n::t(loc, StrKey::UnsavedHint).to_string()
                    } else if is_ko {
                        format!("프로젝트 저널 저장됨 (항목 {})", project.last_seq)
                    } else {
                        format!("Saved to the project journal (entry {})", project.last_seq)
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(project.meta.name.clone())),
                    )
                    .when(has_unsaved, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .size(px(5.0))
                                .rounded_full()
                                .bg(THEME.text_secondary),
                        )
                    }),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .justify_center()
                    .children(WorkspaceTab::ALL.map(|tab| self.render_workspace_tab(tab, cx))),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .mr(px(8.0))
                    .text_size(px(11.0))
                    .text_color(THEME.text_secondary)
                    .font_features(tabular())
                    .child(SharedString::from(telemetry.backend))
                    .child({
                        let frame_ms = if telemetry.frame_time_ms.is_finite() {
                            telemetry.frame_time_ms.max(0.0)
                        } else {
                            0.0
                        };
                        div()
                            .min_w(px(38.0))
                            .text_color(if frame_ms <= 16.7 {
                                THEME.telemetry_ok
                            } else {
                                THEME.vu_amber
                            })
                            .child(format!("{frame_ms:.1} ms"))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        IconButton::new(
                            "undo",
                            IconName::Undo2,
                            i18n::t(loc, StrKey::Undo),
                            cx.listener(|ws, _, _, cx| ws.undo(cx)),
                        )
                        .disabled(!self.engine.can_undo()),
                    )
                    .child(
                        IconButton::new(
                            "redo",
                            IconName::Redo2,
                            i18n::t(loc, StrKey::Redo),
                            cx.listener(|ws, _, _, cx| ws.redo(cx)),
                        )
                        .disabled(!self.engine.can_redo()),
                    )
                    .child(
                        div()
                            .id("aspect-toggle")
                            .test_support()
                            .flex_none()
                            .h(px(21.0))
                            .px(px(7.0))
                            .rounded(px(3.0))
                            .bg(if is_vertical {
                                THEME.control_active
                            } else {
                                THEME.control_bg
                            })
                            .border_1()
                            .border_color(if is_vertical {
                                THEME.accent_blue
                            } else {
                                THEME.border_hairline
                            })
                            .hover(|style| style.bg(THEME.control_hover))
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_features(tabular())
                            .text_color(if is_vertical {
                                THEME.accent_blue
                            } else {
                                THEME.text_primary
                            })
                            .aria_label(i18n::output_aspect_label(loc, aspect))
                            .tooltip(tooltip(i18n::t(loc, StrKey::AspectHint)))
                            .on_click(cx.listener(|ws, _, _, cx| ws.toggle_output_aspect(cx)))
                            .child(i18n::output_aspect_label(loc, aspect)),
                    )
                    .child(
                        div()
                            .id("locale-toggle")
                            .test_support()
                            .flex_none()
                            .h(px(21.0))
                            .px(px(6.0))
                            .rounded(px(3.0))
                            .bg(THEME.control_bg)
                            .border_1()
                            .border_color(THEME.border_hairline)
                            .hover(|style| style.bg(THEME.control_hover))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(10.5))
                            .aria_label(i18n::t(loc, StrKey::LocaleToggleHint))
                            .tooltip(tooltip(i18n::t(loc, StrKey::LocaleToggleHint)))
                            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_locale(window, cx)))
                            .child(
                                div()
                                    .font_weight(if !is_ko {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if !is_ko {
                                        THEME.accent_blue
                                    } else {
                                        THEME.text_secondary
                                    })
                                    .child("EN"),
                            )
                            .child(div().text_color(THEME.border_hairline).child("|"))
                            .child(
                                div()
                                    .font_weight(if is_ko {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if is_ko {
                                        THEME.accent_blue
                                    } else {
                                        THEME.text_secondary
                                    })
                                    .child("한"),
                            ),
                    )
                    .child(
                        FlatButton::new(
                            "top-export",
                            i18n::t(loc, StrKey::ExportBtn),
                            cx.listener(|ws, _, window, cx| {
                                ws.show_workspace(WorkspaceTab::Export, window, cx);
                            }),
                        )
                        .active(self.workspace == WorkspaceTab::Export),
                    )
                    .child(
                        IconButton::new(
                            "panels-menu",
                            IconName::LayoutPanelLeft,
                            i18n::t(loc, StrKey::PanelsMenuHint),
                            cx.listener(|ws, event: &ClickEvent, window, cx| {
                                let items = ws.panel_menu_items();
                                ws.show_menu(event.position(), items, window, cx);
                            }),
                        )
                        .selected(!self.hidden_panels.is_empty()),
                    )
                    .child(IconButton::new(
                        "project-settings",
                        IconName::SlidersHorizontal,
                        i18n::t(loc, StrKey::ProjectSettings),
                        cx.listener(|ws, _, window, cx| {
                            ws.open_modal(Modal::ProjectSettings, window, cx);
                        }),
                    ))
                    .child(IconButton::new(
                        "preferences",
                        IconName::Settings,
                        i18n::t(loc, StrKey::Preferences),
                        cx.listener(|ws, _, window, cx| {
                            ws.open_modal(Modal::Preferences, window, cx);
                        }),
                    )),
            )
    }

    fn render_workspace_tab(
        &self,
        tab: WorkspaceTab,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_active = self.workspace == tab;
        let label = i18n::workspace_tab_label(self.locale(), tab);
        div()
            .id(tab.key())
            .test_support()
            .relative()
            .h_full()
            .px(px(12.0))
            .flex()
            .items_center()
            .occlude()
            .text_size(px(11.5))
            .font_weight(if is_active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(if is_active {
                THEME.text_primary
            } else {
                THEME.text_secondary
            })
            .hover(|style| style.text_color(THEME.text_primary))
            .aria_label(label)
            .aria_selected(is_active)
            .on_click(cx.listener(move |ws, _, window, cx| ws.show_workspace(tab, window, cx)))
            .child(label)
            .when(is_active, |this| {
                this.child(
                    div()
                        .absolute()
                        .left(px(10.0))
                        .right(px(10.0))
                        .bottom_0()
                        .h(px(2.0))
                        .bg(THEME.accent_blue),
                )
            })
    }

    pub fn app_menu(&self) -> Vec<MenuItem> {
        let loc = self.locale();
        let current_pref_locale = self.preferences.locale;
        let mut items = vec![
            MenuItem::new(
                i18n::t(loc, StrKey::NewProjectDots),
                "Cmd+N",
                |ws, window, cx| {
                    ws.open_modal(Modal::NewProject, window, cx);
                },
            ),
            MenuItem::new(
                i18n::t(loc, StrKey::OpenProjectDots),
                "Cmd+O",
                |ws, window, cx| {
                    ws.open_project_dialog(window, cx);
                },
            ),
        ];
        let current = self.engine.bundle_path();
        let recents: Vec<_> = self
            .preferences
            .recent_projects
            .iter()
            .filter(|recent| current.as_deref() != Some(std::path::Path::new(&recent.bundle_path)))
            .take(5)
            .collect();
        if !recents.is_empty() {
            items.push(MenuItem::Separator);
            items.push(MenuItem::Heading(
                i18n::t(loc, StrKey::RecentProjects).into(),
            ));
            items.extend(recents.into_iter().map(|recent| {
                let path = std::path::PathBuf::from(&recent.bundle_path);
                MenuItem::new(recent.name.clone(), "", move |ws, window, cx| {
                    ws.open_project(&path, window, cx);
                })
            }));
        }
        items.extend([
            MenuItem::Separator,
            MenuItem::new(
                i18n::t(loc, StrKey::SaveBackupSnapshot),
                "Cmd+S",
                |ws, _, cx| {
                    ws.save_snapshot(cx);
                },
            ),
            MenuItem::new(i18n::t(loc, StrKey::OptimizePackage), "", |ws, _, cx| {
                ws.compact_project_package(cx);
            }),
            MenuItem::new(
                i18n::t(loc, StrKey::ProjectSettings),
                "Shift+Cmd+P",
                |ws, window, cx| {
                    ws.open_modal(Modal::ProjectSettings, window, cx);
                },
            ),
            MenuItem::new(
                i18n::t(loc, StrKey::RelinkMediaDots),
                "",
                |ws, window, cx| {
                    ws.relink_dialog(window, cx);
                },
            ),
            MenuItem::Separator,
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
                i18n::t(loc, StrKey::ExportFcpxmlDots),
                "",
                |ws, window, cx| {
                    ws.export_fcpxml_dialog(window, cx);
                },
            ),
            MenuItem::Separator,
            MenuItem::new(
                i18n::t(loc, StrKey::AiDirectorDots),
                "Shift+Cmd+K",
                |ws, window, cx| {
                    ws.open_modal(Modal::Director, window, cx);
                },
            ),
            MenuItem::new(
                i18n::t(loc, StrKey::AutoRoughCut),
                "Shift+Cmd+A",
                |ws, _, cx| {
                    ws.auto_rough_cut(cx);
                },
            ),
            MenuItem::Separator,
            MenuItem::Heading(i18n::t(loc, StrKey::LanguageHeading).into()),
            MenuItem::new(i18n::t(loc, StrKey::LangEnglish), "", |ws, window, cx| {
                ws.set_locale(UiLocale::En, window, cx);
            })
            .checked(current_pref_locale == UiLocale::En),
            MenuItem::new(i18n::t(loc, StrKey::LangKorean), "", |ws, window, cx| {
                ws.set_locale(UiLocale::Ko, window, cx);
            })
            .checked(current_pref_locale == UiLocale::Ko),
            MenuItem::new(i18n::t(loc, StrKey::LangSystem), "", |ws, window, cx| {
                ws.set_locale(UiLocale::System, window, cx);
            })
            .checked(current_pref_locale == UiLocale::System),
            MenuItem::Separator,
        ]);
        items.extend(self.panel_menu_items());
        items
    }

    pub fn panel_menu_items(&self) -> Vec<MenuItem> {
        let loc = self.locale();
        let mut items: Vec<MenuItem> = [
            (PanelId::Browser, i18n::t(loc, StrKey::PanelLeft)),
            (PanelId::Inspector, i18n::t(loc, StrKey::PanelRight)),
            (PanelId::Graph, i18n::t(loc, StrKey::PanelGraph)),
        ]
        .into_iter()
        .filter(|(panel, _)| *panel != PanelId::Graph || self.workspace == WorkspaceTab::Velocity)
        .map(|(panel, label)| {
            MenuItem::new(label, "", move |ws, _, _| {
                ws.toggle_panel(panel);
            })
            .checked(self.is_panel_shown(panel))
        })
        .collect();
        let prefix = format!("{}.", self.workspace.key());
        let has_custom_layout = !self.hidden_panels.is_empty()
            || self.layout.keys().any(|key| key.starts_with(&prefix));
        items.push(MenuItem::Separator);
        items.push(
            MenuItem::new(i18n::t(loc, StrKey::ShowAllPanels), "", |ws, _, _| {
                ws.restore_all_panels();
            })
            .enabled(!self.hidden_panels.is_empty()),
        );
        items.push(
            MenuItem::new(i18n::t(loc, StrKey::ResetLayout), "", |ws, _, _| {
                let prefix = format!("{}.", ws.workspace.key());
                ws.layout.retain(|key, _| !key.starts_with(&prefix));
                ws.restore_all_panels();
                let _ = ws.engine.save_layout(&ws.layout);
            })
            .enabled(has_custom_layout),
        );
        items
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        let has_loading = self.busy.is_some()
            || self.ingest_progress.is_some()
            || !self.proxy_progress.is_empty();
        let loc = self.locale();
        if has_loading {
            let (title, detail, ratio) = if let Some(progress) = &self.ingest_progress {
                let total = progress.total.max(1);
                (
                    i18n::fmt_importing(loc, progress.completed, progress.total),
                    progress.current_name.clone(),
                    Some((progress.completed as f32 / total as f32).clamp(0.06, 1.0)),
                )
            } else if let Some(busy) = &self.busy {
                (format!("{busy}..."), String::new(), None)
            } else {
                let count = self.proxy_progress.len();
                let sum: f32 = self
                    .proxy_progress
                    .values()
                    .copied()
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 100.0))
                    .sum();
                let avg = (sum / count.max(1) as f32).clamp(0.0, 100.0);
                (
                    i18n::fmt_building_proxies(loc, count, avg),
                    String::new(),
                    Some((avg / 100.0).clamp(0.04, 1.0)),
                )
            };
            let hud = div()
                .id("loading-hud")
                .occlude()
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .min_w(px(290.0))
                .max_w(px(400.0))
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(3.0))
                .bg(THEME.chrome_bg)
                .border_1()
                .border_color(THEME.accent_blue)
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(spinner(20.0, THEME.accent_blue, self.launched_at))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .font_features(tabular())
                                        .child(title),
                                )
                                .when(!detail.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.0))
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
                            .h(px(3.0))
                            .rounded(px(1.5))
                            .bg(THEME.well_bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(ratio))
                                    .bg(THEME.accent_blue),
                            ),
                    )
                });
            overlays.push(
                deferred(
                    div()
                        .absolute()
                        .top(px(TOP_BAR_HEIGHT + 12.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(hud),
                )
                .with_priority(2)
                .into_any_element(),
            );
        }
        if !self.toasts.is_empty() {
            let toasts = self.toasts.iter().enumerate().map(|(index, toast)| {
                div()
                    .id(("toast", index))
                    .test_support()
                    .occlude()
                    .w(px(300.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(3.0))
                    .bg(THEME.chrome_bg)
                    .border_1()
                    .border_color(THEME.border_hairline)
                    .flex()
                    .gap(px(8.0))
                    .aria_label(toast.title.clone())
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        cx.stop_propagation();
                        if index < ws.toasts.len() {
                            ws.toasts.remove(index);
                        }
                        cx.notify();
                    }))
                    .child(icon(
                        if toast.is_error {
                            IconName::TriangleAlert
                        } else {
                            IconName::Check
                        },
                        13.0,
                        if toast.is_error {
                            THEME.vu_amber
                        } else {
                            THEME.telemetry_ok
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(toast.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(THEME.text_secondary)
                                    .child(toast.detail.clone()),
                            ),
                    )
            });
            overlays.push(
                deferred(
                    div()
                        .absolute()
                        .bottom(px(58.0))
                        .right(px(16.0))
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(6.0))
                        .children(toasts),
                )
                .with_priority(2)
                .into_any_element(),
            );
        }
        overlays
    }
}
