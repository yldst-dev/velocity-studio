use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, CursorStyle, ElementId, Entity, FocusHandle, HitboxBehavior, IntoElement, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, RenderOnce, SharedString,
    Subscription, Window, canvas, div, px,
};
use vel_schema::{Rational, TimeUs};

use super::controls::editing_input;
use crate::format::{format_timecode, parse_timecode};
use crate::keymap::DismissOverlay;
use crate::theme::{THEME, tabular};

const DRAG_THRESHOLD_PX: f32 = 3.0;
const MAX_FRAME: f32 = 16_000_000.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubPhase {
    Preview,
    Commit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueRange {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub decimals: usize,
    pub timecode: Option<Rational>,
}

impl ValueRange {
    fn settle(&self, value: f32) -> f32 {
        let clean = if value.is_finite() {
            value.clamp(self.min, self.max)
        } else {
            self.min
        };
        let scale = 10f32.powi(self.decimals as i32);
        let rounded = (clean * scale).round() / scale;
        if rounded.is_finite() {
            rounded.clamp(self.min, self.max)
        } else {
            clean
        }
    }

    fn format(&self, value: f32) -> String {
        let clean = if value.is_finite() { value } else { self.min };
        match self.timecode {
            Some(fps) => format_timecode(fps.frames_to_us(clean.max(0.0) as u64), fps),
            None => format!("{clean:.*}", self.decimals),
        }
    }

    pub fn parse(&self, text: &str) -> Option<f32> {
        if let Some(fps) = self.timecode {
            let time_us = parse_timecode(text, fps)?;
            return Some(self.settle(fps.us_to_frame_index(time_us) as f32));
        }
        let number: String = text
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
            .collect();
        number
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .map(|value| self.settle(value))
    }
}

#[derive(Debug, Clone, Copy)]
struct ScrubGesture {
    start: f32,
    raw: f32,
    last_x: f32,
    travel: f32,
}

impl ScrubGesture {
    fn begin(value: f32, x: f32) -> Self {
        Self {
            start: value,
            raw: value,
            last_x: x,
            travel: 0.0,
        }
    }

    fn is_drag(&self) -> bool {
        self.travel >= DRAG_THRESHOLD_PX
    }

    fn advance(&mut self, x: f32, modifiers: Modifiers, range: &ValueRange) -> Option<f32> {
        if !x.is_finite() || !self.last_x.is_finite() {
            return None;
        }
        let delta = x - self.last_x;
        self.last_x = x;
        self.travel += delta.abs();
        let rate = if modifiers.shift {
            10.0
        } else if modifiers.alt {
            0.1
        } else {
            1.0
        };
        let base = if self.raw.is_finite() {
            self.raw
        } else {
            range.min
        };
        let next = base + delta * range.step * rate;
        self.raw = if next.is_finite() {
            next.clamp(range.min, range.max)
        } else {
            range.min
        };
        self.is_drag().then(|| range.settle(self.raw))
    }
}

struct Editor {
    input: Entity<InputState>,
    opened_at: Instant,
    return_focus: Option<FocusHandle>,
    _events: Subscription,
}

#[derive(Default)]
struct HotTextState {
    gesture: Option<ScrubGesture>,
    editor: Option<Editor>,
}

type OnChange = Rc<dyn Fn(f32, ScrubPhase, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct HotText {
    id: ElementId,
    value: f32,
    range: ValueRange,
    default: f32,
    prefix: &'static str,
    suffix: &'static str,
    text_px: f32,
    on_change: OnChange,
}

impl HotText {
    pub fn new(
        id: impl Into<ElementId>,
        value: f32,
        (min, max): (f32, f32),
        on_change: impl Fn(f32, ScrubPhase, &mut Window, &mut App) + 'static,
    ) -> Self {
        let min = if min.is_finite() { min } else { 0.0 };
        let max = if max.is_finite() { max.max(min) } else { min };
        let range = ValueRange {
            min,
            max,
            step: 1.0,
            decimals: 1,
            timecode: None,
        };
        Self {
            id: id.into(),
            value: if value.is_finite() { value } else { min },
            range,
            default: 0.0f32.clamp(min, max),
            prefix: "",
            suffix: "",
            text_px: 11.0,
            on_change: Rc::new(on_change),
        }
    }

    pub fn timecode(
        id: impl Into<ElementId>,
        time_us: TimeUs,
        fps: Rational,
        on_change: impl Fn(TimeUs, ScrubPhase, &mut Window, &mut App) + 'static,
    ) -> Self {
        let frame = fps.us_to_frame_index(time_us) as f32;
        let mut field = Self::new(
            id,
            frame,
            (0.0, MAX_FRAME),
            move |frame, phase, window, cx| {
                on_change(fps.frames_to_us(frame.max(0.0) as u64), phase, window, cx);
            },
        )
        .decimals(0)
        .default_value(frame);
        field.range.timecode = Some(fps);
        field
    }

    pub fn default_value(mut self, default: f32) -> Self {
        self.default = self.range.settle(default);
        self
    }

    pub fn step(mut self, step: f32) -> Self {
        self.range.step = step;
        self
    }

    pub fn decimals(mut self, decimals: usize) -> Self {
        self.range.decimals = decimals;
        self
    }

    pub fn suffix(mut self, suffix: &'static str) -> Self {
        self.suffix = suffix;
        self
    }

    pub fn prefix(mut self, prefix: &'static str) -> Self {
        self.prefix = prefix;
        self
    }

    pub fn text_px(mut self, text_px: f32) -> Self {
        self.text_px = text_px;
        self
    }
}

#[derive(Clone)]
struct Binding {
    state: Entity<HotTextState>,
    range: ValueRange,
    on_change: OnChange,
}

impl Binding {
    fn open_editor(&self, value: f32, window: &mut Window, cx: &mut App) {
        let text = self.range.format(value);
        let return_focus = window.focused(cx);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let binding = self.clone();
        let events = window.subscribe(&input, cx, move |_, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                binding.close_editor(true, matches!(event, InputEvent::Blur), window, cx);
            }
        });
        self.state.update(cx, |state, cx| {
            state.editor = Some(Editor {
                input,
                opened_at: Instant::now(),
                return_focus,
                _events: events,
            });
            cx.notify();
        });
    }

    fn close_editor(
        &self,
        keeps_value: bool,
        has_lost_focus: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(editor) = self.state.update(cx, |state, cx| {
            cx.notify();
            state.editor.take()
        }) else {
            return;
        };
        if !has_lost_focus && let Some(handle) = &editor.return_focus {
            handle.focus(window, cx);
        }
        let typed = editor.input.read(cx).value();
        if keeps_value && let Some(value) = self.range.parse(&typed) {
            (self.on_change)(value, ScrubPhase::Commit, window, cx);
        }
    }

    fn drag_to(&self, x: f32, modifiers: Modifiers, window: &mut Window, cx: &mut App) {
        let next = self.state.update(cx, |state, _| {
            state.gesture.as_mut()?.advance(x, modifiers, &self.range)
        });
        if let Some(value) = next {
            (self.on_change)(value, ScrubPhase::Preview, window, cx);
        }
    }

    fn release(&self, default: f32, modifiers: Modifiers, window: &mut Window, cx: &mut App) {
        let Some(gesture) = self.state.update(cx, |state, cx| {
            cx.notify();
            state.gesture.take()
        }) else {
            return;
        };
        if gesture.is_drag() {
            (self.on_change)(
                self.range.settle(gesture.raw),
                ScrubPhase::Commit,
                window,
                cx,
            );
        } else if modifiers.alt {
            (self.on_change)(default, ScrubPhase::Commit, window, cx);
        } else {
            self.open_editor(gesture.start, window, cx);
        }
    }
}

impl RenderOnce for HotText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| HotTextState::default());
        let binding = Binding {
            state: state.clone(),
            range: self.range,
            on_change: Rc::clone(&self.on_change),
        };
        let default = self.default;
        let value = self.value;
        let editing = state
            .read(cx)
            .editor
            .as_ref()
            .map(|editor| (editor.input.clone(), editor.opened_at));

        if let Some((input, opened_at)) = editing {
            let cancel = binding.clone();
            let reset = binding.clone();
            return div()
                .id(self.id)
                .test_support()
                .w(px(if self.range.timecode.is_some() {
                    self.text_px * 7.5
                } else {
                    self.text_px * 4.0 + 10.0
                }))
                .on_action(move |_: &DismissOverlay, window, cx| {
                    cancel.close_editor(false, false, window, cx);
                })
                .capture_any_mouse_down(move |event: &MouseDownEvent, window, cx| {
                    if event.click_count >= 2 && opened_at.elapsed() < DOUBLE_CLICK {
                        reset.close_editor(false, false, window, cx);
                        (reset.on_change)(default, ScrubPhase::Commit, window, cx);
                        cx.stop_propagation();
                    }
                })
                .child(editing_input(&input, self.text_px))
                .into_any_element();
        }

        let is_dragging = state.read(cx).gesture.is_some();
        let label: SharedString =
            format!("{}{}{}", self.prefix, self.range.format(value), self.suffix).into();
        let press = binding.clone();
        div()
            .id(self.id)
            .test_support()
            .relative()
            .flex_none()
            .text_size(px(self.text_px))
            .font_features(tabular())
            .text_color(THEME.accent_blue)
            .aria_label(label.clone())
            .aria_numeric_value(f64::from(value))
            .hover(|style| style.underline())
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                if event.click_count >= 2 {
                    press.state.update(cx, |state, _| state.gesture = None);
                    (press.on_change)(default, ScrubPhase::Commit, window, cx);
                    return;
                }
                press.state.update(cx, |state, cx| {
                    state.gesture = Some(ScrubGesture::begin(value, f32::from(event.position.x)));
                    cx.notify();
                });
            })
            .child(label)
            .child(
                canvas(
                    move |bounds, window, _| {
                        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                        if is_dragging {
                            window.capture_pointer(hitbox.id);
                        }
                        hitbox
                    },
                    move |_, hitbox, window, _| {
                        window.set_cursor_style(CursorStyle::ResizeLeftRight, &hitbox);
                        let drag = binding.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase.bubble() && drag.state.read(cx).gesture.is_some() {
                                drag.drag_to(
                                    f32::from(event.position.x),
                                    event.modifiers,
                                    window,
                                    cx,
                                );
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase.capture()
                                && event.button == MouseButton::Left
                                && binding.state.read(cx).gesture.is_some()
                            {
                                window.release_pointer();
                                binding.release(default, event.modifiers, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEGREES: ValueRange = ValueRange {
        min: 0.0,
        max: 720.0,
        step: 1.0,
        decimals: 1,
        timecode: None,
    };

    #[test]
    fn modifiers_change_the_scrub_rate_without_jumping() {
        let mut gesture = ScrubGesture::begin(180.0, 100.0);
        assert_eq!(gesture.advance(102.0, Modifiers::default(), &DEGREES), None);
        assert_eq!(
            gesture.advance(110.0, Modifiers::default(), &DEGREES),
            Some(190.0)
        );
        assert_eq!(
            gesture.advance(112.0, Modifiers::shift(), &DEGREES),
            Some(210.0)
        );
        assert_eq!(
            gesture.advance(115.0, Modifiers::alt(), &DEGREES),
            Some(210.3)
        );
        assert_eq!(
            gesture.advance(9_000.0, Modifiers::shift(), &DEGREES),
            Some(720.0)
        );
        assert_eq!(
            gesture.advance(8_990.0, Modifiers::default(), &DEGREES),
            Some(710.0)
        );
    }

    #[test]
    fn typed_values_are_clamped_and_units_ignored() {
        assert_eq!(DEGREES.parse(" 270.04° "), Some(270.0));
        assert_eq!(DEGREES.parse("9000"), Some(720.0));
        assert_eq!(
            DEGREES.parse("99999999999999999999999999999999999999"),
            Some(720.0)
        );
        assert_eq!(DEGREES.parse("-5"), Some(0.0));
        assert_eq!(DEGREES.parse("abc"), None);
        assert_eq!(DEGREES.parse(""), None);
        let frames = ValueRange {
            max: MAX_FRAME,
            decimals: 0,
            timecode: Some(Rational::FPS_60),
            ..DEGREES
        };
        assert_eq!(frames.format(5_476.0), "00:01:31:16");
        assert_eq!(frames.parse("1:31:16"), Some(5_476.0));
        assert_eq!(DEGREES.settle(f32::NAN), 0.0);
        assert_eq!(DEGREES.format(f32::NAN), "0.0");
        assert_eq!(frames.format(f32::NAN), "00:00:00:00");
        let mut g = ScrubGesture::begin(180.0, 100.0);
        assert_eq!(g.advance(f32::NAN, Modifiers::default(), &DEGREES), None);

        let inverted = HotText::new("inv", f32::NAN, (10.0, 2.0), |_, _, _, _| {})
            .default_value(f32::INFINITY);
        assert_eq!(inverted.range.min, 10.0);
        assert_eq!(inverted.range.max, 10.0);
        assert_eq!(inverted.default, 10.0);
    }
}
