//! Main window (SPEC §3–§5): titlebar · rail · sidebar · chat · members,
//! plus onboarding/settings overlays, the invite modal and toasts.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use crate::theme::px;
use budz_core::{
    ChatMessage, CoreEvent, EndpointId, Link, Profile, RelayUrl, Role, Room, RoomKind, SpaceId,
    Status as Presence,
    service::{Command, ServiceEvent, ServiceHandle, SpaceSnapshot},
};
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight, HighlightStyle,
    ListAlignment, ListState, MouseButton, Rgba, SharedString, StyledText, Subscription, Window,
    actions, div, list, prelude::*,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{
    components::{
        AvatarOpts, IconState, Status, Variant, avatar, button, draws_window_controls, icon,
        icon_button, initials, logo, section_label, segment, segmented, short_id, spinner, toggle,
        transparent, volume_slider, window_controls,
    },
    input::{Changed, Submit, TextInput},
    onboarding::{Onboarding, OnboardingEvent, Step, field},
    prefs::{Density, NotifyMode, Prefs},
    sounds::{self, Sound},
    theme::{self, Accent, ActiveTheme, Mode, Theme},
};

#[path = "backup_ui.rs"]
mod backup_ui;
#[path = "files_ui.rs"]
mod files_ui;
#[path = "games.rs"]
mod games;
#[path = "overlay_ui.rs"]
mod overlay_ui;
#[path = "screen_ui.rs"]
mod screen_ui;
#[path = "search_ui.rs"]
mod search_ui;
#[path = "shortcuts.rs"]
mod shortcuts;
#[path = "voice_ui.rs"]
mod voice_ui;

actions!(
    workspace,
    [Dismiss, ZoomIn, ZoomOut, ZoomReset, FindMessages]
);

/// Interface sizes offered in Settings and stepped through with Cmd/Ctrl +/−.
const UI_SIZES: [u16; 7] = [90, 100, 110, 125, 140, 160, 180];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    Sidebar,
    Members,
}

const TOAST_MS: u64 = 2600;
/// How long a typing hint lasts without a repeat, and how often we send one.
const TYPING_TTL: Duration = Duration::from_secs(5);
const TYPING_EVERY: Duration = Duration::from_secs(3);
/// No input for this long marks us idle.
const IDLE_AFTER: Duration = Duration::from_secs(5 * 60);
const MEMBERS_MIN_WIDTH: f32 = 1100.;
/// Limits for dragged column widths (design px).
const SIDEBAR_RANGE: (f32, f32) = (200., 480.);
const MEMBERS_RANGE: (f32, f32) = (200., 440.);
/// The server rail's width, left of the sidebar.
const RAIL_W: f32 = 61.;

struct MemberInfo {
    name: String,
    hue: Option<u16>,
}

struct SpaceState {
    id: SpaceId,
    name: String,
    /// Direct-message space: the other person.
    dm: Option<EndpointId>,
    rooms: Vec<Room>,
    last_room: Option<String>,
    unread: HashSet<String>,
    mentions: HashMap<String, u32>,
    /// Members currently online or idle (from encrypted heartbeats).
    online: HashMap<EndpointId, Presence>,
    /// Who is in which voice room (from presence).
    voice: HashMap<EndpointId, budz_core::VoiceState>,
    /// room → who is typing, and when we last heard.
    typing: HashMap<String, HashMap<EndpointId, std::time::Instant>>,
    /// Display names, including people who have since left.
    members: HashMap<EndpointId, MemberInfo>,
    /// Active members and their roles.
    roles: HashMap<EndpointId, Role>,
    my_role: Option<Role>,
}

impl SpaceState {
    fn has_unread(&self) -> bool {
        !self.unread.is_empty()
    }

    fn mention_count(&self) -> u32 {
        self.mentions.values().sum()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Profile,
    Audio,
    Backup,
    Relays,
    Appearance,
}

enum Overlay {
    None,
    Onboarding(Entity<Onboarding>, #[allow(dead_code)] Subscription),
    Settings(SettingsTab),
}

struct MemberMenu {
    space: SpaceId,
    member: EndpointId,
    name: String,
    can_remove: bool,
    pos: gpui::Point<gpui::Pixels>,
}

struct Invite {
    space: SpaceId,
    ticket: Option<String>,
    copied: bool,
}

#[derive(Clone, Copy)]
enum ToastKind {
    Ok,
    Info,
    Err,
}

struct Toast {
    id: u64,
    kind: ToastKind,
    text: String,
}

enum Conn {
    Starting,
    Ready,
    Failed(String),
}

pub struct Workspace {
    svc: ServiceHandle,
    profile: Rc<Profile>,
    prefs: Prefs,
    my_name: String,
    my_hue: u16,
    me: Option<EndpointId>,
    spaces: Vec<SpaceState>,
    active_space: Option<SpaceId>,
    active_room: Option<String>,
    messages: Vec<ChatMessage>,
    list: ListState,
    composer: Entity<TextInput>,
    relay_input: Entity<TextInput>,
    /// Settings › Profile: name being edited and the picked avatar hue.
    name_input: Entity<TextInput>,
    hue_draft: u16,
    overlay: Overlay,
    invite: Option<Invite>,
    menu: Option<MemberMenu>,
    open_invite_for_next_space: bool,
    toasts: Vec<Toast>,
    next_toast: u64,
    conn: Conn,
    muted: bool,
    deafened: bool,
    /// Set when we learn we were removed from a space; shown as a toast.
    removed_notice: Option<String>,
    voice_error: Option<String>,
    /// A typing event arrived; schedule a re-render to expire it.
    typing_dirty: bool,
    last_typing_sent: Option<std::time::Instant>,
    links: HashMap<EndpointId, Link>,
    last_activity: std::time::Instant,
    idle: bool,
    /// Our voice room, if any.
    voice: Option<(SpaceId, String)>,
    /// Show the voice room screen instead of chat.
    voice_screen: bool,
    speaking: HashSet<EndpointId>,
    receiving: HashSet<EndpointId>,
    transmitting: bool,
    input_db: f32,
    ptt_down: bool,
    /// Per-member playback volume (percent) and mute-for-me, persisted in prefs.
    peer_mix: HashMap<EndpointId, (u16, bool)>,
    /// Mic test while Settings › Audio is open outside voice: engine + its packet
    /// receiver (kept alive, drained; dropping it would stop the engine).
    mic_test: Option<(budz_core::voice::Engine, std::sync::mpsc::Receiver<Vec<u8>>)>,
    mic_test_starting: bool,
    input_speech: bool,
    /// Last backup code produced this session (shown masked).
    backup_text: Option<String>,
    /// Attachment previews and downloads, by blob hash.
    files: HashMap<[u8; 32], files_ui::FileState>,
    /// Set after attaching so the caption text is cleared on the next frame.
    clear_composer: bool,
    /// Our message being edited in the composer.
    editing: Option<budz_core::Ulid>,
    /// A delete awaiting its confirming second click.
    confirm_delete: Option<budz_core::Ulid>,
    /// We asked for a DM; its space should open when it arrives.
    pending_dm: bool,
    /// Muted rooms ("<space>:<room>"): no unread dot or notification unless mentioned.
    muted_rooms: HashSet<String>,
    /// Whether our window has focus (notifications only when it doesn't, or
    /// when the message is in another room).
    window_active: bool,
    /// Global push-to-talk / mute / deafen shortcuts.
    shortcuts: shortcuts::Shortcuts,
    search: search_ui::SearchState,
    /// The always-on-top voice overlay window, while open.
    overlay_window: Option<gpui::WindowHandle<overlay_ui::VoiceOverlay>>,
    /// Now playing: ours and friends'.
    games: games::GamesState,
    search_input: Entity<TextInput>,
    /// Screen sharing: ours, who's live, and the one we watch.
    screen: screen_ui::ScreenState,
    /// The message the composer is answering.
    replying: Option<budz_core::Ulid>,
    /// Message whose quick-reaction picker is open.
    picker_for: Option<budz_core::Ulid>,
    backup_revealed: bool,
    /// Result of the last update check, shown in Settings.
    update_status: Option<String>,
    /// Column widths for the current window size (set at the start of render).
    sidebar_w: f32,
    members_w: f32,
    chat_w: f32,
    /// Interface scale (1.0 = 16 px per rem), from prefs or the display size.
    ui_scale: f32,
    /// Column edge being dragged.
    resizing: Option<Edge>,
    /// A newer, signature-verified release.
    update: Option<budz_core::update::Manifest>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Workspace {
    pub fn new(
        svc: ServiceHandle,
        mut events: UnboundedReceiver<ServiceEvent>,
        profile: Rc<Profile>,
        my_name: String,
        my_hue: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let muted_rooms: HashSet<String> = profile
            .pref("muted_rooms")
            .map(|v| {
                v.split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let composer = cx.new(|cx| TextInput::new("Message", cx));
        let relay_input = cx.new(|cx| TextInput::new("https://relay.example.com", cx));
        let name_input = cx.new(|cx| TextInput::new("Your name", cx));
        let search_input = search_ui::new_input(cx);
        name_input.update(cx, |i, cx| i.set_text(&my_name, window, cx));
        let subs = vec![
            cx.subscribe_in(
                &composer,
                window,
                |this: &mut Self, input, _: &Submit, window, cx| {
                    let text = input.read(cx).text().trim().to_owned();
                    let Some(space) = this.active_space else {
                        return;
                    };
                    if let Some(name) = text.strip_prefix("/room ").map(str::trim) {
                        if !name.is_empty() {
                            this.svc.send(Command::CreateRoom {
                                space,
                                name: name.to_owned(),
                                kind: RoomKind::Text,
                            });
                            input.update(cx, |i, cx| i.reset(window, cx));
                        }
                    } else if let Some(id) = this.editing.take() {
                        if !text.is_empty() {
                            this.svc.send(Command::EditMessage { space, id, text });
                        }
                        input.update(cx, |i, cx| i.reset(window, cx));
                        cx.notify();
                    } else if let (false, Some(room)) = (text.is_empty(), this.active_room.clone())
                    {
                        match this.replying.take() {
                            Some(reply_to) => this.svc.send(Command::Reply {
                                space,
                                room,
                                text,
                                reply_to,
                            }),
                            None => this.svc.send(Command::SendChat { space, room, text }),
                        }
                        input.update(cx, |i, cx| i.reset(window, cx));
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(&composer, |this: &mut Self, input, _: &Changed, cx| {
                let text = input.read(cx).text().trim().to_owned();
                let due = this
                    .last_typing_sent
                    .is_none_or(|t| t.elapsed() >= TYPING_EVERY);
                if !text.is_empty()
                    && !text.starts_with('/')
                    && due
                    && let (Some(space), Some(room)) = (this.active_space, this.active_room.clone())
                {
                    this.last_typing_sent = Some(std::time::Instant::now());
                    this.svc.send(Command::Typing { space, room });
                }
                cx.notify()
            }),
            cx.subscribe(&relay_input, |_, _, _: &Changed, cx| cx.notify()),
            cx.subscribe(&name_input, |_, _, _: &Changed, cx| cx.notify()),
            cx.subscribe(&search_input, |this: &mut Self, _, _: &Changed, cx| {
                this.run_search(cx)
            }),
            cx.observe_window_activation(window, |this: &mut Self, window, _| {
                this.window_active = window.is_window_active();
            }),
            cx.subscribe_in(
                &name_input,
                window,
                |this: &mut Self, _, _: &Submit, _, cx| this.save_profile(cx),
            ),
            cx.subscribe_in(
                &relay_input,
                window,
                |this: &mut Self, _, _: &Submit, window, cx| this.add_relay(window, cx),
            ),
        ];

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                let alive = this.update(cx, |this, _| {
                    if !this.idle && this.last_activity.elapsed() >= IDLE_AFTER {
                        this.idle = true;
                        this.svc.send(Command::SetIdle(true));
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Mic test pump: runs the meter in Settings › Audio when not in voice.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |this, cx| this.tick_mic_test(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Update check: at startup, then hourly. Settings can also trigger one.
        if std::env::var_os("BUDZ_NO_UPDATE_CHECK").is_none() {
            cx.spawn(async move |this, cx| {
                loop {
                    if this.update(cx, |this, cx| this.check_updates(cx)).is_err() {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_secs(3600))
                        .await;
                }
            })
            .detach();
        }

        cx.spawn_in(window, async move |this, cx| {
            while let Some(ev) = events.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.on_event(ev, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let peer_mix = profile
            .prefs_with_prefix("mix.")
            .into_iter()
            .filter_map(|(id, v)| {
                let id: EndpointId = id.parse().ok()?;
                let (pct, muted) = v.split_once(',')?;
                Some((id, (pct.parse().ok()?, muted == "1")))
            })
            .collect();

        Self {
            svc,
            prefs: Prefs::load(&profile),
            profile,
            my_name,
            my_hue,
            me: None,
            spaces: Vec::new(),
            active_space: None,
            active_room: None,
            messages: Vec::new(),
            list: ListState::new(0, ListAlignment::Bottom, gpui::px(400.)),
            composer,
            relay_input,
            name_input,
            hue_draft: my_hue,
            overlay: Overlay::None,
            invite: None,
            menu: None,
            open_invite_for_next_space: false,
            toasts: Vec::new(),
            next_toast: 0,
            conn: Conn::Starting,
            muted: false,
            deafened: false,
            removed_notice: None,
            typing_dirty: false,
            voice_error: None,
            last_typing_sent: None,
            links: HashMap::new(),
            last_activity: std::time::Instant::now(),
            idle: false,
            voice: None,
            voice_screen: false,
            speaking: HashSet::new(),
            receiving: HashSet::new(),
            transmitting: false,
            input_db: -90.,
            ptt_down: false,
            update: None,
            update_status: None,
            sidebar_w: 241.,
            members_w: 225.,
            chat_w: 700.,
            ui_scale: 1.,
            resizing: None,
            peer_mix,
            backup_text: None,
            files: HashMap::new(),
            clear_composer: false,
            editing: None,
            confirm_delete: None,
            replying: None,
            shortcuts: shortcuts::Shortcuts::new(),
            screen: Default::default(),
            search: Default::default(),
            games: Default::default(),
            overlay_window: None,
            search_input,
            muted_rooms,
            window_active: true,
            pending_dm: false,
            picker_for: None,
            mic_test: None,
            mic_test_starting: false,
            input_speech: false,
            backup_revealed: false,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    // ── state ────────────────────────────────────────────────

    fn space(&self, id: SpaceId) -> Option<&SpaceState> {
        self.spaces.iter().find(|s| s.id == id)
    }

    fn space_mut(&mut self, id: SpaceId) -> Option<&mut SpaceState> {
        self.spaces.iter_mut().find(|s| s.id == id)
    }

    fn active(&self) -> Option<&SpaceState> {
        self.active_space.and_then(|id| self.space(id))
    }

    fn add_space(&mut self, snap: SpaceSnapshot) {
        if self.space(snap.info.id).is_some() {
            return;
        }
        self.spaces.push(SpaceState {
            id: snap.info.id,
            dm: snap.info.dm,
            name: snap.info.name,
            rooms: snap.rooms,
            last_room: None,
            unread: HashSet::new(),
            mentions: HashMap::new(),
            online: HashMap::new(),
            voice: HashMap::new(),
            typing: HashMap::new(),
            roles: snap.members.iter().map(|m| (m.id, m.role)).collect(),
            my_role: snap.my_role,
            members: snap
                .members
                .into_iter()
                .map(|m| {
                    (
                        m.id,
                        MemberInfo {
                            name: m.name,
                            hue: m.hue,
                        },
                    )
                })
                .collect(),
        });
    }

    fn select_space(&mut self, id: SpaceId, window: &mut Window, cx: &mut Context<Self>) {
        self.active_space = Some(id);
        self.active_room = None;
        self.messages.clear();
        self.list.reset(0);
        if let Overlay::Settings(_) | Overlay::Onboarding(..) = self.overlay {
            self.overlay = Overlay::None;
        }
        let room = self.space(id).and_then(|s| {
            s.last_room.clone().or_else(|| {
                s.rooms
                    .iter()
                    .find(|r| r.kind == RoomKind::Text)
                    .map(|r| r.id.clone())
            })
        });
        if let Some(room) = room {
            self.select_room(room, window, cx);
        }
        cx.notify();
    }

    fn select_room(&mut self, room: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(space) = self.active_space else {
            return;
        };
        if let Some(s) = self.space_mut(space) {
            s.unread.remove(&room);
            s.mentions.remove(&room);
            s.last_room = Some(room.clone());
        }
        let room_name = self
            .space(space)
            .and_then(|s| s.rooms.iter().find(|r| r.id == room))
            .map(|r| r.name.clone())
            .unwrap_or_default();
        self.composer.update(cx, |i, _| {
            i.set_placeholder(format!("Message #{room_name}"))
        });
        self.active_room = Some(room.clone());
        self.messages.clear();
        self.list.reset(0);
        self.svc.send(Command::LoadHistory { space, room });
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    pub(crate) fn mix_of(&self, peer: &EndpointId) -> (u16, bool) {
        self.peer_mix.get(peer).copied().unwrap_or((100, false))
    }

    pub(crate) fn set_peer_mix(
        &mut self,
        peer: EndpointId,
        pct: u16,
        muted: bool,
        cx: &mut Context<Self>,
    ) {
        if self.mix_of(&peer) == (pct, muted) {
            return;
        }
        self.peer_mix.insert(peer, (pct, muted));
        let _ = self.profile.set_pref(
            &format!("mix.{peer}"),
            &format!("{pct},{}", u8::from(muted)),
        );
        self.svc.send(Command::PeerMix {
            peer,
            gain: pct as f32 / 100.0,
            muted,
        });
        cx.notify();
    }

    fn tick_mic_test(&mut self, cx: &mut Context<Self>) {
        let wanted =
            matches!(self.overlay, Overlay::Settings(SettingsTab::Audio)) && self.voice.is_none();
        if !wanted {
            if self.mic_test.take().is_some() {
                self.input_db = -90.;
                self.input_speech = false;
                self.transmitting = false;
                cx.notify();
            }
            return;
        }
        if let Some((engine, packets)) = &self.mic_test {
            while packets.try_recv().is_ok() {}
            engine.set_mode(self.prefs.input_mode());
            let levels = engine.levels();
            self.input_db = levels.input_db;
            self.input_speech = levels.speech;
            self.transmitting = levels.transmitting;
            cx.notify();
        } else if !self.mic_test_starting {
            self.mic_test_starting = true;
            let p = self.prefs;
            let cfg = budz_core::voice::EngineConfig {
                mode: p.input_mode(),
                echo_cancellation: p.echo_cancellation,
                noise_suppression: p.noise_suppression,
            };
            cx.spawn(async move |this, cx| {
                let started = cx
                    .background_executor()
                    .spawn(async move { budz_core::voice::Engine::start(cfg) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.mic_test_starting = false;
                    match started {
                        Ok(test) => this.mic_test = Some(test),
                        Err(e) => this.toast(ToastKind::Err, format!("Microphone: {e:#}"), cx),
                    }
                });
            })
            .detach();
        }
    }

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        self.update_status = Some("Checking for updates…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { budz_core::update::check(env!("CARGO_PKG_VERSION")) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(found) => {
                        this.update_status = Some(match &found {
                            Some(m) => format!("{} is available", m.version),
                            None => "You're up to date".into(),
                        });
                        this.update = found;
                    }
                    Err(e) => this.update_status = Some(format!("Update check failed: {e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Window width in design px (what `px()` lengths are measured in).
    fn design_width(&self, window: &Window) -> f32 {
        f32::from(window.viewport_size().width) / self.ui_scale
    }

    /// Automatic interface size: larger on big displays, where 100% looks tiny.
    fn auto_scale(window: &Window, cx: &gpui::App) -> f32 {
        let w = window
            .display(cx)
            .map(|d| f32::from(d.bounds().size.width))
            .unwrap_or(1440.);
        match w {
            w if w >= 3000. => 1.5,
            w if w >= 2400. => 1.35,
            w if w >= 1900. => 1.15,
            _ => 1.0,
        }
    }

    fn effective_ui_size(&self) -> u16 {
        (self.ui_scale * 100.).round() as u16
    }

    fn set_ui_size(&mut self, size: u16, window: &mut Window, cx: &mut Context<Self>) {
        let mut np = self.prefs;
        np.ui_size = size;
        self.set_prefs(np, window, cx);
    }

    fn zoom(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.effective_ui_size();
        let next = if step > 0 {
            UI_SIZES.into_iter().find(|s| *s > cur)
        } else {
            UI_SIZES.into_iter().rev().find(|s| *s < cur)
        };
        if let Some(size) = next {
            self.set_ui_size(size, window, cx);
            self.toast(ToastKind::Info, format!("Interface size {size}%"), cx);
        }
    }

    /// Fluid columns: rail fixed, sidebar and members scale with the window
    /// (within limits) unless dragged, chat takes the rest. Members hide on
    /// narrow windows.
    fn compute_layout(&mut self, window: &mut Window, cx: &gpui::App) {
        self.ui_scale = match self.prefs.ui_size {
            0 => Self::auto_scale(window, cx),
            pct => f32::from(pct.clamp(50, 250)) / 100.,
        };
        window.set_rem_size(gpui::px(16. * self.ui_scale));
        let vw = self.design_width(window);
        self.sidebar_w = match self.prefs.sidebar_w {
            0 => (vw * 0.19).clamp(232., 340.),
            w => f32::from(w).clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1),
        };
        self.members_w = match self.prefs.members_w {
            0 => (vw * 0.17).clamp(220., 320.),
            w => f32::from(w).clamp(MEMBERS_RANGE.0, MEMBERS_RANGE.1),
        };
        let members = self.prefs.members_open && vw >= MEMBERS_MIN_WIDTH;
        self.chat_w = vw - 61. - self.sidebar_w - if members { self.members_w } else { 0. };
    }

    fn mark_active(&mut self) {
        self.last_activity = std::time::Instant::now();
        if self.idle {
            self.idle = false;
            self.svc.send(Command::SetIdle(false));
        }
    }

    fn mentions_me(&self, text: &str) -> bool {
        let text = text.to_lowercase();
        let needle = format!("@{}", self.my_name.to_lowercase());
        text.contains(&needle) || text.contains("@everyone") || text.contains("@here")
    }

    /// Name and hue for a person, from whichever space knows them.
    fn peer_profile(&self, peer: EndpointId) -> (String, u16) {
        self.spaces
            .iter()
            .filter_map(|s| s.members.get(&peer))
            .find(|m| !m.name.is_empty())
            .map(|m| {
                (
                    m.name.clone(),
                    m.hue.unwrap_or_else(|| theme::hue_for_key(peer.as_bytes())),
                )
            })
            .unwrap_or_else(|| (short_id(&peer), theme::hue_for_key(peer.as_bytes())))
    }

    /// A space's display name; DMs are named after the other person.
    fn space_label(&self, s: &SpaceState) -> String {
        match s.dm {
            Some(peer) => self.peer_profile(peer).0,
            None => s.name.clone(),
        }
    }

    fn mute_key(space: SpaceId, room: &str) -> String {
        format!("{}:{room}", &space.to_string()[..16])
    }

    fn is_muted(&self, space: SpaceId, room: &str) -> bool {
        self.muted_rooms.contains(&Self::mute_key(space, room))
    }

    fn toggle_mute(&mut self, space: SpaceId, room: &str, cx: &mut Context<Self>) {
        let key = Self::mute_key(space, room);
        let muted = if self.muted_rooms.remove(&key) {
            false
        } else {
            self.muted_rooms.insert(key);
            true
        };
        let mut list: Vec<&str> = self.muted_rooms.iter().map(String::as_str).collect();
        list.sort();
        if let Err(e) = self.profile.set_pref("muted_rooms", &list.join(",")) {
            eprintln!("budz: saving muted rooms: {e:#}");
        }
        if muted && let Some(s) = self.space_mut(space) {
            s.unread.remove(room);
        }
        self.toast(
            ToastKind::Info,
            if muted {
                "Room muted: only @mentions notify you"
            } else {
                "Room unmuted"
            },
            cx,
        );
    }

    /// A desktop notification for a fresh message, if prefs and focus allow.
    fn maybe_notify(&self, space: SpaceId, message: &ChatMessage, viewing: bool) {
        if Some(message.author) == self.me || (viewing && self.window_active) {
            return;
        }
        // Sync also delivers old messages; only notify for recent ones.
        let age = now_ms().saturating_sub(message.id.timestamp_ms());
        if age > 120_000 {
            return;
        }
        let mention = self.mentions_me(&message.text);
        let wanted = match self.prefs.notify {
            NotifyMode::Off => false,
            NotifyMode::Mentions => mention,
            NotifyMode::All => mention || !self.is_muted(space, &message.room),
        };
        if !wanted {
            return;
        }
        let Some(s) = self.space(space) else { return };
        let room = s
            .rooms
            .iter()
            .find(|r| r.id == message.room)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let (name, _) = self.author(
            Some(s),
            message.author,
            message.author_name.as_deref(),
            message.author_hue,
        );
        let body = match (&message.file, message.text.is_empty()) {
            (Some(f), true) => format!("sent {}", f.name),
            _ => message.text.chars().take(200).collect(),
        };
        crate::notify::show(format!("{name} in #{room} · {}", s.name), body);
    }

    fn toast(&mut self, kind: ToastKind, text: impl Into<String>, cx: &mut Context<Self>) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            kind,
            text: text.into(),
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOAST_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_onboarding(
        &mut self,
        step: Step,
        cancellable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.my_name.clone();
        let hue = self.my_hue;
        let entity = cx.new(|cx| Onboarding::new(step, name, hue, cancellable, window, cx));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this: &mut Self, ob, ev: &OnboardingEvent, window, cx| match ev {
                OnboardingEvent::Create(name) => {
                    this.open_invite_for_next_space = true;
                    this.svc.send(Command::CreateSpace { name: name.clone() });
                }
                OnboardingEvent::Join(ticket) => {
                    ob.update(cx, |o, cx| o.set_joining(true, cx));
                    this.svc.send(Command::JoinSpace {
                        ticket: ticket.clone(),
                    });
                }
                OnboardingEvent::Cancel => {
                    this.overlay = Overlay::None;
                    window.focus(&this.composer.focus_handle(cx), cx);
                    cx.notify();
                }
                // Restoring only happens on first run, before the workspace exists.
                OnboardingEvent::Named { .. } | OnboardingEvent::Restore(_) => {}
            },
        );
        self.overlay = Overlay::Onboarding(entity, sub);
        cx.notify();
    }

    fn open_invite(&mut self, cx: &mut Context<Self>) {
        if let Some(space) = self.active_space {
            self.invite = Some(Invite {
                space,
                ticket: None,
                copied: false,
            });
            self.svc.send(Command::Ticket { space });
            cx.notify();
        }
    }

    fn copy_ticket(&mut self, cx: &mut Context<Self>) {
        if let Some(inv) = &mut self.invite
            && let Some(ticket) = &inv.ticket
        {
            cx.write_to_clipboard(ClipboardItem::new_string(ticket.clone()));
            inv.copied = true;
            self.toast(ToastKind::Ok, "Invite ticket copied", cx);
        }
    }

    fn start_edit(&mut self, id: budz_core::Ulid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self
            .messages
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.text.clone())
        else {
            return;
        };
        self.editing = Some(id);
        self.composer
            .update(cx, |i, cx| i.set_text(&text, window, cx));
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    fn start_reply(&mut self, id: budz_core::Ulid, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_edit(window, cx);
        self.replying = Some(id);
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    /// Toggles our reaction: adds it unless we already reacted with this emoji.
    fn toggle_reaction(&mut self, id: budz_core::Ulid, emoji: &str, cx: &mut Context<Self>) {
        let (Some(space), Some(me)) = (self.active_space, self.me) else {
            return;
        };
        let mine = self
            .messages
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.reactions.iter().find(|r| r.emoji == emoji))
            .is_some_and(|r| r.by.contains(&me));
        self.svc.send(Command::React {
            space,
            id,
            emoji: emoji.to_owned(),
            on: !mine,
        });
        self.picker_for = None;
        cx.notify();
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            self.composer.update(cx, |i, cx| i.reset(window, cx));
            cx.notify();
        }
    }

    /// Two clicks: the first arms the button, the second deletes.
    fn delete_message(&mut self, id: budz_core::Ulid, cx: &mut Context<Self>) {
        let Some(space) = self.active_space else {
            return;
        };
        if self.confirm_delete == Some(id) {
            self.confirm_delete = None;
            self.svc.send(Command::DeleteMessage { space, id });
        } else {
            self.confirm_delete = Some(id);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.confirm_delete == Some(id) {
                        this.confirm_delete = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker_for.take().is_some() {
            cx.notify();
        } else if self.search.open {
            self.close_search(cx);
        } else if self.editing.is_some() {
            self.cancel_edit(window, cx);
        } else if self.replying.take().is_some() {
            cx.notify();
        } else if self.menu.take().is_some() || self.invite.take().is_some() {
        } else if let Overlay::Settings(_) = self.overlay {
            self.overlay = Overlay::None;
        } else if matches!(self.overlay, Overlay::Onboarding(..)) && !self.spaces.is_empty() {
            self.overlay = Overlay::None;
        } else {
            return;
        }
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    fn set_prefs(&mut self, prefs: Prefs, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs = prefs;
        prefs.save(&self.profile);
        apply_theme(&prefs, window, cx);
        cx.notify();
    }

    fn add_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.relay_input.read(cx).text().trim().to_owned();
        let Some(url) = parse_relay(&raw) else { return };
        let mut relays = self.profile.relays();
        if !relays.contains(&url) {
            relays.push(url.clone());
        }
        match self.profile.set_relays(&relays) {
            Ok(()) => {
                self.svc.send(Command::AddRelay(url));
                self.relay_input.update(cx, |i, cx| i.reset(window, cx));
                self.toast(
                    ToastKind::Ok,
                    "Relay added. New invite tickets include it.",
                    cx,
                );
            }
            Err(e) => self.toast(ToastKind::Err, format!("Saving relays failed: {e}"), cx),
        }
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).text().trim().to_owned();
        if name.is_empty() || name.chars().count() > 32 {
            self.toast(ToastKind::Err, "Name must be 1–32 characters", cx);
            return;
        }
        let hue = self.hue_draft;
        let saved = self
            .profile
            .set_name(&name)
            .and_then(|()| self.profile.set_pref("hue", &hue.to_string()));
        if let Err(e) = saved {
            self.toast(ToastKind::Err, format!("Saving profile failed: {e}"), cx);
            return;
        }
        self.my_name = name.clone();
        self.my_hue = hue;
        if let Some(me) = self.me {
            for s in &mut self.spaces {
                s.members.insert(
                    me,
                    MemberInfo {
                        name: name.clone(),
                        hue: Some(hue),
                    },
                );
            }
        }
        self.svc.send(Command::SetProfile { name, hue });
        self.toast(ToastKind::Ok, "Profile updated for all your spaces", cx);
    }

    fn share_relays(&mut self, space: SpaceId, cx: &mut Context<Self>) {
        let relays = self.profile.relays();
        if relays.is_empty() {
            self.toast(ToastKind::Err, "Add a relay first", cx);
            return;
        }
        self.svc.send(Command::ShareRelays { space, relays });
    }

    fn remove_relay(&mut self, url: &RelayUrl, cx: &mut Context<Self>) {
        let relays: Vec<_> = self
            .profile
            .relays()
            .into_iter()
            .filter(|r| r != url)
            .collect();
        match self.profile.set_relays(&relays) {
            Ok(()) => {
                self.svc.send(Command::RemoveRelay(url.clone()));
                self.toast(ToastKind::Info, "Relay removed", cx)
            }
            Err(e) => self.toast(ToastKind::Err, format!("Saving relays failed: {e}"), cx),
        }
    }

    // ── events ───────────────────────────────────────────────

    fn on_event(&mut self, ev: ServiceEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            ServiceEvent::Ready { me, spaces } => {
                self.me = Some(me);
                for (peer, (pct, muted)) in &self.peer_mix {
                    self.svc.send(Command::PeerMix {
                        peer: *peer,
                        gain: *pct as f32 / 100.0,
                        muted: *muted,
                    });
                }
                self.conn = Conn::Ready;
                for s in spaces {
                    self.add_space(s);
                }
                if let Some(first) = self.spaces.first().map(|s| s.id) {
                    self.select_space(first, window, cx);
                    // Dev hook for screenshots: BUDZ_OPEN=settings|relays|invite|onboarding
                    match std::env::var("BUDZ_OPEN").as_deref() {
                        Ok("settings") => self.overlay = Overlay::Settings(SettingsTab::Appearance),
                        Ok("audio") => self.overlay = Overlay::Settings(SettingsTab::Audio),
                        Ok("backup") => self.overlay = Overlay::Settings(SettingsTab::Backup),
                        Ok("profile") => self.overlay = Overlay::Settings(SettingsTab::Profile),
                        Ok("voice") => {
                            let room = self.space(first).and_then(|s| {
                                s.rooms
                                    .iter()
                                    .find(|r| r.kind == RoomKind::Voice)
                                    .map(|r| r.id.clone())
                            });
                            if let Some(room) = room {
                                self.join_voice(first, room, cx);
                                if std::env::var_os("BUDZ_OVERLAY").is_some() {
                                    cx.spawn(async |this, cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_secs(4))
                                            .await;
                                        let _ = this.update(cx, |this, cx| this.toggle_overlay(cx));
                                    })
                                    .detach();
                                }
                            }
                        }
                        Ok("relays") => self.overlay = Overlay::Settings(SettingsTab::Relays),
                        Ok("invite") => self.open_invite(cx),
                        Ok("onboarding") => self.open_onboarding(Step::Choose, true, window, cx),
                        _ => {}
                    }
                } else {
                    self.open_onboarding(Step::Choose, false, window, cx);
                }
            }
            ServiceEvent::SpaceAdded(snap) => {
                let id = snap.info.id;
                let joined_name = snap.info.name.clone();
                let was_joining = matches!(self.overlay, Overlay::Onboarding(..))
                    && !self.open_invite_for_next_space;
                // Someone opened a DM with us: add it quietly, don't switch views.
                if let Some(peer) = snap.info.dm
                    && !std::mem::take(&mut self.pending_dm)
                {
                    self.add_space(snap);
                    let name = self.peer_profile(peer).0;
                    self.toast(
                        ToastKind::Info,
                        format!("{name} started a direct message"),
                        cx,
                    );
                    return;
                }
                self.add_space(snap);
                self.overlay = Overlay::None;
                self.select_space(id, window, cx);
                if std::mem::take(&mut self.open_invite_for_next_space) {
                    self.invite = Some(Invite {
                        space: id,
                        ticket: None,
                        copied: false,
                    });
                    self.svc.send(Command::Ticket { space: id });
                } else if was_joining {
                    let label = if joined_name.is_empty() {
                        "space".to_owned()
                    } else {
                        joined_name
                    };
                    self.toast(ToastKind::Ok, format!("Joined {label}"), cx);
                }
            }
            ServiceEvent::SearchResults { query, results } => {
                self.on_search_results(query, results, cx)
            }
            ServiceEvent::JumpTo { space, room, id } => self.on_jump(space, room, id, cx),
            ServiceEvent::DmReady { space } => {
                self.overlay = Overlay::None;
                self.voice_screen = false;
                self.select_space(space, window, cx);
            }
            ServiceEvent::History {
                space,
                room,
                messages,
            } => {
                if self.active_space == Some(space) && self.active_room.as_ref() == Some(&room) {
                    self.request_previews(space, &messages);
                    self.messages = messages;
                    self.list.reset(self.messages.len());
                }
            }
            ServiceEvent::Backup { text, spaces } => self.on_backup(text, spaces, cx),
            ServiceEvent::FileReady {
                hash,
                path,
                kind,
                reveal,
            } => self.on_file_ready(hash, path, kind, reveal, cx),
            ServiceEvent::FileFailed { hash, error } => self.on_file_failed(hash, error, cx),
            ServiceEvent::Ticket { space, ticket } => {
                if let Some(inv) = &mut self.invite
                    && inv.space == space
                {
                    inv.ticket = Some(ticket);
                }
            }
            ServiceEvent::Core(ev) => {
                self.on_core(ev, cx);
                if let Some(e) = self.voice_error.take() {
                    self.toast(ToastKind::Err, format!("Voice: {e}"), cx);
                }
                if let Some(name) = self.removed_notice.take() {
                    self.toast(ToastKind::Err, format!("You were removed from {name}"), cx);
                }
                if std::mem::take(&mut self.typing_dirty) {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(TYPING_TTL).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                }
            }
            ServiceEvent::Error(e) => {
                if let Overlay::Onboarding(ob, _) = &self.overlay {
                    ob.update(cx, |o, cx| o.set_joining(false, cx));
                }
                self.toast(ToastKind::Err, e, cx);
            }
            ServiceEvent::Fatal(e) => self.conn = Conn::Failed(e),
        }
        cx.notify();
    }

    fn on_core(&mut self, ev: CoreEvent, cx: &mut Context<Self>) {
        match ev {
            CoreEvent::Message { space, message } => {
                let viewing = self.active_space == Some(space)
                    && self.active_room.as_ref() == Some(&message.room);
                self.maybe_notify(space, &message, viewing);
                if viewing {
                    self.request_previews(space, std::slice::from_ref(&message));
                    let at = self.messages.partition_point(|m| m.id < message.id);
                    if self.messages.get(at).is_none_or(|m| m.id != message.id) {
                        self.messages.insert(at, message);
                        self.list.splice(at..at, 1);
                    }
                } else if Some(message.author) != self.me {
                    let mention = self.mentions_me(&message.text);
                    let muted = self.is_muted(space, &message.room);
                    if let Some(s) = self.space_mut(space) {
                        if !muted {
                            s.unread.insert(message.room.clone());
                        }
                        if mention {
                            *s.mentions.entry(message.room).or_default() += 1;
                        }
                    }
                }
            }
            CoreEvent::ScreenShare {
                space,
                peer,
                room,
                on,
            } => self.on_screen_share(space, peer, room, on, cx),
            CoreEvent::Activity { space, peer, game } => self.on_activity(space, peer, game, cx),
            CoreEvent::ScreenFrame { peer, jpeg } => self.on_screen_frame(peer, jpeg, cx),
            CoreEvent::ScreenEnded { peer, reason } => self.on_screen_ended(peer, reason, cx),
            CoreEvent::MessageEdited { space, id, text } => {
                if self.active_space == Some(space)
                    && let Some(ix) = self.messages.iter().position(|m| m.id == id)
                {
                    self.messages[ix].text = text;
                    self.messages[ix].edited = true;
                    self.list.splice(ix..ix + 1, 1);
                }
            }
            CoreEvent::ReactionsChanged {
                space,
                id,
                reactions,
            } => {
                if self.active_space == Some(space)
                    && let Some(ix) = self.messages.iter().position(|m| m.id == id)
                {
                    self.messages[ix].reactions = reactions;
                    self.list.splice(ix..ix + 1, 1);
                }
            }
            CoreEvent::MessageDeleted { space, id } => {
                if self.active_space == Some(space)
                    && let Some(ix) = self.messages.iter().position(|m| m.id == id)
                {
                    self.messages.remove(ix);
                    self.list.splice(ix..ix + 1, 0);
                }
            }
            CoreEvent::RoomCreated { space, room } => {
                if let Some(s) = self.space_mut(space)
                    && !s.rooms.iter().any(|r| r.id == room.id)
                {
                    s.rooms.push(room);
                }
            }
            CoreEvent::SpaceRenamed { space, name } => {
                if let Some(s) = self.space_mut(space) {
                    s.name = name;
                }
            }
            CoreEvent::SpaceRelays { space, relays } => {
                if let Some(name) = self.space_mut(space).map(|s| s.name.clone()) {
                    let hosts: Vec<String> = relays
                        .iter()
                        .filter_map(|r| r.host_str().map(str::to_owned))
                        .collect();
                    self.toast(
                        ToastKind::Info,
                        format!("{name} now uses {}", hosts.join(", ")),
                        cx,
                    );
                }
            }
            // Gossip neighbors aren't presence: friends can be reachable through others.
            CoreEvent::PeerUp { .. } | CoreEvent::PeerDown { .. } => {}
            CoreEvent::Presence {
                space,
                peer,
                status,
            } => {
                if status == budz_core::Status::Offline {
                    self.on_activity(space, peer, None, cx);
                }
                if status == budz_core::Status::Offline && self.screen.is_live(space, &peer) {
                    self.on_screen_share(space, peer, String::new(), false, cx);
                }
                let active = self.active_space == Some(space);
                let sounds = self.prefs.sounds;
                if let Some(s) = self.space_mut(space) {
                    let was = s.online.contains_key(&peer);
                    if status == Presence::Offline {
                        s.online.remove(&peer);
                        for typers in s.typing.values_mut() {
                            typers.remove(&peer);
                        }
                    } else {
                        s.online.insert(peer, status);
                    }
                    let is = s.online.contains_key(&peer);
                    if active && sounds && was != is {
                        sounds::play(if is { Sound::Join } else { Sound::Leave });
                    }
                }
            }
            CoreEvent::Typing { space, room, peer } => {
                if let Some(s) = self.space_mut(space) {
                    s.typing
                        .entry(room)
                        .or_default()
                        .insert(peer, std::time::Instant::now());
                }
                self.typing_dirty = true;
            }
            CoreEvent::Voice { space, peer, state } => self.on_voice_state(space, peer, state),
            CoreEvent::VoiceLevels {
                transmitting,
                input_db,
                speaking,
                receiving,
            } => {
                self.transmitting = transmitting;
                self.input_db = input_db;
                self.input_speech = transmitting;
                self.speaking = speaking.into_iter().collect();
                self.receiving = receiving.into_iter().collect();
            }
            CoreEvent::VoiceError { message } => {
                self.voice = None;
                self.voice_screen = false;
                self.voice_error = Some(message);
            }
            CoreEvent::Links { links } => {
                self.links = links.into_iter().map(|l| (l.peer, l)).collect();
            }
            CoreEvent::PeerNamed {
                space,
                peer,
                name,
                hue,
            } => {
                if let Some(s) = self.space_mut(space) {
                    s.members.insert(peer, MemberInfo { name, hue });
                }
            }
            CoreEvent::MembersChanged { space, members } => {
                let me = self.me;
                if let Some(s) = self.space_mut(space) {
                    s.roles = members.iter().map(|m| (m.id, m.role)).collect();
                    for m in members {
                        s.members.entry(m.id).or_insert(MemberInfo {
                            name: m.name,
                            hue: m.hue,
                        });
                    }
                    let was_member = s.my_role.is_some();
                    s.my_role = me.and_then(|me| s.roles.get(&me).copied());
                    if was_member && s.my_role.is_none() {
                        self.removed_notice = Some(s.name.clone());
                    }
                }
            }
            CoreEvent::Lagged { .. } => {}
            // The service accepts DM invites itself.
            CoreEvent::DmInvite { .. } => {}
            CoreEvent::Rejected { reason, .. } => eprintln!("budz: rejected message: {reason}"),
        }
    }

    fn author(
        &self,
        space: Option<&SpaceState>,
        id: EndpointId,
        fallback: Option<&str>,
        hue: Option<u16>,
    ) -> (String, u16) {
        if Some(id) == self.me {
            return (self.my_name.clone(), self.my_hue);
        }
        let member = space.and_then(|s| s.members.get(&id));
        let name = member
            .map(|m| m.name.clone())
            .or_else(|| fallback.map(str::to_owned))
            .unwrap_or_else(|| id.fmt_short().to_string());
        let hue = member
            .and_then(|m| m.hue)
            .or(hue)
            .unwrap_or_else(|| theme::hue_for_key(id.as_bytes()));
        (name, hue)
    }

    // ── titlebar ─────────────────────────────────────────────

    fn render_titlebar(&self, t: &Theme, onboarding: bool, window: &Window) -> impl IntoElement {
        let controls = draws_window_controls(window);
        let title = match (onboarding, self.active()) {
            (false, Some(s)) if s.dm.is_some() => format!("GameBudz — @{}", self.space_label(s)),
            (false, Some(s)) if !s.name.is_empty() => format!("GameBudz — {}", s.name),
            _ => "GameBudz".to_owned(),
        };
        div()
            .id("titlebar")
            .h(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            // macOS draws traffic lights over our titlebar; elsewhere the OS draws its own bar.
            .pl(px(if cfg!(target_os = "macos") { 76. } else { 12. }))
            .pr(px(if controls { 0. } else { 12. }))
            .bg(t.bg0)
            .border_b_1()
            .border_color(t.border)
            .when(cfg!(target_os = "macos"), |d| {
                d.on_mouse_down(MouseButton::Left, |ev, window, _| {
                    if ev.click_count == 2 {
                        window.titlebar_double_click();
                    } else {
                        window.start_window_move();
                    }
                })
            })
            .when(onboarding, |d| d.child(logo(18.)))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(t.text3)
                    // Only the title area is a drag region. gpui reports the first matching
                    // control area, so a drag area around the buttons would swallow their clicks.
                    .when(controls, |d| {
                        d.window_control_area(gpui::WindowControlArea::Drag)
                    })
                    .child(title),
            )
            .when_some(self.update.as_ref().filter(|_| !onboarding), |d, m| {
                let (bg, fg) = (t.accent_soft, t.accent_text);
                d.child(
                    div()
                        .id("update-pill")
                        .h(px(20.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(10.))
                        .bg(bg)
                        .text_color(fg)
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .child(icon("arrow-up", 12., fg))
                        .child(format!("Update {}", m.version))
                        .on_click(|_, _, cx| cx.open_url(download_url())),
                )
            })
            .when(!onboarding, |d| d.child(self.render_badge(t)))
            .when(controls, |d| {
                d.child(div().w(px(8.))).child(window_controls(t))
            })
    }

    /// Connection badge (SPEC §4.14): how we reach the friends online in this space.
    fn render_badge(&self, t: &Theme) -> impl IntoElement {
        let online: Vec<EndpointId> = self
            .active()
            .map(|s| s.online.keys().copied().collect())
            .unwrap_or_default();
        let links: Vec<&Link> = online.iter().filter_map(|p| self.links.get(p)).collect();
        let (lead, label, bg, fg): (AnyElement, String, Rgba, Rgba) = match &self.conn {
            Conn::Starting => (
                spinner("badge-spin", 12., t.accent_text),
                "Connecting".into(),
                t.accent_soft,
                t.accent_text,
            ),
            Conn::Failed(_) => (
                icon("wifi-off", 12., t.danger_text).into_any_element(),
                "Offline".into(),
                t.danger_soft,
                t.danger_text,
            ),
            Conn::Ready if !links.is_empty() && links.iter().all(|l| l.direct) => (
                icon("arrow-left-right", 12., t.ok).into_any_element(),
                format!(
                    "Direct P2P · {} ms",
                    links.iter().map(|l| l.rtt_ms).min().unwrap_or(0)
                ),
                t.ok_soft,
                t.ok,
            ),
            Conn::Ready if !links.is_empty() => {
                let host = links
                    .iter()
                    .find_map(|l| l.relay.clone())
                    .map(|h| h.split('.').next().unwrap_or(&h).to_owned())
                    .unwrap_or_else(|| "relay".into());
                (
                    icon("radio-tower", 12., t.text2).into_any_element(),
                    format!("Via relay · {host}"),
                    t.bg3,
                    t.text2,
                )
            }
            Conn::Ready if !online.is_empty() => (
                icon("users", 12., t.text2).into_any_element(),
                format!("{} online", online.len()),
                t.bg3,
                t.text2,
            ),
            Conn::Ready => (
                icon("radio-tower", 12., t.text2).into_any_element(),
                "No one online".into(),
                t.bg3,
                t.text2,
            ),
        };
        div()
            .h(px(20.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(10.))
            .bg(bg)
            .text_color(fg)
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .child(lead)
            .child(label)
    }

    // ── rail ─────────────────────────────────────────────────

    fn render_rail(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rail = div()
            .w(px(61.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .py(px(12.))
            .bg(t.bg0)
            .border_r_1()
            .border_color(t.border)
            .child(logo(38.))
            .child(div().w(px(24.)).h(px(1.)).bg(t.border));

        // Spaces first, then direct messages under a divider.
        let (regular, dms): (Vec<&SpaceState>, Vec<&SpaceState>) =
            self.spaces.iter().partition(|s| s.dm.is_none());
        let split = regular.len();
        for (i, s) in regular.into_iter().chain(dms).enumerate() {
            if i == split && split > 0 {
                rail = rail.child(div().w(px(24.)).h(px(1.)).bg(t.border));
            }
            let id = s.id;
            let active =
                self.active_space == Some(s.id) && !matches!(self.overlay, Overlay::Onboarding(..));
            let dm_hue = s.dm.map(|peer| self.peer_profile(peer).1);
            let hue = dm_hue.unwrap_or_else(|| theme::hue_for_name(&s.name));
            let mentions = s.mention_count();
            let (bg, fg) = if active || s.dm.is_some() {
                (theme::avatar_bg(hue), gpui::white().into())
            } else {
                (t.bg3, t.text2)
            };
            let hover = t.bg_hover;
            let label = if s.dm.is_some() {
                initials(&self.space_label(s))
            } else if s.name.is_empty() {
                "…".to_owned()
            } else {
                initials(&s.name)
            };
            let tile = div()
                .size(px(40.))
                .rounded(px(if s.dm.is_some() { 20. } else { 11. }))
                .bg(bg)
                .text_color(fg)
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .justify_center()
                .when(!active, |d| d.hover(move |st| st.bg(hover)))
                .child(label);
            let mut wrap = div()
                .id(SharedString::from(format!("space-{id}")))
                .relative()
                .size(px(48.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(15.))
                .border_2()
                .border_color(if active { t.accent } else { transparent() })
                .cursor_pointer()
                .child(tile)
                .on_click(cx.listener(move |this, _, w, cx| this.select_space(id, w, cx)));
            if !active && mentions > 0 {
                wrap = wrap.child(
                    div()
                        .absolute()
                        .right(px(-1.))
                        .bottom(px(-1.))
                        .min_w(px(20.))
                        .h(px(20.))
                        .px(px(2.))
                        .rounded(px(10.))
                        .border_2()
                        .border_color(t.bg0)
                        .bg(t.accent)
                        .text_color(t.accent_fg)
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(mentions.to_string()),
                );
            } else if !active && s.has_unread() {
                wrap = wrap.child(
                    div()
                        .absolute()
                        .right(px(1.))
                        .top(px(1.))
                        .size(px(12.))
                        .rounded_full()
                        .border_2()
                        .border_color(t.bg0)
                        .bg(t.text),
                );
            }
            rail = rail.child(wrap);
        }

        let (accent, accent_text) = (t.accent, t.accent_text);
        rail.child(
            div()
                .id("create-or-join")
                .size(px(40.))
                .rounded(px(11.))
                .border_1()
                .border_color(t.border_strong)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.border_color(accent).text_color(accent_text))
                .child(icon("plus", 18., t.text3))
                .on_click(
                    cx.listener(|this, _, w, cx| this.open_onboarding(Step::Choose, true, w, cx)),
                ),
        )
    }

    // ── sidebar ──────────────────────────────────────────────

    /// Follows the pointer while a column edge is dragged (`x` in window px).
    fn drag_edge(&mut self, edge: Edge, x: f32, window: &Window, cx: &mut Context<Self>) {
        let x = x / self.ui_scale;
        match edge {
            Edge::Sidebar => {
                let w = (x - RAIL_W).clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1);
                self.prefs.sidebar_w = w.round() as u16;
            }
            Edge::Members => {
                let w = (self.design_width(window) - x).clamp(MEMBERS_RANGE.0, MEMBERS_RANGE.1);
                self.prefs.members_w = w.round() as u16;
            }
        }
        cx.notify();
    }

    /// A thin grab strip on a column's inner edge: drag to resize, double-click
    /// to go back to automatic width.
    fn resize_handle(&self, t: &Theme, edge: Edge, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = t.accent;
        let active = self.resizing == Some(edge);
        div()
            .id(match edge {
                Edge::Sidebar => "resize-sidebar",
                Edge::Members => "resize-members",
            })
            .absolute()
            .top_0()
            .bottom_0()
            .when(edge == Edge::Sidebar, |d| d.right(gpui::px(-3.)))
            .when(edge == Edge::Members, |d| d.left(gpui::px(-3.)))
            .w(gpui::px(6.))
            .cursor_col_resize()
            .when(active, |d| d.bg(accent.opacity(0.5)))
            .hover(move |s| s.bg(accent.opacity(0.35)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 {
                        match edge {
                            Edge::Sidebar => this.prefs.sidebar_w = 0,
                            Edge::Members => this.prefs.members_w = 0,
                        }
                        this.prefs.save(&this.profile);
                    } else {
                        this.resizing = Some(edge);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    fn render_sidebar(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .relative()
            .w(px(self.sidebar_w))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(t.bg1)
            .border_r_1()
            .border_color(t.border);
        let Some(space) = self.active() else {
            return col
                .child(div().flex_1())
                .child(self.render_user_panel(t, cx));
        };

        col = col.child(
            div()
                .h(px(44.))
                .flex_none()
                .pl(px(10.))
                .pr(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(t.border)
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if space.dm.is_some() {
                            format!("@{}", self.space_label(space))
                        } else if space.name.is_empty() {
                            "Syncing…".to_owned()
                        } else {
                            space.name.clone()
                        }),
                )
                .when(space.my_role >= Some(Role::Admin), |d| {
                    d.child(
                        icon_button(t, "sidebar-invite", "user-plus", 28., IconState::Normal)
                            .on_click(cx.listener(|this, _, _, cx| this.open_invite(cx))),
                    )
                }),
        );

        let mut rooms = div()
            .id("rooms")
            .flex_1()
            .overflow_y_scroll()
            .px(px(8.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(1.));

        let section = |title: &'static str, top: f32, add: Option<AnyElement>| {
            div()
                .pt(px(top))
                .px(px(6.))
                .pb(px(6.))
                .flex()
                .items_center()
                .justify_between()
                .child(section_label(t, title))
                .children(add)
        };
        let add_room = div()
            .id("add-room")
            .cursor_pointer()
            .child(icon("plus", 13., t.text3))
            .on_click(cx.listener(|this, _, w, cx| {
                // Rooms are created from the composer flow for now: open a quick prompt.
                this.prompt_new_room(w, cx);
            }))
            .into_any_element();
        rooms = rooms.child(section("TEXT", 0., Some(add_room)));

        for r in space.rooms.iter().filter(|r| r.kind == RoomKind::Text) {
            let active =
                self.active_room.as_ref() == Some(&r.id) && matches!(self.overlay, Overlay::None);
            let unread = space.unread.contains(&r.id);
            let mentions = space.mentions.get(&r.id).copied().unwrap_or(0);
            let muted = self.is_muted(space.id, &r.id);
            let fg = if active || unread { t.text } else { t.text3 };
            let (hover_bg, hover_fg) = (t.bg_hover, t.text);
            let id = r.id.clone();
            let row_group = SharedString::from(format!("room-row-{}", r.id));
            let (space_id, mute_room) = (space.id, r.id.clone());
            let mute_toggle = div()
                .id(SharedString::from(format!("mute-{}", r.id)))
                .flex_none()
                .when(!muted, |d| {
                    d.invisible()
                        .group_hover(row_group.clone(), |s| s.visible())
                })
                .cursor_pointer()
                .child(icon(if muted { "bell-off" } else { "bell" }, 13., t.text3))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_mute(space_id, &mute_room, cx);
                }));
            rooms = rooms.child(
                div()
                    .id(SharedString::from(format!("room-{}", r.id)))
                    .group(row_group.clone())
                    .when(muted && !active, |d| d.opacity(0.6))
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .font_weight(if unread && !active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(fg)
                    .when(active, |d| d.bg(t.bg_active))
                    .when(!active, |d| {
                        d.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    })
                    .cursor_pointer()
                    .child(icon("hash", 15., t.text3))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(r.name.clone()),
                    )
                    .when(mentions > 0 && !active, |d| {
                        d.child(count_badge(t, mentions))
                    })
                    .when(unread && mentions == 0 && !active, |d| {
                        d.child(div().size(px(6.)).rounded_full().bg(t.text))
                    })
                    .child(mute_toggle)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.overlay = Overlay::None;
                        this.voice_screen = false;
                        this.select_room(id.clone(), w, cx)
                    })),
            );
        }

        rooms = rooms.child(section("VOICE", 16., None));
        rooms = rooms.children(self.render_voice_rooms(t, space, cx));

        col.child(rooms)
            .children(self.render_game_prompt(t, cx))
            .children(self.render_voice_bar(t, cx))
            .child(self.render_user_panel(t, cx))
            .child(self.resize_handle(t, Edge::Sidebar, cx))
    }

    fn prompt_new_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Reuse the composer as a lightweight prompt: "/room <name>" creates a room.
        self.composer
            .update(cx, |i, cx| i.set_text("/room ", window, cx));
        window.focus(&self.composer.focus_handle(cx), cx);
        self.toast(
            ToastKind::Info,
            "Type a room name after /room and press Enter",
            cx,
        );
    }

    fn render_user_panel(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mic_off = self.muted || self.deafened;
        div()
            .h(px(52.))
            .flex_none()
            .pl(px(10.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(t.bg0)
            .border_t_1()
            .border_color(t.border)
            .child({
                let mut o = AvatarOpts::new(30., self.my_hue, t.bg0);
                o.status = Some(Status::Online);
                o.pattern = self.prefs.pattern_avatars;
                avatar(t, &self.my_name, o)
            })
            .child(
                div()
                    .id("my-profile")
                    .flex_1()
                    .overflow_hidden()
                    .pl(px(2.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.overlay = Overlay::Settings(SettingsTab::Profile);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_ellipsis()
                            .child(self.my_name.clone()),
                    )
                    .child(match &self.games.sharing {
                        Some(g) => games::playing_line(t, g).into_any_element(),
                        None => div()
                            .font_family("JetBrains Mono")
                            .text_size(px(10.))
                            .text_color(t.text3)
                            .child(self.me.as_ref().map(short_id).unwrap_or_default())
                            .into_any_element(),
                    }),
            )
            .child(
                icon_button(
                    t,
                    "mute",
                    if mic_off { "mic-off" } else { "mic" },
                    28.,
                    if mic_off {
                        IconState::Danger
                    } else {
                        IconState::Normal
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.deafened {
                        this.deafened = false;
                        this.muted = false;
                    } else {
                        this.muted = !this.muted;
                    }
                    this.send_voice_flags();
                    cx.notify();
                })),
            )
            .child(
                icon_button(
                    t,
                    "deafen",
                    if self.deafened {
                        "headphone-off"
                    } else {
                        "headphones"
                    },
                    28.,
                    if self.deafened {
                        IconState::Danger
                    } else {
                        IconState::Normal
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.deafened = !this.deafened;
                    this.send_voice_flags();
                    cx.notify();
                })),
            )
            .child(
                icon_button(t, "settings", "settings", 28., IconState::Normal).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.overlay = Overlay::Settings(SettingsTab::Appearance);
                        cx.notify();
                    }),
                ),
            )
    }

    // ── main column ──────────────────────────────────────────

    fn render_main(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let on_voice_space = self
            .voice
            .as_ref()
            .is_some_and(|(s, _)| Some(*s) == self.active_space);
        if self.voice_screen
            && on_voice_space
            && let Some(screen) = self.render_voice_screen(t, window, cx)
        {
            return screen;
        }
        let show_members =
            self.prefs.members_open && self.design_width(window) >= MEMBERS_MIN_WIDTH;
        let room = self
            .active()
            .and_then(|s| {
                s.rooms
                    .iter()
                    .find(|r| Some(&r.id) == self.active_room.as_ref())
            })
            .map(|r| r.name.clone())
            .unwrap_or_default();

        let is_admin = self
            .active()
            .is_some_and(|s| s.my_role >= Some(Role::Admin));
        let banner = match &self.conn {
            Conn::Failed(e) => Some(
                div()
                    .flex_none()
                    .py(px(8.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .bg(t.danger_soft)
                    .border_b_1()
                    .border_color(t.border)
                    .text_size(px(13.))
                    .child(icon("wifi-off", 16., t.danger_text))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Networking stopped."),
                    )
                    .child(div().flex_1().text_color(t.text2).child(e.clone())),
            ),
            _ => None,
        };

        let header = div()
            .h(px(44.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(t.border)
            .child(icon("hash", 17., t.text3))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(room.clone()),
            )
            .child(div().flex_1())
            .when(is_admin, |d| {
                d.child(
                    icon_button(t, "header-invite", "user-plus", 30., IconState::Normal)
                        .on_click(cx.listener(|this, _, _, cx| this.open_invite(cx))),
                )
            })
            .child(
                icon_button(
                    t,
                    "search-toggle",
                    "search",
                    30.,
                    if self.search.open {
                        IconState::Toggled
                    } else {
                        IconState::Normal
                    },
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    if this.search.open {
                        this.close_search(cx)
                    } else {
                        this.open_search(w, cx)
                    }
                })),
            )
            .child(
                icon_button(
                    t,
                    "members-toggle",
                    "users",
                    30.,
                    if show_members {
                        IconState::Toggled
                    } else {
                        IconState::Normal
                    },
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    let mut p = this.prefs;
                    p.members_open = !p.members_open;
                    this.set_prefs(p, w, cx);
                })),
            );

        let messages: AnyElement = if self.messages.is_empty() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_end()
                .px(px(16.))
                .py(px(24.))
                .gap(px(6.))
                .child(
                    div()
                        .size(px(40.))
                        .rounded(px(10.))
                        .bg(t.bg3)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("hash", 20., t.text3)),
                )
                .child(
                    div()
                        .mt(px(6.))
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("This is the start of #{room}")),
                )
                .child(div().text_color(t.text2).child(
                    "Nothing here yet. Messages stay on your friends' devices, not on a server.",
                ))
                .into_any_element()
        } else {
            list(
                self.list.clone(),
                cx.processor(|this, ix: usize, _window, cx| this.render_message(ix, cx)),
            )
            .flex_1()
            .pt(px(12.))
            .pb(px(8.))
            .into_any_element()
        };

        let has_text = !self.composer.read(cx).text().trim().is_empty();
        let composer_focused = self.composer.read(cx).is_focused(window);
        let replying_strip = self.replying.map(|id| {
            let who = self
                .messages
                .iter()
                .find(|m| m.id == id)
                .map(|m| {
                    self.author(
                        self.active(),
                        m.author,
                        m.author_name.as_deref(),
                        m.author_hue,
                    )
                    .0
                })
                .unwrap_or_default();
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(4.))
                .pb(px(6.))
                .text_size(px(12.))
                .text_color(t.text2)
                .child(icon("corner-up-left", 13., t.accent_text))
                .child("Replying to")
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(who),
                )
                .child(div().text_color(t.text3).child("· Esc to cancel"))
        });
        let editing_strip = self.editing.map(|_| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(4.))
                .pb(px(6.))
                .text_size(px(12.))
                .text_color(t.text2)
                .child(icon("pencil", 13., t.accent_text))
                .child("Editing message")
                .child(
                    div()
                        .text_color(t.text3)
                        .child("· Esc to cancel, Enter to save"),
                )
        });
        let composer = div()
            .flex_none()
            .px(px(16.))
            .pb(px(16.))
            .children(editing_strip)
            .children(replying_strip)
            // Up in an empty composer edits our last message, like Discord.
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                if ev.keystroke.key == "up"
                    && this.editing.is_none()
                    && this.composer.read(cx).text().is_empty()
                    && let Some(id) = this
                        .messages
                        .iter()
                        .rev()
                        .find(|m| Some(m.author) == this.me && m.file.is_none())
                        .map(|m| m.id)
                {
                    this.start_edit(id, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .min_h(px(42.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if composer_focused {
                        t.border_strong
                    } else {
                        t.border
                    })
                    .bg(t.bg3)
                    .child(
                        icon_button(t, "attach", "plus", 30., IconState::Normal)
                            .on_click(cx.listener(|this, _, _, cx| this.attach_file(cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(px(40.))
                            .flex()
                            .items_center()
                            .child(self.composer.clone()),
                    )
                    .child(
                        div()
                            .px(px(4.))
                            .text_size(px(11.))
                            .text_color(t.text3)
                            .child("Enter to send"),
                    )
                    .child(
                        div()
                            .id("send")
                            .size(px(30.))
                            .flex_none()
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if has_text { t.accent } else { transparent() })
                            .cursor_pointer()
                            .child(icon(
                                "arrow-up",
                                16.,
                                if has_text { t.accent_fg } else { t.text3 },
                            ))
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.composer.update(cx, |_, cx| cx.emit(Submit));
                                let _ = w;
                            })),
                    ),
            );

        let chat = div()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .children(banner)
            .child(header)
            .child(messages)
            .child(self.render_typing(t))
            .child(composer);

        div()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .flex()
            .bg(t.bg2)
            .child(chat)
            .when(self.search.open, |d| {
                d.child(self.render_search(t, window, cx))
            })
            .when(show_members && !self.search.open, |d| {
                d.child(self.render_members(t, cx))
            })
            .into_any_element()
    }

    /// Fixed 22px row above the composer (SPEC §4.9).
    fn render_typing(&self, t: &Theme) -> impl IntoElement {
        let names: Vec<String> = self
            .active()
            .zip(self.active_room.as_ref())
            .and_then(|(s, room)| s.typing.get(room).map(|typers| (s, typers)))
            .map(|(s, typers)| {
                let mut v: Vec<String> = typers
                    .iter()
                    .filter(|(id, at)| at.elapsed() < TYPING_TTL && Some(**id) != self.me)
                    .map(|(id, _)| {
                        s.members
                            .get(id)
                            .map(|m| m.name.clone())
                            .unwrap_or_else(|| id.fmt_short().to_string())
                    })
                    .collect();
                v.sort();
                v
            })
            .unwrap_or_default();
        let row = div()
            .h(px(22.))
            .flex_none()
            .px(px(18.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(t.text3);
        if names.is_empty() {
            return row;
        }
        let dots = div().flex().gap(px(3.)).children(
            [1.0, 0.7, 0.4]
                .into_iter()
                .map(|o| div().size(px(4.)).rounded_full().bg(t.text3).opacity(o)),
        );
        let strong = |n: &str| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text2)
                .child(n.to_owned())
        };
        let text = match names.as_slice() {
            [one] => div().flex().child(strong(one)).child("\u{a0}is typing…"),
            [a, b] => div()
                .flex()
                .child(strong(a))
                .child("\u{a0}and\u{a0}")
                .child(strong(b))
                .child("\u{a0}are typing…"),
            _ => div().child("Several people are typing…"),
        };
        row.child(dots).child(text)
    }

    fn render_message(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let Some(msg) = self.messages.get(ix) else {
            return div().into_any_element();
        };
        let space = self.active();
        let prev = ix.checked_sub(1).and_then(|i| self.messages.get(i));
        let new_day =
            prev.is_none_or(|p| day_key(p.id.timestamp_ms()) != day_key(msg.id.timestamp_ms()));
        let continuation = !new_day && prev.is_some_and(|p| p.author == msg.author);
        let compact = self.prefs.density == Density::Compact;
        let mention = self.mentions_me(&msg.text);

        let attachment = self.render_attachment(&t, msg, cx);
        let edited = msg.edited.then(|| {
            div()
                .text_size(px(10.))
                .text_color(t.text3)
                .child("(edited)")
        });
        let body = div()
            .flex()
            .flex_col()
            .when(!msg.text.is_empty() || attachment.is_none(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap(px(6.))
                        .child(message_body(&t, &msg.text))
                        .children(edited),
                )
            })
            .children(attachment);
        let quote = msg
            .reply_to
            .as_ref()
            .map(|r| self.render_reply_quote(&t, r, ix, cx));
        let reactions = self.render_reactions(&t, msg, ix, cx);
        let body = div()
            .flex()
            .flex_col()
            .children(quote)
            .child(body)
            .children(reactions);
        let actions = self.render_message_actions(&t, msg, ix, cx);
        let time = format_time(msg.id.timestamp_ms());
        let flash = self.search.highlight == Some(msg.id);
        let (soft_hover, row_bg) = (
            t.bg_hover_soft,
            if mention || flash {
                Some(t.accent_soft)
            } else {
                None
            },
        );

        let (pt, pb) = match (continuation, compact, ix == 0 || new_day) {
            (true, true, _) => (1., 1.),
            (true, false, _) => (3., 3.),
            (false, true, true) => (2., 1.),
            (false, true, false) => (10., 1.),
            (false, false, true) => (4., 3.),
            (false, false, false) => (18., 3.),
        };
        let group = SharedString::from(format!("msg-{ix}"));
        let mut row = div()
            .w_full()
            .relative()
            .id(("msg", ix))
            .group(group.clone())
            .flex()
            .gap(px(12.))
            .px(px(16.))
            .pt(px(pt))
            .pb(px(pb))
            .when_some(row_bg, |d, c| d.bg(c))
            .when(row_bg.is_none(), |d| d.hover(move |s| s.bg(soft_hover)));

        if continuation {
            let text3 = t.text3;
            row = row
                .child(
                    div()
                        .w(px(36.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .font_family("JetBrains Mono")
                        .text_size(px(10.))
                        .line_height(px(20.))
                        .text_color(transparent())
                        .group_hover(group.clone(), move |s| s.text_color(text3))
                        .child(time),
                )
                .child(div().flex_1().min_w(px(0.)).child(body));
        } else {
            let (name, hue) = self.author(
                space,
                msg.author,
                msg.author_name.as_deref(),
                msg.author_hue,
            );
            let mut o = AvatarOpts::new(32., hue, t.bg2);
            o.pattern = self.prefs.pattern_avatars;
            row = row
                .child(
                    div()
                        .w(px(36.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .pt(px(2.))
                        .child(avatar(&t, &name, o)),
                )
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
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(11.))
                                        .text_color(t.text3)
                                        .child(time),
                                ),
                        )
                        .child(body),
                );
        }

        let row = row.children(actions.map(|a| {
            div()
                .absolute()
                .top(px(-10.))
                .right(px(16.))
                .invisible()
                .group_hover(group.clone(), |s| s.visible())
                .when(
                    self.confirm_delete == Some(msg.id) || self.picker_for == Some(msg.id),
                    |d| d.visible(),
                )
                .child(a)
        }));
        if new_day {
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .pt(px(if ix == 0 { 4. } else { 12. }))
                        .pb(px(8.))
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(div().flex_1().h(px(1.)).bg(t.border))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text3)
                                .child(day_label(msg.id.timestamp_ms())),
                        )
                        .child(div().flex_1().h(px(1.)).bg(t.border)),
                )
                .child(row)
                .into_any_element()
        } else {
            row.into_any_element()
        }
    }

    fn render_members(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("members")
            .relative()
            .w(px(self.members_w))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .px(px(8.))
            .py(px(12.))
            .flex()
            .flex_col()
            .bg(t.bg1)
            .border_l_1()
            .border_color(t.border);
        let Some(space) = self.active() else {
            return col.into_any_element();
        };
        let space_id = space.id;
        let i_owner = space.my_role == Some(Role::Owner);

        struct Row {
            id: EndpointId,
            name: String,
            hue: u16,
            role: Role,
        }
        let mut online = Vec::new();
        let mut idle = Vec::new();
        let mut offline = Vec::new();
        for (id, role) in &space.roles {
            let (name, hue) = if Some(*id) == self.me {
                (self.my_name.clone(), self.my_hue)
            } else {
                let m = space.members.get(id);
                (
                    m.map(|m| m.name.clone())
                        .unwrap_or_else(|| id.fmt_short().to_string()),
                    m.and_then(|m| m.hue)
                        .unwrap_or_else(|| theme::hue_for_key(id.as_bytes())),
                )
            };
            let row = Row {
                id: *id,
                name,
                hue,
                role: *role,
            };
            match space.online.get(id) {
                _ if Some(*id) == self.me && !self.idle => online.push(row),
                _ if Some(*id) == self.me => idle.push(row),
                Some(Presence::Online) => online.push(row),
                Some(Presence::Idle) => idle.push(row),
                _ => offline.push(row),
            }
        }
        let me = self.me;
        online.sort_by_key(|r| (Some(r.id) != me, r.name.to_lowercase()));
        offline.sort_by_key(|r| r.name.to_lowercase());
        idle.sort_by_key(|r| r.name.to_lowercase());

        let render_row = |r: Row, status: Status, cx: &mut Context<Self>| {
            let on = status != Status::Offline;
            let mut o = AvatarOpts::new(26., r.hue, t.bg1);
            o.status = Some(status);
            o.dim = !on;
            o.pattern = self.prefs.pattern_avatars;
            let hover = t.bg_hover;
            let caption = match r.role {
                Role::Owner => Some("owner"),
                Role::Admin => Some("admin"),
                Role::Member => None,
            };
            let can_remove = i_owner && r.role != Role::Owner && Some(r.id) != me;
            let (member, name) = (r.id, r.name.clone());
            div()
                .id(SharedString::from(format!("member-{}", r.id)))
                .py(px(5.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .hover(move |s| s.bg(hover))
                .child(avatar(t, &r.name, o))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if on { t.text } else { t.text3 })
                                .text_ellipsis()
                                .child(r.name),
                        )
                        .children(
                            self.playing(space_id, &r.id)
                                .filter(|_| on)
                                .map(|g| games::playing_line(t, g)),
                        ),
                )
                .children(caption.map(|c| div().text_size(px(11.)).text_color(t.text3).child(c)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        this.menu = Some(MemberMenu {
                            space: space_id,
                            member,
                            name: name.clone(),
                            can_remove,
                            pos: ev.position,
                        });
                        cx.notify();
                    }),
                )
        };
        col = col.child(
            div()
                .px(px(8.))
                .pt(px(8.))
                .pb(px(4.))
                .child(section_label(t, format!("ONLINE — {}", online.len()))),
        );
        for r in online {
            col = col.child(render_row(r, Status::Online, cx));
        }
        if !idle.is_empty() {
            col = col.child(
                div()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(4.))
                    .child(section_label(t, format!("IDLE — {}", idle.len()))),
            );
            for r in idle {
                col = col.child(render_row(r, Status::Idle, cx));
            }
        }
        if !offline.is_empty() {
            col = col.child(
                div()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(4.))
                    .child(section_label(t, format!("OFFLINE — {}", offline.len()))),
            );
            for r in offline {
                col = col.child(render_row(r, Status::Offline, cx));
            }
        }
        // The handle sits outside the scrolling list so it spans the full height.
        div()
            .relative()
            .h_full()
            .flex_none()
            .child(col)
            .child(self.resize_handle(t, Edge::Members, cx))
            .into_any_element()
    }

    /// Right-click menu on a member (SPEC §4.13, without voice controls yet).
    fn render_menu(
        &self,
        t: &Theme,
        menu: &MemberMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let size = window.viewport_size();
        let x = menu.pos.x.min(size.width - gpui::px(250.) * self.ui_scale);
        let y = menu.pos.y.min(size.height - gpui::px(240.) * self.ui_scale);
        let is_me = Some(menu.member) == self.me;
        let (pct, muted_for_me) = self.mix_of(&menu.member);
        let item = |id: &'static str, icon_name: &'static str, label: &'static str, color: Rgba| {
            let hover = t.bg_hover;
            div()
                .id(id)
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(5.))
                .text_size(px(13.))
                .text_color(color)
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(icon(icon_name, 15., color))
                .child(label)
        };
        let member = menu.member;
        let space = menu.space;
        let name = menu.name.clone();
        div()
            .id("menu-catcher")
            .absolute()
            .size_full()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("member-menu")
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(px(240.))
                    .p(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border_strong)
                    .bg(t.bg2)
                    .shadow(vec![shadow(t)])
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(menu.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.))
                                    .text_color(t.text3)
                                    .child(short_id(&menu.member)),
                            ),
                    )
                    .when(!is_me, |d| {
                        let entity = cx.entity();
                        d.child(
                            div()
                                .pt(px(6.))
                                .px(px(8.))
                                .pb(px(10.))
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .justify_between()
                                        .text_size(px(12.))
                                        .text_color(t.text2)
                                        .child("User volume")
                                        .child(
                                            div()
                                                .font_family("JetBrains Mono")
                                                .text_size(px(11.))
                                                .child(format!("{pct}%")),
                                        ),
                                )
                                .child(volume_slider(
                                    t,
                                    "menu-volume",
                                    pct,
                                    t.bg2,
                                    move |v, _, cx| {
                                        entity.update(cx, |this, cx| {
                                            this.set_peer_mix(member, v, muted_for_me, cx)
                                        });
                                    },
                                )),
                        )
                        .child(div().my(px(2.)).h(px(1.)).bg(t.border))
                        .when(!is_me, |d| {
                            d.child(
                                item("menu-message", "message-circle", "Message", t.text).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.menu = None;
                                        this.pending_dm = true;
                                        this.svc.send(Command::StartDm {
                                            via: space,
                                            peer: member,
                                        });
                                        cx.notify();
                                    }),
                                ),
                            )
                        })
                        .child(
                            item("menu-mute-for-me", "volume-x", "Mute for me", t.text)
                                .when(muted_for_me, |d| {
                                    d.child(div().ml_auto().child(icon(
                                        "check",
                                        14.,
                                        t.accent_text,
                                    )))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_peer_mix(member, pct, !muted_for_me, cx);
                                })),
                        )
                    })
                    .child(div().my(px(2.)).h(px(1.)).bg(t.border))
                    .child(
                        item("menu-copy-id", "copy", "Copy node ID", t.text).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    member.to_string(),
                                ));
                                this.menu = None;
                                this.toast(ToastKind::Ok, "Node ID copied", cx);
                            },
                        )),
                    )
                    .when(menu.can_remove, |d| {
                        d.child(
                            item("menu-remove", "trash-2", "Remove from space", t.danger_text)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.svc.send(Command::RemoveMember { space, member });
                                    this.menu = None;
                                    this.toast(
                                        ToastKind::Info,
                                        format!("Removed {name}. Keys rotated."),
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
    }

    // ── invite modal ─────────────────────────────────────────

    fn render_invite(&self, t: &Theme, inv: &Invite, cx: &mut Context<Self>) -> impl IntoElement {
        let space_name = self
            .space(inv.space)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let ticket = inv.ticket.clone();
        div()
            .id("scrim")
            .absolute()
            .size_full()
            .occlude()
            .bg(t.scrim)
            .flex()
            .items_center()
            .justify_center()
            .on_click(cx.listener(|this, _, w, cx| {
                this.invite = None;
                w.focus(&this.composer.focus_handle(cx), cx);
                cx.notify();
            }))
            .child(
                div()
                    .id("invite")
                    .w(px(480.))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(t.border_strong)
                    .bg(t.bg1)
                    .shadow(vec![shadow(t)])
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("Invite to {space_name}")),
                                    )
                                    .child(
                                        div()
                                            .text_color(t.text2)
                                            .line_height(px(19.))
                                            .child("Anyone with this ticket can join. Send it to friends privately."),
                                    ),
                            )
                            .child(
                                div()
                                    .id("invite-close")
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child(icon("x", 16., t.text3))
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        this.invite = None;
                                        w.focus(&this.composer.focus_handle(cx), cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text2)
                                    .child("Invite ticket")
                                    .child(
                                        div()
                                            .font_family("JetBrains Mono")
                                            .text_size(px(11.))
                                            .text_color(t.text3)
                                            .child(ticket.as_ref().map(|t| format!("{} chars", t.len())).unwrap_or_default()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("ticket")
                                    .max_h(px(100.))
                                    .overflow_y_scroll()
                                    .px(px(12.))
                                    .py(px(10.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(if inv.copied { t.ok } else { t.border })
                                    .bg(t.bg0)
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.))
                                    .line_height(px(19.))
                                    .cursor_pointer()
                                    .child(match &ticket {
                                        Some(tk) => div().child(break_anywhere(tk)).into_any_element(),
                                        None => spinner("ticket-spin", 13., t.accent_text),
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.copy_ticket(cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                button(
                                    t,
                                    "copy-ticket",
                                    if inv.copied { "Copied" } else { "Copy ticket" },
                                    Some(if inv.copied { "check" } else { "copy" }),
                                    if ticket.is_some() { Variant::Primary } else { Variant::Disabled },
                                    true,
                                )
                                .flex_1()
                                .on_click(cx.listener(|this, _, _, cx| this.copy_ticket(cx))),
                            )
                            .child(
                                button(t, "share-telegram", "Share via Telegram", Some("send"), Variant::Secondary, true)
                                    .flex_1()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(tk) = this.invite.as_ref().and_then(|i| i.ticket.clone()) {
                                            cx.open_url(&format!("https://t.me/share/url?url={tk}"));
                                            this.toast(ToastKind::Info, "Opening Telegram…", cx);
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(12.))
                            .border_t_1()
                            .border_color(t.border)
                            .flex()
                            .justify_between()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(t.text3)
                            .child(format!(
                                "Expires in {} days · up to {} uses",
                                budz_core::INVITE_TTL.as_secs() / 86_400,
                                budz_core::INVITE_USES
                            ))
                            .child({
                                let hover = t.text;
                                div()
                                    .id("renew-ticket")
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_color(t.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.text_color(hover))
                                    .child(icon("refresh-cw", 12., t.text2))
                                    .child("New ticket")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(inv) = &mut this.invite {
                                            inv.ticket = None;
                                            inv.copied = false;
                                            this.svc.send(Command::RenewTicket { space: inv.space });
                                            this.toast(
                                                ToastKind::Info,
                                                "New ticket. The previous one no longer works.",
                                                cx,
                                            );
                                        }
                                    }))
                            }),
                    ),
            )
    }

    // ── settings ─────────────────────────────────────────────

    fn render_settings(
        &self,
        t: &Theme,
        tab: SettingsTab,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let nav_item = |id: &'static str,
                        icon_name: &'static str,
                        label: &'static str,
                        this_tab: SettingsTab,
                        cx: &mut Context<Self>| {
            let active = tab == this_tab;
            let (hover_bg, hover_fg) = (t.bg_hover, t.text);
            div()
                .id(id)
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when(active, |d| d.bg(t.bg_active).text_color(t.text))
                .when(!active, |d| {
                    d.text_color(t.text2)
                        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                })
                .child(icon(icon_name, 15., if active { t.text } else { t.text2 }))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.overlay = Overlay::Settings(this_tab);
                    cx.notify();
                }))
        };
        let nav = div()
            .w(px(201.))
            .h_full()
            .flex_none()
            .px(px(10.))
            .py(px(20.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .bg(t.bg1)
            .border_r_1()
            .border_color(t.border)
            .child(
                div()
                    .px(px(8.))
                    .pb(px(8.))
                    .child(section_label(t, "SETTINGS")),
            )
            .child(nav_item(
                "tab-profile",
                "user",
                "Profile",
                SettingsTab::Profile,
                cx,
            ))
            .child(nav_item(
                "tab-audio",
                "mic",
                "Audio",
                SettingsTab::Audio,
                cx,
            ))
            .child(nav_item(
                "tab-backup",
                "key-round",
                "Backup",
                SettingsTab::Backup,
                cx,
            ))
            .child(nav_item(
                "tab-relays",
                "radio-tower",
                "Relays",
                SettingsTab::Relays,
                cx,
            ))
            .child(nav_item(
                "tab-appearance",
                "palette",
                "Appearance",
                SettingsTab::Appearance,
                cx,
            ))
            .child(div().flex_1())
            .child(
                div()
                    .px(px(10.))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.))
                    .line_height(px(16.))
                    .text_color(t.text3)
                    .child(format!("GameBudz {}", env!("CARGO_PKG_VERSION")))
                    .child({
                        let hover = t.text;
                        div()
                            .id("check-updates")
                            .text_color(if self.update.is_some() {
                                t.accent_text
                            } else {
                                t.text2
                            })
                            .cursor_pointer()
                            .hover(move |s| s.text_color(hover))
                            .child(match &self.update {
                                Some(m) => format!("Get {} →", m.version),
                                None => "Check for updates".into(),
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.update.is_some() {
                                    cx.open_url(download_url());
                                } else {
                                    this.check_updates(cx);
                                }
                            }))
                    })
                    .children(self.update_status.clone())
                    .child(format!(
                        "node {}",
                        self.me.as_ref().map(short_id).unwrap_or_default()
                    )),
            );

        let content = match tab {
            SettingsTab::Profile => self.render_profile(t, window, cx),
            SettingsTab::Audio => div()
                .flex()
                .flex_col()
                .gap(px(28.))
                .child(self.render_audio_settings(t, cx))
                .child(self.render_shortcut_settings(t, cx))
                .into_any_element(),
            SettingsTab::Backup => self.render_backup_settings(t, cx),
            SettingsTab::Relays => self.render_relays(t, window, cx).into_any_element(),
            SettingsTab::Appearance => self.render_appearance(t, cx).into_any_element(),
        };

        let (close_hover,) = (t.text,);
        div()
            .id("settings-overlay")
            .absolute()
            .size_full()
            // Don't let clicks fall through to the rooms and rail underneath.
            .occlude()
            .flex()
            .bg(t.bg2)
            .child(nav)
            .child(
                div()
                    .id("settings-content")
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(900.))
                            .pt(px(28.))
                            .pr(px(64.))
                            .pb(px(40.))
                            .pl(px(40.))
                            .flex()
                            .flex_col()
                            .gap(px(28.))
                            .child(content),
                    )
                    .child(
                        div()
                            .id("settings-close")
                            .absolute()
                            .top(px(16.))
                            .right(px(16.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(3.))
                            .text_color(t.text3)
                            .cursor_pointer()
                            .hover(move |s| s.text_color(close_hover))
                            .child(
                                div()
                                    .size(px(30.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(t.border_strong)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon("x", 15., t.text3)),
                            )
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(10.))
                                    .child("ESC"),
                            )
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.overlay = Overlay::None;
                                w.focus(&this.composer.focus_handle(cx), cx);
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_profile(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        const HUES: [u16; 12] = [0, 25, 45, 90, 140, 170, 195, 215, 250, 280, 310, 335];
        let draft = self.name_input.read(cx).text().trim().to_owned();
        let valid = !draft.is_empty() && draft.chars().count() <= 32;
        let changed = draft != self.my_name || self.hue_draft != self.my_hue;
        let preview = if draft.is_empty() {
            self.my_name.clone()
        } else {
            draft.clone()
        };

        let mut swatches = div().flex().flex_wrap().gap(px(8.));
        for (i, hue) in HUES.into_iter().enumerate() {
            let selected = self.hue_draft == hue;
            let ring = t.text;
            swatches = swatches.child(
                div()
                    .id(("hue", i))
                    .size(px(28.))
                    .rounded_full()
                    .bg(theme::avatar_bg(hue))
                    .cursor_pointer()
                    .when(selected, |d| d.border_2().border_color(ring))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hue_draft = hue;
                        cx.notify();
                    })),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child("Profile"))
                    .child(div().text_color(t.text2).line_height(px(19.)).child(
                        "How friends see you in every space. Changes reach everyone online right away; others see them when they're back.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(avatar(t, &preview, AvatarOpts::new(64., self.hue_draft, t.bg0)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(preview))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(t.text3)
                                    .child(self.me.as_ref().map(short_id).unwrap_or_default()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::MEDIUM).child("Display name"))
                    .child(field(t, &self.name_input, window, cx, false).max_w(px(360.)).bg(t.bg2)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_weight(FontWeight::MEDIUM).child("Avatar color"))
                    .child(swatches),
            )
            .child(
                // A flex row keeps the button at its natural width.
                div().flex().child(
                    button(
                        t,
                        "save-profile",
                        "Save",
                        Some("check"),
                        if valid && changed { Variant::Primary } else { Variant::Disabled },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.save_profile(cx))),
                ),
            )
            .into_any_element()
    }

    fn render_relays(
        &self,
        t: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let relays = self.profile.relays();
        let valid = parse_relay(self.relay_input.read(cx).text().trim()).is_some();
        let mut card = div()
            .rounded(px(8.))
            .border_1()
            .border_color(t.border)
            .bg(t.bg1)
            .flex()
            .flex_col();
        if relays.is_empty() {
            card = card.child(
                div()
                    .h(px(44.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(t.border)
                    .text_color(t.text3)
                    .child("No relays yet. Without one, friends must be on the same network or reachable directly."),
            );
        }
        for (i, url) in relays.iter().enumerate() {
            let u = url.clone();
            card = card.child(
                div()
                    .h(px(44.))
                    .pl(px(14.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(div().size(px(8.)).rounded_full().bg(t.text3))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .child(url.to_string()),
                    )
                    .child(div().text_size(px(12.)).text_color(t.text3).child("Saved"))
                    .child(
                        icon_button(t, ("remove-relay", i), "trash-2", 28., IconState::Normal)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_relay(&u, cx))),
                    ),
            );
        }
        card = card.child(
            div()
                .p(px(10.))
                .flex()
                .gap(px(8.))
                .child(
                    field(t, &self.relay_input, window, cx, false)
                        .flex_1()
                        .bg(t.bg2)
                        .font_family("JetBrains Mono"),
                )
                .child(
                    button(
                        t,
                        "add-relay",
                        "Add relay",
                        Some("plus"),
                        if valid {
                            Variant::Primary
                        } else {
                            Variant::Disabled
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, w, cx| this.add_relay(w, cx))),
                ),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child("Relays"))
                    .child(div().text_color(t.text2).line_height(px(19.)).child(
                        "GameBudz connects to friends directly when it can. Relays help peers find each other and carry traffic when a direct connection isn't possible.",
                    )),
            )
            .child(card)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.text3)
                    .child("Changes apply right away to all spaces on this device. Relays from invite tickets are added automatically."),
            )
            .children(self.render_share_relays(t, cx))
    }

    /// For spaces we administer: push this device's relay list to every member,
    /// e.g. to move a space off a blocked relay without sending new invites.
    fn render_share_relays(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let admin_spaces: Vec<(SpaceId, String)> = self
            .spaces
            .iter()
            .filter(|s| s.my_role >= Some(Role::Admin))
            .map(|s| (s.id, s.name.clone()))
            .collect();
        if admin_spaces.is_empty() {
            return None;
        }
        let mut card = div()
            .rounded(px(8.))
            .border_1()
            .border_color(t.border)
            .bg(t.bg1)
            .flex()
            .flex_col();
        for (i, (id, name)) in admin_spaces.into_iter().enumerate() {
            card = card.child(
                div()
                    .h(px(48.))
                    .pl(px(14.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(t.border))
                    .child(div().flex_1().overflow_hidden().text_ellipsis().child(name))
                    .child(
                        button(
                            t,
                            ("share-relays", i),
                            "Share",
                            Some("share-2"),
                            Variant::Secondary,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.share_relays(id, cx))),
                    ),
            );
        }
        Some(
            div()
                .mt(px(8.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Share with a space"))
                .child(div().text_color(t.text2).line_height(px(19.)).child(
                    "If a relay gets blocked, set up a new one, add it above, and share. Every member switches to this list right away, with no new invites needed.",
                ))
                .child(card)
                .into_any_element(),
        )
    }

    fn render_appearance(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.prefs;
        let theme_card = |id: &'static str,
                          label: &'static str,
                          mode: Mode,
                          cols: [Rgba; 3],
                          bar: Rgba,
                          accent: Rgba,
                          cx: &mut Context<Self>| {
            let selected = p.mode == mode;
            div()
                .id(id)
                .flex_1()
                .p(px(8.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .rounded(px(10.))
                .bg(t.bg1)
                .border_color(if selected { t.accent } else { t.border })
                .when(selected, |d| d.border_2())
                .when(!selected, |d| d.border_1())
                .cursor_pointer()
                .child(
                    div()
                        .h(px(70.))
                        .flex()
                        .rounded(px(6.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(t.border)
                        .child(div().w(relative(0.16)).bg(cols[0]))
                        .child(
                            div()
                                .w(relative(0.30))
                                .bg(cols[1])
                                .px(px(6.))
                                .py(px(8.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(div().w(relative(0.8)).h(px(5.)).rounded(px(2.)).bg(bar))
                                .child(div().w(relative(0.6)).h(px(5.)).rounded(px(2.)).bg(bar)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .bg(cols[2])
                                .p(px(8.))
                                .flex()
                                .flex_col()
                                .justify_end()
                                .gap(px(4.))
                                .child(div().w(relative(0.7)).h(px(5.)).rounded(px(2.)).bg(bar))
                                .child(div().w(px(24.)).h(px(8.)).rounded(px(2.)).bg(accent)),
                        ),
                )
                .child(
                    div()
                        .px(px(2.))
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, w, cx| {
                    let mut np = this.prefs;
                    np.mode = mode;
                    this.set_prefs(np, w, cx);
                }))
        };
        let dark = Theme::new(true, p.accent);
        let light = Theme::new(false, p.accent);

        let setting_row = |title: &'static str, desc: &'static str, control: AnyElement| {
            // Wraps the control under the text when the window is narrow.
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(240.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(div().text_size(px(12.)).text_color(t.text3).child(desc)),
                )
                .child(div().flex_none().child(control))
        };

        let mut accents = div().flex().gap(px(8.));
        for a in Accent::ALL {
            let selected = p.accent == a;
            accents = accents.child(
                div()
                    .id(SharedString::from(format!("accent-{}", a.key())))
                    .size(px(26.))
                    .rounded_full()
                    .border_2()
                    .border_color(if selected { t.text } else { transparent() })
                    .p(px(2.))
                    .cursor_pointer()
                    .child(div().size_full().rounded_full().bg(a.swatch()))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let mut np = this.prefs;
                        np.accent = a;
                        this.set_prefs(np, w, cx);
                    })),
            );
        }

        let density = segmented(t)
            .child(
                segment(
                    t,
                    "density-compact",
                    "Compact",
                    p.density == Density::Compact,
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    let mut np = this.prefs;
                    np.density = Density::Compact;
                    this.set_prefs(np, w, cx);
                })),
            )
            .child(
                segment(
                    t,
                    "density-comfortable",
                    "Comfortable",
                    p.density == Density::Comfortable,
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    let mut np = this.prefs;
                    np.density = Density::Comfortable;
                    this.set_prefs(np, w, cx);
                })),
            );
        let mut notify = segmented(t);
        for (key, label, mode) in [
            ("notify-all", "All", NotifyMode::All),
            ("notify-mentions", "Mentions", NotifyMode::Mentions),
            ("notify-off", "Off", NotifyMode::Off),
        ] {
            notify = notify.child(
                segment(t, key, label, p.notify == mode).on_click(cx.listener(
                    move |this, _, w, cx| {
                        let mut np = this.prefs;
                        np.notify = mode;
                        this.set_prefs(np, w, cx);
                    },
                )),
            );
        }
        let mut ui_size = segmented(t).child(
            segment(t, "ui-auto", "Auto", p.ui_size == 0)
                .on_click(cx.listener(|this, _, w, cx| this.set_ui_size(0, w, cx))),
        );
        for size in [100u16, 110, 125, 140, 160] {
            ui_size = ui_size.child(
                segment(
                    t,
                    SharedString::from(format!("ui-{size}")),
                    &format!("{size}%"),
                    p.ui_size == size,
                )
                .on_click(cx.listener(move |this, _, w, cx| this.set_ui_size(size, w, cx))),
            );
        }
        let avatars = segmented(t)
            .child(
                segment(t, "avatars-initials", "Initials", !p.pattern_avatars).on_click(
                    cx.listener(|this, _, w, cx| {
                        let mut np = this.prefs;
                        np.pattern_avatars = false;
                        this.set_prefs(np, w, cx);
                    }),
                ),
            )
            .child(
                segment(t, "avatars-pattern", "Pattern", p.pattern_avatars).on_click(cx.listener(
                    |this, _, w, cx| {
                        let mut np = this.prefs;
                        np.pattern_avatars = true;
                        this.set_prefs(np, w, cx);
                    },
                )),
            );

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Appearance"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Theme"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(theme_card(
                                "theme-dark",
                                "Dark",
                                Mode::Dark,
                                [dark.bg0, dark.bg1, dark.bg2],
                                dark.border_strong,
                                dark.accent,
                                cx,
                            ))
                            .child(theme_card(
                                "theme-light",
                                "Light",
                                Mode::Light,
                                [light.bg0, light.bg1, light.bg2],
                                light.border_strong,
                                light.accent,
                                cx,
                            ))
                            .child(theme_card(
                                "theme-system",
                                "Match system",
                                Mode::System,
                                [dark.bg0, light.bg1, light.bg2],
                                theme::oklch(0.6, 0.008, 70.),
                                light.accent,
                                cx,
                            )),
                    ),
            )
            .child(setting_row(
                "Accent",
                "Highlight color for buttons, mentions and focus.",
                accents.into_any_element(),
            ))
            .child(setting_row(
                "Desktop notifications",
                "When the app isn't focused or you're in another room. Muted rooms (bell icon) only notify for @mentions.",
                notify.into_any_element(),
            ))
            .child(setting_row(
                "Interface size",
                "Scales text and controls. Auto picks a larger size on big displays. Shortcut: Ctrl/Cmd + and −.",
                ui_size.into_any_element(),
            ))
            .child(setting_row(
                "Message density",
                "Spacing between message groups.",
                density.into_any_element(),
            ))
            .child(setting_row(
                "Generated avatars",
                "How people without a picture are drawn. Nothing is uploaded.",
                avatars.into_any_element(),
            ))
            .child(setting_row(
                "Sounds",
                "Play a sound when friends come online or leave.",
                toggle(t, "sounds-toggle", p.sounds)
                    .on_click(cx.listener(|this, _, w, cx| {
                        let mut np = this.prefs;
                        np.sounds = !np.sounds;
                        this.set_prefs(np, w, cx);
                        if np.sounds {
                            sounds::play(Sound::Join);
                        }
                    }))
                    .into_any_element(),
            ))
    }

    // ── toasts ───────────────────────────────────────────────

    fn render_toasts(&self, t: &Theme) -> impl IntoElement {
        div()
            .absolute()
            .right(px(16.))
            .bottom(px(76.))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(8.))
            .children(self.toasts.iter().map(|toast| {
                let (name, color) = match toast.kind {
                    ToastKind::Ok => ("circle-check", t.ok),
                    ToastKind::Info => ("info", t.accent_text),
                    ToastKind::Err => ("circle-alert", t.danger_text),
                };
                div()
                    .h(px(36.))
                    .pl(px(12.))
                    .pr(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border_strong)
                    .bg(t.bg2)
                    .shadow(vec![shadow(t)])
                    .text_size(px(13.))
                    .child(icon(name, 15., color))
                    .child(toast.text.clone())
            }))
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.compute_layout(window, cx);
        self.drop_stale_frames(window);
        if std::mem::take(&mut self.clear_composer) {
            self.composer.update(cx, |i, cx| i.reset(window, cx));
        }
        let t = cx.theme().clone();
        let onboarding = matches!(self.overlay, Overlay::Onboarding(..));

        let app_row: AnyElement = match &self.overlay {
            Overlay::Onboarding(ob, _) => ob.clone().into_any_element(),
            _ => div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .child(self.render_rail(&t, cx))
                .child(self.render_sidebar(&t, cx))
                .child(self.render_main(&t, window, cx))
                .when_some(
                    match self.overlay {
                        Overlay::Settings(tab) => Some(tab),
                        _ => None,
                    },
                    |d, tab| d.child(self.render_settings(&t, tab, window, cx)),
                )
                .into_any_element(),
        };

        div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, window, cx| {
                this.mark_active();
                if let Some(edge) = this.resizing {
                    this.drag_edge(edge, f32::from(ev.position.x), window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    if this.resizing.take().is_some() {
                        this.prefs.save(&this.profile);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &FindMessages, w, cx| this.open_search(w, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, w, cx| this.zoom(1, w, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, w, cx| this.zoom(-1, w, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, w, cx| this.set_ui_size(0, w, cx)))
            .when(self.resizing.is_some(), |d| d.cursor_col_resize())
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                this.mark_active();
                if this.record_shortcut(&ev.keystroke, cx) {
                    cx.stop_propagation();
                    return;
                }
                let typing = this.composer.read(cx).is_focused(window)
                    || this.relay_input.read(cx).is_focused(window);
                if ev.keystroke.key == "v" && !typing && !ev.is_held {
                    this.set_ptt(true, cx);
                }
            }))
            .capture_key_up(cx.listener(|this, ev: &gpui::KeyUpEvent, _, cx| {
                if ev.keystroke.key == "v" {
                    this.set_ptt(false, cx);
                }
            }))
            .on_action(cx.listener(Self::dismiss))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg2)
            .text_color(t.text)
            .font_family("Instrument Sans")
            .text_size(px(13.))
            .child(self.render_titlebar(&t, onboarding, window))
            .child(div().flex_1().min_h(px(0.)).flex().child(app_row))
            .when_some(self.invite.as_ref(), |d, inv| {
                d.child(self.render_invite(&t, inv, cx))
            })
            .when_some(self.menu.as_ref(), |d, m| {
                d.child(self.render_menu(&t, m, window, cx))
            })
            .child(self.render_toasts(&t))
    }
}

// ── helpers ──────────────────────────────────────────────────

pub fn apply_theme(prefs: &Prefs, window: &Window, cx: &mut gpui::App) {
    let dark = match prefs.mode {
        Mode::Dark => true,
        Mode::Light => false,
        Mode::System => matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        ),
    };
    cx.set_global(Theme::new(dark, prefs.accent));
    cx.refresh_windows();
}

/// Where "Update" sends you for this platform.
fn download_url() -> &'static str {
    if cfg!(target_os = "macos") {
        "https://budz.win/download/macos"
    } else if cfg!(target_os = "windows") {
        "https://budz.win/download/windows"
    } else {
        "https://budz.win/download/linux-appimage"
    }
}

fn shadow(t: &Theme) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: t.shadow,
        offset: gpui::point(gpui::px(0.), gpui::px(12.)),
        blur_radius: gpui::px(32.),
        spread_radius: gpui::px(0.),
        inset: false,
    }
}

fn count_badge(t: &Theme, n: u32) -> impl IntoElement {
    div()
        .min_w(px(16.))
        .h(px(16.))
        .px(px(4.))
        .rounded(px(8.))
        .bg(t.accent)
        .text_color(t.accent_fg)
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .flex()
        .items_center()
        .justify_center()
        .child(n.to_string())
}

/// Message text with `@mentions` highlighted.
impl Workspace {
    /// Hover toolbar: edit for our own messages, delete for ours (or anyone's as admin).
    fn render_message_actions(
        &self,
        t: &Theme,
        msg: &ChatMessage,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mine = Some(msg.author) == self.me;
        let admin = self
            .active()
            .is_some_and(|s| s.my_role >= Some(Role::Admin));
        let id = msg.id;
        let arming = self.confirm_delete == Some(id);
        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(t.border)
            .bg(t.bg1)
            .shadow_sm();
        if self.picker_for == Some(id) {
            for (i, emoji) in QUICK_REACTIONS.iter().enumerate() {
                let hover = t.bg_hover;
                bar = bar.child(
                    div()
                        .id(("pick", ix * 16 + i))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .text_size(px(17.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .child(*emoji)
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_reaction(id, emoji, cx)),
                        ),
                );
            }
            return Some(bar.into_any_element());
        }
        bar = bar
            .child(
                icon_button(t, ("react-msg", ix), "smile-plus", 26., IconState::Normal).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.picker_for = Some(id);
                        cx.notify();
                    }),
                ),
            )
            .child(
                icon_button(
                    t,
                    ("reply-msg", ix),
                    "corner-up-left",
                    26.,
                    IconState::Normal,
                )
                .on_click(cx.listener(move |this, _, w, cx| this.start_reply(id, w, cx))),
            );
        if mine && msg.file.is_none() {
            bar = bar.child(
                icon_button(t, ("edit-msg", ix), "pencil", 26., IconState::Normal)
                    .on_click(cx.listener(move |this, _, w, cx| this.start_edit(id, w, cx))),
            );
        }
        if !mine && !admin {
            return Some(bar.into_any_element());
        }
        let danger = t.danger;
        bar = bar.child(
            icon_button(
                t,
                ("delete-msg", ix),
                "trash-2",
                26.,
                if arming {
                    IconState::Danger
                } else {
                    IconState::Normal
                },
            )
            .when(arming, |d| d.bg(danger.opacity(0.15)))
            .on_click(cx.listener(move |this, _, _, cx| this.delete_message(id, cx))),
        );
        if arming {
            bar = bar.child(
                div()
                    .pr(px(6.))
                    .text_size(px(11.))
                    .text_color(t.danger_text)
                    .child("Click again to delete"),
            );
        }
        Some(bar.into_any_element())
    }
}

/// One click in the hover toolbar's picker.
const QUICK_REACTIONS: [&str; 8] = ["👍", "❤️", "😂", "🔥", "😮", "😢", "🎉", "👀"];

impl Workspace {
    /// The quoted line above a reply; clicking it scrolls to the original.
    fn render_reply_quote(
        &self,
        t: &Theme,
        r: &budz_core::ReplyPreview,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = r.id;
        let (name, text) = match r.author {
            Some(author) => (
                self.author(self.active(), author, r.author_name.as_deref(), None)
                    .0,
                r.text.replace('\n', " "),
            ),
            None => (String::new(), "Original message unavailable".into()),
        };
        let hover = t.text;
        div()
            .id(("quote", ix))
            .flex()
            .items_center()
            .gap(px(6.))
            .pb(px(2.))
            .text_size(px(12.))
            .text_color(t.text3)
            .cursor_pointer()
            .hover(move |s| s.text_color(hover))
            .child(icon("corner-up-left", 12., t.text3))
            .when(!name.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.accent_text)
                        .child(name),
                )
            })
            .child(
                div()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(text),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(i) = this.messages.iter().position(|m| m.id == target) {
                    this.list.scroll_to_reveal_item(i);
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// Reaction chips under a message; ours are highlighted, click toggles.
    fn render_reactions(
        &self,
        t: &Theme,
        msg: &ChatMessage,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if msg.reactions.is_empty() {
            return None;
        }
        let mut row = div().flex().flex_wrap().gap(px(4.)).pt(px(4.));
        for (i, r) in msg.reactions.iter().enumerate() {
            let mine = self.me.is_some_and(|me| r.by.contains(&me));
            let (id, emoji) = (msg.id, r.emoji.clone());
            let hover = t.bg_hover;
            row = row.child(
                div()
                    .id(("reaction", ix * 64 + i))
                    .h(px(24.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(if mine { t.accent } else { t.border })
                    .bg(if mine { t.accent_soft } else { t.bg3 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(div().text_size(px(14.)).child(r.emoji.clone()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if mine { t.accent_text } else { t.text2 })
                            .child(r.by.len().to_string()),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_reaction(id, &emoji, cx)),
                    ),
            );
        }
        Some(row.into_any_element())
    }
}

fn message_body(t: &Theme, text: &str) -> impl IntoElement {
    let mut highlights = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            if i > start + 1 {
                highlights.push((
                    start..i,
                    HighlightStyle {
                        color: Some(t.accent_text.into()),
                        background_color: Some(t.accent_soft.into()),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
        } else {
            i += 1;
        }
    }
    div()
        .text_size(px(14.))
        .line_height(px(20.))
        .child(StyledText::new(text.to_owned()).with_highlights(highlights))
}

/// Long unbroken strings (tickets) need explicit break opportunities.
pub(crate) fn break_anywhere(s: &str) -> String {
    s.chars()
        .enumerate()
        .flat_map(|(i, c)| {
            (i > 0 && i % 8 == 0)
                .then_some('\u{200B}')
                .into_iter()
                .chain(std::iter::once(c))
        })
        .collect()
}

fn parse_relay(raw: &str) -> Option<RelayUrl> {
    let ok_scheme = ["http://", "https://", "ws://", "wss://"]
        .iter()
        .any(|s| raw.starts_with(s));
    let host = raw.split("://").nth(1)?.split('/').next()?;
    (ok_scheme && host.contains('.') || host.starts_with("localhost"))
        .then(|| raw.parse().ok())
        .flatten()
}

fn local(ms: u64) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ms as i64).single()
}

fn day_key(ms: u64) -> Option<chrono::NaiveDate> {
    local(ms).map(|t| t.date_naive())
}

fn day_label(ms: u64) -> String {
    let today = chrono::Local::now().date_naive();
    match day_key(ms) {
        Some(d) if d == today => "Today".into(),
        Some(d) if Some(d) == today.pred_opt() => "Yesterday".into(),
        Some(d) => d.format("%e %B %Y").to_string().trim().to_owned(),
        None => String::new(),
    }
}

fn format_time(ms: u64) -> String {
    local(ms)
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default()
}

use gpui::relative;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
