use serde::{Deserialize, Serialize};

pub type TimeUs = u64;

pub const US_PER_SECOND: TimeUs = 1_000_000;
const FRAME_SNAP_EPSILON: f64 = 0.005;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rational {
    pub num: u32,
    pub den: u32,
}

impl Rational {
    pub const fn new(num: u32, den: u32) -> Self {
        Self {
            num,
            den: if den == 0 { 1 } else { den },
        }
    }

    pub const FPS_24: Self = Self::new(24, 1);
    pub const FPS_23_976: Self = Self::new(24_000, 1_001);
    pub const FPS_30: Self = Self::new(30, 1);
    pub const FPS_59_94: Self = Self::new(60_000, 1_001);
    pub const FPS_60: Self = Self::new(60, 1);
    pub const FPS_120: Self = Self::new(120, 1);
    pub const FPS_240: Self = Self::new(240, 1);

    pub fn safe_den(self) -> u32 {
        self.den.max(1)
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.safe_den())
    }

    pub fn frame_duration_us(self) -> TimeUs {
        if self.num == 0 {
            return 0;
        }
        let numerator = u128::from(US_PER_SECOND) * u128::from(self.safe_den());
        let denom = u128::from(self.num);
        ((numerator + (denom / 2)) / denom).min(u128::from(u64::MAX)) as TimeUs
    }

    pub fn frames_to_us(self, frame_index: u64) -> TimeUs {
        if self.num == 0 {
            return 0;
        }
        let numerator =
            u128::from(frame_index) * u128::from(US_PER_SECOND) * u128::from(self.safe_den());
        let denom = u128::from(self.num);
        ((numerator + (denom / 2)) / denom).min(u128::from(u64::MAX)) as TimeUs
    }

    pub fn us_to_frame_index(self, time_us: TimeUs) -> u64 {
        let numerator = (u128::from(time_us) * 2 + 1) * u128::from(self.num);
        let denom = u128::from(US_PER_SECOND) * u128::from(self.safe_den()) * 2;
        (numerator / denom).min(u128::from(u64::MAX)) as u64
    }

    pub fn locate_frame(self, time_us: f64) -> (u64, f32) {
        if !time_us.is_finite() || time_us <= 0.0 || self.num == 0 {
            return (0, 0.0);
        }
        let exact = time_us * self.as_f64() / US_PER_SECOND as f64;
        if !exact.is_finite() {
            return (0, 0.0);
        }
        let nearest = exact.round();
        if (exact - nearest).abs() < FRAME_SNAP_EPSILON {
            (nearest as u64, 0.0)
        } else {
            let base = exact.floor();
            (base as u64, ((exact - base) as f32).clamp(0.0, 1.0))
        }
    }

    pub fn frame_count_for_us(self, duration_us: TimeUs) -> u64 {
        let numerator = u128::from(duration_us) * u128::from(self.num);
        let denom = u128::from(US_PER_SECOND) * u128::from(self.safe_den());
        ((numerator + denom / 2) / denom).min(u128::from(u64::MAX)) as u64
    }
}

impl Default for Rational {
    fn default() -> Self {
        Self::FPS_60
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRangeUs {
    pub start_us: TimeUs,
    pub end_us: TimeUs,
}

impl TimeRangeUs {
    pub fn new(start_us: TimeUs, end_us: TimeUs) -> Self {
        Self {
            start_us,
            end_us: end_us.max(start_us),
        }
    }

    pub fn duration_us(self) -> TimeUs {
        self.end_us.saturating_sub(self.start_us)
    }
}
