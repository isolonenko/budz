//! Onboarding (SPEC §5.3): name → create or join → name space / paste ticket.

use crate::theme::px;
use budz_core::SpaceTicket;
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Subscription, Window, div,
    prelude::*,
};

use crate::{
    components::{AvatarOpts, Variant, avatar, button, icon, logo, spinner},
    input::{Changed, Submit, TextInput},
    theme::{ActiveTheme, Theme},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Name,
    Choose,
    Create,
    Join,
    /// First run only: paste a backup code instead of starting fresh.
    Restore,
}

pub enum OnboardingEvent {
    Named {
        name: String,
        hue: u16,
    },
    Create(String),
    Join(String),
    /// A validated backup code.
    Restore(String),
    Cancel,
}

impl EventEmitter<OnboardingEvent> for Onboarding {}

pub struct Onboarding {
    step: Step,
    /// Opened from the rail "+": Back on the choose step closes onboarding.
    cancellable: bool,
    name: String,
    hue: u16,
    name_input: Entity<TextInput>,
    space_input: Entity<TextInput>,
    ticket_input: Entity<TextInput>,
    restore_input: Entity<TextInput>,
    joining: bool,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Onboarding {
    pub fn new(
        step: Step,
        name: String,
        hue: u16,
        cancellable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input = cx.new(|cx| TextInput::new("e.g. Tusker", cx));
        let space_input = cx.new(|cx| TextInput::new("e.g. Thursday Raid", cx));
        let ticket_input = cx.new(|cx| TextInput::new("gbz1…", cx));
        let restore_input = cx.new(|cx| TextInput::new("gbzbackup1…", cx));
        let mut subs = Vec::new();
        subs.push(
            cx.subscribe_in(&restore_input, window, |this, _, _: &Submit, _, cx| {
                this.restore(cx)
            }),
        );
        for input in [&name_input, &space_input, &ticket_input, &restore_input] {
            subs.push(cx.subscribe(input, |_, _, _: &Changed, cx| cx.notify()));
        }
        subs.push(
            cx.subscribe_in(&name_input, window, |this, _, _: &Submit, w, cx| {
                this.continue_name(w, cx)
            }),
        );
        subs.push(
            cx.subscribe_in(&space_input, window, |this, _, _: &Submit, _, cx| {
                this.create(cx)
            }),
        );
        subs.push(
            cx.subscribe_in(&ticket_input, window, |this, _, _: &Submit, _, cx| {
                this.join(cx)
            }),
        );
        let this = Self {
            step,
            cancellable,
            name,
            hue,
            name_input,
            space_input,
            ticket_input,
            restore_input,
            joining: false,
            focus: cx.focus_handle(),
            _subs: subs,
        };
        this.focus_step(window, cx);
        this
    }

    pub fn set_joining(&mut self, joining: bool, cx: &mut Context<Self>) {
        self.joining = joining;
        cx.notify();
    }

    fn go(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.step = step;
        self.focus_step(window, cx);
        cx.notify();
    }

    fn focus_step(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match self.step {
            Step::Name => self.name_input.focus_handle(cx),
            Step::Create => self.space_input.focus_handle(cx),
            Step::Join => self.ticket_input.focus_handle(cx),
            Step::Restore => self.restore_input.focus_handle(cx),
            Step::Choose => self.focus.clone(),
        };
        window.focus(&handle, cx);
    }

    fn typed_name(&self, cx: &Context<Self>) -> String {
        self.name_input
            .read(cx)
            .text()
            .trim()
            .chars()
            .take(24)
            .collect()
    }

    fn continue_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.typed_name(cx);
        if name.chars().count() < 2 {
            return;
        }
        self.name = name.clone();
        cx.emit(OnboardingEvent::Named {
            name,
            hue: self.hue,
        });
        self.go(Step::Choose, window, cx);
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let name = self.space_input.read(cx).text().trim().to_owned();
        if name.chars().count() >= 2 {
            cx.emit(OnboardingEvent::Create(name));
        }
    }

    fn ticket(&self, cx: &Context<Self>) -> (String, Option<bool>) {
        let raw: String = self
            .ticket_input
            .read(cx)
            .text()
            .split_whitespace()
            .collect();
        let valid = (!raw.is_empty()).then(|| raw.parse::<SpaceTicket>().is_ok());
        (raw, valid)
    }

    fn join(&mut self, cx: &mut Context<Self>) {
        if let (raw, Some(true)) = self.ticket(cx)
            && !self.joining
        {
            cx.emit(OnboardingEvent::Join(raw));
        }
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.step {
            Step::Create | Step::Join => self.go(Step::Choose, window, cx),
            Step::Restore => self.go(Step::Name, window, cx),
            Step::Choose if self.cancellable => cx.emit(OnboardingEvent::Cancel),
            Step::Choose => self.go(Step::Name, window, cx),
            Step::Name => {}
        }
    }

    fn render_name(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let typed = self.typed_name(cx);
        let ok = typed.chars().count() >= 2;
        let label = if typed.is_empty() {
            "?".to_owned()
        } else {
            typed
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(heading(
                t,
                "Welcome to GameBudz",
                "Pick a name your friends will see. There is no account and no email. Your identity is a key stored on this device.",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_label(t, "Display name"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(avatar(t, &label, AvatarOpts::new(40., self.hue, t.bg2)))
                            .child(field(t, &self.name_input, window, cx, true).flex_1())
                            .child(
                                div()
                                    .id("shuffle")
                                    .size(px(36.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .bg(t.bg3)
                                    .cursor_pointer()
                                    .hover({
                                        let h = t.bg_hover;
                                        move |s| s.bg(h)
                                    })
                                    .child(icon("shuffle", 15., t.text2))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.hue = random_hue();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text3)
                            .child("Your avatar is generated from your name. You can change both later."),
                    ),
            )
            .child(
                button(t, "continue", "Continue", None, if ok { Variant::Primary } else { Variant::Disabled }, true)
                    .w_full()
                    .on_click(cx.listener(|this, _, w, cx| this.continue_name(w, cx))),
            )
            .when(!self.cancellable, |d| {
                let hover = t.text;
                d.child(
                    div()
                        .id("to-restore")
                        .flex()
                        .justify_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(t.text3)
                        .cursor_pointer()
                        .hover(move |s| s.text_color(hover))
                        .child(icon("key-round", 12., t.text3))
                        .child("Restore from a backup")
                        .on_click(cx.listener(|this, _, w, cx| this.go(Step::Restore, w, cx))),
                )
            })
    }

    fn parsed_backup(
        &self,
        cx: &Context<Self>,
    ) -> Option<Result<budz_core::backup::Backup, String>> {
        let text = self.restore_input.read(cx).text().trim().to_owned();
        (!text.is_empty())
            .then(|| budz_core::backup::Backup::from_text(&text).map_err(|e| e.to_string()))
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        if let Some(Ok(_)) = self.parsed_backup(cx) {
            let text = self.restore_input.read(cx).text().trim().to_owned();
            cx.emit(OnboardingEvent::Restore(text));
        }
    }

    fn render_restore(&self, t: &Theme, cx: &mut Context<Self>) -> gpui::Div {
        let parsed = self.parsed_backup(cx);
        let status = match &parsed {
            Some(Ok(b)) => Some((
                icon("circle-check", 12., t.ok),
                t.ok,
                format!(
                    "Backup for {} · {} space{}",
                    b.name,
                    b.spaces.len(),
                    if b.spaces.len() == 1 { "" } else { "s" }
                ),
            )),
            Some(Err(e)) => Some((
                icon("circle-alert", 12., t.danger_text),
                t.danger_text,
                e.clone(),
            )),
            None => None,
        };
        let ok = matches!(parsed, Some(Ok(_)));
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(heading(
                t,
                "Restore from a backup",
                "Paste the backup code you saved. You'll come back as the same person, in the same spaces. Messages sync back from friends.",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(field_label(t, "Backup code"))
                            .child(
                                div()
                                    .id("paste-backup")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .rounded(px(5.))
                                    .bg(t.bg3)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child(icon("clipboard", 12., t.text2))
                                    .child("Paste")
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                                            this.restore_input.update(cx, |i, cx| i.set_text(text.trim(), w, cx));
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(6.))
                            .bg(t.bg0)
                            .border_1()
                            .border_color(match &parsed {
                                Some(Ok(_)) => t.ok,
                                Some(Err(_)) => t.danger,
                                None => t.border_strong,
                            })
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .overflow_hidden()
                            .child(self.restore_input.clone()),
                    )
                    .children(status.map(|(i, c, text)| {
                        div().flex().items_center().gap(px(6.)).text_size(px(12.)).text_color(c).child(i).child(text)
                    })),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        button(t, "back", "Back", None, Variant::Outline, true)
                            .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
                    )
                    .child(
                        button(t, "restore", "Restore", None, if ok { Variant::Primary } else { Variant::Disabled }, true)
                            .on_click(cx.listener(|this, _, _, cx| this.restore(cx))),
                    ),
            )
    }

    fn render_choose(&self, t: &Theme, cx: &mut Context<Self>) -> gpui::Div {
        let card = |id: &'static str,
                    icon_name: &'static str,
                    primary: bool,
                    title: &'static str,
                    desc: &'static str| {
            let (box_bg, box_fg) = if primary {
                (t.accent, t.accent_fg)
            } else {
                (t.bg_active, t.text)
            };
            let (hover_border, hover_bg) = (t.accent, t.bg3);
            div()
                .id(id)
                .flex_1()
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .rounded(px(10.))
                .border_1()
                .border_color(t.border)
                .bg(t.bg1)
                .cursor_pointer()
                .hover(move |s| s.border_color(hover_border).bg(hover_bg))
                .child(
                    div()
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(box_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(icon_name, 18., box_fg)),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.text2)
                        .line_height(px(17.))
                        .child(desc),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(heading(
                t,
                &format!("Hi, {}", self.name),
                "Start a new space for your group, or join one a friend already made.",
            ))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        card(
                            "card-create",
                            "plus",
                            true,
                            "Create a space",
                            "Set up rooms and invite friends with a ticket.",
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.go(Step::Create, w, cx))),
                    )
                    .child(
                        card(
                            "card-join",
                            "ticket",
                            false,
                            "Join with invite ticket",
                            "Paste the ticket a friend sent you.",
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.go(Step::Join, w, cx))),
                    ),
            )
            .child(
                div()
                    .id("back")
                    .h(px(28.))
                    .px(px(8.))
                    .ml(px(-8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(t.text3)
                    .cursor_pointer()
                    .hover({
                        let c = t.text;
                        move |s| s.text_color(c)
                    })
                    .child(icon("arrow-left", 14., t.text3))
                    .child(if self.cancellable { "Cancel" } else { "Back" })
                    .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
            )
    }

    fn render_create(&self, t: &Theme, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let ok = self.space_input.read(cx).text().trim().chars().count() >= 2;
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(heading(
                t,
                "Name your space",
                "We'll add #general and a voice lounge to start.",
            ))
            .child(field(t, &self.space_input, window, cx, true))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        button(t, "back", "Back", None, Variant::Outline, true)
                            .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
                    )
                    .child(
                        button(
                            t,
                            "create",
                            "Create space",
                            None,
                            if ok {
                                Variant::Primary
                            } else {
                                Variant::Disabled
                            },
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                    ),
            )
    }

    fn render_join(&self, t: &Theme, _window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let (_, valid) = self.ticket(cx);
        let border = match valid {
            Some(true) => Some(t.ok),
            Some(false) => Some(t.danger),
            None => None,
        };
        let status = match valid {
            Some(true) => Some((icon("circle-check", 12., t.ok), t.ok, "Valid ticket")),
            Some(false) => Some((
                icon("circle-alert", 12., t.danger_text),
                t.danger_text,
                "That doesn't look like a GameBudz ticket. Check that you copied all of it.",
            )),
            None => None,
        };
        let can_join = valid == Some(true) && !self.joining;
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(heading(
                t,
                "Join with a ticket",
                "Tickets start with gbz1 and contain everything needed to find your friends.",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(field_label(t, "Invite ticket"))
                            .child(
                                div()
                                    .id("paste")
                                    .h(px(24.))
                                    .px(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .rounded(px(5.))
                                    .bg(t.bg3)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child(icon("clipboard", 12., t.text2))
                                    .child("Paste")
                                    .on_click(cx.listener(|this, _, w, cx| {
                                        if let Some(text) =
                                            cx.read_from_clipboard().and_then(|c| c.text())
                                        {
                                            this.ticket_input
                                                .update(cx, |i, cx| i.set_text(text.trim(), w, cx));
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(6.))
                            .bg(t.bg0)
                            .border_1()
                            .border_color(border.unwrap_or(t.border_strong))
                            .font_family("JetBrains Mono")
                            .text_size(px(12.))
                            .overflow_hidden()
                            .child(self.ticket_input.clone()),
                    )
                    .children(status.map(|(i, c, text)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(c)
                            .child(i)
                            .child(text)
                    })),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        button(t, "back", "Back", None, Variant::Outline, true)
                            .on_click(cx.listener(|this, _, w, cx| this.back(w, cx))),
                    )
                    .child(if self.joining {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_color(t.text2)
                            .child(spinner("join-spin", 14., t.accent_text))
                            .child("Connecting…")
                            .into_any_element()
                    } else {
                        button(
                            t,
                            "join",
                            "Join space",
                            None,
                            if can_join {
                                Variant::Primary
                            } else {
                                Variant::Disabled
                            },
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.join(cx)))
                        .into_any_element()
                    }),
            )
    }
}

impl Focusable for Onboarding {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Onboarding {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let step_label = if self.step == Step::Name {
            "step 1 of 2"
        } else {
            "step 2 of 2"
        };
        let body = match self.step {
            Step::Name => self.render_name(&t, window, cx),
            Step::Choose => self.render_choose(&t, cx),
            Step::Create => self.render_create(&t, window, cx),
            Step::Join => self.render_join(&t, window, cx),
            Step::Restore => self.render_restore(&t, cx),
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .bg(t.bg2)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(440.))
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_start()
                            .child(logo(72.))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(11.))
                                    .text_color(t.text3)
                                    .child(step_label),
                            ),
                    )
                    .child(body),
            )
    }
}

fn heading(t: &Theme, title: &str, body: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(21.))
                .text_color(t.text2)
                .child(body.to_owned()),
        )
}

pub fn field_label(t: &Theme, text: &'static str) -> gpui::Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text2)
        .child(text)
}

/// Bordered input box; border turns accent while focused.
pub fn field(
    t: &Theme,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &gpui::App,
    tall: bool,
) -> gpui::Div {
    let focused = input.read(cx).is_focused(window);
    div()
        .h(px(if tall { 36. } else { 32. }))
        .px(px(if tall { 12. } else { 10. }))
        .flex()
        .items_center()
        .rounded(px(6.))
        .bg(t.bg3)
        .border_1()
        .border_color(if focused { t.accent } else { t.border_strong })
        .text_size(px(if tall { 14. } else { 13. }))
        .child(input.clone())
}

pub fn random_hue() -> u16 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos % 360) as u16
}
