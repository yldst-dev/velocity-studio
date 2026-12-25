use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, IntoElement, SharedString, Window, div, px,
};

use super::controls::{IconButton, tooltip};
use crate::icons::{IconName, icon};
use crate::theme::THEME;

pub type ResetHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub fn section_header(
    loc: vel_schema::UiLocale,
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    is_open: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_reset: Option<ResetHandler>,
) -> impl IntoElement {
    let id = id.into();
    let title = title.into();
    div()
        .flex_none()
        .h(px(26.0))
        .w_full()
        .pl(px(8.0))
        .pr(px(4.0))
        .flex()
        .items_center()
        .child(
            div()
                .id(id.clone())
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .gap(px(6.0))
                .aria_label(title.clone())
                .aria_expanded(is_open)
                .on_click(on_toggle)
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
                        .text_color(THEME.text_primary)
                        .truncate()
                        .child(title.clone()),
                ),
        )
        .when_some(on_reset, |this, on_reset| {
            let reset_label = if loc.resolve_locale() == vel_schema::UiLocale::Ko {
                format!("{title} 초기화")
            } else {
                format!("Reset {title}")
            };
            this.child(
                IconButton::new(
                    SharedString::from(format!("{id}-reset")),
                    IconName::RotateCcw,
                    reset_label,
                    on_reset,
                )
                .size(12.0),
            )
        })
}

pub fn stopwatch(
    loc: vel_schema::UiLocale,
    id: impl Into<ElementId>,
    is_animated: bool,
    has_keyframe_here: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .flex_none()
        .size(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(2.0))
        .hover(|style| style.bg(THEME.control_hover))
        .aria_label("Toggle animation")
        .aria_selected(is_animated)
        .tooltip(tooltip(if is_animated {
            crate::i18n::pick(loc, "Remove Keyframes", "키프레임 삭제")
        } else {
            crate::i18n::pick(loc, "Add Keyframe", "키프레임 추가")
        }))
        .on_click(on_click)
        .child(icon(
            if has_keyframe_here {
                IconName::AlarmClockCheck
            } else {
                IconName::Timer
            },
            12.0,
            if is_animated {
                THEME.accent_blue
            } else {
                THEME.text_secondary
            },
        ))
}

pub fn property_row(
    id: impl Into<ElementId>,
    leading: Option<AnyElement>,
    label: impl Into<SharedString>,
    values: impl IntoIterator<Item = AnyElement>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let label_width = if leading.is_some() { 138.0 } else { 92.0 };
    div()
        .id(id)
        .flex_none()
        .h(px(22.0))
        .w_full()
        .pl(px(10.0))
        .pr(px(10.0))
        .flex()
        .items_center()
        .child(
            div()
                .flex_none()
                .min_w(px(label_width))
                .pr(px(8.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .children(leading)
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(THEME.text_secondary)
                        .child(label.into()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(14.0))
                .children(values),
        )
}

pub fn field_row(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
    div()
        .flex_none()
        .w_full()
        .min_h(px(26.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex_none()
                .w(px(112.0))
                .text_size(px(11.0))
                .text_color(THEME.text_secondary)
                .child(label.into()),
        )
        .child(div().flex_1().min_w_0().flex().child(control))
}
