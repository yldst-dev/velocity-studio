use std::time::{Duration, Instant};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, ClickEvent, IntoElement, Pixels, Window, canvas, div, fill, point, px, size,
};
use vel_audio::MeterLevels;

use crate::paint::label;
use crate::theme::THEME;

pub const METER_WIDTH: f32 = 44.0;
const FLOOR_DB: f32 = -48.0;
const RELEASE_DB_PER_SECOND: f32 = 36.0;
const PEAK_HOLD: Duration = Duration::from_millis(1_200);
const PEAK_FALL_DB_PER_SECOND: f32 = 18.0;
const AMBER_DB: f32 = -12.0;
const RED_DB: f32 = -3.0;

fn to_db(level: f32) -> f32 {
    if !level.is_finite() || level <= 1e-5 {
        FLOOR_DB
    } else {
        (20.0 * level.log10()).clamp(FLOOR_DB, 12.0)
    }
}

#[derive(Debug, Clone, Copy)]
struct Channel {
    rms_db: f32,
    peak_db: f32,
    peak_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
pub struct MeterBallistics {
    channels: [Channel; 2],
    is_clipped: bool,
    updated_at: Option<Instant>,
}

impl Default for MeterBallistics {
    fn default() -> Self {
        Self {
            channels: [Channel {
                rms_db: FLOOR_DB,
                peak_db: FLOOR_DB,
                peak_at: None,
            }; 2],
            is_clipped: false,
            updated_at: None,
        }
    }
}

impl MeterBallistics {
    pub fn update(&mut self, levels: MeterLevels, now: Instant) {
        let elapsed = self
            .updated_at
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at))
            .as_secs_f32();
        self.updated_at = Some(now);
        self.is_clipped = levels.is_clipped;
        for (side, channel) in self.channels.iter_mut().enumerate() {
            channel.rms_db =
                to_db(levels.rms[side]).max(channel.rms_db - RELEASE_DB_PER_SECOND * elapsed);
            let peak_db = to_db(levels.peak[side]);
            if peak_db >= channel.peak_db {
                channel.peak_db = peak_db;
                channel.peak_at = Some(now);
            } else if channel
                .peak_at
                .is_none_or(|at| now.saturating_duration_since(at) > PEAK_HOLD)
            {
                channel.peak_db =
                    (channel.peak_db - PEAK_FALL_DB_PER_SECOND * elapsed).max(peak_db);
            }
        }
    }

    pub fn is_moving(&self) -> bool {
        self.channels
            .iter()
            .any(|channel| channel.rms_db > FLOOR_DB || channel.peak_db > FLOOR_DB)
    }
}

pub fn vu_meter(
    meter: MeterBallistics,
    on_reset: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id("vu-meter")
        .test_support()
        .flex_none()
        .w(px(METER_WIDTH))
        .h_full()
        .bg(THEME.panel_bg)
        .aria_label(if meter.is_clipped {
            "Level meter, clipped"
        } else {
            "Level meter"
        })
        .on_click(on_reset)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| paint_meter(bounds, &meter, window, cx),
            )
            .size_full(),
        )
}

fn paint_meter(bounds: Bounds<Pixels>, meter: &MeterBallistics, window: &mut Window, cx: &mut App) {
    let left = f32::from(bounds.left()) + 6.0;
    let top = f32::from(bounds.top()) + 16.0;
    let bottom = f32::from(bounds.bottom()) - 14.0;
    let height = (bottom - top).max(1.0);
    let y_of = |db: f32| top + (db / FLOOR_DB).clamp(0.0, 1.0) * height;
    let bar = |x: f32, y0: f32, y1: f32| {
        Bounds::new(point(px(x), px(y0)), size(px(7.0), px((y1 - y0).max(0.0))))
    };
    for (side, channel) in meter.channels.iter().enumerate() {
        let x = left + side as f32 * 9.0;
        window.paint_quad(fill(bar(x, top, bottom), THEME.well_bg));
        let level_y = y_of(channel.rms_db);
        for (from_db, to_db, color) in [
            (AMBER_DB, FLOOR_DB, THEME.vu_green),
            (RED_DB, AMBER_DB, THEME.vu_amber),
            (0.0, RED_DB, THEME.vu_red),
        ] {
            let zone_top = y_of(from_db).max(level_y);
            let zone_bottom = y_of(to_db);
            if zone_bottom > zone_top {
                window.paint_quad(fill(bar(x, zone_top, zone_bottom), color));
            }
        }
        if channel.peak_db > FLOOR_DB {
            let y = y_of(channel.peak_db);
            let color = if channel.peak_db > RED_DB {
                THEME.vu_red
            } else if channel.peak_db > AMBER_DB {
                THEME.vu_amber
            } else {
                THEME.vu_green
            };
            window.paint_quad(fill(bar(x, y, y + 1.5), color));
        }
        window.paint_quad(fill(
            bar(x, top - 7.0, top - 3.0),
            if meter.is_clipped {
                THEME.vu_red
            } else {
                THEME.well_bg
            },
        ));
    }
    let spacing = if height >= 130.0 { 6 } else { 12 };
    for db in (0..=48).step_by(spacing) {
        let text = if db == 0 {
            "0".to_string()
        } else {
            format!("-{db}")
        };
        label(
            text,
            left + 20.0,
            y_of(-(db as f32)) - 6.0,
            9.0,
            THEME.text_secondary,
        )
        .paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(peak: f32, rms: f32) -> MeterLevels {
        MeterLevels {
            peak: [peak, 0.0],
            rms: [rms, 0.0],
            is_clipped: peak > 1.0,
        }
    }

    #[test]
    fn peaks_hold_for_a_moment_and_then_fall() {
        let mut meter = MeterBallistics::default();
        let start = Instant::now();
        meter.update(levels(0.5, 0.25), start);
        assert!((meter.channels[0].peak_db + 6.02).abs() < 0.05);
        assert!((meter.channels[0].rms_db + 12.04).abs() < 0.05);
        assert_eq!(meter.channels[1].peak_db, FLOOR_DB);
        for step in 1..=60 {
            meter.update(
                MeterLevels::default(),
                start + Duration::from_millis(step * 20),
            );
        }
        assert!((meter.channels[0].peak_db + 6.02).abs() < 0.05, "{meter:?}");
        assert_eq!(meter.channels[0].rms_db, FLOOR_DB);
        for step in 61..=100 {
            meter.update(
                MeterLevels::default(),
                start + Duration::from_millis(step * 20),
            );
        }
        assert!(meter.channels[0].peak_db < -15.0, "{meter:?}");
        assert!(meter.is_moving());
        for step in 101..=400 {
            meter.update(
                MeterLevels::default(),
                start + Duration::from_millis(step * 20),
            );
        }
        assert!(!meter.is_moving());

        meter.update(
            levels(f32::INFINITY, f32::NAN),
            start + Duration::from_secs(10),
        );
        assert_eq!(meter.channels[0].peak_db, FLOOR_DB);
        assert_eq!(meter.channels[0].rms_db, FLOOR_DB);
    }
}
