//! Voice UI (SPEC §4.4–4.6, §5.2, §5.5 Audio): sidebar roster, voice bar,
//! voice room screen and audio settings. A child module of `workspace`.

use crate::theme::px;
use budz_core::{EndpointId, RoomKind, SpaceId, VoiceState, service::Command};
use gpui::{AnyElement, Context, FontWeight, Rgba, SharedString, Window, div, prelude::*};

use super::{MemberMenu, SpaceState, ToastKind, Workspace};
use crate::{
    components::{
        AvatarOpts, IconState, avatar, icon, icon_button, segment, segmented, toggle, volume_slider,
    },
    sounds::{self, Sound},
    theme::{self, Theme},
};

/// A person shown in a voice room.
pub(super) struct Participant {
    pub(super) id: EndpointId,
    pub(super) name: String,
    pub(super) hue: u16,
    pub(super) muted: bool,
    pub(super) deafened: bool,
    pub(super) speaking: bool,
    pub(super) me: bool,
}

const METER_SEGMENTS: usize = 40;
const METER_MIN_DB: f32 = -60.0;

impl Workspace {
    pub(super) fn in_voice_room(&self, space: SpaceId, room: &str) -> bool {
        self.voice
            .as_ref()
            .is_some_and(|(s, r)| *s == space && r == room)
    }

    pub(super) fn join_voice(&mut self, space: SpaceId, room: String, cx: &mut Context<Self>) {
        if self.in_voice_room(space, &room) {
            self.voice_screen = true;
            cx.notify();
            return;
        }
        let p = self.prefs;
        self.svc.send(Command::InputMode(p.input_mode()));
        self.svc.send(Command::AudioProcessing {
            echo_cancellation: p.echo_cancellation,
            noise_suppression: p.noise_suppression,
        });
        self.svc.send(Command::JoinVoice {
            space,
            room: room.clone(),
        });
        self.svc.send(Command::VoiceFlags {
            muted: self.muted,
            deafened: self.deafened,
        });
        let name = self
            .space(space)
            .and_then(|s| s.rooms.iter().find(|r| r.id == room))
            .map(|r| r.name.clone())
            .unwrap_or_default();
        self.voice = Some((space, room));
        self.voice_screen = true;
        if p.sounds {
            sounds::play(Sound::Join);
        }
        self.toast(ToastKind::Info, format!("Joined {name}"), cx);
    }

    pub(super) fn leave_voice(&mut self, cx: &mut Context<Self>) {
        if self.voice.take().is_none() {
            return;
        }
        self.end_screen();
        self.svc.send(Command::LeaveVoice);
        self.voice_screen = false;
        self.speaking.clear();
        self.receiving.clear();
        self.transmitting = false;
        if self.prefs.sounds {
            sounds::play(Sound::Leave);
        }
        cx.notify();
    }

    /// Right-click on a voice participant (never ourselves).
    fn open_participant_menu(
        &mut self,
        space: SpaceId,
        peer: EndpointId,
        name: String,
        pos: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if Some(peer) == self.me {
            return;
        }
        let can_remove = self.space(space).is_some_and(|s| {
            s.my_role == Some(budz_core::Role::Owner)
                && s.roles
                    .get(&peer)
                    .is_some_and(|r| *r != budz_core::Role::Owner)
        });
        self.menu = Some(MemberMenu {
            space,
            member: peer,
            name,
            can_remove,
            pos,
        });
        cx.notify();
    }

    pub(super) fn send_voice_flags(&self) {
        if self.voice.is_some() {
            self.svc.send(Command::VoiceFlags {
                muted: self.muted,
                deafened: self.deafened,
            });
        }
    }

    /// Push-to-talk key (in-window; a global hotkey would steal the key from other apps).
    pub(super) fn set_ptt(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.voice.is_some() && self.prefs.push_to_talk && self.ptt_down != down {
            self.ptt_down = down;
            self.svc.send(Command::Ptt(down));
            cx.notify();
        }
    }

    pub(super) fn participants(&self, space: &SpaceState, room: &str) -> Vec<Participant> {
        let mut out = Vec::new();
        if self.in_voice_room(space.id, room)
            && let Some(me) = self.me
        {
            out.push(Participant {
                id: me,
                name: self.my_name.clone(),
                hue: self.my_hue,
                muted: self.muted,
                deafened: self.deafened,
                speaking: self.transmitting,
                me: true,
            });
        }
        let mut others: Vec<Participant> = space
            .voice
            .iter()
            .filter(|(id, st)| st.room == room && Some(**id) != self.me)
            .map(|(id, st)| {
                let m = space.members.get(id);
                Participant {
                    id: *id,
                    name: m
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| id.fmt_short().to_string()),
                    hue: m
                        .and_then(|m| m.hue)
                        .unwrap_or_else(|| theme::hue_for_key(id.as_bytes())),
                    muted: st.muted,
                    deafened: st.deafened,
                    speaking: self.speaking.contains(id),
                    me: false,
                }
            })
            .collect();
        others.sort_by_key(|p| p.name.to_lowercase());
        out.extend(others);
        out
    }

    /// "Direct P2P · 24 ms" / "Via relay-eu1 · 61 ms" / "Waiting for others" (SPEC §5.6).
    pub(super) fn net_string(&self, space: &SpaceState, room: &str) -> String {
        let peers: Vec<EndpointId> = space
            .voice
            .iter()
            .filter(|(id, st)| st.room == room && Some(**id) != self.me)
            .map(|(id, _)| *id)
            .collect();
        if peers.is_empty() {
            return "Waiting for others".into();
        }
        let links: Vec<_> = peers.iter().filter_map(|p| self.links.get(p)).collect();
        if links.is_empty() {
            return "Connecting…".into();
        }
        let rtt = links.iter().map(|l| l.rtt_ms).max().unwrap_or(0);
        if links.iter().all(|l| l.direct) {
            format!("Direct P2P · {rtt} ms")
        } else {
            let host = links
                .iter()
                .find_map(|l| l.relay.clone())
                .unwrap_or_else(|| "relay".into());
            format!("Via {} · {rtt} ms", host.split('.').next().unwrap_or(&host))
        }
    }

    /// Voice room rows with their participants, for the sidebar.
    pub(super) fn render_voice_rooms(
        &self,
        t: &Theme,
        space: &SpaceState,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for r in space.rooms.iter().filter(|r| r.kind == RoomKind::Voice) {
            let joined = self.in_voice_room(space.id, &r.id);
            let people = self.participants(space, &r.id);
            let active = joined && self.voice_screen;
            let (hover_bg, hover_fg) = (t.bg_hover, t.text);
            let (space_id, room_id) = (space.id, r.id.clone());
            out.push(
                div()
                    .id(SharedString::from(format!("voice-{}", r.id)))
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if joined { t.text } else { t.text3 })
                    .when(active, |d| d.bg(t.bg_active))
                    .when(!active, |d| {
                        d.hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    })
                    .cursor_pointer()
                    .child(icon("volume-2", 15., if joined { t.ok } else { t.text3 }))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(r.name.clone()),
                    )
                    .when(!people.is_empty(), |d| {
                        d.child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.text3)
                                .child(people.len().to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.join_voice(space_id, room_id.clone(), cx)
                    }))
                    .into_any_element(),
            );
            for p in people {
                let (pid, pname, space_id) = (p.id, p.name.clone(), space.id);
                let muted_for_me = self.mix_of(&p.id).1;
                let mut o = AvatarOpts::new(18., p.hue, t.bg1);
                o.speaking = p.speaking && !p.muted;
                o.pattern = self.prefs.pattern_avatars;
                let hover = t.bg_hover;
                out.push(
                    div()
                        .h(px(26.))
                        .pl(px(30.))
                        .pr(px(8.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(6.))
                        .hover(move |s| s.bg(hover))
                        .child(avatar(t, &p.name, o))
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(13.))
                                .text_color(if p.speaking { t.text } else { t.text2 })
                                .child(p.name),
                        )
                        .when(muted_for_me, |d| d.child(icon("volume-x", 12., t.text3)))
                        .when(p.muted && !p.deafened, |d| {
                            d.child(icon("mic-off", 12., t.danger_text))
                        })
                        .when(p.deafened, |d| {
                            d.child(icon("headphone-off", 12., t.danger_text))
                        })
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.open_participant_menu(
                                    space_id,
                                    pid,
                                    pname.clone(),
                                    ev.position,
                                    cx,
                                )
                            }),
                        )
                        .into_any_element(),
                );
            }
        }
        out
    }

    fn ptt_strip(&self, t: &Theme, compact: bool) -> AnyElement {
        let p = self.prefs;
        let mic_off = self.muted || self.deafened;
        let (icon_name, label, bg, fg, border, hint): (&str, &str, Rgba, Rgba, Rgba, bool) =
            if mic_off {
                (
                    "mic-off",
                    "Mic muted",
                    t.danger_soft,
                    t.danger_text,
                    crate::components::transparent(),
                    false,
                )
            } else if p.push_to_talk && self.ptt_down {
                (
                    "mic",
                    "Transmitting",
                    t.accent_soft,
                    t.accent_text,
                    t.accent,
                    false,
                )
            } else if p.push_to_talk {
                ("keyboard", "Push to talk", t.bg3, t.text2, t.border, true)
            } else if self.transmitting {
                (
                    "audio-lines",
                    "Voice activity · sending",
                    t.accent_soft,
                    t.accent_text,
                    t.accent,
                    false,
                )
            } else {
                (
                    "audio-lines",
                    "Voice activity",
                    t.bg3,
                    t.text2,
                    t.border,
                    false,
                )
            };
        div()
            .h(px(if compact { 26. } else { 36. }))
            .px(px(if compact { 8. } else { 12. }))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .rounded(px(if compact { 6. } else { 7. }))
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(icon_name, 13., fg))
            .child(div().when(compact, |d| d.flex_1()).child(label))
            .when(hint, |d| {
                d.when(compact, |d| {
                    d.child(div().text_size(px(11.)).text_color(t.text3).child("hold"))
                })
                .child(keycap(t, "V"))
            })
            .into_any_element()
    }

    /// The panel above the user panel while in voice (SPEC §4.5).
    pub(super) fn render_voice_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (space_id, room_id) = self.voice.clone()?;
        let space = self.space(space_id)?;
        let room = space
            .rooms
            .iter()
            .find(|r| r.id == room_id)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        Some(
            div()
                .flex_none()
                .pt(px(10.))
                .px(px(10.))
                .pb(px(8.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .border_t_1()
                .border_color(t.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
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
                                        .items_center()
                                        .gap(px(6.))
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ok)
                                        .child(div().size(px(7.)).rounded_full().bg(t.ok))
                                        .child("Voice connected"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .overflow_hidden()
                                        .text_size(px(12.))
                                        .text_color(t.text2)
                                        .child(format!("{room}\u{a0}"))
                                        .child(
                                            div()
                                                .text_color(t.text3)
                                                .child(format!("· {}", space.name)),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(10.))
                                        .text_color(t.text3)
                                        .child(self.net_string(space, &room_id)),
                                ),
                        )
                        .child(
                            icon_button(t, "open-voice", "layout-grid", 28., IconState::Normal)
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    if this.active_space != Some(space_id) {
                                        this.select_space(space_id, w, cx);
                                    }
                                    this.voice_screen = true;
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button(t, "leave-voice", "phone-off", 28., IconState::Danger)
                                .on_click(cx.listener(|this, _, _, cx| this.leave_voice(cx))),
                        ),
                )
                .child(self.ptt_strip(t, true))
                .into_any_element(),
        )
    }

    /// The voice room screen (SPEC §5.2), replacing chat and members.
    pub(super) fn render_voice_screen(
        &self,
        t: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (space_id, room_id) = self.voice.clone()?;
        let space = self.space(space_id)?;
        let room = space
            .rooms
            .iter()
            .find(|r| r.id == room_id)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let people = self.participants(space, &room_id);

        // Columns: auto-fill, min 230 wide, 12 gap, 16 padding.
        let main_w = self.design_width(window) - 61. - self.sidebar_w;
        let cols = (((main_w - 32. + 12.) / (230. + 12.)).floor() as usize).max(1);
        let mut grid = div().flex().flex_col().gap(px(12.));
        for row in people.chunks(cols) {
            let mut r = div().flex().gap(px(12.));
            for p in row {
                r = r.child(self.render_tile(t, space_id, p, cx).flex_1());
            }
            for _ in row.len()..cols {
                r = r.child(div().flex_1());
            }
            grid = grid.child(r);
        }

        let mic_off = self.muted || self.deafened;
        let dock_btn = |id: &'static str, name: &'static str, danger: bool| {
            div()
                .id(id)
                .w(px(40.))
                .h(px(36.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if danger { t.danger_soft } else { t.bg3 })
                .child(icon(
                    name,
                    17.,
                    if danger { t.danger_text } else { t.text2 },
                ))
        };

        Some(
            div()
                .flex_1()
                .h_full()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .bg(t.bg2)
                .child(
                    div()
                        .h(px(44.))
                        .flex_none()
                        .pl(px(16.))
                        .pr(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .border_b_1()
                        .border_color(t.border)
                        .child(icon("volume-2", 17., t.ok))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(room),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.text3)
                                .child(format!("{} connected", people.len())),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.text3)
                                .child(self.net_string(space, &room_id)),
                        ),
                )
                .when_some(self.render_screen_stage(t, cx), |d, stage| {
                    d.child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .flex()
                            .p(px(16.))
                            .pb(px(0.))
                            .child(stage),
                    )
                })
                .child(
                    div()
                        .id("tiles")
                        .when(self.screen.watching.is_none(), |d| d.flex_1())
                        .when(self.screen.watching.is_some(), |d| d.max_h(px(230.)))
                        .overflow_y_scroll()
                        .p(px(16.))
                        .child(grid),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .justify_center()
                        .px(px(16.))
                        .pb(px(16.))
                        .child(
                            div()
                                .p(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .rounded(px(10.))
                                .bg(t.bg1)
                                .border_1()
                                .border_color(t.border)
                                .child(
                                    dock_btn(
                                        "dock-mic",
                                        if mic_off { "mic-off" } else { "mic" },
                                        mic_off,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if this.deafened {
                                                this.deafened = false;
                                                this.muted = false;
                                            } else {
                                                this.muted = !this.muted;
                                            }
                                            this.send_voice_flags();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    dock_btn(
                                        "dock-deafen",
                                        if self.deafened {
                                            "headphone-off"
                                        } else {
                                            "headphones"
                                        },
                                        self.deafened,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.deafened = !this.deafened;
                                            this.send_voice_flags();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    dock_btn("dock-overlay", "picture-in-picture-2", false)
                                        .when(self.overlay_window.is_some(), |d| {
                                            d.bg(t.accent_soft)
                                        })
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.toggle_overlay(cx)),
                                        ),
                                )
                                .when(super::screen_ui::CAN_SHARE, |d| {
                                    let sharing = self.screen.is_sharing();
                                    d.child(
                                        dock_btn(
                                            "dock-screen",
                                            if sharing { "monitor-off" } else { "monitor-up" },
                                            sharing,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.toggle_screen_share(cx)
                                            }),
                                        ),
                                    )
                                })
                                .child(self.ptt_strip(t, false))
                                .child(div().mx(px(4.)).w(px(1.)).h(px(24.)).bg(t.border))
                                .child(
                                    div()
                                        .id("dock-leave")
                                        .h(px(36.))
                                        .px(px(14.))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .rounded(px(7.))
                                        .bg(t.danger)
                                        .text_color(gpui::white())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .cursor_pointer()
                                        .child(icon(
                                            "phone-off",
                                            15.,
                                            Rgba {
                                                r: 1.,
                                                g: 1.,
                                                b: 1.,
                                                a: 1.,
                                            },
                                        ))
                                        .child("Leave")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.leave_voice(cx)),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_tile(
        &self,
        t: &Theme,
        space: SpaceId,
        p: &Participant,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (pct, muted_for_me) = self.mix_of(&p.id);
        let group = SharedString::from(format!("tile-{}", p.id));
        let (pid, pname) = (p.id, p.name.clone());
        let mut o = AvatarOpts::new(72., p.hue, t.bg1);
        o.speaking = p.speaking && !p.muted;
        o.pattern = self.prefs.pattern_avatars;
        let link = self.links.get(&p.id);
        let (dot, quality) = if p.me {
            (t.ok, "you".to_owned())
        } else if !self.receiving.contains(&p.id) && !p.muted && !p.deafened && p.speaking {
            (t.danger, "—".to_owned())
        } else {
            match link {
                Some(l) => (
                    if l.rtt_ms < 60 {
                        t.ok
                    } else if l.rtt_ms < 150 {
                        t.accent
                    } else {
                        t.danger
                    },
                    format!("{} ms{}", l.rtt_ms, if l.direct { "" } else { " · relay" }),
                ),
                None => (t.text3, "…".to_owned()),
            }
        };
        div()
            .group(group.clone())
            .relative()
            .h(px(190.))
            .rounded(px(10.))
            .border_1()
            .border_color(if o.speaking { t.accent } else { t.border })
            .bg(t.bg1)
            .flex()
            .items_center()
            .justify_center()
            .child(avatar(t, &p.name, o))
            .when(
                if p.me {
                    self.screen.is_sharing()
                } else {
                    self.screen.is_live(space, &p.id)
                },
                |d| {
                    let peer = p.id;
                    let me = p.me;
                    let watching = self.screen.watching == Some(peer);
                    d.child(
                        div()
                            .id(SharedString::from(format!("live-{}", p.id)))
                            .absolute()
                            .top(px(10.))
                            .left(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .child(super::screen_ui::live_badge(t))
                            .when(!me, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(t.text2)
                                        .child(if watching { "Watching" } else { "Watch" }),
                                )
                            })
                            .when(!me, |d| {
                                d.on_click(
                                    cx.listener(move |this, _, _, cx| this.watch(space, peer, cx)),
                                )
                            }),
                    )
                },
            )
            .child(
                div()
                    .absolute()
                    .top(px(10.))
                    .right(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .font_family("JetBrains Mono")
                    .text_size(px(10.))
                    .text_color(t.text3)
                    .child(div().size(px(7.)).rounded_full().bg(dot))
                    .child(quality),
            )
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .bottom(px(10.))
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .bg(t.bg2)
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(p.name.clone())
                    .when(p.me, |d| {
                        d.child(
                            div()
                                .text_color(t.text3)
                                .font_weight(FontWeight::NORMAL)
                                .child("(you)"),
                        )
                    })
                    .when(muted_for_me, |d| {
                        d.child(icon("volume-x", 12., t.danger_text))
                    })
                    .when(p.muted && !p.deafened, |d| {
                        d.child(icon("mic-off", 12., t.danger_text))
                    })
                    .when(p.deafened, |d| {
                        d.child(icon("headphone-off", 12., t.danger_text))
                    })
                    // Others: the chip gives way to a volume bar on hover (SPEC §5.2).
                    .when(!p.me, |d| d.group_hover(group.clone(), |s| s.opacity(0.))),
            )
            .when(!p.me, |d| {
                let entity = cx.entity();
                let peer = p.id;
                d.child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .right(px(10.))
                        .bottom(px(10.))
                        .h(px(30.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .rounded(px(6.))
                        .bg(t.bg2)
                        .border_1()
                        .border_color(t.border_strong)
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .child(icon("volume-2", 14., t.text2))
                        .child(div().flex_1().child(volume_slider(
                            t,
                            &format!("tile-vol-{peer}"),
                            pct,
                            t.bg2,
                            move |v, _, cx| {
                                entity.update(cx, |this, cx| {
                                    this.set_peer_mix(peer, v, muted_for_me, cx)
                                })
                            },
                        )))
                        .child(
                            div()
                                .w(px(34.))
                                .flex()
                                .justify_end()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.text2)
                                .child(format!("{pct}%")),
                        ),
                )
            })
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    this.open_participant_menu(space, pid, pname.clone(), ev.position, cx)
                }),
            )
    }

    /// Settings › Audio (SPEC §5.5).
    pub(super) fn render_audio_settings(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = self.prefs;
        let (default_in, default_out) = budz_core::default_devices();
        let device =
            |label: &'static str, icon_name: &'static str, name: Option<String>| {
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text2)
                            .child(label),
                    )
                    .child(
                        div()
                            .h(px(32.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(t.border_strong)
                            .bg(t.bg3)
                            .child(icon(icon_name, 14., t.text3))
                            .child(div().flex_1().overflow_hidden().text_ellipsis().child(
                                format!(
                                    "System default · {}",
                                    name.unwrap_or_else(|| "none".into())
                                ),
                            )),
                    )
            };

        let in_voice = self.voice.is_some() || self.mic_test.is_some();
        let lit = if in_voice {
            (((self.input_db - METER_MIN_DB) / -METER_MIN_DB) * METER_SEGMENTS as f32)
                .clamp(0., METER_SEGMENTS as f32) as usize
        } else {
            0
        };
        let threshold_seg = (((p.va_threshold_db - METER_MIN_DB) / -METER_MIN_DB)
            * METER_SEGMENTS as f32)
            .round() as usize;
        let mut meter = div().h(px(22.)).flex().items_center().gap(px(2.));
        for i in 0..METER_SEGMENTS {
            let color = if i >= lit {
                t.bg_active
            } else if p.push_to_talk {
                t.ok
            } else if i >= threshold_seg {
                t.accent
            } else {
                t.text3
            };
            let marker = !p.push_to_talk && i == threshold_seg;
            meter = meter.child(
                div()
                    .id(("meter", i))
                    .flex_1()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(div().w_full().h(px(10.)).rounded(px(2.)).bg(color))
                    .when(marker, |d| {
                        d.child(
                            div()
                                .absolute()
                                .w(px(4.))
                                .h(px(22.))
                                .rounded(px(2.))
                                .bg(t.text),
                        )
                    })
                    .when(!p.push_to_talk, |d| {
                        d.relative().on_click(cx.listener(move |this, _, w, cx| {
                            let mut np = this.prefs;
                            np.va_threshold_db =
                                METER_MIN_DB + (i as f32 / METER_SEGMENTS as f32) * -METER_MIN_DB;
                            this.svc.send(Command::InputMode(np.input_mode()));
                            this.set_prefs(np, w, cx);
                        }))
                    }),
            );
        }

        let status = match (p.push_to_talk, in_voice, self.transmitting) {
            (_, false, _) => ("Starting microphone…".to_owned(), t.text3),
            (_, true, true) => ("Sending".to_owned(), t.accent_text),
            (true, true, false) => ("Hold V to send".to_owned(), t.text3),
            (false, true, false) => ("Below threshold".to_owned(), t.text3),
        };

        let mode = segmented(t)
            .child(
                segment(t, "mode-va", "Voice activity", !p.push_to_talk).on_click(cx.listener(
                    |this, _, w, cx| {
                        let mut np = this.prefs;
                        np.push_to_talk = false;
                        this.svc.send(Command::InputMode(np.input_mode()));
                        this.set_prefs(np, w, cx);
                    },
                )),
            )
            .child(
                segment(t, "mode-ptt", "Push to talk", p.push_to_talk).on_click(cx.listener(
                    |this, _, w, cx| {
                        let mut np = this.prefs;
                        np.push_to_talk = true;
                        this.svc.send(Command::InputMode(np.input_mode()));
                        this.set_prefs(np, w, cx);
                    },
                )),
            );

        let card_row =
            |title: &'static str, desc: &'static str, control: AnyElement, last: bool| {
                div()
                    .py(px(12.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .when(!last, |d| d.border_b_1().border_color(t.border))
                    .child(
                        div()
                            .flex_1()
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
                    .child(control)
            };

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child("Audio"))
            .child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(device("Input device", "mic", default_in))
                    .child(device("Output device", "headphones", default_out)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child("Input mode"))
                    .child(div().flex().child(mode)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_baseline()
                            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(
                                if p.push_to_talk { "Input level" } else { "Input level & sensitivity" },
                            ))
                            .child(div().text_size(px(12.)).text_color(status.1).child(status.0)),
                    )
                    .child(meter)
                    .when(!p.push_to_talk, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(4.))
                                .text_size(px(12.))
                                .text_color(t.text3)
                                .child(if self.input_speech { "Speech detected." } else { "Listening for speech." })
                                .child("Click the meter to set the minimum loudness. Only speech above it is sent. Threshold")
                                .child(
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_color(t.text2)
                                        .child(format!("{:.0} dB", p.va_threshold_db)),
                                ),
                        )
                    }),
            )
            .when(p.push_to_talk, |d| {
                d.child(
                    div().rounded(px(8.)).border_1().border_color(t.border).bg(t.bg1).child(card_row(
                        "Push-to-talk key",
                        "Works while the GameBudz window is focused. Background push-to-talk is planned.",
                        keycap(t, "V").into_any_element(),
                        true,
                    )),
                )
            })
            .child(
                div()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.bg1)
                    .child(card_row(
                        "Echo cancellation",
                        "Stops your speakers from feeding back into your mic.",
                        toggle(t, "aec-toggle", p.echo_cancellation)
                            .on_click(cx.listener(|this, _, w, cx| {
                                let mut np = this.prefs;
                                np.echo_cancellation = !np.echo_cancellation;
                                this.set_prefs(np, w, cx);
                                this.processing_changed(cx);
                            }))
                            .into_any_element(),
                        false,
                    ))
                    .child(card_row(
                        "Noise suppression",
                        "Filters keyboard clicks and fans.",
                        toggle(t, "ns-toggle", p.noise_suppression)
                            .on_click(cx.listener(|this, _, w, cx| {
                                let mut np = this.prefs;
                                np.noise_suppression = !np.noise_suppression;
                                this.set_prefs(np, w, cx);
                                this.processing_changed(cx);
                            }))
                            .into_any_element(),
                        true,
                    )),
            )
            .into_any_element()
    }

    fn processing_changed(&mut self, cx: &mut Context<Self>) {
        let p = self.prefs;
        self.svc.send(Command::AudioProcessing {
            echo_cancellation: p.echo_cancellation,
            noise_suppression: p.noise_suppression,
        });
        if self.voice.is_some() {
            self.toast(ToastKind::Info, "Applies next time you join voice", cx);
        }
    }

    /// Roster bookkeeping for `CoreEvent::Voice`.
    pub(super) fn on_voice_state(
        &mut self,
        space: SpaceId,
        peer: EndpointId,
        state: Option<VoiceState>,
    ) {
        let mine = self.voice.clone();
        let sounds_on = self.prefs.sounds;
        let Some(s) = self.space_mut(space) else {
            return;
        };
        let before = s.voice.get(&peer).map(|st| st.room.clone());
        match state {
            Some(st) => {
                s.voice.insert(peer, st);
            }
            None => {
                s.voice.remove(&peer);
            }
        }
        let after = s.voice.get(&peer).map(|st| st.room.clone());
        if let Some((my_space, my_room)) = mine
            && my_space == space
            && sounds_on
        {
            let was = before.as_deref() == Some(my_room.as_str());
            let is = after.as_deref() == Some(my_room.as_str());
            if was != is {
                sounds::play(if is { Sound::Join } else { Sound::Leave });
            }
        }
    }
}

fn keycap(t: &Theme, key: &str) -> gpui::Div {
    div()
        .min_w(px(18.))
        .h(px(18.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_b_2()
        .border_color(t.border_strong)
        .bg(t.bg1)
        .font_family("JetBrains Mono")
        .text_size(px(10.))
        .text_color(t.text)
        .child(key.to_owned())
}
