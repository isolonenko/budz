//! Settings › Backup: export the identity, spaces and keys as a text code.
//! A child module of `workspace`.

use std::time::Duration;

use crate::theme::px;
use budz_core::service::Command;
use gpui::{AnyElement, ClipboardItem, Context, FontWeight, div, prelude::*};

use super::{ToastKind, Workspace, break_anywhere};
use crate::{
    components::{Variant, button, icon},
    theme::Theme,
};

/// The clipboard is cleared this long after copying a backup (if it still holds it).
const CLIPBOARD_TTL: Duration = Duration::from_secs(90);

impl Workspace {
    pub(super) fn request_backup(&mut self, cx: &mut Context<Self>) {
        self.svc.send(Command::Backup);
        cx.notify();
    }

    /// Handles `ServiceEvent::Backup`: copy, remember when, and schedule a clipboard wipe.
    pub(super) fn on_backup(&mut self, text: String, spaces: usize, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let _ = self.profile.set_pref(
            "backup_at",
            &chrono::Local::now().format("%Y-%m-%d").to_string(),
        );
        let _ = self.profile.set_pref("backup_spaces", &spaces.to_string());
        self.backup_text = Some(text.clone());
        self.backup_revealed = false;
        self.toast(
            ToastKind::Ok,
            "Backup copied. Paste it into your password manager.",
            cx,
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLIPBOARD_TTL).await;
            let _ = this.update(cx, |_, cx| {
                let still_there = cx
                    .read_from_clipboard()
                    .and_then(|c| c.text())
                    .is_some_and(|t| t == text);
                if still_there {
                    cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
                }
            });
        })
        .detach();
    }

    pub(super) fn render_backup_settings(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let last = self.profile.pref("backup_at");
        let backed_up_spaces: usize = self
            .profile
            .pref("backup_spaces")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let stale = last.is_some() && self.spaces.len() > backed_up_spaces;

        let status = match (&last, stale) {
            (None, _) => (
                "No backup yet. If this device is lost, so is your identity.".to_owned(),
                t.danger_text,
                "triangle-alert",
            ),
            (Some(date), true) => (
                format!("Last backup {date}. You've joined spaces since; back up again."),
                t.accent_text,
                "triangle-alert",
            ),
            (Some(date), false) => (format!("Last backup {date}."), t.ok, "circle-check"),
        };

        let code = self.backup_text.as_ref().map(|text| {
            let shown = if self.backup_revealed {
                break_anywhere(text)
            } else {
                "•".repeat(48)
            };
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text2)
                        .child(format!("Backup code · {} chars", text.len()))
                        .child({
                            let revealed = self.backup_revealed;
                            div()
                                .id("reveal-backup")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .cursor_pointer()
                                .child(icon(if revealed { "eye-off" } else { "eye" }, 13., t.text2))
                                .child(if revealed { "Hide" } else { "Show" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.backup_revealed = !this.backup_revealed;
                                    cx.notify();
                                }))
                        }),
                )
                .child(
                    div()
                        .id("backup-code")
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.bg0)
                        .font_family("JetBrains Mono")
                        .text_size(px(12.))
                        .line_height(px(19.))
                        .child(shown),
                )
        });

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child("Backup"))
                    .child(div().text_color(t.text2).line_height(px(19.)).child(
                        "Your identity is a key on this device. A backup lets you move to a new computer, or come back after losing this one, as the same person in all your spaces.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .text_color(status.1)
                    .child(icon(status.2, 14., status.1))
                    .child(status.0),
            )
            .child(
                div()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.bg1)
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child("Backup code"))
                                    .child(div().text_size(px(12.)).text_color(t.text3).child(
                                        "Copied to your clipboard for 90 seconds. Store it in a password manager.",
                                    )),
                            )
                            .child(
                                button(t, "create-backup", "Copy backup code", Some("key-round"), Variant::Primary, false)
                                    .on_click(cx.listener(|this, _, _, cx| this.request_backup(cx))),
                            ),
                    )
                    .children(code),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .text_color(t.text3)
                    .child("Includes your key, name, avatar colour, and the keys of every space you're in. Not your message history: that syncs back from friends.")
                    .child("Anyone with this code can act as you. Keep it as private as a password.")
                    .child("To restore, start GameBudz on the new device and choose “Restore from a backup”."),
            )
            .into_any_element()
    }
}
