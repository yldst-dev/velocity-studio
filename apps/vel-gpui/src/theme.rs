use std::sync::LazyLock;

use gpui_kit::component::theme::{Theme as KitTheme, ThemeMode};
use gpui_kit::{App, FontFallbacks, FontFeatureTag, FontFeatures, Rgba, px};
use vel_schema::{BeatKind, TrackKind};

const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xFF) as f32 / 255.0,
        g: ((value >> 8) & 0xFF) as f32 / 255.0,
        b: (value & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

pub struct Theme {
    pub gutter_bg: Rgba,
    pub well_bg: Rgba,
    pub graph_bg: Rgba,
    pub graph_grid: Rgba,
    pub panel_bg: Rgba,
    pub chrome_bg: Rgba,
    pub control_bg: Rgba,
    pub control_hover: Rgba,
    pub control_active: Rgba,
    pub border_hairline: Rgba,
    pub border_subtle: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_disabled: Rgba,
    pub text_on_light: Rgba,
    pub check_fill: Rgba,
    pub accent_blue: Rgba,
    pub curve_blue: Rgba,
    pub clip_video: Rgba,
    pub clip_audio: Rgba,
    pub wave_audio: Rgba,
    pub clip_sfx: Rgba,
    pub wave_sfx: Rgba,
    pub clip_fx: Rgba,
    pub marker_kick: Rgba,
    pub marker_snare: Rgba,
    pub marker_drop: Rgba,
    pub marker_kill: Rgba,
    pub vu_green: Rgba,
    pub vu_amber: Rgba,
    pub vu_red: Rgba,
    pub telemetry_ok: Rgba,
}

pub static THEME: Theme = Theme {
    gutter_bg: hex(0x0B0B0B),
    well_bg: hex(0x141414),
    graph_bg: hex(0x171717),
    graph_grid: hex(0x272727),
    panel_bg: hex(0x1D1D1D),
    chrome_bg: hex(0x242424),
    control_bg: hex(0x2E2E2E),
    control_hover: hex(0x383838),
    control_active: hex(0x424242),
    border_hairline: hex(0x3A3A3A),
    border_subtle: hex(0x2A2A2A),
    text_primary: hex(0xD8D8D8),
    text_secondary: hex(0x8A8A8A),
    text_disabled: hex(0x565656),
    text_on_light: hex(0x141414),
    check_fill: hex(0xC8C8C8),
    accent_blue: hex(0x2D8CEB),
    curve_blue: hex(0x5AB2FF),
    clip_video: hex(0x3A597D),
    clip_audio: hex(0x2D6B67),
    wave_audio: hex(0x5FA8A3),
    clip_sfx: hex(0x3D6E49),
    wave_sfx: hex(0x74A883),
    clip_fx: hex(0x634B8A),
    marker_kick: hex(0xD95B6E),
    marker_snare: hex(0x8E75D6),
    marker_drop: hex(0xCC943B),
    marker_kill: hex(0xD95B6E),
    vu_green: hex(0x2FB344),
    vu_amber: hex(0xE5A91A),
    vu_red: hex(0xE03131),
    telemetry_ok: hex(0x49B675),
};

impl Theme {
    pub fn marker(&self, kind: BeatKind) -> Rgba {
        match kind {
            BeatKind::Kick => self.marker_kick,
            BeatKind::Snare => self.marker_snare,
            BeatKind::Drop => self.marker_drop,
            BeatKind::Kill => self.marker_kill,
            BeatKind::Custom => self.vu_amber,
            BeatKind::Downbeat | BeatKind::RiserPeak => self.text_secondary,
        }
    }

    pub fn clip(&self, kind: TrackKind, is_sfx: bool) -> (Rgba, Rgba) {
        match kind {
            TrackKind::Video => (self.clip_video, self.wave_audio),
            TrackKind::FxAdjustment => (self.clip_fx, self.clip_fx),
            TrackKind::Audio if is_sfx => (self.clip_sfx, self.wave_sfx),
            TrackKind::Audio => (self.clip_audio, self.wave_audio),
        }
    }
}

pub fn faded(color: Rgba, opacity: f32) -> Rgba {
    Rgba {
        a: color.a * opacity,
        ..color
    }
}

pub fn tabular() -> FontFeatures {
    static TABULAR: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures::new([(FontFeatureTag::expect_valid(*b"tnum"), 1)]));
    TABULAR.clone()
}

pub fn ui_font_fallbacks() -> FontFallbacks {
    static FALLBACKS: LazyLock<FontFallbacks> = LazyLock::new(|| {
        FontFallbacks::from_fonts(vec![
            "Pretendard".to_string(),
            "Apple SD Gothic Neo".to_string(),
            "Malgun Gothic".to_string(),
            ".SystemUIFont".to_string(),
        ])
    });
    FALLBACKS.clone()
}

pub fn apply_spectrum_dark(cx: &mut App) {
    KitTheme::change(ThemeMode::Dark, None, cx);
    KitTheme::update(cx, |theme| {
        theme.shadow = false;
        theme.radius = px(2.0);
        theme.radius_lg = px(3.0);
        theme.font_size = px(12.0);
        let colors = &mut theme.colors;
        colors.background = gpui_kit::transparent_black();
        colors.foreground = THEME.text_primary.into();
        colors.border = THEME.border_hairline.into();
        colors.input = THEME.border_hairline.into();
        colors.ring = THEME.accent_blue.into();
        colors.caret = THEME.accent_blue.into();
        colors.selection = faded(THEME.accent_blue, 0.45).into();
        colors.muted = THEME.control_bg.into();
        colors.muted_foreground = THEME.text_secondary.into();
        colors.accent = THEME.control_hover.into();
        colors.accent_foreground = THEME.text_primary.into();
        colors.popover = THEME.chrome_bg.into();
        colors.popover_foreground = THEME.text_primary.into();
        colors.primary = THEME.accent_blue.into();
        colors.primary_foreground = THEME.text_primary.into();
        colors.secondary = THEME.control_bg.into();
        colors.secondary_foreground = THEME.text_primary.into();
        colors.danger = THEME.vu_red.into();
        colors.success = THEME.telemetry_ok.into();
        colors.warning = THEME.vu_amber.into();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_have_no_colour_cast() {
        for surface in [
            THEME.gutter_bg,
            THEME.well_bg,
            THEME.graph_bg,
            THEME.graph_grid,
            THEME.panel_bg,
            THEME.chrome_bg,
            THEME.control_bg,
            THEME.control_hover,
            THEME.control_active,
            THEME.border_hairline,
            THEME.border_subtle,
        ] {
            assert!(
                surface.r == surface.g && surface.g == surface.b,
                "{surface:?}"
            );
        }
    }
}
