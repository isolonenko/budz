//! Message search: a panel beside the chat listing matches from this space or
//! all spaces; clicking one opens its room scrolled to the message.
//! A child module of `workspace`.

use std::time::Duration;

use budz_core::{ChatMessage, SpaceId, Ulid, service::Command};
use gpui::{AnyElement, Context, Focusable, FontWeight, Window, div, prelude::*};

use super::{Workspace, format_time};
use crate::{
    components::{AvatarOpts, IconState, avatar, icon, icon_button, segment, segmented},
    input::TextInput,
    theme::{Theme, px},
};

#[derive(Default)]
pub(super) struct SearchState {
    pub(super) open: bool,
    pub(super) all_spaces: bool,
    pub(super) results: Vec<(SpaceId, ChatMessage)>,
    pub(super) searched: String,
    /// Message to flash after a jump.
    pub(super) highlight: Option<Ulid>,
}

impl Workspace {
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = true;
        window.focus(&self.search_input.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn close_search(&mut self, cx: &mut Context<Self>) {
        self.search.open = false;
        cx.notify();
    }

    pub(super) fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).text().trim().to_owned();
        if query.chars().count() < 2 {
            self.search.results.clear();
            self.search.searched.clear();
            cx.notify();
            return;
        }
        let space = if self.search.all_spaces {
            None
        } else {
            self.active_space
        };
        self.svc.send(Command::Search { space, query });
    }

    pub(super) fn on_search_results(
        &mut self,
        query: String,
        results: Vec<(SpaceId, ChatMessage)>,
        cx: &mut Context<Self>,
    ) {
        // Ignore answers to queries the user has since changed.
        if self.search_input.read(cx).text().trim() == query {
            self.search.results = results;
            self.search.searched = query;
            cx.notify();
        }
    }

    fn jump_to(
        &mut self,
        space: SpaceId,
        room: String,
        id: Ulid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_space != Some(space) {
            self.select_space(space, window, cx);
        }
        if self.active_room.as_deref() != Some(room.as_str()) {
            self.select_room(room.clone(), window, cx);
        }
        self.svc.send(Command::Jump { space, room, id });
    }

    pub(super) fn on_jump(
        &mut self,
        space: SpaceId,
        room: String,
        id: Ulid,
        cx: &mut Context<Self>,
    ) {
        if self.active_space != Some(space) || self.active_room.as_deref() != Some(room.as_str()) {
            return;
        }
        if let Some(ix) = self.messages.iter().position(|m| m.id == id) {
            self.list.scroll_to_reveal_item(ix);
            self.search.highlight = Some(id);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.search.highlight == Some(id) {
                        this.search.highlight = None;
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        }
    }

    pub(super) fn render_search(
        &self,
        t: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scope = segmented(t)
            .child(
                segment(t, "search-here", "This space", !self.search.all_spaces).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.search.all_spaces = false;
                        this.run_search(cx);
                    }),
                ),
            )
            .child(
                segment(t, "search-all", "All spaces", self.search.all_spaces).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.search.all_spaces = true;
                        this.run_search(cx);
                    }),
                ),
            );
        let mut list = div()
            .id("search-results")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(8.));
        if self.search.results.is_empty() {
            list = list.child(div().p(px(8.)).text_size(px(12.)).text_color(t.text3).child(
                if self.search.searched.is_empty() {
                    "Type at least 2 characters. Search runs on this device over messages you've received."
                        .to_owned()
                } else {
                    format!("No messages match \"{}\"", self.search.searched)
                },
            ));
        }
        for (i, (space_id, m)) in self.search.results.iter().enumerate() {
            let space = self.space(*space_id);
            let (name, hue) = self.author(space, m.author, m.author_name.as_deref(), m.author_hue);
            let room = space
                .and_then(|s| s.rooms.iter().find(|r| r.id == m.room))
                .map(|r| r.name.clone())
                .unwrap_or_default();
            let where_ = match (self.search.all_spaces, space) {
                (true, Some(s)) => format!("#{room} · {}", self.space_label(s)),
                _ => format!("#{room}"),
            };
            let (sid, rid, mid) = (*space_id, m.room.clone(), m.id);
            let hover = t.bg_hover;
            list = list.child(
                div()
                    .id(("search-hit", i))
                    .p(px(8.))
                    .flex()
                    .gap(px(10.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(avatar(t, &name, AvatarOpts::new(28., hue, t.bg1)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(t.text3)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(format!(
                                                "{where_} · {}",
                                                format_time(m.id.timestamp_ms())
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.text2)
                                    .line_clamp(3)
                                    .child(m.text.clone()),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.jump_to(sid, rid.clone(), mid, w, cx)
                    })),
            );
        }
        div()
            .id("search-panel")
            .w(px(self.members_w.max(300.)))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(t.bg1)
            .border_l_1()
            .border_color(t.border)
            .child(
                div()
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("search", 14., t.text3))
                            .child(
                                crate::onboarding::field(t, &self.search_input, window, cx, false)
                                    .flex_1()
                                    .bg(t.bg2),
                            )
                            .child(
                                icon_button(t, "close-search", "x", 28., IconState::Normal)
                                    .on_click(cx.listener(|this, _, _, cx| this.close_search(cx))),
                            ),
                    )
                    .child(div().flex().child(scope)),
            )
            .child(list)
            .into_any_element()
    }
}

pub(super) fn new_input(cx: &mut gpui::App) -> gpui::Entity<TextInput> {
    cx.new(|cx| TextInput::new("Search messages", cx))
}
