//! Global shortcuts: push-to-talk, mute and deafen while another app (a game)
//! has focus. A child module of `workspace`.
//!
//! Shortcuts are stored as `global-hotkey` strings ("control+shift+KeyM") in
//! the profile's prefs. Wayland has no global shortcut API for apps, so
//! registration fails there (X11, macOS and Windows work).

use std::time::Duration;

use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gpui::{AnyElement, Context, FontWeight, Keystroke, div, prelude::*};

use crate::{
    components::{Variant, button},
    theme::{Theme, px},
};

use super::{ToastKind, Workspace};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Action {
    PushToTalk,
    Mute,
    Deafen,
    Overlay,
}

impl Action {
    pub(super) const ALL: [Action; 4] = [
        Action::PushToTalk,
        Action::Mute,
        Action::Deafen,
        Action::Overlay,
    ];

    fn pref(self) -> &'static str {
        match self {
            Action::PushToTalk => "key_ptt",
            Action::Mute => "key_mute",
            Action::Deafen => "key_deafen",
            Action::Overlay => "key_overlay",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Action::PushToTalk => "Push to talk",
            Action::Mute => "Toggle mute",
            Action::Deafen => "Toggle deafen",
            Action::Overlay => "Toggle overlay",
        }
    }
}

pub(super) struct Shortcuts {
    manager: Option<GlobalHotKeyManager>,
    bound: Vec<(Action, HotKey)>,
    /// Which action is waiting for its key to be pressed in Settings.
    pub(super) recording: Option<Action>,
}

impl Shortcuts {
    pub(super) fn new() -> Self {
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| eprintln!("budz: global shortcuts unavailable: {e}"))
            .ok();
        Self {
            manager,
            bound: Vec::new(),
            recording: None,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.manager.is_some()
    }

    pub(super) fn key(&self, action: Action) -> Option<HotKey> {
        self.bound
            .iter()
            .find(|(a, _)| *a == action)
            .map(|(_, k)| *k)
    }

    /// Registers `hotkey` for `action` (replacing its old one); `None` clears it.
    fn bind(&mut self, action: Action, hotkey: Option<HotKey>) -> anyhow::Result<()> {
        let manager = self
            .manager
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("global shortcuts aren't supported here"))?;
        if let Some(old) = self.key(action) {
            let _ = manager.unregister(old);
            self.bound.retain(|(a, _)| *a != action);
        }
        if let Some(k) = hotkey {
            if self.bound.iter().any(|(_, b)| *b == k) {
                anyhow::bail!("that shortcut is already used");
            }
            manager.register(k)?;
            self.bound.push((action, k));
        }
        Ok(())
    }
}

/// gpui keystroke → hotkey, e.g. ctrl-shift-m → "control+shift+M".
/// Plain keys without a modifier are refused (except F-keys), since a global
/// hotkey on a letter would swallow it in every app.
pub(super) fn from_keystroke(k: &Keystroke) -> Option<HotKey> {
    let m = &k.modifiers;
    let mut s = String::new();
    if m.shift {
        s.push_str("shift+");
    }
    if m.control {
        s.push_str("control+");
    }
    if m.alt {
        s.push_str("alt+");
    }
    if m.platform {
        s.push_str("super+");
    }
    let key = k.key.as_str();
    let is_fkey = key.len() >= 2 && key.starts_with('f') && key[1..].parse::<u8>().is_ok();
    if s.is_empty() && !is_fkey {
        return None;
    }
    s.push_str(key);
    s.parse().ok()
}

/// "control+shift+KeyM" → "Ctrl Shift M" for display.
pub(super) fn display(k: HotKey) -> String {
    k.into_string()
        .split('+')
        .map(|p| match p {
            "control" => "Ctrl".to_owned(),
            "alt" => if cfg!(target_os = "macos") {
                "Opt"
            } else {
                "Alt"
            }
            .to_owned(),
            "shift" => "Shift".to_owned(),
            "meta" | "super" => if cfg!(target_os = "macos") {
                "Cmd"
            } else {
                "Super"
            }
            .to_owned(),
            key => key
                .strip_prefix("Key")
                .or_else(|| key.strip_prefix("Digit"))
                .unwrap_or(key)
                .to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Workspace {
    /// Registers saved shortcuts and starts listening for them.
    pub(crate) fn start_shortcuts(&mut self, cx: &mut Context<Self>) {
        for action in Action::ALL {
            if let Some(k) = self
                .profile
                .pref(action.pref())
                .and_then(|v| v.parse().ok())
                && let Err(e) = self.shortcuts.bind(action, Some(k))
            {
                eprintln!("budz: shortcut {}: {e:#}", action.label());
            }
        }
        if !self.shortcuts.available() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(15))
                    .await;
                let mut events = Vec::new();
                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    events.push(ev);
                }
                if events.is_empty() {
                    continue;
                }
                if this
                    .update(cx, |this, cx| {
                        for ev in events {
                            this.on_global_key(ev, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_global_key(&mut self, ev: GlobalHotKeyEvent, cx: &mut Context<Self>) {
        let Some(action) = self
            .shortcuts
            .bound
            .iter()
            .find(|(_, k)| k.id() == ev.id)
            .map(|(a, _)| *a)
        else {
            return;
        };
        let pressed = ev.state == HotKeyState::Pressed;
        match action {
            Action::PushToTalk => self.set_ptt(pressed, cx),
            Action::Mute if pressed => self.toggle_mic(cx),
            Action::Deafen if pressed => self.toggle_deafen(cx),
            Action::Overlay if pressed => self.toggle_overlay(cx),
            _ => {}
        }
    }

    pub(super) fn toggle_mic(&mut self, cx: &mut Context<Self>) {
        if self.deafened {
            self.deafened = false;
            self.muted = false;
        } else {
            self.muted = !self.muted;
        }
        self.send_voice_flags();
        crate::sounds::play(if self.muted {
            crate::sounds::Sound::Leave
        } else {
            crate::sounds::Sound::Join
        });
        cx.notify();
    }

    pub(super) fn toggle_deafen(&mut self, cx: &mut Context<Self>) {
        self.deafened = !self.deafened;
        self.muted = self.deafened;
        self.send_voice_flags();
        cx.notify();
    }

    /// Settings: the next key combination pressed becomes `action`'s shortcut.
    /// Esc cancels, Backspace clears.
    pub(super) fn record_shortcut(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(action) = self.shortcuts.recording else {
            return false;
        };
        if matches!(
            k.key.as_str(),
            "shift" | "control" | "alt" | "platform" | "function"
        ) {
            return true; // still holding modifiers
        }
        self.shortcuts.recording = None;
        let hotkey = match k.key.as_str() {
            "escape" => {
                cx.notify();
                return true;
            }
            "backspace" | "delete" => None,
            _ => match from_keystroke(k) {
                Some(h) => Some(h),
                None => {
                    self.toast(
                        ToastKind::Err,
                        "Use a modifier (Ctrl, Alt, Shift) or an F-key, so other apps keep their keys",
                        cx,
                    );
                    return true;
                }
            },
        };
        match self.shortcuts.bind(action, hotkey) {
            Ok(()) => {
                let value = hotkey.map(|h| h.into_string()).unwrap_or_default();
                if let Err(e) = self.profile.set_pref(action.pref(), &value) {
                    eprintln!("budz: saving shortcut: {e:#}");
                }
            }
            Err(e) => self.toast(ToastKind::Err, format!("Couldn't set shortcut: {e:#}"), cx),
        }
        cx.notify();
        true
    }
}

impl Workspace {
    pub(super) fn render_shortcut_settings(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .rounded(px(8.))
            .border_1()
            .border_color(t.border)
            .bg(t.bg1)
            .flex()
            .flex_col();
        for (i, action) in Action::ALL.into_iter().enumerate() {
            let recording = self.shortcuts.recording == Some(action);
            let current = self.shortcuts.key(action);
            let chip = div()
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .border_1()
                .border_color(if recording { t.accent } else { t.border })
                .bg(t.bg3)
                .font_family("JetBrains Mono")
                .text_size(px(12.))
                .text_color(if current.is_some() || recording {
                    t.text
                } else {
                    t.text3
                })
                .child(match (recording, current) {
                    (true, _) => "Press keys… (Esc cancels, Backspace clears)".to_owned(),
                    (false, Some(k)) => display(k),
                    (false, None) => "Not set".to_owned(),
                });
            card = card.child(
                div()
                    .py(px(10.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(t.border))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .child(action.label()),
                    )
                    .child(chip)
                    .child(
                        button(
                            t,
                            ("set-shortcut", i),
                            if current.is_some() { "Change" } else { "Set" },
                            None,
                            if self.shortcuts.available() {
                                Variant::Secondary
                            } else {
                                Variant::Disabled
                            },
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.shortcuts.available() {
                                this.shortcuts.recording = Some(action);
                                cx.notify();
                            }
                        })),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child("Shortcuts"))
            .child(div().text_size(px(12.)).text_color(t.text3).child(if self.shortcuts.available() {
                "Work everywhere, even while a game has focus. Inside GameBudz, holding V also pushes to talk."
            } else {
                "Global shortcuts aren't available on this system (Wayland doesn't allow them). Holding V in GameBudz still pushes to talk."
            }))
            .child(card)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hk(s: &'static str) -> Option<HotKey> {
        from_keystroke(&Keystroke::parse(s).unwrap())
    }

    #[test]
    fn keystrokes_become_global_hotkeys() {
        let k = hk("ctrl-shift-m").unwrap();
        assert_eq!(display(k), "Shift Ctrl M");
        assert_eq!(
            display(hk("alt-`").unwrap()).split(' ').next_back(),
            Some("Backquote")
        );
        assert!(hk("f13").is_some(), "F-keys work alone");
        assert!(
            hk("v").is_none(),
            "plain letters would steal typing everywhere"
        );
        // Round-trips through the saved string.
        let saved = k.into_string();
        assert_eq!(saved.parse::<HotKey>().unwrap(), k);
    }
}
