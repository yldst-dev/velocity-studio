use std::time::Duration;

const MAX_GAP: Duration = Duration::from_millis(2_000);
const WINDOW: usize = 8;
const MIN_BPM: f64 = 40.0;
const MAX_BPM: f64 = 240.0;

#[derive(Debug, Clone, Default)]
pub struct TapTempo {
    taps: Vec<Duration>,
}

impl TapTempo {
    pub fn tap(&mut self, at: Duration) -> Option<f32> {
        if self
            .taps
            .last()
            .is_some_and(|last| at.saturating_sub(*last) > MAX_GAP || at <= *last)
        {
            self.taps.clear();
        }
        self.taps.push(at);
        if self.taps.len() > WINDOW + 1 {
            self.taps.remove(0);
        }
        let intervals = self.taps.len() - 1;
        if intervals == 0 {
            return None;
        }
        let span = self.taps[intervals]
            .saturating_sub(self.taps[0])
            .as_secs_f64();
        let bpm = (60.0 * intervals as f64 / span).clamp(MIN_BPM, MAX_BPM);
        Some(((bpm * 10.0).round() / 10.0) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn averages_uneven_taps_into_a_tempo() {
        let mut tempo = TapTempo::default();
        assert_eq!(tempo.tap(at_ms(1_000)), None);
        let taps = [1_415, 1_850, 2_263, 2_693, 3_111];
        let last = taps.map(|ms| tempo.tap(at_ms(ms)))[4].unwrap();
        assert!((last - 142.1).abs() < 0.2, "{last}");
    }

    #[test]
    fn forgets_old_taps_when_the_tempo_or_the_song_changes() {
        let mut tempo = TapTempo::default();
        for index in 0..20 {
            tempo.tap(at_ms(index * 500));
        }
        let mut bpm = 0.0;
        for index in 1..=8 {
            bpm = tempo.tap(at_ms(9_500 + index * 400)).unwrap();
        }
        assert_eq!(bpm, 150.0);
        assert_eq!(tempo.tap(at_ms(60_000)), None);
        assert_eq!(tempo.tap(at_ms(60_500)), Some(120.0));
    }
}
