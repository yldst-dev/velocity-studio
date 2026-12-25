mod commands;
mod format;
mod gestures;
mod i18n;
mod icons;
mod keymap;
mod media;
mod paint;
mod panels;
mod state;
mod theme;
mod time_view;
#[cfg(test)]
mod ui_tests;
mod underlay;
mod widgets;
mod workspace;

use std::path::PathBuf;

use gpui_kit::{
    AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, point, px, size,
};
use vel_engine::{EngineDirs, EngineHandle};

use crate::state::StudioWorkspace;
use crate::underlay::create_underlay_presenter;

fn parse_vproj_path(raw: &str) -> Option<PathBuf> {
    let stripped = if let Some(rest) = raw
        .strip_prefix("file://localhost")
        .or_else(|| raw.strip_prefix("file://"))
    {
        rest.split(['?', '#']).next().unwrap_or(rest)
    } else {
        raw
    };
    let mut bytes = Vec::with_capacity(stripped.len());
    let raw_bytes = stripped.as_bytes();
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%'
            && i + 2 < raw_bytes.len()
            && let Ok(hex) = std::str::from_utf8(&raw_bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            bytes.push(val);
            i += 3;
            continue;
        }
        bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let trimmed = decoded.trim_end_matches('/');
    let path = PathBuf::from(trimmed);
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vproj"))
        .then_some(path)
}

fn decode_file_url(raw: &str) -> Option<PathBuf> {
    parse_vproj_path(raw).filter(|path| path.exists())
}

fn main() {
    let engine = EngineHandle::boot(EngineDirs::detect());
    let shutdown_engine = engine.clone();
    let open_url_engine = engine.clone();
    let cli_project = std::env::args()
        .skip(1)
        .find_map(|arg| decode_file_url(&arg));

    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.on_open_urls(move |urls| {
        if let Some(path) = urls.iter().find_map(|url| decode_file_url(url)) {
            let _ = open_url_engine.open_project(&path);
        }
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        theme::apply_spectrum_dark(cx);
        keymap::bind_keys(cx);
        keymap::set_app_menus(cx);

        let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(1100.0), px(680.0))),
            window_background: WindowBackgroundAppearance::Transparent,
            app_owns_titlebar_drag: true,
            titlebar: Some(TitlebarOptions {
                title: Some("Velocity Studio".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.0), px(11.0))),
            }),
            ..Default::default()
        };

        let window_engine = engine.clone();
        let initial_project = cli_project.clone();
        gpui_kit::open_window(options, cx, move |window, cx| {
            if let Some(ctx) = window_engine.gpu_context()
                && let Ok((presenter, (width, height))) = create_underlay_presenter(ctx, window)
            {
                let _ = window_engine.attach_presenter(presenter, width, height);
            }
            if let Some(path) = initial_project {
                let _ = window_engine.open_project(&path);
            }
            cx.new(|cx| StudioWorkspace::new(window_engine.clone(), window, cx))
        })
        .detach_and_log_err(cx);

        cx.on_app_quit(move |_| {
            let engine = shutdown_engine.clone();
            async move {
                engine.shutdown();
            }
        })
        .detach();
    });
}

#[cfg(test)]
mod main_tests {
    use super::*;

    #[test]
    fn parse_vproj_path_handles_finder_trailing_slash_percent_encoding_and_case() {
        assert_eq!(
            parse_vproj_path("file:///tmp/My%20Frag.vproj/"),
            Some(PathBuf::from("/tmp/My Frag.vproj"))
        );
        assert_eq!(
            parse_vproj_path("file://localhost/tmp/Demo.VPROJ?open=1#top"),
            Some(PathBuf::from("/tmp/Demo.VPROJ"))
        );
        assert_eq!(parse_vproj_path("file:///tmp/video.mp4"), None);
    }
}
