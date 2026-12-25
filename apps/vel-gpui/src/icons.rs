use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{Hsla, IntoElement, px};

pub use gpui_kit::assets::IconName;

use crate::theme::THEME;

const BRAND_MARK_SVG: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">
<path d="M4 19L10.6 5H14L7.4 19H4Z" fill="currentColor"/>
<path d="M11.4 19L18 5H21L14.4 19H11.4Z" fill="currentColor"/>
</svg>"#;

pub fn icon(name: IconName, size: f32, color: impl Into<Hsla>) -> impl IntoElement {
    Icon::new(name).size(px(size)).text_color(color)
}

pub fn brand_mark(size: f32) -> impl IntoElement {
    Icon::default()
        .data(BRAND_MARK_SVG)
        .size(px(size))
        .text_color(THEME.text_primary)
}
