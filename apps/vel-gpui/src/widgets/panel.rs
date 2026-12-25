use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, Context, CursorStyle, IntoElement, MouseButton, MouseDownEvent, Pixels,
    SharedString, div, px, relative,
};

use super::controls::IconButton;
use super::menu::MenuItem;
use crate::gestures::Gesture;
use crate::icons::IconName;
use crate::paint::measure;
use crate::state::{PanelId, StudioWorkspace};
use crate::theme::THEME;

pub const HEADER_HEIGHT: f32 = 26.0;
const GUTTER: f32 = 1.0;
const GRAB_WIDTH: f32 = 5.0;

type Handler = Box<dyn Fn(&mut StudioWorkspace, &mut Context<StudioWorkspace>)>;

pub struct PanelTab {
    label: SharedString,
    is_active: bool,
    on_select: Option<Handler>,
    on_close: Option<Handler>,
}

impl PanelTab {
    pub fn new(label: impl Into<SharedString>, is_active: bool) -> Self {
        Self {
            label: label.into(),
            is_active,
            on_select: None,
            on_close: None,
        }
    }

    pub fn on_select(
        mut self,
        run: impl Fn(&mut StudioWorkspace, &mut Context<StudioWorkspace>) + 'static,
    ) -> Self {
        self.on_select = Some(Box::new(run));
        self
    }

    pub fn on_close(
        mut self,
        run: impl Fn(&mut StudioWorkspace, &mut Context<StudioWorkspace>) + 'static,
    ) -> Self {
        self.on_close = Some(Box::new(run));
        self
    }
}

pub struct PanelFrame {
    id: PanelId,
    tabs: Vec<PanelTab>,
    trailing: Option<AnyElement>,
    menu: fn(&StudioWorkspace) -> Vec<MenuItem>,
    is_see_through: bool,
}

impl PanelFrame {
    pub fn new(
        id: PanelId,
        tabs: Vec<PanelTab>,
        menu: fn(&StudioWorkspace) -> Vec<MenuItem>,
    ) -> Self {
        Self {
            id,
            tabs,
            trailing: None,
            menu,
            is_see_through: false,
        }
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    pub fn see_through(mut self) -> Self {
        self.is_see_through = true;
        self
    }

    pub fn render(
        self,
        ws: &StudioWorkspace,
        body: impl IntoElement,
        cx: &mut Context<StudioWorkspace>,
    ) -> AnyElement {
        let Self {
            id,
            tabs,
            trailing,
            menu,
            is_see_through,
        } = self;
        let loc = ws.locale();
        let is_focused = ws.focused_panel == id;
        div()
            .id(id.key())
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(!is_see_through, |this| this.bg(THEME.panel_bg))
            .capture_any_mouse_down(cx.listener(move |ws, _: &MouseDownEvent, _, cx| {
                if ws.focused_panel != id {
                    ws.focused_panel = id;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex_none()
                    .h(px(HEADER_HEIGHT))
                    .w_full()
                    .bg(THEME.chrome_bg)
                    .flex()
                    .items_center()
                    .children(tabs.into_iter().enumerate().map(|(index, tab)| {
                        render_tab(id, index, tab, is_focused, loc, cx).into_any_element()
                    }))
                    .child(div().flex_1())
                    .children(trailing)
                    .child(
                        IconButton::new(
                            SharedString::from(format!("{}-menu", id.key())),
                            IconName::Menu,
                            crate::i18n::pick(loc, "Panel Menu", "패널 메뉴"),
                            cx.listener(move |ws, event: &gpui_kit::ClickEvent, window, cx| {
                                let items = menu(ws);
                                ws.show_menu(event.position(), items, window, cx);
                            }),
                        )
                        .size(12.0),
                    )
                    .child(div().w(px(4.0))),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
            .into_any_element()
    }
}

fn render_tab(
    panel: PanelId,
    index: usize,
    tab: PanelTab,
    is_focused: bool,
    loc: vel_schema::UiLocale,
    cx: &mut Context<StudioWorkspace>,
) -> impl IntoElement {
    let label = tab.label.clone();
    let is_active = tab.is_active;
    div()
        .id((panel.key(), index))
        .test_support()
        .relative()
        .h_full()
        .min_w_0()
        .pl(px(10.0))
        .pr(px(if tab.on_close.is_some() { 3.0 } else { 10.0 }))
        .flex()
        .items_center()
        .gap(px(4.0))
        .text_size(px(11.0))
        .text_color(if is_active {
            THEME.text_primary
        } else {
            THEME.text_secondary
        })
        .aria_label(label.clone())
        .aria_selected(is_active)
        .when(is_active, |this| {
            this.bg(THEME.panel_bg).when(is_focused, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.0))
                        .bg(THEME.accent_blue),
                )
            })
        })
        .when_some(tab.on_select, |this, on_select| {
            this.on_click(cx.listener(move |ws, _, _, cx| {
                on_select(ws, cx);
                cx.notify();
            }))
        })
        .child(div().min_w_0().truncate().child(label.clone()))
        .when_some(tab.on_close, |this, on_close| {
            let close_label = if loc.resolve_locale() == vel_schema::UiLocale::Ko {
                format!("{label} 닫기")
            } else {
                format!("Close {label}")
            };
            this.child(
                IconButton::new(
                    SharedString::from(format!("{}-close-{index}", panel.key())),
                    IconName::X,
                    close_label,
                    cx.listener(move |ws, _, _, cx| {
                        cx.stop_propagation();
                        on_close(ws, cx);
                        cx.notify();
                    }),
                )
                .size(10.0),
            )
        })
}

pub struct Split {
    pub key: &'static str,
    pub is_vertical: bool,
    pub ratio: f32,
    pub min_px: [f32; 2],
}

impl Split {
    pub fn render(
        self,
        ws: &StudioWorkspace,
        first: AnyElement,
        second: AnyElement,
        cx: &mut Context<StudioWorkspace>,
    ) -> AnyElement {
        let Self {
            key,
            is_vertical,
            ratio: default_ratio,
            min_px,
        } = self;
        let key = format!("{}.{key}", ws.workspace.key());
        let raw_ratio = ws.layout.get(&key).copied().unwrap_or(default_ratio);
        let ratio = if raw_ratio.is_finite() {
            raw_ratio.clamp(0.05, 0.95)
        } else {
            default_ratio.clamp(0.05, 0.95)
        };
        let area = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let measured = Rc::clone(&area);
        let reset_key = key.clone();
        let grip = div()
            .id(SharedString::from(format!("split-{key}")))
            .test_support()
            .absolute()
            .map(|this| {
                let inset = px((GUTTER - GRAB_WIDTH) / 2.0);
                if is_vertical {
                    this.left_0().right_0().top(inset).h(px(GRAB_WIDTH))
                } else {
                    this.top_0().bottom_0().left(inset).w(px(GRAB_WIDTH))
                }
            })
            .occlude()
            .cursor(if is_vertical {
                CursorStyle::ResizeUpDown
            } else {
                CursorStyle::ResizeLeftRight
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        ws.layout.remove(&reset_key);
                        let _ = ws.engine.save_layout(&ws.layout);
                        cx.notify();
                        return;
                    }
                    ws.begin_gesture(
                        Gesture::Split {
                            key: reset_key.clone(),
                            is_vertical,
                            area: area.get(),
                            min_px,
                        },
                        window,
                        cx,
                    );
                }),
            );
        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .map(|this| if is_vertical { this.flex_col() } else { this })
            .child(measure(measured))
            .child(
                div()
                    .flex_none()
                    .min_w_0()
                    .min_h_0()
                    .map(|this| {
                        if is_vertical {
                            this.w_full().h(relative(ratio))
                        } else {
                            this.h_full().w(relative(ratio))
                        }
                    })
                    .child(first),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .map(|this| {
                        if is_vertical {
                            this.w_full().h(px(GUTTER))
                        } else {
                            this.h_full().w(px(GUTTER))
                        }
                    })
                    .bg(THEME.gutter_bg)
                    .child(gpui_kit::deferred(grip).with_priority(1)),
            )
            .child(div().flex_1().min_w_0().min_h_0().child(second))
            .into_any_element()
    }
}
