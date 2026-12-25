#[path = "../../../../crates/vel-engine/tests/support/mod.rs"]
mod media;

mod audit;
mod beat;
mod edit;
mod export;
mod velocity;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, ElementId, Entity, Modifiers, MouseButton, Pixels, Point,
    TestAppContext, Window, WindowHandle, point, px, size,
};
use tempfile::TempDir;
use vel_engine::edit_ops::primary_video_track;
use vel_engine::{EngineDirs, EngineHandle};
use vel_schema::{Clip, EntityId, ProjectSchema, Rational, TimeUs, Track, UiLocale};

use crate::state::{StudioWorkspace, WorkspaceTab, lane_rows};
use crate::{keymap, theme};

const SECOND: TimeUs = 1_000_000;

fn shared_media() -> &'static Path {
    static MEDIA: OnceLock<(TempDir, PathBuf)> = OnceLock::new();
    &MEDIA
        .get_or_init(|| {
            let root = TempDir::new().expect("tempdir");
            let dir = media::media_dir(root.path());
            media::write_moving_bar(&dir.join("gameplay.mp4"), 240);
            media::write_song(&dir.join("song.wav"), 9.0);
            media::write_impact(&dir.join("impact.wav"));
            (root, dir)
        })
        .1
}

struct Studio {
    engine: EngineHandle,
    window: WindowHandle<Root>,
    ws: Entity<StudioWorkspace>,
    video: EntityId,
    impact: EntityId,
    clip: EntityId,
    root: TempDir,
}

fn open_window(
    engine: &EngineHandle,
    cx: &mut TestAppContext,
) -> (WindowHandle<Root>, Entity<StudioWorkspace>) {
    let mut content = None;
    let engine = engine.clone();
    let window = cx.open_window(size(px(1440.0), px(900.0)), |window, cx| {
        let ws = cx.new(|cx| StudioWorkspace::new(engine, window, cx));
        content = Some(ws.clone());
        Root::new(ws, window, cx)
    });
    (window, content.expect("workspace"))
}

impl Studio {
    fn open(cx: &mut TestAppContext) -> Self {
        let root = TempDir::new().expect("tempdir");
        let engine = EngineHandle::boot_headless(EngineDirs::for_root(root.path()));
        let mut prefs = engine.load_preferences();
        prefs.locale = UiLocale::En;
        let _ = engine.save_preferences(prefs);
        engine
            .create_project(
                "Gate",
                &root.path().join("Gate.vproj"),
                1920,
                1080,
                Rational::FPS_60,
            )
            .expect("create project");
        let assets = engine
            .ingest_files(
                ["song.wav", "gameplay.mp4", "impact.wav"]
                    .map(|name| shared_media().join(name))
                    .to_vec(),
                false,
            )
            .expect("ingest");
        let [video, impact] = [1, 2].map(|index| assets[index].id.clone());
        let clip = engine
            .place_asset(&video, None, 0, None)
            .expect("place video");
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::apply_spectrum_dark(cx);
            keymap::bind_keys(cx);
        });
        let (window, ws) = open_window(&engine, cx);
        let studio = Self {
            engine,
            window,
            ws,
            video,
            impact,
            clip,
            root,
        };
        studio.drive(cx, |window, cx| window.render_frame(cx));
        studio
    }

    fn reopen(&mut self, cx: &mut TestAppContext) {
        let _ = cx.update_window(self.window.into(), |_, window, _| window.remove_window());
        (self.window, self.ws) = open_window(&self.engine, cx);
        self.drive(cx, |window, cx| window.render_frame(cx));
    }

    fn drive<R>(&self, cx: &mut TestAppContext, run: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        cx.update_window(self.window.into(), |_, window, cx| {
            window.render_frame(cx);
            let result = run(window, cx);
            window.render_frame(cx);
            result
        })
        .expect("window")
    }

    fn with<R>(
        &self,
        cx: &mut TestAppContext,
        run: impl FnOnce(&mut StudioWorkspace, &mut Window, &mut Context<StudioWorkspace>) -> R,
    ) -> R {
        self.drive(cx, |window, cx| {
            self.ws.update(cx, |ws, cx| {
                let result = run(ws, window, cx);
                cx.notify();
                result
            })
        })
    }

    fn show(&self, workspace: WorkspaceTab, cx: &mut TestAppContext) {
        self.with(cx, |ws, window, cx| {
            ws.show_workspace(workspace, window, cx)
        });
    }

    fn select(&self, clip_id: &EntityId, cx: &mut TestAppContext) {
        self.with(cx, |ws, _, _| ws.select_clips(vec![clip_id.clone()]));
    }

    fn press(&self, key: &str, cx: &mut TestAppContext) {
        self.drive(cx, |window, cx| window.press(key, cx));
    }

    fn click(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) {
        self.drive(cx, |window, cx| window.click(id, cx));
    }

    fn center(&self, id: impl Into<ElementId>, cx: &mut TestAppContext) -> Point<Pixels> {
        self.drive(cx, |window, _| window.find(id).bounds().center())
    }

    fn drag(
        &self,
        from: Point<Pixels>,
        path: &[(Point<Pixels>, Modifiers)],
        cx: &mut TestAppContext,
        mut on_step: impl FnMut(&EngineHandle),
    ) {
        self.drive(cx, |window, cx| {
            window.pointer_move(from, None, cx);
            window.render_frame(cx);
            window.pointer_down(from, MouseButton::Left, cx);
            window.render_frame(cx);
            let mut last = from;
            for (to, modifiers) in path {
                window.change_modifiers(*modifiers, cx);
                window.pointer_move(*to, Some(MouseButton::Left), cx);
                window.render_frame(cx);
                on_step(&self.engine);
                last = *to;
            }
            window.pointer_up(last, MouseButton::Left, cx);
            window.change_modifiers(Modifiers::default(), cx);
        });
    }

    fn spot(&self, clip_id: &str, ratio: f64, cx: &mut TestAppContext) -> Point<Pixels> {
        self.with(cx, |ws, _, _| {
            let project = ws.engine.project();
            let clip = project.find_clip(clip_id).expect("clip on the timeline");
            let time_us =
                clip.timeline_start_us + (clip.duration_us as f64 * ratio).round() as TimeUs;
            let row = lane_rows(&project, ws.workspace)
                .into_iter()
                .find(|row| {
                    let clips = &project.tracks[row.track_index].clips;
                    clips.iter().any(|other| other.id == clip_id)
                })
                .expect("visible lane");
            let left = ws.areas.timeline.get().left();
            point(
                left + px(ws.view.x_of(time_us)),
                px(ws.rows_origin_y() + row.top + row.height * 0.7),
            )
        })
    }

    fn clips_on(&self, find: fn(&ProjectSchema) -> Option<&Track>) -> Vec<Clip> {
        let project = self.engine.committed_project();
        find(&project)
            .map(|track| track.clips.clone())
            .unwrap_or_default()
    }

    fn cuts(&self) -> Vec<Clip> {
        self.clips_on(primary_video_track)
    }

    fn type_into(&self, id: impl Into<ElementId>, text: &str, cx: &mut TestAppContext) {
        self.click(id, cx);
        self.drive(cx, |window, cx| window.input(text, cx));
        self.press("enter", cx);
    }

    fn choose(&self, name: &str, cx: &mut TestAppContext) {
        self.drive(cx, |window, cx| {
            let index = (0..60usize).find(|index| {
                window
                    .try_find(("menu-item", *index))
                    .is_some_and(|item| item.label() == Some(name))
            });
            window.click(("menu-item", index.expect("menu item")), cx);
        });
    }

    fn clip(&self) -> Clip {
        self.engine
            .committed_project()
            .find_clip(&self.clip)
            .cloned()
            .expect("clip")
    }
}

fn right_of(origin: Point<Pixels>, dx: f32) -> Point<Pixels> {
    origin + point(px(dx), px(0.0))
}
