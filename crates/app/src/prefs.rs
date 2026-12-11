//! UI preferences persisted in the profile's `prefs.txt`.

use budz_core::Profile;

use budz_core::InputMode;

use crate::theme::{Accent, Mode};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Compact,
    Comfortable,
}

#[derive(Clone, Copy)]
pub struct Prefs {
    pub mode: Mode,
    pub accent: Accent,
    pub density: Density,
    pub pattern_avatars: bool,
    pub members_open: bool,
    pub sounds: bool,
    pub push_to_talk: bool,
    /// Voice activity threshold in dBFS.
    pub va_threshold_db: f32,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
}

impl Prefs {
    pub fn input_mode(&self) -> InputMode {
        if self.push_to_talk {
            InputMode::PushToTalk
        } else {
            InputMode::VoiceActivity {
                threshold_db: self.va_threshold_db,
            }
        }
    }

    pub fn load(p: &Profile) -> Self {
        Self {
            mode: match p.pref("theme").as_deref() {
                Some("light") => Mode::Light,
                Some("system") => Mode::System,
                _ => Mode::Dark,
            },
            accent: p
                .pref("accent")
                .and_then(|a| Accent::from_key(&a))
                .unwrap_or(Accent::Lime),
            density: match p.pref("density").as_deref() {
                Some("comfortable") => Density::Comfortable,
                _ => Density::Compact,
            },
            pattern_avatars: p.pref("avatars").as_deref() == Some("pattern"),
            members_open: p.pref("members").as_deref() != Some("closed"),
            sounds: p.pref("sounds").as_deref() != Some("off"),
            push_to_talk: p.pref("input_mode").as_deref() == Some("ptt"),
            va_threshold_db: p
                .pref("va_threshold_db")
                .and_then(|v| v.parse().ok())
                .unwrap_or(-40.0),
            echo_cancellation: p.pref("echo_cancellation").as_deref() != Some("off"),
            noise_suppression: p.pref("noise_suppression").as_deref() != Some("off"),
        }
    }

    pub fn save(&self, p: &Profile) {
        let pairs = [
            (
                "theme",
                match self.mode {
                    Mode::Dark => "dark",
                    Mode::Light => "light",
                    Mode::System => "system",
                },
            ),
            ("accent", self.accent.key()),
            (
                "density",
                match self.density {
                    Density::Compact => "compact",
                    Density::Comfortable => "comfortable",
                },
            ),
            (
                "avatars",
                if self.pattern_avatars {
                    "pattern"
                } else {
                    "initials"
                },
            ),
            ("members", if self.members_open { "open" } else { "closed" }),
            ("sounds", if self.sounds { "on" } else { "off" }),
        ];
        let threshold = format!("{:.0}", self.va_threshold_db);
        let pairs = pairs.into_iter().chain([
            ("input_mode", if self.push_to_talk { "ptt" } else { "va" }),
            ("va_threshold_db", threshold.as_str()),
            (
                "echo_cancellation",
                if self.echo_cancellation { "on" } else { "off" },
            ),
            (
                "noise_suppression",
                if self.noise_suppression { "on" } else { "off" },
            ),
        ]);
        for (k, v) in pairs {
            if let Err(e) = p.set_pref(k, v) {
                eprintln!("budz: saving pref {k}: {e:#}");
            }
        }
    }
}
