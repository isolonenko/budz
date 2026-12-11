//! In-game overlay: a small always-on-top window listing who's in voice and
//! who's speaking. It's a separate, borderless window rather than injected
//! into the game (anti-cheat safe), so it shows over windowed and borderless
//! games but not exclusive fullscreen. A child module of `workspace`.

use std::time::Duration;

use gpui::{
    Bounds, Context, FontWeight, MouseButton, Render, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, div, point, prelude::*, size,
};

use super::Workspace;
use crate::{
    components::{AvatarOpts, avatar, icon},
    theme::{ActiveTheme, Theme, px},
};

#[derive(Clone, PartialEq)]
pub(super) struct OverlayRow {
    pub(super) name: String,
    pub(super) hue: u16,
    pub(super) speaking: bool,
    pub(super) muted: bool,
}

pub(super) struct VoiceOverlay {
    rows: Vec<OverlayRow>,
    room: String,
}

impl Render for VoiceOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: Theme = cx.theme().clone();
        let mut col = div()
            .size_full()
            .p(px(6.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .font_family("Instrument Sans")
            .text_size(px(13.))
            // Drag anywhere to move it.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                div()
                    .px(px(8.))
                    .py(px(3.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .bg(gpui::rgba(0x000000b0))
                    .text_size(px(11.))
                    .text_color(gpui::rgba(0xffffffb0))
                    .child(icon("volume-2", 11., gpui::rgba(0xffffffb0).into()))
                    .child(self.room.clone()),
            );
        for r in &self.rows {
            let mut o = AvatarOpts::new(22., r.hue, gpui::black().into());
            o.speaking = r.speaking;
            col = col.child(
                div()
                    .px(px(6.))
                    .py(px(3.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(if r.speaking {
                        gpui::rgba(0x000000d8)
                    } else {
                        gpui::rgba(0x00000090)
                    })
                    .when(r.speaking, |d| d.border_1().border_color(t.accent))
                    .child(avatar(&t, &r.name, o))
                    .child(
                        div()
                            .flex_1()
                            .text_ellipsis()
                            .font_weight(if r.speaking {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if r.speaking {
                                gpui::white()
                            } else {
                                gpui::rgba(0xffffffc0).into()
                            })
                            .child(r.name.clone()),
                    )
                    .when(r.muted, |d| d.child(icon("mic-off", 12., t.danger_text))),
            );
        }
        col
    }
}

fn overlay_height(rows: usize) -> f32 {
    32. + rows as f32 * 34.
}

impl Workspace {
    pub(super) fn toggle_overlay(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.overlay_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.notify();
            return;
        }
        if self.voice.is_none() {
            self.toast(
                super::ToastKind::Info,
                "Join a voice room to use the overlay",
                cx,
            );
            return;
        }
        let (rows, room) = self.overlay_rows();
        let scale = self.ui_scale;
        let bounds = Bounds::new(
            point(gpui::px(24.), gpui::px(80.)),
            size(
                gpui::px(230. * scale),
                gpui::px(overlay_height(rows.len()) * scale),
            ),
        );
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                focus: false,
                show: true,
                kind: WindowKind::PopUp,
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                window.set_rem_size(gpui::px(16. * scale));
                cx.new(|_| VoiceOverlay { rows, room })
            },
        );
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(handle) => {
                    this.overlay_window = Some(handle);
                    this.keep_overlay_fresh(cx);
                    cx.notify();
                }
                Err(e) => this.toast(
                    super::ToastKind::Err,
                    format!("Couldn't open the overlay: {e:#}"),
                    cx,
                ),
            });
        })
        .detach();
        cx.notify();
    }

    fn overlay_rows(&self) -> (Vec<OverlayRow>, String) {
        let Some((space_id, room_id)) = self.voice.clone() else {
            return (vec![], String::new());
        };
        let Some(space) = self.space(space_id) else {
            return (vec![], String::new());
        };
        let room = space
            .rooms
            .iter()
            .find(|r| r.id == room_id)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let rows = self
            .participants(space, &room_id)
            .into_iter()
            .map(|p| OverlayRow {
                name: p.name,
                hue: p.hue,
                speaking: p.speaking && !p.muted,
                muted: p.muted || p.deafened,
            })
            .collect();
        (rows, room)
    }

    /// Pushes voice state to the overlay window while it's open.
    fn keep_overlay_fresh(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let Ok(Some((handle, rows, room, scale))) = this.update(cx, |this, _| {
                    let handle = this.overlay_window?;
                    if this.voice.is_none() {
                        return None;
                    }
                    let (rows, room) = this.overlay_rows();
                    Some((handle, rows, room, this.ui_scale))
                }) else {
                    // Voice ended or overlay closed: make sure it's gone.
                    let _ = this.update(cx, |this, cx| {
                        if let Some(h) = this.overlay_window.take() {
                            let _ = h.update(cx, |_, window, _| window.remove_window());
                        }
                    });
                    break;
                };
                let alive = handle
                    .update(cx, |ov, window, cx| {
                        if ov.rows.len() != rows.len() {
                            window.resize(size(
                                gpui::px(230. * scale),
                                gpui::px(overlay_height(rows.len()) * scale),
                            ));
                        }
                        if ov.rows != rows || ov.room != room {
                            ov.rows = rows;
                            ov.room = room;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    let _ = this.update(cx, |this, _| this.overlay_window = None);
                    break;
                }
            }
        })
        .detach();
    }
}
