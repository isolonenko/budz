//! Main window: space rail | room sidebar | chat | members.

use std::collections::{HashMap, HashSet};

use budz_core::{
    ChatMessage, CoreEvent, EndpointId, Room, RoomKind, SpaceId,
    service::{Command, ServiceEvent, ServiceHandle, SpaceSnapshot},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, Focusable, ListAlignment, ListState, SharedString,
    Subscription, Window, div, list, prelude::*, px,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{
    input::{Submit, TextInput},
    theme,
};

struct SpaceState {
    id: SpaceId,
    name: String,
    rooms: Vec<Room>,
    online: HashSet<EndpointId>,
    names: HashMap<EndpointId, String>,
}

#[derive(Clone, PartialEq)]
enum Dialog {
    CreateSpace,
    JoinSpace,
    CreateRoom,
    Invite(String),
}

pub struct Workspace {
    svc: ServiceHandle,
    my_name: String,
    me: Option<EndpointId>,
    spaces: Vec<SpaceState>,
    active_space: Option<SpaceId>,
    active_room: Option<String>,
    messages: Vec<ChatMessage>,
    list: ListState,
    composer: Entity<TextInput>,
    dialog: Option<Dialog>,
    dialog_input: Entity<TextInput>,
    status: Option<(String, bool)>,
    _subs: Vec<Subscription>,
}

impl Workspace {
    pub fn new(
        svc: ServiceHandle,
        mut events: UnboundedReceiver<ServiceEvent>,
        my_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| TextInput::new("Message", cx));
        let dialog_input = cx.new(|cx| TextInput::new("", cx));
        let subs = vec![
            cx.subscribe_in(
                &composer,
                window,
                |this: &mut Self, input, _: &Submit, window, cx| {
                    let text = input.read(cx).text().trim().to_owned();
                    if let (false, Some(space), Some(room)) =
                        (text.is_empty(), this.active_space, this.active_room.clone())
                    {
                        this.svc.send(Command::SendChat { space, room, text });
                        input.update(cx, |i, cx| i.reset(window, cx));
                    }
                },
            ),
            cx.subscribe_in(
                &dialog_input,
                window,
                |this: &mut Self, _, _: &Submit, window, cx| {
                    this.confirm_dialog(window, cx);
                },
            ),
        ];

        // Pump service events into the entity. tokio's mpsc works on any executor.
        cx.spawn(async move |this, cx| {
            while let Some(ev) = events.recv().await {
                if this.update(cx, |this, cx| this.on_event(ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            svc,
            my_name,
            me: None,
            spaces: Vec::new(),
            active_space: None,
            active_room: None,
            messages: Vec::new(),
            list: ListState::new(0, ListAlignment::Bottom, px(400.)),
            composer,
            dialog: None,
            dialog_input,
            status: None,
            _subs: subs,
        }
    }

    fn space(&self, id: SpaceId) -> Option<&SpaceState> {
        self.spaces.iter().find(|s| s.id == id)
    }

    fn space_mut(&mut self, id: SpaceId) -> Option<&mut SpaceState> {
        self.spaces.iter_mut().find(|s| s.id == id)
    }

    fn add_space(&mut self, snap: SpaceSnapshot) {
        if self.space(snap.info.id).is_some() {
            return;
        }
        self.spaces.push(SpaceState {
            id: snap.info.id,
            name: snap.info.name,
            rooms: snap.rooms,
            online: HashSet::new(),
            names: HashMap::new(),
        });
    }

    fn select_space(&mut self, id: SpaceId, cx: &mut Context<Self>) {
        self.active_space = Some(id);
        self.active_room = None;
        self.messages.clear();
        self.list.reset(0);
        let first_text = self
            .space(id)
            .and_then(|s| s.rooms.iter().find(|r| r.kind == RoomKind::Text))
            .map(|r| r.id.clone());
        if let Some(room) = first_text {
            self.select_room(room, cx);
        }
        cx.notify();
    }

    fn select_room(&mut self, room: String, cx: &mut Context<Self>) {
        let Some(space) = self.active_space else {
            return;
        };
        self.active_room = Some(room.clone());
        self.messages.clear();
        self.list.reset(0);
        self.svc.send(Command::LoadHistory { space, room });
        cx.notify();
    }

    fn on_event(&mut self, ev: ServiceEvent, cx: &mut Context<Self>) {
        match ev {
            ServiceEvent::Ready { me, spaces } => {
                self.me = Some(me);
                for s in spaces {
                    self.add_space(s);
                }
                if let Some(first) = self.spaces.first().map(|s| s.id) {
                    self.select_space(first, cx);
                }
            }
            ServiceEvent::SpaceAdded(snap) => {
                let id = snap.info.id;
                self.add_space(snap);
                self.select_space(id, cx);
            }
            ServiceEvent::History {
                space,
                room,
                messages,
            } => {
                if self.active_space == Some(space) && self.active_room.as_ref() == Some(&room) {
                    self.messages = messages;
                    self.list.reset(self.messages.len());
                }
            }
            ServiceEvent::Ticket { ticket, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(ticket.clone()));
                self.dialog = Some(Dialog::Invite(ticket));
            }
            ServiceEvent::Core(ev) => self.on_core(ev, cx),
            ServiceEvent::Error(e) => self.status = Some((e, true)),
            ServiceEvent::Fatal(e) => self.status = Some((format!("core stopped: {e}"), true)),
        }
        cx.notify();
    }

    fn on_core(&mut self, ev: CoreEvent, cx: &mut Context<Self>) {
        match ev {
            CoreEvent::Message { space, message } => {
                if self.active_space == Some(space)
                    && self.active_room.as_ref() == Some(&message.room)
                {
                    // Sync can deliver older messages: keep ULID order.
                    let at = self.messages.partition_point(|m| m.id < message.id);
                    if self.messages.get(at).is_some_and(|m| m.id == message.id) {
                        return;
                    }
                    self.messages.insert(at, message);
                    self.list.splice(at..at, 1);
                }
            }
            CoreEvent::RoomCreated { space, room } => {
                let select = self.active_space == Some(space)
                    && self.active_room.is_none()
                    && room.kind == RoomKind::Text;
                if let Some(s) = self.space_mut(space)
                    && !s.rooms.iter().any(|r| r.id == room.id)
                {
                    s.rooms.push(room.clone());
                }
                if select {
                    self.select_room(room.id, cx);
                }
            }
            CoreEvent::SpaceRenamed { space, name } => {
                if let Some(s) = self.space_mut(space) {
                    s.name = name;
                }
            }
            CoreEvent::PeerUp { space, peer } => {
                if let Some(s) = self.space_mut(space) {
                    s.online.insert(peer);
                }
            }
            CoreEvent::PeerDown { space, peer } => {
                if let Some(s) = self.space_mut(space) {
                    s.online.remove(&peer);
                }
            }
            CoreEvent::PeerNamed { space, peer, name } => {
                if let Some(s) = self.space_mut(space) {
                    s.names.insert(peer, name);
                }
            }
            CoreEvent::Lagged { .. } => {}
            CoreEvent::Rejected { reason, .. } => tracing_log(&reason),
        }
    }

    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match dialog {
            Dialog::CreateSpace => "Space name",
            Dialog::JoinSpace => "Paste invite (budz1…)",
            Dialog::CreateRoom => "Room name",
            Dialog::Invite(_) => "",
        };
        self.dialog_input.update(cx, |i, cx| {
            *i = TextInput::new(placeholder, cx);
        });
        if !matches!(dialog, Dialog::Invite(_)) {
            window.focus(&self.dialog_input.focus_handle(cx), cx);
        }
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.dialog_input.read(cx).text().trim().to_owned();
        match self.dialog.clone() {
            Some(Dialog::CreateSpace) if !text.is_empty() => {
                self.svc.send(Command::CreateSpace { name: text });
            }
            Some(Dialog::JoinSpace) if !text.is_empty() => {
                self.svc.send(Command::JoinSpace { ticket: text });
            }
            Some(Dialog::CreateRoom) if !text.is_empty() => {
                if let Some(space) = self.active_space {
                    self.svc.send(Command::CreateRoom {
                        space,
                        name: text,
                        kind: RoomKind::Text,
                    });
                }
            }
            Some(Dialog::Invite(_)) => {}
            _ => return,
        }
        self.close_dialog(window, cx);
    }

    fn display_name(&self, space: Option<&SpaceState>, msg: &ChatMessage) -> String {
        if Some(msg.author) == self.me {
            return self.my_name.clone();
        }
        space
            .and_then(|s| s.names.get(&msg.author).cloned())
            .or_else(|| msg.author_name.clone())
            .unwrap_or_else(|| msg.author.fmt_short().to_string())
    }

    // ── rendering ────────────────────────────────────────────

    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tile = |id: SharedString, label: String, active: bool| {
            div()
                .id(id)
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(if active { 12. } else { 22. }))
                .bg(if active {
                    theme::ACCENT
                } else {
                    theme::BG_ACTIVE
                })
                .text_color(if active {
                    theme::ACCENT_TEXT
                } else {
                    theme::TEXT
                })
                .cursor_pointer()
                .hover(|s| s.rounded(px(12.)))
                .child(label)
        };
        div()
            .w(px(68.))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .pt(px(40.)) // clear the macOS traffic lights
            .pb(px(12.))
            .bg(theme::BG_RAIL)
            .children(self.spaces.iter().map(|s| {
                let id = s.id;
                tile(
                    format!("space-{}", s.id).into(),
                    initials(&s.name),
                    self.active_space == Some(s.id),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.select_space(id, cx)))
            }))
            .child(tile("create-space".into(), "+".into(), false).on_click(
                cx.listener(|this, _, w, cx| this.open_dialog(Dialog::CreateSpace, w, cx)),
            ))
            .child(
                tile("join-space".into(), "↵".into(), false).on_click(
                    cx.listener(|this, _, w, cx| this.open_dialog(Dialog::JoinSpace, w, cx)),
                ),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let space = self.active_space.and_then(|id| self.space(id));
        let section = |title: &'static str| {
            div()
                .px(px(12.))
                .pt(px(14.))
                .pb(px(4.))
                .text_size(px(11.))
                .text_color(theme::TEXT_MUTED)
                .child(title)
        };
        let room_row = |room: &Room, active: bool, cx: &mut Context<Self>| {
            let id = room.id.clone();
            let voice = room.kind == RoomKind::Voice;
            div()
                .id(SharedString::from(format!("room-{}", room.id)))
                .mx(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(5.))
                .flex()
                .gap(px(6.))
                .text_color(if active { theme::TEXT } else { theme::TEXT_DIM })
                .when(active, |d| d.bg(theme::BG_ACTIVE))
                .when(!voice, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(theme::BG_HOVER))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.select_room(id.clone(), cx);
                            w.focus(&this.composer.focus_handle(cx), cx);
                        }))
                })
                .child(
                    div()
                        .text_color(theme::TEXT_MUTED)
                        .child(if voice { "🔊" } else { "#" }),
                )
                .child(room.name.clone())
                .when(voice, |d| {
                    d.child(
                        div()
                            .ml_auto()
                            .text_size(px(11.))
                            .text_color(theme::TEXT_MUTED)
                            .child("soon"),
                    )
                })
        };

        let mut col = div()
            .w(px(232.))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::BG_SIDEBAR)
            .border_r_1()
            .border_color(theme::BORDER);

        let Some(space) = space else {
            return col.child(
                div()
                    .p(px(16.))
                    .text_color(theme::TEXT_DIM)
                    .child("Create a space with +, or join one with ↵."),
            );
        };

        col = col.child(
            div()
                .h(px(48.))
                .px(px(14.))
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme::BORDER)
                .child(div().text_size(px(15.)).child(if space.name.is_empty() {
                    "Syncing…".to_owned()
                } else {
                    space.name.clone()
                }))
                .child(
                    button("invite", "Invite", true).on_click(cx.listener(|this, _, _, _| {
                        if let Some(space) = this.active_space {
                            this.svc.send(Command::Ticket { space });
                        }
                    })),
                ),
        );

        let text_rooms: Vec<_> = space
            .rooms
            .iter()
            .filter(|r| r.kind == RoomKind::Text)
            .collect();
        let voice_rooms: Vec<_> = space
            .rooms
            .iter()
            .filter(|r| r.kind == RoomKind::Voice)
            .collect();
        let mut rooms = div()
            .id("rooms")
            .flex_1()
            .overflow_y_scroll()
            .child(section("TEXT ROOMS"));
        for r in text_rooms {
            let active = self.active_room.as_ref() == Some(&r.id);
            rooms = rooms.child(room_row(r, active, cx));
        }
        rooms = rooms.child(
            div()
                .id("add-room")
                .mx(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(5.))
                .text_color(theme::TEXT_MUTED)
                .cursor_pointer()
                .hover(|s| s.bg(theme::BG_HOVER))
                .child("+ Add room")
                .on_click(
                    cx.listener(|this, _, w, cx| this.open_dialog(Dialog::CreateRoom, w, cx)),
                ),
        );
        rooms = rooms.child(section("VOICE ROOMS"));
        for r in voice_rooms {
            rooms = rooms.child(room_row(r, false, cx));
        }

        col.child(rooms).child(
            div()
                .h(px(52.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(10.))
                .bg(theme::BG_RAIL)
                .child(avatar(self.me, &self.my_name, 30.))
                .child(
                    div().flex().flex_col().child(self.my_name.clone()).child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::TEXT_MUTED)
                            .child(
                                self.me
                                    .map(|m| m.fmt_short().to_string())
                                    .unwrap_or_default(),
                            ),
                    ),
                ),
        )
    }

    fn render_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let room_name = self
            .active_space
            .and_then(|id| self.space(id))
            .and_then(|s| {
                s.rooms
                    .iter()
                    .find(|r| Some(&r.id) == self.active_room.as_ref())
            })
            .map(|r| r.name.clone())
            .unwrap_or_default();

        div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::BG_MAIN)
            .child(
                div()
                    .h(px(48.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(theme::BORDER)
                    .child(div().text_color(theme::TEXT_MUTED).child("#"))
                    .child(room_name),
            )
            .child(
                list(
                    self.list.clone(),
                    cx.processor(|this, ix: usize, _window, _cx| this.render_message(ix)),
                )
                .flex_1()
                .px(px(16.)),
            )
            .children(self.status.clone().map(|(msg, is_err)| {
                div()
                    .id("status")
                    .mx(px(16.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .bg(theme::BG_INPUT)
                    .text_color(if is_err {
                        theme::ERROR
                    } else {
                        theme::TEXT_DIM
                    })
                    .cursor_pointer()
                    .child(msg)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.status = None;
                        cx.notify();
                    }))
            }))
            .child(
                div().p(px(16.)).child(
                    div()
                        .px(px(12.))
                        .py(px(10.))
                        .bg(theme::BG_INPUT)
                        .rounded(px(8.))
                        .child(self.composer.clone()),
                ),
            )
    }

    fn render_message(&self, ix: usize) -> AnyElement {
        let Some(msg) = self.messages.get(ix) else {
            return div().into_any_element();
        };
        let space = self.active_space.and_then(|id| self.space(id));
        // Group consecutive messages by the same author within 5 minutes.
        let grouped = ix > 0
            && self.messages.get(ix - 1).is_some_and(|prev| {
                prev.author == msg.author
                    && msg.id.timestamp_ms().saturating_sub(prev.id.timestamp_ms()) < 5 * 60 * 1000
            });
        let body = div().text_color(theme::TEXT).child(msg.text.clone());
        if grouped {
            return div().pl(px(46.)).py(px(1.)).child(body).into_any_element();
        }
        let name = self.display_name(space, msg);
        div()
            .pt(px(12.))
            .flex()
            .gap(px(10.))
            .child(avatar(Some(msg.author), &name, 36.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_color(theme::user_color(msg.author.as_bytes()))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::TEXT_MUTED)
                                    .child(format_time(msg.id.timestamp_ms())),
                            ),
                    )
                    .child(body),
            )
            .into_any_element()
    }

    fn render_members(&self) -> impl IntoElement {
        let mut col = div()
            .w(px(200.))
            .h_full()
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .bg(theme::BG_SIDEBAR)
            .border_l_1()
            .border_color(theme::BORDER);
        let Some(space) = self.active_space.and_then(|id| self.space(id)) else {
            return col;
        };
        col = col.child(
            div()
                .text_size(px(11.))
                .text_color(theme::TEXT_MUTED)
                .child(format!("ONLINE — {}", space.online.len() + 1)),
        );
        let row = |key: Option<EndpointId>, name: String| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div().relative().child(avatar(key, &name, 28.)).child(
                        div()
                            .absolute()
                            .right(px(-1.))
                            .bottom(px(-1.))
                            .size(px(10.))
                            .rounded(px(5.))
                            .bg(theme::ONLINE)
                            .border_2()
                            .border_color(theme::BG_SIDEBAR),
                    ),
                )
                .child(name)
        };
        col = col.child(row(self.me, self.my_name.clone()));
        let mut others: Vec<_> = space
            .online
            .iter()
            .map(|p| {
                (
                    *p,
                    space
                        .names
                        .get(p)
                        .cloned()
                        .unwrap_or_else(|| p.fmt_short().to_string()),
                )
            })
            .collect();
        others.sort_by(|a, b| a.1.cmp(&b.1));
        col.children(others.into_iter().map(|(p, n)| row(Some(p), n)))
    }

    fn render_dialog(&self, dialog: Dialog, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, hint, confirm) = match &dialog {
            Dialog::CreateSpace => (
                "Create a space",
                "Default rooms #general and 🔊lounge are added.",
                "Create",
            ),
            Dialog::JoinSpace => (
                "Join a space",
                "Paste the invite a friend sent you.",
                "Join",
            ),
            Dialog::CreateRoom => (
                "Add a text room",
                "Everyone in the space will see it.",
                "Add",
            ),
            Dialog::Invite(_) => (
                "Invite to space",
                "Copied to clipboard. Send it however you like.",
                "Done",
            ),
        };
        let content = match &dialog {
            Dialog::Invite(ticket) => div()
                .p(px(10.))
                .bg(theme::BG_INPUT)
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(theme::TEXT_DIM)
                .child(ticket.clone()),
            _ => div()
                .px(px(10.))
                .py(px(8.))
                .bg(theme::BG_INPUT)
                .rounded(px(6.))
                .child(self.dialog_input.clone()),
        };
        div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::OVERLAY)
            .child(
                div()
                    .w(px(440.))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .bg(theme::BG_SIDEBAR)
                    .border_1()
                    .border_color(theme::BORDER)
                    .rounded(px(10.))
                    .child(div().text_size(px(17.)).child(title))
                    .child(div().text_color(theme::TEXT_DIM).child(hint))
                    .child(content)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .when(!matches!(dialog, Dialog::Invite(_)), |d| {
                                d.child(button("dialog-cancel", "Cancel", false).on_click(
                                    cx.listener(|this, _, w, cx| this.close_dialog(w, cx)),
                                ))
                            })
                            .child(button("dialog-ok", confirm, true).on_click(
                                cx.listener(|this, _, w, cx| this.confirm_dialog(w, cx)),
                            )),
                    ),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dialog = self.dialog.clone();
        div()
            .relative()
            .size_full()
            .flex()
            .child(self.render_rail(cx))
            .child(self.render_sidebar(cx))
            .child(self.render_chat(cx))
            .child(self.render_members())
            .children(dialog.map(|d| self.render_dialog(d, cx)))
    }
}

fn button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px(px(12.))
        .py(px(5.))
        .rounded(px(6.))
        .text_size(px(13.))
        .cursor_pointer()
        .when(primary, |d| {
            d.bg(theme::ACCENT).text_color(theme::ACCENT_TEXT)
        })
        .when(!primary, |d| d.bg(theme::BG_ACTIVE).text_color(theme::TEXT))
        .hover(|s| s.opacity(0.85))
        .child(label)
}

fn avatar(key: Option<EndpointId>, name: &str, size: f32) -> impl IntoElement {
    let color = key
        .map(|k| theme::user_color(k.as_bytes()))
        .unwrap_or(theme::TEXT_MUTED);
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 2.))
        .bg(color)
        .text_color(theme::ACCENT_TEXT)
        .text_size(px(size * 0.4))
        .child(initials(name))
}

fn initials(name: &str) -> String {
    let mut out: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    if out.is_empty() {
        out.push('?');
    }
    out.to_uppercase()
}

fn format_time(ms: u64) -> String {
    use chrono::{Local, TimeZone};
    match Local.timestamp_millis_opt(ms as i64).single() {
        Some(t) if t.date_naive() == Local::now().date_naive() => t.format("%H:%M").to_string(),
        Some(t) => t.format("%d %b %H:%M").to_string(),
        None => String::new(),
    }
}

fn tracing_log(reason: &str) {
    eprintln!("budz: rejected message: {reason}");
}
