use vel_schema::{TimeRangeUs, TimeUs};

pub const LANE_PAD: f32 = 14.0;
pub const MIN_PX_PER_SEC: f32 = 0.1;
pub const MAX_PX_PER_SEC: f32 = 4_000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharedTimeViewport {
    pub px_per_sec: f32,
    pub scroll_x_px: f32,
}

impl Default for SharedTimeViewport {
    fn default() -> Self {
        Self {
            px_per_sec: 80.0,
            scroll_x_px: 0.0,
        }
    }
}

impl SharedTimeViewport {
    pub fn width_of(&self, duration_us: TimeUs) -> f32 {
        (duration_us as f64 / 1e6 * f64::from(self.px_per_sec)) as f32
    }

    pub fn x_of(&self, time_us: TimeUs) -> f32 {
        (time_us as f64 / 1e6 * f64::from(self.px_per_sec) - f64::from(self.scroll_x_px)
            + f64::from(LANE_PAD)) as f32
    }

    pub fn time_at(&self, x: f32) -> TimeUs {
        let content_px = f64::from(x) - f64::from(LANE_PAD) + f64::from(self.scroll_x_px);
        (content_px.max(0.0) / f64::from(self.px_per_sec) * 1e6).round() as TimeUs
    }

    pub fn span_us(&self, width_px: f32) -> TimeUs {
        (f64::from(width_px.max(0.0)) / f64::from(self.px_per_sec) * 1e6) as TimeUs
    }

    pub fn zoom_about(&mut self, time_us: TimeUs, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let x = self.x_of(time_us);
        self.px_per_sec = (self.px_per_sec * factor).clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC);
        let next_scroll = self.scroll_x_px + self.x_of(time_us) - x;
        self.scroll_x_px = if next_scroll.is_finite() {
            next_scroll.max(0.0)
        } else {
            0.0
        };
    }

    pub fn fit(&mut self, range: TimeRangeUs, lane_width: f32) {
        let usable = if lane_width.is_finite() {
            (lane_width - LANE_PAD * 2.0).max(40.0)
        } else {
            40.0
        };
        let seconds = (range.duration_us() as f32 / 1e6).max(0.05);
        self.px_per_sec = (usable / seconds).clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC);
        let scroll = self.width_of(range.start_us);
        self.scroll_x_px = if scroll.is_finite() {
            scroll.max(0.0)
        } else {
            0.0
        };
    }

    pub fn scroll_by(&mut self, delta_px: f32, end_us: TimeUs, lane_width: f32) {
        if !delta_px.is_finite() || !lane_width.is_finite() {
            return;
        }
        let limit = (self.width_of(end_us) + LANE_PAD - lane_width * 0.5).max(0.0);
        self.scroll_x_px = (self.scroll_x_px + delta_px).clamp(0.0, limit.max(self.scroll_x_px));
    }

    pub fn follow(&mut self, time_us: TimeUs, lane_width: f32) {
        if !lane_width.is_finite() {
            return;
        }
        let x = self.x_of(time_us);
        if x.is_finite() && (x > lane_width - 24.0 || x < 0.0) {
            let next = self.scroll_x_px + x - LANE_PAD;
            self.scroll_x_px = if next.is_finite() { next.max(0.0) } else { 0.0 };
        }
    }

    pub fn reveal(&mut self, time_us: TimeUs, lane_width: f32) {
        if !lane_width.is_finite() {
            return;
        }
        let x = self.x_of(time_us);
        if x.is_finite() && !(0.0..=lane_width - 8.0).contains(&x) {
            let next = self.scroll_x_px + x - lane_width * 0.4;
            self.scroll_x_px = if next.is_finite() { next.max(0.0) } else { 0.0 };
        }
    }

    pub fn tick_seconds(&self) -> f64 {
        const STEPS: [f64; 14] = [
            0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1_800.0,
        ];
        STEPS
            .into_iter()
            .find(|step| step * f64::from(self.px_per_sec) >= 72.0)
            .unwrap_or(3_600.0)
    }
}

pub fn snap_time(
    edges_us: &[TimeUs],
    targets_us: impl IntoIterator<Item = TimeUs>,
    tolerance_us: TimeUs,
) -> Option<(i64, TimeUs)> {
    let tol = i128::from(tolerance_us);
    targets_us
        .into_iter()
        .flat_map(|target| {
            edges_us
                .iter()
                .map(move |edge| (i128::from(target) - i128::from(*edge), target))
        })
        .filter(|(delta, _)| delta.abs() <= tol)
        .min_by_key(|(delta, _)| delta.unsigned_abs())
        .and_then(|(delta, target)| i64::try_from(delta).ok().map(|d| (d, target)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip_and_zoom_keeps_the_anchor_still() {
        let mut view = SharedTimeViewport {
            px_per_sec: 240.0,
            scroll_x_px: 5_000.0,
        };
        let time_us = 25_123_456;
        assert!(view.time_at(view.x_of(time_us)).abs_diff(time_us) < 200);
        let x = view.x_of(time_us);
        view.zoom_about(time_us, 1.7);
        assert!((view.x_of(time_us) - x).abs() < 0.01);
        view.scroll_x_px = 0.0;
        assert_eq!(view.x_of(0), LANE_PAD);
        assert_eq!(view.time_at(0.0), 0);
    }

    #[test]
    fn fitting_shows_the_whole_range() {
        let mut view = SharedTimeViewport::default();
        let range = TimeRangeUs::new(10_000_000, 40_000_000);
        view.fit(range, 1_028.0);
        assert!((view.x_of(range.start_us) - LANE_PAD).abs() < 0.01);
        assert!((view.x_of(range.end_us) - 1_014.0).abs() < 0.01);
    }

    #[test]
    fn snapping_picks_the_closest_edge() {
        let targets = [1_000_000, 2_000_000, 3_100_000];
        assert_eq!(
            snap_time(&[1_950_000, 3_090_000], targets, 60_000),
            Some((10_000, 3_100_000))
        );
        assert_eq!(snap_time(&[1_500_000], targets, 60_000), None);
        assert_eq!(
            snap_time(&[u64::MAX - 50], [u64::MAX - 10], 100),
            Some((40, u64::MAX - 10))
        );
        let mut view = SharedTimeViewport::default();
        view.zoom_about(1_000_000, f32::NAN);
        view.zoom_about(1_000_000, -1.0);
        view.scroll_by(f32::NAN, 10_000_000, 800.0);
        assert!(view.px_per_sec.is_finite() && view.px_per_sec > 0.0);
        assert!(view.scroll_x_px.is_finite());
    }
}
