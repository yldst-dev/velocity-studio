use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Bounds, Context, ElementId, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    Pixels, Point, SharedString, Window, anchored, deferred, div, point, px,
};

use crate::icons::{IconName, icon};
use crate::paint::measure;
use crate::state::StudioWorkspace;
use crate::theme::THEME;

type Run = Rc<dyn Fn(&mut StudioWorkspace, &mut Window, &mut Context<StudioWorkspace>)>;

#[derive(Clone)]
pub enum MenuItem {
    Entry {
        label: SharedString,
        shortcut: &'static str,
        is_checked: bool,
        is_enabled: bool,
        run: Run,
    },
    Heading(SharedString),
    Separator,
}

impl MenuItem {
    pub fn new(
        label: impl Into<SharedString>,
        shortcut: &'static str,
        run: impl Fn(&mut StudioWorkspace, &mut Window, &mut Context<StudioWorkspace>) + 'static,
    ) -> Self {
        Self::Entry {
            label: label.into(),
            shortcut,
            is_checked: false,
            is_enabled: true,
            run: Rc::new(run),
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        if let Self::Entry { is_checked, .. } = &mut self {
            *is_checked = checked;
        }
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        if let Self::Entry { is_enabled, .. } = &mut self {
            *is_enabled = enabled;
        }
        self
    }

    fn is_selectable(&self) -> bool {
        matches!(
            self,
            Self::Entry {
                is_enabled: true,
                ..
            }
        )
    }
}

pub struct OpenMenu {
    position: Point<Pixels>,
    min_width: Pixels,
    items: Vec<MenuItem>,
    highlighted: Option<usize>,
    focus: FocusHandle,
    return_focus: Option<FocusHandle>,
}

impl OpenMenu {
    fn step(&mut self, forward: bool) {
        let count = self.items.len();
        if count == 0 {
            return;
        }
        let mut index = self
            .highlighted
            .unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            index = if forward {
                (index + 1) % count
            } else {
                (index + count - 1) % count
            };
            if self.items[index].is_selectable() {
                self.highlighted = Some(index);
                return;
            }
        }
    }
}

impl StudioWorkspace {
    pub fn show_menu(
        &mut self,
        position: Point<Pixels>,
        items: Vec<MenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_menu_sized(position, px(168.0), items, window, cx);
    }

    fn show_menu_sized(
        &mut self,
        position: Point<Pixels>,
        min_width: Pixels,
        items: Vec<MenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        self.engine.skim(None);
        self.engine.skim_asset(None, None);
        self.hover_us = None;
        self.hover_skim_clip = None;
        self.hover_volume_clip = None;
        let focus = cx.focus_handle();
        let return_focus = window.focused(cx);
        focus.focus(window, cx);
        self.menu = Some(OpenMenu {
            position,
            min_width,
            items,
            highlighted: None,
            focus,
            return_focus,
        });
        cx.notify();
    }

    pub fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            if let Some(handle) = menu.return_focus {
                handle.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn run_menu_item(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let run = self
            .menu
            .as_ref()
            .and_then(|menu| match menu.items.get(index) {
                Some(MenuItem::Entry {
                    run,
                    is_enabled: true,
                    ..
                }) => Some(Rc::clone(run)),
                _ => None,
            });
        if let Some(run) = run {
            self.close_menu(window, cx);
            run(self, window, cx);
            cx.notify();
        }
    }

    fn menu_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.close_menu(window, cx),
            "down" => menu.step(true),
            "up" => menu.step(false),
            "enter" | "space" => {
                if let Some(index) = menu.highlighted {
                    self.run_menu_item(index, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

pub fn render_open_menu(
    ws: &StudioWorkspace,
    cx: &mut Context<StudioWorkspace>,
) -> Option<AnyElement> {
    let menu = ws.menu.as_ref()?;
    let highlighted = menu.highlighted;
    let has_marks = menu.items.iter().any(|item| {
        matches!(
            item,
            MenuItem::Entry {
                is_checked: true,
                ..
            }
        )
    });
    let rows = menu
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| match item {
            MenuItem::Separator => div()
                .h(px(1.0))
                .my(px(4.0))
                .bg(THEME.border_hairline)
                .into_any_element(),
            MenuItem::Heading(label) => div()
                .h(px(20.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(label.clone())
                .into_any_element(),
            MenuItem::Entry {
                label,
                shortcut,
                is_checked,
                is_enabled,
                ..
            } => div()
                .id(("menu-item", index))
                .test_support()
                .h(px(22.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .text_size(px(11.0))
                .text_color(if *is_enabled {
                    THEME.text_primary
                } else {
                    THEME.text_disabled
                })
                .aria_label(label.clone())
                .aria_selected(*is_checked)
                .aria_disabled(!is_enabled)
                .when(highlighted == Some(index), |this| {
                    this.bg(THEME.control_active)
                })
                .when(*is_enabled, |this| {
                    this.hover(|style| style.bg(THEME.control_active))
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.run_menu_item(index, window, cx);
                        }))
                })
                .when(has_marks, |this| {
                    this.child(div().flex_none().w(px(12.0)).when(*is_checked, |this| {
                        this.child(icon(IconName::Check, 12.0, THEME.text_primary))
                    }))
                })
                .child(div().flex_1().whitespace_nowrap().child(label.clone()))
                .when(!shortcut.is_empty(), |this| {
                    this.child(
                        div()
                            .flex_none()
                            .pl(px(20.0))
                            .text_size(px(11.0))
                            .text_color(THEME.text_secondary)
                            .child(*shortcut),
                    )
                })
                .into_any_element(),
        });
    let list = div()
        .id("menu-list")
        .test_support()
        .occlude()
        .track_focus(&menu.focus)
        .key_context("Menu")
        .on_key_down(cx.listener(StudioWorkspace::menu_key))
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
        .on_mouse_move(|_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .min_w(menu.min_width)
        .max_h(px(520.0))
        .overflow_y_scroll()
        .py(px(4.0))
        .rounded(px(3.0))
        .bg(THEME.chrome_bg)
        .border_1()
        .border_color(THEME.border_hairline)
        .flex()
        .flex_col()
        .children(rows);
    let close = |ws: &mut StudioWorkspace,
                 _: &gpui_kit::MouseDownEvent,
                 window: &mut Window,
                 cx: &mut Context<StudioWorkspace>| {
        cx.stop_propagation();
        ws.close_menu(window, cx);
    };
    Some(
        deferred(
            div()
                .id("menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(close))
                .on_mouse_down(MouseButton::Right, cx.listener(close))
                .on_mouse_down(MouseButton::Middle, cx.listener(close))
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    anchored()
                        .position(menu.position)
                        .snap_to_window_with_margin(px(6.0))
                        .child(list),
                ),
        )
        .with_priority(3)
        .into_any_element(),
    )
}

pub fn flat_select<I, L, F>(
    id: I,
    label: L,
    items: F,
    cx: &mut Context<StudioWorkspace>,
) -> impl Styled + IntoElement + use<I, L, F>
where
    I: Into<ElementId>,
    L: Into<SharedString>,
    F: Fn(&StudioWorkspace) -> Vec<MenuItem> + 'static,
{
    let label = label.into();
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let measured = Rc::clone(&bounds);
    div()
        .id(id)
        .test_support()
        .relative()
        .flex_none()
        .h(px(20.0))
        .pl(px(7.0))
        .pr(px(5.0))
        .rounded(px(3.0))
        .bg(THEME.control_bg)
        .border_1()
        .border_color(THEME.border_hairline)
        .hover(|style| style.bg(THEME.control_hover))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .text_size(px(11.0))
        .text_color(THEME.text_primary)
        .aria_label(label.clone())
        .on_click(cx.listener(move |ws, _, window, cx| {
            let anchor = bounds.get();
            let items = items(ws);
            ws.show_menu_sized(
                point(anchor.left(), anchor.bottom() + px(2.0)),
                anchor.size.width,
                items,
                window,
                cx,
            );
        }))
        .child(div().min_w_0().truncate().child(label))
        .child(icon(IconName::ChevronDown, 11.0, THEME.text_secondary))
        .child(measure(measured))
}
