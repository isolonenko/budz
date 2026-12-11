//! Small stateless building blocks from design/SPEC.md §4.

use std::time::Duration;

use crate::theme::px;
use gpui::{
    Animation, AnimationExt, AnyElement, Div, ElementId, Rgba, SharedString, Stateful, Svg,
    Transformation, div, img, percentage, prelude::*, svg,
};

use crate::theme::{self, Theme};

pub const LOGO: &str = "logo/gamebudz-icon-pair.svg";

pub fn icon(name: &str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// `loader-circle`, rotating once per second.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: Rgba) -> AnyElement {
    icon("loader-circle", size, color)
        .with_animation(
            id,
            Animation::new(Duration::from_secs(1)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        )
        .into_any_element()
}

pub fn logo(size: f32) -> impl IntoElement {
    img(LOGO).size(px(size)).flex_none()
}

/// TEXT / VOICE / ONLINE — n.
pub fn section_label(t: &Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(t.text3)
        .child(text.into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Online,
    #[allow(dead_code)] // members' idle state arrives with presence (M2)
    Idle,
    Offline,
}

pub struct AvatarOpts {
    pub size: f32,
    pub hue: u16,
    pub speaking: bool,
    pub status: Option<Status>,
    pub dim: bool,
    /// Ring color around badges; the background the avatar sits on.
    pub surface: Rgba,
    pub pattern: bool,
}

impl AvatarOpts {
    pub fn new(size: f32, hue: u16, surface: Rgba) -> Self {
        Self {
            size,
            hue,
            speaking: false,
            status: None,
            dim: false,
            surface,
            pattern: false,
        }
    }
}

pub fn initials(name: &str) -> String {
    let out: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    if out.is_empty() { "?".into() } else { out }
}

/// Rounded-square avatar with initials or a mirrored 4×4 pattern (SPEC §4.15).
pub fn avatar(t: &Theme, label: &str, o: AvatarOpts) -> Div {
    let s = o.size;
    let radius = (s * 0.28).round();
    let mut face = div()
        .size(px(s))
        .rounded(px(radius))
        .bg(theme::avatar_bg(o.hue))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden();
    if o.pattern {
        let mut seed: u32 = 7;
        for ch in label.chars() {
            seed = seed.wrapping_mul(31).wrapping_add(ch as u32);
        }
        let cell = s * 0.64 / 4.;
        let on = theme::pattern_on(o.hue);
        let mut grid = div().flex().flex_col();
        for r in 0..4 {
            let mut row = div().flex();
            for c in 0..4 {
                let cc = if c < 2 { c } else { 3 - c };
                let lit = (seed >> (r * 2 + cc)) & 1 == 1;
                row = row.child(div().size(px(cell)).when(lit, |d| d.bg(on)));
            }
            grid = grid.child(row);
        }
        face = face.child(grid);
    } else {
        face = face
            .text_size(px((s * 0.4).round()))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .line_height(px((s * 0.4).round()))
            .text_color(theme::avatar_fg(o.hue))
            .child(initials(label));
    }

    // Speaking ring: 2px accent outline at 2px offset; space is always reserved.
    let ring = div()
        .p(px(2.))
        .rounded(px(radius + 4.))
        .border_2()
        .border_color(if o.speaking {
            t.accent
        } else {
            gpui::transparent_black().into()
        })
        .child(face);

    let mut wrap = div().relative().flex_none().m(px(-4.)).child(ring);
    if o.dim {
        wrap = wrap.opacity(0.45);
    }
    if let Some(status) = o.status {
        let ss = (s * 0.32).round().max(8.);
        let off = (ss * 0.25).round() - 4.;
        let dot = div()
            .absolute()
            .right(px(-off))
            .bottom(px(-off))
            .size(px(ss + 4.))
            .rounded_full()
            .border_2()
            .border_color(o.surface)
            .child(match status {
                Status::Online => div().size_full().rounded_full().bg(t.ok),
                Status::Idle => div()
                    .size_full()
                    .rounded_full()
                    .bg(t.bg1)
                    .border_2()
                    .border_color(t.accent),
                Status::Offline => div()
                    .size_full()
                    .rounded_full()
                    .bg(t.bg1)
                    .border_2()
                    .border_color(t.text3),
            });
        wrap = wrap.child(dot);
    }
    wrap
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Primary,
    Secondary,
    Outline,
    Ghost,
    Disabled,
}

/// Text button (SPEC §4.16). `tall` = 36px (modal/onboarding), else 32px.
pub fn button(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon_name: Option<&str>,
    variant: Variant,
    tall: bool,
) -> Stateful<Div> {
    let (bg, fg, border, hover): (Rgba, Rgba, Option<Rgba>, Option<Rgba>) = match variant {
        Variant::Primary => (t.accent, t.accent_fg, None, Some(t.accent_hover)),
        Variant::Secondary => (t.bg3, t.text, Some(t.border_strong), Some(t.bg_hover)),
        Variant::Outline => (transparent(), t.text, Some(t.border), Some(t.bg_hover)),
        Variant::Ghost => (transparent(), t.text2, None, Some(t.bg_hover)),
        Variant::Disabled => (t.bg3, t.text3, None, None),
    };
    let weight = match variant {
        Variant::Outline => gpui::FontWeight::NORMAL,
        Variant::Ghost => gpui::FontWeight::MEDIUM,
        _ => gpui::FontWeight::SEMIBOLD,
    };
    let mut b = div()
        .id(id)
        .h(px(if tall { 36. } else { 32. }))
        .px(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(6.))
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.))
        .font_weight(weight)
        .when_some(border, |d, c| d.border_1().border_color(c))
        .when_some(icon_name, |d, i| d.child(icon(i, 15., fg)))
        .child(label.into());
    if let Some(h) = hover {
        let text_hover = t.text;
        b = b.cursor_pointer().hover(move |s| {
            let s = s.bg(h);
            if variant == Variant::Ghost {
                s.text_color(text_hover)
            } else {
                s
            }
        });
    }
    b
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconState {
    Normal,
    Toggled,
    Danger,
}

/// Square icon button (28 default, 30 in headers/composer).
pub fn icon_button(
    t: &Theme,
    id: impl Into<ElementId>,
    icon_name: &str,
    size: f32,
    state: IconState,
) -> Stateful<Div> {
    let (bg, fg) = match state {
        IconState::Normal => (transparent(), t.text2),
        IconState::Toggled => (t.bg_active, t.text),
        IconState::Danger => (t.danger_soft, t.danger_text),
    };
    let hover = t.bg_hover;
    div()
        .id(id)
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(bg)
        .cursor_pointer()
        .when(state == IconState::Normal, |d| {
            d.hover(move |s| s.bg(hover))
        })
        .child(icon(icon_name, 16., fg))
}

/// 34×20 toggle switch (Audio settings, M3).
#[allow(dead_code)]
pub fn toggle(t: &Theme, id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(34.))
        .h(px(20.))
        .flex_none()
        .rounded(px(10.))
        .bg(if on { t.accent } else { t.bg_active })
        .relative()
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if on { 16. } else { 2. }))
                .size(px(16.))
                .rounded_full()
                .bg(if on { t.accent_fg } else { t.text2 }),
        )
}

/// Segmented control container; add items with [`segment`].
pub fn segmented(t: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .border_1()
        .border_color(t.border)
        .rounded(px(7.))
        .bg(t.bg0)
}

pub fn segment(t: &Theme, id: impl Into<ElementId>, label: &str, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .cursor_pointer()
        .when(selected, |d| d.bg(t.bg_active).text_color(t.text))
        .when(!selected, |d| d.text_color(t.text3))
        .child(label.to_owned())
}

/// Volume slider, 0–200% in 10% steps (SPEC §4.17). Click or drag; 100% is marked.
/// `surface` is the background the knob's ring blends into.
pub fn volume_slider(
    t: &Theme,
    id: &str,
    pct: u16,
    surface: Rgba,
    on_set: impl Fn(u16, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Div {
    let on_set = std::rc::Rc::new(on_set);
    let steps = 20u16;
    let current = (pct.min(200) + 5) / 10;
    let mut row = div().h(px(16.)).flex().items_center();
    for i in 0..=steps {
        let value = i * 10;
        let (down, moved) = (on_set.clone(), on_set.clone());
        let filled = i <= current;
        row = row.child(
            div()
                .id(SharedString::from(format!("{id}-{i}")))
                .relative()
                .flex_1()
                .h(px(16.))
                .flex()
                .items_center()
                .cursor_pointer()
                .child(
                    div()
                        .w_full()
                        .h(px(4.))
                        .when(i == 0, |d| d.rounded_l(px(2.)))
                        .when(i == steps, |d| d.rounded_r(px(2.)))
                        .bg(if filled { t.accent } else { t.bg_active }),
                )
                .when(i == 10, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .left_1_2()
                            .w(px(1.))
                            .h(px(10.))
                            .bg(t.text3),
                    )
                })
                .when(i == current, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(1.))
                            .left_1_2()
                            .ml(px(-7.))
                            .size(px(14.))
                            .rounded_full()
                            .bg(t.text)
                            .border_2()
                            .border_color(surface),
                    )
                })
                .on_mouse_down(gpui::MouseButton::Left, move |_, w, cx| down(value, w, cx))
                .on_mouse_move(move |ev, w, cx| {
                    if ev.pressed_button == Some(gpui::MouseButton::Left) {
                        moved(value, w, cx);
                    }
                }),
        );
    }
    row
}

/// Minimize / maximize / close for platforms where we draw the title bar
/// (Windows always, Linux with client-side decorations). Each button is also a
/// native hit-test area, so Windows snap layouts and double-click work.
pub fn window_controls(t: &Theme) -> Div {
    let button =
        |id: &'static str, icon_name: &'static str, area: gpui::WindowControlArea, danger: bool| {
            let hover = if danger { t.danger } else { t.bg_hover };
            let fg = t.text2;
            div()
                .id(id)
                .w(px(46.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |s| s.bg(hover))
                .child(icon(icon_name, 14., fg))
                .on_click(move |_, window, _| match area {
                    gpui::WindowControlArea::Min => window.minimize_window(),
                    gpui::WindowControlArea::Max => window.zoom_window(),
                    gpui::WindowControlArea::Close => window.remove_window(),
                    gpui::WindowControlArea::Drag => {}
                })
        };
    div()
        .h_full()
        .flex()
        .flex_none()
        .child(button(
            "win-min",
            "minus",
            gpui::WindowControlArea::Min,
            false,
        ))
        .child(button(
            "win-max",
            "square",
            gpui::WindowControlArea::Max,
            false,
        ))
        .child(button(
            "win-close",
            "x",
            gpui::WindowControlArea::Close,
            true,
        ))
}

/// Whether this window needs our own window controls.
pub fn draws_window_controls(window: &gpui::Window) -> bool {
    cfg!(target_os = "windows")
        || (cfg!(target_os = "linux")
            && matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            ))
}

pub fn transparent() -> Rgba {
    Rgba {
        r: 0.,
        g: 0.,
        b: 0.,
        a: 0.,
    }
}

/// Short node id: first 4 and last 4 hex chars.
pub fn short_id(id: &budz_core::EndpointId) -> String {
    let s = id.to_string();
    if s.len() > 8 {
        format!("{}…{}", &s[..4], &s[s.len() - 4..])
    } else {
        s
    }
}
