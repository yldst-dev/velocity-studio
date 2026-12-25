use vel_schema::{BeatKind, Rational, TimeUs};

fn whole_fps(fps: Rational) -> u64 {
    (fps.as_f64().round() as u64).max(1)
}

pub fn format_timecode(time_us: TimeUs, fps: Rational) -> String {
    let frames_per_second = whole_fps(fps);
    let total_frames = fps.us_to_frame_index(time_us);
    let seconds = total_frames / frames_per_second;
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        total_frames % frames_per_second
    )
}

pub fn parse_timecode(text: &str, fps: Rational) -> Option<TimeUs> {
    let text = text.trim();
    let fields: Vec<u64> = if text.contains([':', ';', '.']) {
        text.split([':', ';', '.'])
            .map(|field| field.trim().parse().ok())
            .collect::<Option<_>>()?
    } else {
        let digits: u64 = text.parse().ok()?;
        vec![
            digits / 1_000_000,
            digits / 10_000 % 100,
            digits / 100 % 100,
            digits % 100,
        ]
    };
    if fields.is_empty() || fields.len() > 4 {
        return None;
    }
    let frames_per_second = whole_fps(fps);
    let unit_frames = [
        1,
        frames_per_second,
        frames_per_second.saturating_mul(60),
        frames_per_second.saturating_mul(3600),
    ];
    let frames = fields
        .iter()
        .rev()
        .zip(unit_frames)
        .try_fold(0u64, |total, (field, unit)| {
            total.checked_add(field.checked_mul(unit)?)
        })?;
    let max_frames = frames_per_second.saturating_mul(360_000);
    (frames < max_frames).then(|| fps.frames_to_us(frames))
}

pub fn format_short_time(time_us: TimeUs) -> String {
    let seconds = time_us / 1_000_000;
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

pub fn format_marker_time(time_us: TimeUs) -> String {
    let millis = time_us / 1_000;
    format!(
        "{:02}:{:02}.{:03}",
        millis / 60_000,
        millis / 1_000 % 60,
        millis % 1_000
    )
}

pub fn format_fps(fps: Rational) -> String {
    let value = fps.as_f64();
    if (value - value.round()).abs() < 0.005 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

pub fn format_bytes(bytes: u64) -> String {
    let value = bytes as f64;
    if value >= 1e9 {
        format!("{:.1} GB", value / 1e9)
    } else if value >= 1e6 {
        format!("{:.0} MB", value / 1e6)
    } else {
        format!("{:.0} KB", (value / 1e3).max(1.0))
    }
}

pub fn format_eta(seconds: u32) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

pub fn beat_label(kind: BeatKind) -> &'static str {
    match kind {
        BeatKind::Kick => "Kick",
        BeatKind::Snare => "Snare",
        BeatKind::Drop => "Drop",
        BeatKind::Kill => "Kill",
        BeatKind::Downbeat => "Downbeat",
        BeatKind::RiserPeak => "Riser",
        BeatKind::Custom => "Music",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timecode_round_trips_at_every_frame_rate() {
        for fps in [
            Rational::FPS_24,
            Rational::FPS_23_976,
            Rational::FPS_59_94,
            Rational::FPS_60,
            Rational::FPS_120,
        ] {
            for frame in [0, 1, 59, 60, 61, 5_476, 400_000] {
                let time_us = fps.frames_to_us(frame);
                let text = format_timecode(time_us, fps);
                assert_eq!(
                    parse_timecode(&text, fps),
                    Some(time_us),
                    "{text} at {fps:?}"
                );
            }
        }
    }

    #[test]
    fn typed_timecodes_may_be_short() {
        let fps = Rational::FPS_60;
        assert_eq!(format_timecode(91_266_667, fps), "00:01:31:16");
        assert_eq!(parse_timecode("1:31:16", fps), Some(91_266_667));
        assert_eq!(parse_timecode("13116", fps), Some(91_266_667));
        assert_eq!(parse_timecode("2:00", fps), Some(2_000_000));
        for wrong in ["", "abc", "1:2:3:4:5", "99999999999999999999"] {
            assert_eq!(parse_timecode(wrong, fps), None, "{wrong}");
        }
    }
}
