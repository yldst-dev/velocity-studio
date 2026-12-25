use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Modifiers, TestAppContext};
use vel_schema::ClipParam;

use super::{Studio, right_of};
use crate::state::{Modal, Tool, WorkspaceTab};

#[gpui_kit::test]
fn one_drag_previews_live_and_commits_a_single_undo_step(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.select(&studio.clip, cx);
    let start = studio.center("param-Rotation", cx);
    let committed = studio.clip();
    let seq = studio.engine.committed_project().last_seq;
    let mut seen = Vec::new();
    studio.drag(
        start,
        &[
            (right_of(start, 10.0), Modifiers::default()),
            (right_of(start, 20.0), Modifiers::shift()),
            (right_of(start, 30.0), Modifiers::alt()),
        ],
        cx,
        |engine| {
            assert_eq!(
                engine.committed_project().find_clip(&committed.id),
                Some(&committed)
            );
            let project = engine.project();
            let clip = project.find_clip(&committed.id).expect("clip");
            seen.push(clip.base_param(ClipParam::Rotation));
        },
    );
    assert_eq!(seen, [10.0, 110.0, 111.0]);
    assert_eq!(studio.clip().base_param(ClipParam::Rotation), 111.0);
    assert_eq!(studio.engine.committed_project().last_seq, seq + 1);

    studio.press("secondary-z", cx);
    assert_eq!(studio.clip(), committed);
    studio.press("secondary-shift-z", cx);
    assert_eq!(studio.clip().base_param(ClipParam::Rotation), 111.0);
}

#[gpui_kit::test]
fn a_click_types_a_value_and_escape_or_double_click_take_it_back(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.select(&studio.clip, cx);
    let shown = |studio: &Studio| studio.clip().base_param(ClipParam::Scale);

    studio.click("param-Scale", cx);
    studio.drive(cx, |window, cx| window.input("250", cx));
    studio.press("enter", cx);
    assert_eq!(shown(&studio), 250.0);

    studio.click("param-Scale", cx);
    studio.drive(cx, |window, cx| window.input("999999", cx));
    studio.press("enter", cx);
    assert_eq!(shown(&studio), ClipParam::Scale.range().1);

    studio.click("param-Scale", cx);
    studio.drive(cx, |window, cx| window.input("33", cx));
    studio.press("escape", cx);
    studio.drive(cx, |window, _| {
        assert_eq!(window.find("param-Scale").label(), Some("1000.0%"));
    });
    assert_eq!(shown(&studio), ClipParam::Scale.range().1);

    studio.drive(cx, |window, cx| window.double_click("param-Scale", cx));
    assert_eq!(shown(&studio), 100.0);
    studio.drive(cx, |window, _| {
        assert_eq!(window.find("param-Scale").label(), Some("100.0%"));
    });
}

#[gpui_kit::test]
fn typing_never_fires_single_key_shortcuts(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    let seq = studio.engine.committed_project().last_seq;
    studio.press("secondary-f", cx);
    for key in ["v", "c", "j", "k", "l", "m", "s", "b", "space", "z"] {
        studio.drive(cx, |window, cx| {
            window.input(if key == "space" { " " } else { key }, cx)
        });
    }
    studio.press("backspace", cx);
    studio.with(cx, |ws, _, cx| {
        assert_eq!(ws.search.read(cx).value(), "vcjklmsb ");
        assert_eq!(ws.tool, Tool::Select);
        assert!(!ws.is_playing());
    });
    assert_eq!(studio.engine.committed_project().last_seq, seq);

    studio.press("escape", cx);
    studio.press("c", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.tool, Tool::Razor));

    studio.press("secondary-f", cx);
    studio.drive(cx, |window, cx| window.input("a", cx));
    studio.with(cx, |ws, _, _| assert_eq!(ws.tool, Tool::Razor));
    let monitor = studio.center("panel-monitor", cx);
    studio.drive(cx, |window, cx| {
        use gpui_kit::test::TestEventExt as _;
        window.pointer_move(monitor, None, cx);
        window.pointer_down(monitor, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(monitor, gpui_kit::MouseButton::Left, cx);
        window.render_frame(cx);
    });
    studio.press("a", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.tool, Tool::TrackSelectForward));
    studio.press("shift-a", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.tool, Tool::TrackSelectBackward)
    });

    studio.drive(cx, |window, cx| {
        window.blur(cx);
        window.render_frame(cx);
    });
    studio.press("a", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.tool, Tool::TrackSelectForward));
}

#[gpui_kit::test]
fn menus_dialogs_and_the_export_page_hold_back_edit_keys(cx: &mut TestAppContext) {
    let studio = Studio::open(cx);
    studio.with(cx, |ws, window, cx| {
        ws.open_modal(Modal::Preferences, window, cx)
    });
    studio.press("c", cx);
    studio.press("secondary-4", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.tool, Tool::Select);
        assert_eq!(ws.workspace, WorkspaceTab::Edit);
    });
    studio.press("escape", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.modal, None));

    studio.click("app-menu", cx);
    studio.with(cx, |ws, _, _| assert!(ws.menu.is_some()));
    studio.press("c", cx);
    studio.with(cx, |ws, _, _| assert_eq!(ws.tool, Tool::Select));
    studio.press("escape", cx);
    studio.with(cx, |ws, _, _| assert!(ws.menu.is_none()));

    studio.press("secondary-4", cx);
    studio.select(&studio.clip, cx);
    studio.press("backspace", cx);
    studio.press("c", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.workspace, WorkspaceTab::Export);
        assert_eq!(ws.tool, Tool::Select);
    });
    assert!(
        studio
            .engine
            .committed_project()
            .find_clip(&studio.clip)
            .is_some()
    );

    studio.press("secondary-3", cx);
    studio.with(cx, |ws, _, _| {
        assert_eq!(ws.workspace, WorkspaceTab::BeatSync)
    });
}
