use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use vel_schema::{
    MediaKind, ProjectSchema, Rational, TimeUs, TrackKind, US_PER_SECOND, bezier_segment_area_us,
};

use crate::storage::{atomic_write_bytes, resolve_asset_path};
use crate::{BundlePaths, ProjectError};

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn path_to_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 16);
    for b in raw.bytes() {
        let keep =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if keep {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn us_to_fcpx_rational(time_us: TimeUs, fps: Rational) -> String {
    let num = u128::from(fps.num.max(1));
    let den = u128::from(fps.safe_den());
    let frames = (u128::from(time_us) * num + (u128::from(US_PER_SECOND) * den) / 2)
        / (u128::from(US_PER_SECOND) * den);
    if frames == 0 {
        return "0s".to_string();
    }
    let scaled_num = frames * den;
    format!("{scaled_num}/{num}s")
}

pub fn render_project_fcpxml(
    project: &ProjectSchema,
    bundle_paths: Option<&BundlePaths>,
) -> String {
    let fps = project.meta.fps;
    let frame_dur = format!("{}/{}s", fps.safe_den(), fps.num.max(1));
    let timeline_end_us = project.playback_end_us().max(US_PER_SECOND);

    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<!DOCTYPE fcpxml>\n");
    xml.push_str("<fcpxml version=\"1.11\">\n");
    xml.push_str("  <resources>\n");
    let _ = writeln!(
        xml,
        "    <format id=\"r1\" name=\"FFVideoFormat{}p{}\" frameDuration=\"{}\" width=\"{}\" height=\"{}\" colorSpace=\"1-1-1 (Rec. 709)\"/>",
        project.meta.height,
        (fps.num / fps.safe_den().max(1)).max(1),
        frame_dur,
        project.meta.width,
        project.meta.height,
    );

    let mut asset_ref_map: HashMap<String, String> = HashMap::new();
    for (next_res_id, (asset_id, asset)) in (2usize..).zip(project.assets.iter()) {
        let res_id = format!("r{next_res_id}");
        asset_ref_map.insert(asset_id.clone(), res_id.clone());

        let resolved = match bundle_paths {
            Some(bp) => resolve_asset_path(bp, asset),
            None => Path::new(&asset.original_path).to_path_buf(),
        };
        let src_url = xml_escape(&path_to_file_url(&resolved));
        let asset_name = xml_escape(&asset.name);
        let dur_str = us_to_fcpx_rational(asset.duration_us.max(fps.frame_duration_us()), fps);
        let has_video = if asset.kind == MediaKind::Video {
            "1"
        } else {
            "0"
        };
        let _ = writeln!(
            xml,
            "    <asset id=\"{res_id}\" name=\"{asset_name}\" start=\"0s\" duration=\"{dur_str}\" hasVideo=\"{has_video}\" hasAudio=\"1\" audioSources=\"1\" audioChannels=\"2\" audioRate=\"48000\">"
        );
        let _ = writeln!(
            xml,
            "      <media-rep kind=\"original-media\" src=\"{src_url}\"/>"
        );
        xml.push_str("    </asset>\n");
    }

    xml.push_str("  </resources>\n");
    xml.push_str("  <library>\n");
    let _ = writeln!(
        xml,
        "    <event name=\"{}\">",
        xml_escape(&project.meta.name)
    );
    let _ = writeln!(
        xml,
        "      <project name=\"{}\">",
        xml_escape(&project.meta.name)
    );
    let _ = writeln!(
        xml,
        "        <sequence format=\"r1\" duration=\"{}\" tcStart=\"0s\" tcFormat=\"NDF\" audioLayout=\"stereo\" audioRate=\"48k\">",
        us_to_fcpx_rational(timeline_end_us, fps)
    );
    xml.push_str("          <spine>\n");

    let mut video_clips: Vec<_> = project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Video && !t.muted)
        .flat_map(|t| t.clips.iter())
        .filter(|c| !c.muted)
        .collect();
    video_clips.sort_by_key(|c| c.timeline_start_us);

    let mut cursor_us = 0u64;
    let mut has_spine_video = false;
    for clip in &video_clips {
        let Some(res_ref) = clip
            .asset_id
            .as_ref()
            .and_then(|id| asset_ref_map.get(id))
            .map(String::as_str)
        else {
            continue;
        };
        let is_overlay = has_spine_video && clip.timeline_start_us < cursor_us;
        if !is_overlay && clip.timeline_start_us > cursor_us {
            let gap_dur = us_to_fcpx_rational(clip.timeline_start_us - cursor_us, fps);
            let gap_off = us_to_fcpx_rational(cursor_us, fps);
            let _ = writeln!(
                xml,
                "            <gap name=\"Gap\" offset=\"{gap_off}\" start=\"0s\" duration=\"{gap_dur}\"/>"
            );
        }

        let off = us_to_fcpx_rational(clip.timeline_start_us, fps);
        let start = us_to_fcpx_rational(clip.source_in_us, fps);
        let dur = us_to_fcpx_rational(clip.duration_us, fps);
        let name = xml_escape(&clip.name);
        let lane_attr = if is_overlay { " lane=\"1\"" } else { "" };

        let _ = writeln!(
            xml,
            "            <asset-clip ref=\"{res_ref}\"{lane_attr} name=\"{name}\" offset=\"{off}\" start=\"{start}\" duration=\"{dur}\" format=\"r1\">"
        );

        if clip.velocity.enabled && clip.velocity.keyframes.len() >= 2 {
            xml.push_str("              <timeMap>\n");
            let mut src_acc_us = clip.source_in_us as f64;
            let mut kfs = clip.velocity.keyframes.clone();
            kfs.sort_by_key(|kf| kf.local_time_us);
            let first = &kfs[0];
            if first.local_time_us > 0 {
                let _ = writeln!(
                    xml,
                    "                <timept time=\"0s\" value=\"{}\" interp=\"smooth2\"/>",
                    us_to_fcpx_rational(clip.source_in_us, fps),
                );
                let first_speed = if first.speed.is_finite() {
                    first.speed.max(0.05)
                } else {
                    1.0
                };
                src_acc_us += first.local_time_us as f64 * f64::from(first_speed);
            }
            let _ = writeln!(
                xml,
                "                <timept time=\"{}\" value=\"{}\" interp=\"smooth2\"/>",
                us_to_fcpx_rational(first.local_time_us, fps),
                us_to_fcpx_rational(src_acc_us.max(0.0).round() as TimeUs, fps),
            );
            for pair in kfs.windows(2) {
                if pair[1].local_time_us <= pair[0].local_time_us {
                    continue;
                }
                let area = bezier_segment_area_us(&pair[0], &pair[1]);
                if area.is_finite() && area > 0.0 {
                    src_acc_us += area;
                }
                let _ = writeln!(
                    xml,
                    "                <timept time=\"{}\" value=\"{}\" interp=\"smooth2\"/>",
                    us_to_fcpx_rational(pair[1].local_time_us, fps),
                    us_to_fcpx_rational(src_acc_us.max(0.0).round() as TimeUs, fps),
                );
            }
            xml.push_str("              </timeMap>\n");
        }

        for marker in &project.audio_sync.markers {
            if marker.time_us >= clip.timeline_start_us
                && marker.time_us < clip.timeline_start_us.saturating_add(clip.duration_us)
            {
                let local_us =
                    (marker.time_us - clip.timeline_start_us).saturating_add(clip.source_in_us);
                let energy = if marker.energy.is_finite() {
                    marker.energy.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let _ = writeln!(
                    xml,
                    "              <marker start=\"{}\" duration=\"{}\" value=\"{:?} ({:.2})\"/>",
                    us_to_fcpx_rational(local_us, fps),
                    frame_dur,
                    marker.kind,
                    energy,
                );
            }
        }

        xml.push_str("            </asset-clip>\n");
        has_spine_video = true;
        cursor_us = cursor_us.max(clip.timeline_start_us.saturating_add(clip.duration_us));
    }

    if !has_spine_video {
        let _ = writeln!(
            xml,
            "            <gap name=\"Timeline\" offset=\"0s\" start=\"0s\" duration=\"{}\">",
            us_to_fcpx_rational(timeline_end_us, fps)
        );
        for marker in &project.audio_sync.markers {
            let _ = writeln!(
                xml,
                "              <marker start=\"{}\" duration=\"{}\" value=\"{:?}\"/>",
                us_to_fcpx_rational(marker.time_us, fps),
                frame_dur,
                marker.kind,
            );
        }
        xml.push_str("            </gap>\n");
    }

    let has_solo = project.tracks.iter().any(|t| t.solo);
    let primary_audio_muted = project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Audio)
        .map(|t| t.muted || t.audio_muted || (has_solo && !t.solo))
        .unwrap_or(has_solo);

    let mut next_audio_lane = -1i32;
    if !project.audio_sync.uses_track_clips
        && !project.audio_sync.muted
        && !primary_audio_muted
        && let Some(bgm_id) = &project.audio_sync.bgm_asset_id
        && let Some(bgm_ref) = asset_ref_map.get(bgm_id)
        && let Some(bgm_asset) = project.assets.get(bgm_id)
    {
        let bgm_dur = project
            .audio_sync
            .active_bgm_duration_us(bgm_asset.duration_us)
            .max(fps.frame_duration_us());
        let _ = writeln!(
            xml,
            "            <asset-clip ref=\"{bgm_ref}\" lane=\"{next_audio_lane}\" name=\"{}\" offset=\"{}\" start=\"{}\" duration=\"{}\"/>",
            xml_escape(&bgm_asset.name),
            us_to_fcpx_rational(project.audio_sync.offset_us, fps),
            us_to_fcpx_rational(project.audio_sync.trim_start_us, fps),
            us_to_fcpx_rational(bgm_dur, fps),
        );
        next_audio_lane -= 1;
    }

    for track in project.tracks.iter().filter(|t| {
        t.kind == TrackKind::Audio && !t.muted && !t.audio_muted && (!has_solo || t.solo)
    }) {
        if track.clips.is_empty() {
            continue;
        }
        let lane = next_audio_lane;
        next_audio_lane -= 1;
        for clip in &track.clips {
            if clip.muted || clip.audio_muted {
                continue;
            }
            let Some(ref_id) = clip.asset_id.as_ref().and_then(|id| asset_ref_map.get(id)) else {
                continue;
            };
            let _ = writeln!(
                xml,
                "            <asset-clip ref=\"{ref_id}\" lane=\"{lane}\" name=\"{}\" offset=\"{}\" start=\"{}\" duration=\"{}\"/>",
                xml_escape(&clip.name),
                us_to_fcpx_rational(clip.timeline_start_us, fps),
                us_to_fcpx_rational(clip.source_in_us, fps),
                us_to_fcpx_rational(clip.duration_us.max(fps.frame_duration_us()), fps),
            );
        }
    }

    xml.push_str("          </spine>\n");
    xml.push_str("        </sequence>\n");
    xml.push_str("      </project>\n");
    xml.push_str("    </event>\n");
    xml.push_str("  </library>\n");
    xml.push_str("</fcpxml>\n");
    xml
}

pub fn export_project_fcpxml(
    project: &ProjectSchema,
    bundle_paths: Option<&BundlePaths>,
    output_path: &Path,
) -> Result<String, ProjectError> {
    let xml = render_project_fcpxml(project, bundle_paths);
    atomic_write_bytes(output_path, xml.as_bytes())?;
    Ok(xml)
}
