use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use vel_schema::YoutubeTrackInfoDto;

use crate::dirs::EngineDirs;

const ALLOWED_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

pub fn validate_youtube_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("YouTube URL을 입력해 주세요.".to_string());
    }
    if trimmed.len() > 512 || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("유효하지 않은 URL 형식입니다.".to_string());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| "https:// 로 시작하는 YouTube 링크를 입력해 주세요.".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err("유효하지 않은 URL 형식입니다.".to_string());
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ALLOWED_HOSTS.contains(&host.as_str()) {
        return Err("youtube.com 또는 youtu.be 링크만 지원합니다.".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn sanitize_bgm_filename(title: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in title.trim().chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            if !prev_sep && !out.is_empty() {
                out.push('_');
                prev_sep = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !prev_sep && !out.is_empty() {
                out.push('_');
                prev_sep = true;
            }
            continue;
        }
        out.push(ch);
        prev_sep = false;
        if out.chars().count() >= 64 {
            break;
        }
    }
    let cleaned = out.trim_matches(|c| c == '_' || c == '.').to_string();
    if cleaned.is_empty() {
        "youtube_bgm".to_string()
    } else {
        cleaned
    }
}

pub fn parse_yt_dlp_progress_line(line: &str) -> Option<(f32, String, String)> {
    let trimmed = line.trim();
    if !trimmed.starts_with("[download]") {
        return None;
    }
    let pct_pos = trimmed.find('%')?;
    let before = trimmed[..pct_pos].trim();
    let num_token = before.split_whitespace().next_back()?;
    let percent = num_token
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())?
        .clamp(0.0, 100.0);

    let speed_text = trimmed
        .split(" at ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("")
        .to_string();
    let eta_text = trimmed
        .split(" ETA ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("")
        .to_string();
    Some((percent, speed_text, eta_text))
}

fn find_existing_yt_dlp(dirs: &EngineDirs) -> Option<PathBuf> {
    let bin_name = if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let local = dirs.app_data_dir.join("tools").join(bin_name);
    if local.is_file() {
        return Some(local);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut candidates = vec![
            PathBuf::from("/opt/homebrew/bin/yt-dlp"),
            PathBuf::from("/usr/local/bin/yt-dlp"),
            PathBuf::from("/usr/bin/yt-dlp"),
        ];
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(&home).join(".local/bin/yt-dlp"));
            candidates.push(PathBuf::from(&home).join("bin/yt-dlp"));
        }
        for c in candidates {
            if c.is_file() {
                return Some(c);
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(bin_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn resolve_or_bootstrap_yt_dlp(
    dirs: &EngineDirs,
    on_status: &dyn Fn(&str),
) -> Result<PathBuf, String> {
    if let Some(found) = find_existing_yt_dlp(dirs) {
        return Ok(found);
    }

    on_status("yt-dlp 독립 실행 파일 자동 설치 중...");
    let tools_dir = dirs.app_data_dir.join("tools");
    std::fs::create_dir_all(&tools_dir).map_err(|e| format!("도구 폴더 생성 실패: {e}"))?;

    let (download_url, file_name) = if cfg!(target_os = "windows") {
        (
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
            "yt-dlp.exe",
        )
    } else if cfg!(target_os = "macos") {
        (
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos",
            "yt-dlp",
        )
    } else {
        (
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp",
            "yt-dlp",
        )
    };

    static DOWNLOAD_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = DOWNLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    let target = tools_dir.join(file_name);
    let tmp = tools_dir.join(format!(
        "{file_name}.{}.{}.download",
        std::process::id(),
        seq
    ));

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP 클라이언트 초기화 실패: {e}"))?;
    let resp = client
        .get(download_url)
        .send()
        .map_err(|e| format!("yt-dlp 다운로드 요청 실패: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("yt-dlp 다운로드 실패 (HTTP {})", resp.status()));
    }
    let bytes = resp
        .bytes()
        .map_err(|e| format!("yt-dlp 응답 읽기 실패: {e}"))?;
    if bytes.len() < 100_000 {
        return Err("yt-dlp 다운로드 파일이 손상되었거나 불완전합니다.".to_string());
    }
    if let Err(e) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("yt-dlp 저장 실패: {e}"));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        if let Err(e) = std::fs::set_permissions(&tmp, perms) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("실행 권한 설정 실패: {e}"));
        }
    }

    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("yt-dlp 파일 확정 실패: {e}"));
    }
    Ok(target)
}

pub fn fetch_youtube_info_blocking(
    yt_dlp: &Path,
    url: &str,
) -> Result<YoutubeTrackInfoDto, String> {
    let output = Command::new(yt_dlp)
        .args([
            "--dump-single-json",
            "--no-playlist",
            "--no-warnings",
            "--skip-download",
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("yt-dlp 실행 실패: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("영상 정보를 불러오지 못했습니다.");
        return Err(detail.to_string());
    }

    let val: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("YouTube 메타데이터 파싱 실패: {e}"))?;

    let video_id = val
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let title = val
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("YouTube Audio")
        .to_string();
    let channel = val
        .get("channel")
        .or_else(|| val.get("uploader"))
        .and_then(|v| v.as_str())
        .unwrap_or("YouTube")
        .to_string();
    let duration_secs = val
        .get("duration")
        .and_then(|v| v.as_f64())
        .filter(|d| d.is_finite())
        .map(|d| d.max(0.0).round() as u64)
        .unwrap_or(0);
    let thumbnail_url = val
        .get("thumbnail")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    Ok(YoutubeTrackInfoDto {
        url: url.to_string(),
        video_id,
        title,
        channel,
        duration_secs,
        thumbnail_url,
    })
}

pub fn download_youtube_audio_blocking<F>(
    yt_dlp: &Path,
    url: &str,
    out_dir: &Path,
    cancel: Arc<AtomicBool>,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(f32, &str, &str),
{
    let out_template = out_dir.join("yt_bgm.%(ext)s");
    let mut child = Command::new(yt_dlp)
        .args([
            "-f",
            "bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio",
            "--no-playlist",
            "--newline",
            "--progress",
            "--no-warnings",
            "-o",
            &out_template.to_string_lossy(),
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("yt-dlp 다운로드 시작 실패: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let stderr_handle = std::thread::spawn(move || {
        let mut lines = Vec::new();
        if let Some(err) = stderr {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                lines.push(line);
            }
        }
        lines
    });

    if let Some(out) = stdout {
        let reader = BufReader::new(out);
        for line in reader.lines().map_while(Result::ok) {
            if cancel.load(Ordering::Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_handle.join();
                return Err("CANCELLED".to_string());
            }
            if let Some((pct, speed, eta)) = parse_yt_dlp_progress_line(&line) {
                on_progress(pct, &speed, &eta);
            }
        }
    }

    if cancel.load(Ordering::Acquire) {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr_handle.join();
        return Err("CANCELLED".to_string());
    }

    let status = child
        .wait()
        .map_err(|e| format!("yt-dlp 종료 대기 실패: {e}"))?;
    let err_lines = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        let detail = err_lines
            .iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "YouTube 오디오 다운로드에 실패했습니다.".to_string());
        return Err(detail);
    }

    let mut downloaded: Option<PathBuf> = None;
    if let Ok(entries) = std::fs::read_dir(out_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with("yt_bgm.")
                    && !name.ends_with(".part")
                    && !name.ends_with(".ytdl")
                {
                    downloaded = Some(p);
                    break;
                }
            }
        }
    }

    downloaded.ok_or_else(|| "다운로드된 오디오 파일을 찾지 못했습니다.".to_string())
}

pub fn slice_pcm_stereo_48k(
    pcm: &[f32],
    start_secs: Option<f32>,
    end_secs: Option<f32>,
) -> Vec<f32> {
    let total_frames = pcm.len() / 2;
    if total_frames == 0 {
        return Vec::new();
    }
    let sr = 48_000.0f64;
    let start_frame = start_secs
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| ((f64::from(s) * sr).round() as usize).min(total_frames.saturating_sub(1)))
        .unwrap_or(0);
    let end_frame = end_secs
        .filter(|e| e.is_finite() && *e > 0.0)
        .map(|e| ((f64::from(e) * sr).round() as usize).min(total_frames))
        .unwrap_or(total_frames);

    if end_frame <= start_frame.saturating_add(4800) {
        let fallback_end = start_frame.saturating_add(24_000).min(total_frames);
        if fallback_end <= start_frame {
            return pcm[..total_frames * 2].to_vec();
        }
        return pcm[start_frame * 2..fallback_end * 2].to_vec();
    }
    pcm[start_frame * 2..end_frame * 2].to_vec()
}

pub fn convert_downloaded_audio_to_wav(
    downloaded_path: &Path,
    wav_output_path: &Path,
    start_secs: Option<f32>,
    end_secs: Option<f32>,
) -> Result<(Vec<f32>, u64), String> {
    let full_pcm = match vel_media::extract_audio_pcm_48k_stereo(downloaded_path) {
        Ok(Some(pcm)) if !pcm.is_empty() => pcm,
        _ => {
            let decoded = vel_audio::decode_audio_file(downloaded_path)
                .map_err(|e| format!("오디오 디코딩 실패: {e}"))?;
            vel_audio::to_stereo_48k(&decoded).map_err(|e| format!("48kHz 리샘플링 실패: {e}"))?
        }
    };

    let sliced = slice_pcm_stereo_48k(&full_pcm, start_secs, end_secs);
    if sliced.len() < 480 {
        return Err("추출된 오디오 길이가 너무 짧습니다.".to_string());
    }

    vel_media::write_wav_stereo_16bit(wav_output_path, 48_000, &sliced)
        .map_err(|e| format!("WAV 저장 실패: {e}"))?;
    let frames = (sliced.len() / 2) as u64;
    let duration_us = (u128::from(frames) * 1_000_000 / 48_000) as u64;
    Ok((sliced, duration_us))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_url_validation_and_pcm_slice_work() {
        assert!(validate_youtube_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_ok());
        assert!(validate_youtube_url("https://youtu.be/dQw4w9WgXcQ").is_ok());
        assert!(validate_youtube_url("file:///etc/passwd").is_err());
        assert!(validate_youtube_url("-o /tmp/x https://youtu.be/abc").is_err());
        assert!(validate_youtube_url("https://evil.com?@youtube.com").is_err());
        assert!(validate_youtube_url("https://evil.com#@youtube.com").is_err());
        assert!(validate_youtube_url("https://user@youtube.com/watch?v=abc").is_err());

        let parsed =
            parse_yt_dlp_progress_line("[download]  62.5% of 4.10MiB at 6.20MiB/s ETA 00:01")
                .expect("parse");
        assert!((parsed.0 - 62.5).abs() < 0.05);
        assert!(parse_yt_dlp_progress_line("[download]  NaN% of 4.10MiB").is_none());

        let stereo_2s = vec![0.25f32; 48_000 * 2 * 2];
        let trimmed = slice_pcm_stereo_48k(&stereo_2s, Some(0.5), Some(1.5));
        assert_eq!(trimmed.len(), 48_000 * 2);
        let nan_slice = slice_pcm_stereo_48k(&stereo_2s, Some(f32::NAN), Some(f32::INFINITY));
        assert_eq!(nan_slice.len(), stereo_2s.len());
        let odd_pcm = vec![0.5f32; 5];
        let odd_tail = slice_pcm_stereo_48k(&odd_pcm, Some(10.0), Some(10.0));
        assert_eq!(odd_tail.len(), 2);
        let odd_full = slice_pcm_stereo_48k(&odd_pcm, None, None);
        assert_eq!(odd_full.len(), 4);
    }
}
