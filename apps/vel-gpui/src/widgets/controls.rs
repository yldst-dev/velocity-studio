use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, ClickEvent, ElementId, Entity, FontWeight, IntoElement, RenderOnce, Rgba,
    SharedString, Window, div, px,
};

use crate::icons::{IconName, icon};
use crate::theme::THEME;

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |window, cx| {
        Tooltip::new(text.clone())
            .bg(THEME.control_bg)
            .text_size(px(11.0))
            .build(window, cx)
    }
}

pub fn editing_input(input: &Entity<InputState>, text_px: f32) -> impl IntoElement {
    Input::new(input)
        .appearance(false)
        .h(px(text_px + 6.0))
        .px(px(3.0))
        .py_0()
        .text_size(px(text_px))
        .bg(THEME.well_bg)
        .border_1()
        .border_color(THEME.accent_blue)
        .rounded(px(2.0))
}

pub fn text_field(input: &Entity<InputState>) -> impl IntoElement {
    Input::new(input)
        .appearance(false)
        .h(px(24.0))
        .w_full()
        .px(px(7.0))
        .py_0()
        .text_size(px(11.0))
        .bg(THEME.well_bg)
        .border_1()
        .border_color(THEME.border_hairline)
        .rounded(px(3.0))
}

#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    name: IconName,
    size: f32,
    is_selected: bool,
    is_disabled: bool,
    color: Option<Rgba>,
    label: SharedString,
    on_click: OnClick,
}

impl IconButton {
    pub fn new(
        id: impl Into<ElementId>,
        name: IconName,
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            name,
            size: 14.0,
            is_selected: false,
            is_disabled: false,
            color: None,
            label: label.into(),
            on_click: Box::new(on_click),
        }
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn selected(mut self, is_selected: bool) -> Self {
        self.is_selected = is_selected;
        self
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }

    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let color = if self.is_disabled {
            THEME.text_disabled
        } else if self.is_selected {
            THEME.accent_blue
        } else {
            self.color.unwrap_or(THEME.text_secondary)
        };
        let side = px(self.size + 8.0);
        div()
            .id(self.id)
            .test_support()
            .flex_none()
            .size(side)
            .rounded(px(2.0))
            .flex()
            .items_center()
            .justify_center()
            .aria_label(self.label.clone())
            .aria_selected(self.is_selected)
            .aria_disabled(self.is_disabled)
            .tooltip(tooltip(self.label))
            .when(!self.is_disabled, |this| {
                this.hover(|style| style.bg(THEME.control_hover))
                    .active(|style| style.bg(THEME.control_active))
                    .on_click(self.on_click)
            })
            .child(icon(self.name, self.size, color))
    }
}

#[derive(IntoElement)]
pub struct FlatButton {
    id: ElementId,
    label: SharedString,
    icon: Option<IconName>,
    is_active: bool,
    is_disabled: bool,
    is_primary: bool,
    fills_width: bool,
    hint: Option<SharedString>,
    on_click: OnClick,
}

impl FlatButton {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            is_active: false,
            is_disabled: false,
            is_primary: false,
            fills_width: false,
            hint: None,
            on_click: Box::new(on_click),
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn active(mut self, is_active: bool) -> Self {
        self.is_active = is_active;
        self
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }

    pub fn primary(mut self) -> Self {
        self.is_primary = true;
        self
    }

    pub fn grow(mut self) -> Self {
        self.fills_width = true;
        self
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl RenderOnce for FlatButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (background, hover) = if self.is_primary && !self.is_disabled {
            (THEME.accent_blue, THEME.curve_blue)
        } else {
            (THEME.control_bg, THEME.control_hover)
        };
        let text = if self.is_disabled {
            THEME.text_disabled
        } else if self.is_primary {
            THEME.gutter_bg
        } else if self.is_active {
            THEME.accent_blue
        } else {
            THEME.text_primary
        };
        div()
            .id(self.id)
            .test_support()
            .h(px(22.0))
            .px(px(9.0))
            .rounded(px(3.0))
            .bg(background)
            .border_1()
            .border_color(if self.is_active {
                THEME.accent_blue
            } else if self.is_primary && !self.is_disabled {
                background
            } else {
                THEME.border_hairline
            })
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.0))
            .text_size(px(11.0))
            .text_color(text)
            .when(self.is_primary, |this| {
                this.font_weight(FontWeight::SEMIBOLD)
            })
            .whitespace_nowrap()
            .when(self.fills_width, |this| this.flex_1())
            .when(!self.fills_width, |this| this.flex_none())
            .aria_label(self.label.clone())
            .aria_selected(self.is_active)
            .aria_disabled(self.is_disabled)
            .when_some(self.hint, |this, hint| this.tooltip(tooltip(hint)))
            .when(!self.is_disabled, |this| {
                this.hover(move |style| style.bg(hover))
                    .active(|style| style.bg(THEME.control_active))
                    .on_click(self.on_click)
            })
            .when_some(self.icon, |this, name| this.child(icon(name, 12.0, text)))
            .child(self.label)
    }
}

pub fn checkbox_box(is_checked: bool) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(13.0))
        .rounded(px(2.0))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .map(|this| {
            if is_checked {
                this.bg(THEME.check_fill)
                    .border_color(THEME.check_fill)
                    .child(icon(IconName::Check, 11.0, THEME.text_on_light))
            } else {
                this.bg(THEME.well_bg).border_color(THEME.text_disabled)
            }
        })
}

pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label = label.into();
    div()
        .id(id)
        .test_support()
        .h(px(22.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .text_size(px(11.0))
        .text_color(THEME.text_primary)
        .aria_label(label.clone())
        .aria_selected(is_checked)
        .on_click(on_click)
        .child(checkbox_box(is_checked))
        .child(label)
}

pub fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(&'static str, T)],
    current: T,
    on_select: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .w_full()
        .gap(px(4.0))
        .children(options.iter().enumerate().map(|(index, (label, value))| {
            let value = *value;
            let on_select = on_select.clone();
            let is_current = value == current;
            div()
                .id((id, index))
                .test_support()
                .flex_1()
                .h(px(22.0))
                .rounded(px(3.0))
                .bg(THEME.control_bg)
                .border_1()
                .border_color(if is_current {
                    THEME.accent_blue
                } else {
                    THEME.border_hairline
                })
                .hover(|style| style.bg(THEME.control_hover))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(if is_current {
                    THEME.accent_blue
                } else {
                    THEME.text_primary
                })
                .aria_label(*label)
                .aria_selected(is_current)
                .on_click(move |_, window, cx| on_select(value, window, cx))
                .child(*label)
        }))
}
