//! "Now playing": spots a running game, asks before sharing it, and shows
//! what friends play. Detection is local; nothing leaves the device unless
//! the user taps Share. A child module of `workspace`.

use std::{collections::HashSet, sync::mpsc, time::Duration};

use budz_core::{EndpointId, SpaceId, service::Command};
use gpui::{AnyElement, Context, FontWeight, div, prelude::*};

use super::Workspace;
use crate::{
    components::{Variant, button, icon},
    theme::{Theme, px},
};

/// Process name (lowercase, no `.exe`) → game. Steam games are also found by
/// their install folder, so this list only needs the common non-Steam ones
/// and games whose folder name is unhelpful.
const KNOWN: &[(&str, &str)] = &[
    ("cs2", "Counter-Strike 2"),
    ("dota2", "Dota 2"),
    ("valorant-win64-shipping", "VALORANT"),
    ("league of legends", "League of Legends"),
    ("fortniteclient-win64-shipping", "Fortnite"),
    ("r5apex", "Apex Legends"),
    ("r5apex_dx12", "Apex Legends"),
    ("overwatch", "Overwatch 2"),
    ("rocketleague", "Rocket League"),
    ("gta5", "Grand Theft Auto V"),
    ("gta5_enhanced", "Grand Theft Auto V"),
    ("eldenring", "Elden Ring"),
    ("bg3", "Baldur's Gate 3"),
    ("bg3_dx11", "Baldur's Gate 3"),
    ("helldivers2", "Helldivers 2"),
    ("rustclient", "Rust"),
    ("tslgame", "PUBG: Battlegrounds"),
    ("warframe.x64", "Warframe"),
    ("pathofexile", "Path of Exile"),
    ("pathofexilesteam", "Path of Exile"),
    ("wow", "World of Warcraft"),
    ("diablo iv", "Diablo IV"),
    ("hearthstone", "Hearthstone"),
    ("sotgame", "Sea of Thieves"),
    ("destiny2", "Destiny 2"),
    ("marvel-win64-shipping", "Marvel Rivals"),
    ("robloxplayerbeta", "Roblox"),
    ("minecraft.windows", "Minecraft"),
    ("javaw", ""), // Minecraft Java runs as javaw; too generic, ignored
    ("osu!", "osu!"),
    ("palworld-win64-shipping", "Palworld"),
    ("factorio", "Factorio"),
    ("terraria", "Terraria"),
    ("stardew valley", "Stardew Valley"),
    ("deadlock", "Deadlock"),
    ("cod", "Call of Duty"),
    ("bf2042", "Battlefield 2042"),
    ("lethal company", "Lethal Company"),
    ("among us", "Among Us"),
    ("valheim", "Valheim"),
];

/// Steam folders that aren't games.
const NOT_GAMES: &[&str] = &[
    "steamworks shared",
    "steam controller configs",
    "steamlinuxruntime",
    "steamlinuxruntime_soldier",
    "steamlinuxruntime_sniper",
    "steamvr",
    "wallpaper_engine",
];

/// The first running game, if any.
fn detect(sys: &mut sysinfo::System) -> Option<String> {
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut steam = None;
    for p in sys.processes().values() {
        let name = p.name().to_string_lossy().to_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        if let Some((_, game)) = KNOWN.iter().find(|(proc_, _)| *proc_ == name) {
            if !game.is_empty() {
                return Some((*game).to_owned());
            }
            continue;
        }
        if steam.is_none()
            && let Some(exe) = p.exe()
        {
            steam = steam_game(&exe.to_string_lossy());
        }
    }
    steam
}

/// ".../steamapps/common/Hades II/Ship/Hades2.exe" → "Hades II".
fn steam_game(exe: &str) -> Option<String> {
    let exe = exe.replace('\\', "/");
    let lower = exe.to_lowercase();
    let at = lower.find("/steamapps/common/")? + "/steamapps/common/".len();
    let folder = exe[at..].split('/').next()?;
    (!folder.is_empty() && !NOT_GAMES.contains(&folder.to_lowercase().as_str()))
        .then(|| folder.to_owned())
}

#[derive(Default)]
pub(super) struct GamesState {
    /// What's running now (local only).
    pub(super) detected: Option<String>,
    /// What we told friends we're playing.
    pub(super) sharing: Option<String>,
    /// "Not now" for this detection; asks again next time the game starts.
    dismissed: Option<String>,
    always: HashSet<String>,
    never: HashSet<String>,
    /// Friends' shared games, per space.
    pub(super) playing:
        std::collections::HashMap<SpaceId, std::collections::HashMap<EndpointId, String>>,
}

fn load_set(profile: &budz_core::Profile, key: &str) -> HashSet<String> {
    profile
        .pref(key)
        .map(|v| {
            v.split('|')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

impl Workspace {
    pub(crate) fn start_game_detection(&mut self, cx: &mut Context<Self>) {
        self.games.always = load_set(&self.profile, "games_always");
        self.games.never = load_set(&self.profile, "games_never");
        if self.profile.pref("game_detection").as_deref() == Some("off") {
            return;
        }
        let (tx, rx) = mpsc::channel::<Option<String>>();
        std::thread::Builder::new()
            .name("game-detect".into())
            .spawn(move || {
                let Ok(mut sys) = sysinfo::System::new() else {
                    eprintln!("budz: game detection unavailable");
                    return;
                };
                let mut last: Option<Option<String>> = None;
                loop {
                    // Dev hook for screenshots: pretend a game is running.
                    let now = std::env::var("BUDZ_FAKE_GAME")
                        .ok()
                        .or_else(|| detect(&mut sys));
                    if last.as_ref() != Some(&now) {
                        if tx.send(now.clone()).is_err() {
                            return;
                        }
                        last = Some(now);
                    }
                    std::thread::sleep(Duration::from_secs(15));
                }
            })
            .expect("spawn game detection");
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let mut latest = None;
                while let Ok(v) = rx.try_recv() {
                    latest = Some(v);
                }
                if let Some(game) = latest
                    && this
                        .update(cx, |this, cx| this.on_game_detected(game, cx))
                        .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_game_detected(&mut self, game: Option<String>, cx: &mut Context<Self>) {
        self.games.detected = game.clone();
        match game {
            None => {
                self.games.dismissed = None;
                if self.games.sharing.take().is_some() {
                    self.svc.send(Command::SetActivity(None));
                }
            }
            Some(g) if self.games.always.contains(&g) => self.share_game(g, false),
            Some(g) if self.games.sharing.as_ref().is_some_and(|s| *s != g) => {
                // Switched games: stop sharing the old one; ask about the new.
                self.games.sharing = None;
                self.svc.send(Command::SetActivity(None));
            }
            Some(_) => {}
        }
        cx.notify();
    }

    fn share_game(&mut self, game: String, remember: bool) {
        if remember {
            self.games.always.insert(game.clone());
            self.save_game_sets();
        }
        self.games.sharing = Some(game.clone());
        self.svc.send(Command::SetActivity(Some(game)));
    }

    fn save_game_sets(&self) {
        let join = |s: &HashSet<String>| s.iter().cloned().collect::<Vec<_>>().join("|");
        let _ = self
            .profile
            .set_pref("games_always", &join(&self.games.always));
        let _ = self
            .profile
            .set_pref("games_never", &join(&self.games.never));
    }

    pub(super) fn on_activity(
        &mut self,
        space: SpaceId,
        peer: EndpointId,
        game: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let map = self.games.playing.entry(space).or_default();
        match game {
            Some(g) => map.insert(peer, g),
            None => map.remove(&peer),
        };
        cx.notify();
    }

    pub(super) fn playing(&self, space: SpaceId, peer: &EndpointId) -> Option<&str> {
        if Some(*peer) == self.me {
            return self.games.sharing.as_deref();
        }
        self.games
            .playing
            .get(&space)?
            .get(peer)
            .map(String::as_str)
    }

    /// The "Playing X? Share it" strip above the user panel.
    pub(super) fn render_game_prompt(
        &self,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let game = self.games.detected.clone()?;
        if self.games.sharing.is_some()
            || self.games.never.contains(&game)
            || self.games.dismissed.as_ref() == Some(&game)
        {
            return None;
        }
        let (g1, g2, g3) = (game.clone(), game.clone(), game.clone());
        Some(
            div()
                .mx(px(8.))
                .mb(px(8.))
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.border)
                .bg(t.bg2)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("gamepad-2", 15., t.accent_text))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_ellipsis()
                                        .child(format!("Playing {game}?")),
                                )
                                .child(
                                    div()
                                        .text_color(t.text3)
                                        .child("Let friends see it next to your name."),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            button(t, "game-share", "Share", None, Variant::Primary, false)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.share_game(g1.clone(), false);
                                    cx.notify();
                                })),
                        )
                        .child(
                            button(t, "game-always", "Always", None, Variant::Secondary, false)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.share_game(g2.clone(), true);
                                    cx.notify();
                                })),
                        )
                        .child(
                            button(t, "game-never", "Never", None, Variant::Ghost, false).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.games.never.insert(g3.clone());
                                    this.save_game_sets();
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("game-dismiss")
                                .text_size(px(11.))
                                .text_color(t.text3)
                                .cursor_pointer()
                                .child("Not now")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.games.dismissed = this.games.detected.clone();
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// "Playing X" line used under names.
pub(super) fn playing_line(t: &Theme, game: &str) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(px(11.))
        .text_color(t.text3)
        .overflow_hidden()
        .child(icon("gamepad-2", 11., t.text3))
        .child(div().text_ellipsis().child(format!("Playing {game}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_games_come_from_their_folder() {
        assert_eq!(
            steam_game(r"C:\Program Files (x86)\Steam\steamapps\common\Hades II\Ship\Hades2.exe")
                .as_deref(),
            Some("Hades II")
        );
        assert_eq!(
            steam_game("/home/a/.local/share/Steam/steamapps/common/Deep Rock Galactic/FSD.exe")
                .as_deref(),
            Some("Deep Rock Galactic")
        );
        assert_eq!(
            steam_game("/x/steamapps/common/SteamLinuxRuntime_sniper/run"),
            None
        );
        assert_eq!(
            steam_game("/Applications/Safari.app/Contents/MacOS/Safari"),
            None
        );
    }
}
