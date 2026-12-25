use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::{
    App, BorderStyle, Bounds, Corners, Edges, Font, FontWeight, Hsla, IntoElement, PathBuilder,
    Pixels, Rgba, SharedString, Styled as _, TextAlign, TextRun, Window, canvas, fill, point, px,
    quad, size,
};

use crate::theme::{faded, tabular, ui_font_fallbacks};

pub fn measure(area: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, (), _, _| area.set(bounds))
        .absolute()
        .inset_0()
}

pub fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Bounds<Pixels> {
    Bounds::new(
        point(px(x0), px(y0)),
        size(px((x1 - x0).max(0.0)), px((y1 - y0).max(0.0))),
    )
}

pub fn block(x0: f32, y0: f32, x1: f32, y1: f32, color: Rgba, window: &mut Window) {
    if x1 > x0 && y1 > y0 {
        window.paint_quad(fill(rect(x0, y0, x1, y1), color));
    }
}

pub fn frame(bounds: Bounds<Pixels>, fill: Rgba, border: Rgba, radius: f32, window: &mut Window) {
    window.paint_quad(quad(
        bounds,
        Corners::all(px(radius)),
        fill,
        Edges::all(px(1.0)),
        border,
        BorderStyle::Solid,
    ));
}

pub fn polygon(points: &[(f32, f32)], color: Rgba, window: &mut Window) {
    let mut path = PathBuilder::fill();
    let Some(((x, y), rest)) = points.split_first() else {
        return;
    };
    path.move_to(point(px(*x), px(*y)));
    for (x, y) in rest {
        path.line_to(point(px(*x), px(*y)));
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub fn line(points: &[(f32, f32)], width: f32, color: Rgba, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(width));
    let Some(((x, y), rest)) = points.split_first() else {
        return;
    };
    path.move_to(point(px(*x), px(*y)));
    for (x, y) in rest {
        path.line_to(point(px(*x), px(*y)));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub fn diamond(x: f32, y: f32, half: f32, color: Rgba, window: &mut Window) {
    polygon(
        &[(x, y - half), (x + half, y), (x, y + half), (x - half, y)],
        color,
        window,
    );
}

pub fn diagonal_hatch(
    bounds: (f32, f32, f32, f32),
    spacing: f32,
    stripe_width: f32,
    offset: f32,
    color: Rgba,
    window: &mut Window,
) {
    let (x0, y0, x1, y1) = bounds;
    if !x0.is_finite()
        || !y0.is_finite()
        || !x1.is_finite()
        || !y1.is_finite()
        || !spacing.is_finite()
        || !stripe_width.is_finite()
        || !offset.is_finite()
        || x1 <= x0
        || y1 <= y0
        || spacing <= 0.5
        || stripe_width <= 0.0
    {
        return;
    }
    let c_start = (((x0 + y0 - stripe_width - offset) / spacing).floor() * spacing) + offset;
    let c_end = x1 + y1;
    let mut path = PathBuilder::fill();
    let mut c = c_start;
    for _ in 0..4096 {
        if c >= c_end {
            break;
        }
        let x_bot = c - y1;
        let x_top = c - y0;
        path.move_to(point(px(x_bot), px(y1)));
        path.line_to(point(px(x_bot + stripe_width), px(y1)));
        path.line_to(point(px(x_top + stripe_width), px(y0)));
        path.line_to(point(px(x_top), px(y0)));
        path.close();
        c += spacing;
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

pub fn spinner(size_px: f32, color: Rgba, started_at: Instant) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let cx = f32::from(bounds.center().x);
            let cy = f32::from(bounds.center().y);
            let r = (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.5 - 1.5)
                .max(2.0);
            let stroke = (size_px * 0.12).clamp(1.6, 2.6);
            const SEGMENTS: usize = 24;
            let mut ring = [(0.0f32, 0.0f32); SEGMENTS + 1];
            for (i, slot) in ring.iter_mut().enumerate() {
                let a = TAU * (i as f32 / SEGMENTS as f32);
                *slot = (cx + a.cos() * r, cy + a.sin() * r);
            }
            line(&ring, stroke, faded(color, 0.22), window);
            let angle0 = started_at.elapsed().as_secs_f32() * TAU * 1.35;
            const ARC_STEPS: usize = 16;
            let span = TAU * 0.68;
            let mut arc = [(0.0f32, 0.0f32); ARC_STEPS + 1];
            for (i, slot) in arc.iter_mut().enumerate() {
                let a = angle0 + span * (i as f32 / ARC_STEPS as f32);
                *slot = (cx + a.cos() * r, cy + a.sin() * r);
            }
            line(&arc, stroke, color, window);
        },
    )
    .flex_none()
    .size(px(size_px))
}

pub struct Label {
    text: SharedString,
    x: f32,
    y: f32,
    size: f32,
    color: Rgba,
    weight: FontWeight,
}

pub fn label(text: impl Into<SharedString>, x: f32, y: f32, size: f32, color: Rgba) -> Label {
    Label {
        text: text.into(),
        x,
        y,
        size,
        color,
        weight: FontWeight::NORMAL,
    }
}

impl Label {
    pub fn semibold(mut self) -> Self {
        self.weight = FontWeight::SEMIBOLD;
        self
    }

    fn shape(&self, window: &Window) -> gpui_kit::ShapedLine {
        let style = window.text_style();
        let run = TextRun {
            len: self.text.len(),
            font: Font {
                features: tabular(),
                fallbacks: Some(ui_font_fallbacks()),
                weight: self.weight,
                ..style.font()
            },
            color: Hsla::from(self.color),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(self.text.clone(), px(self.size), &[run], None)
    }

    pub fn width(&self, window: &Window) -> f32 {
        f32::from(self.shape(window).width)
    }

    pub fn paint(self, window: &mut Window, cx: &mut App) {
        if self.text.is_empty() {
            return;
        }
        let shaped = self.shape(window);
        self.paint_shaped(shaped, self.x, window, cx);
    }

    pub fn paint_if_fits(self, max_right: f32, window: &mut Window, cx: &mut App) {
        if self.text.is_empty() {
            return;
        }
        let shaped = self.shape(window);
        if self.x + f32::from(shaped.width) <= max_right {
            self.paint_shaped(shaped, self.x, window, cx);
        }
    }

    pub fn paint_right_aligned(self, right: f32, window: &mut Window, cx: &mut App) {
        if self.text.is_empty() {
            return;
        }
        let shaped = self.shape(window);
        let x = right - f32::from(shaped.width);
        self.paint_shaped(shaped, x, window, cx);
    }

    pub fn paint_badge(
        self,
        box_y: f32,
        box_height: f32,
        fill_color: Rgba,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.text.is_empty() {
            return;
        }
        let shaped = self.shape(window);
        let pad_x = 4.0;
        let width = f32::from(shaped.width) + pad_x * 2.0;
        let box_left = self.x - pad_x;
        frame(
            rect(box_left, box_y, box_left + width, box_y + box_height),
            fill_color,
            fill_color,
            2.0,
            window,
        );
        self.paint_shaped(shaped, self.x, window, cx);
    }

    fn paint_shaped(
        &self,
        shaped: gpui_kit::ShapedLine,
        x: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let _ = shaped.paint(
            point(px(x), px(self.y)),
            px(self.size + 3.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    pub fn paint_fitted(mut self, max_width: f32, window: &mut Window, cx: &mut App) {
        if !max_width.is_finite() || max_width < self.size || self.text.is_empty() {
            return;
        }
        let shaped = self.shape(window);
        let width = f32::from(shaped.width);
        if width <= max_width {
            self.paint_shaped(shaped, self.x, window, cx);
            return;
        }
        let orig = self.text.clone();
        let count = orig.chars().count();
        let mut keep = (((max_width / width) * count as f32) as usize).min(count);
        for _ in 0..8 {
            if keep < 3 {
                return;
            }
            let cut: String = orig.chars().take(keep - 1).collect();
            self.text = format!("{}…", cut.trim_end()).into();
            let candidate = self.shape(window);
            let cand_w = f32::from(candidate.width);
            if cand_w <= max_width {
                self.paint_shaped(candidate, self.x, window, cx);
                return;
            }
            let scaled = (((max_width / cand_w) * (keep as f32)) as usize).min(keep - 1);
            keep = scaled;
        }
    }
}
