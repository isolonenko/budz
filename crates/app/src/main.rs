// No console window for the GUI on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod components;
mod input;
mod notify;
mod onboarding;
mod prefs;
mod sounds;
mod theme;
mod workspace;

use std::rc::Rc;

use budz_core::{NodeConfig, Profile, service};
use gpui::{
    App, Bounds, Context, Entity, KeyBinding, Subscription, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, div, point, prelude::*, px, size,
};
use gpui_platform::application;

use crate::{
    onboarding::{Onboarding, OnboardingEvent, Step},
    prefs::Prefs,
    theme::{ActiveTheme, Theme},
    workspace::{Dismiss, Workspace, apply_theme},
};

actions!(budz, [Quit]);

enum Screen {
    /// First run: pick a name before networking starts.
    Welcome(Entity<Onboarding>, #[allow(dead_code)] Subscription),
    Main(Entity<Workspace>),
    Failed(String),
}

struct Root {
    profile: Rc<Profile>,
    screen: Screen,
    _appearance: Subscription,
}

impl Root {
    fn new(profile: Profile, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let profile = Rc::new(profile);
        let appearance = cx.observe_window_appearance(window, |this: &mut Self, window, cx| {
            apply_theme(&Prefs::load(&this.profile), window, cx);
        });
        let screen = match profile.name() {
            Some(name) => Self::start(&profile, name, window, cx),
            None => {
                let hue = profile.identity().map(|id| profile.hue(&id)).unwrap_or(0);
                let ob =
                    cx.new(|cx| Onboarding::new(Step::Name, String::new(), hue, false, window, cx));
                let sub = cx.subscribe_in(
                    &ob,
                    window,
                    |this: &mut Self, _, ev: &OnboardingEvent, window, cx| {
                        if let OnboardingEvent::Restore(text) = ev {
                            this.screen = match Self::restore(&this.profile, text) {
                                Ok(name) => Self::start(&this.profile, name, window, cx),
                                Err(e) => Screen::Failed(format!("Restore failed: {e:#}")),
                            };
                            cx.notify();
                            return;
                        }
                        if let OnboardingEvent::Named { name, hue } = ev {
                            let saved = this
                                .profile
                                .set_name(name)
                                .and_then(|()| this.profile.set_pref("hue", &hue.to_string()));
                            this.screen = match saved {
                                Ok(()) => Self::start(&this.profile, name.clone(), window, cx),
                                Err(e) => Screen::Failed(format!("{e:#}")),
                            };
                            cx.notify();
                        }
                    },
                );
                Screen::Welcome(ob, sub)
            }
        };
        Self {
            profile,
            screen,
            _appearance: appearance,
        }
    }

    /// Writes a backup into this (fresh) profile and returns the restored name.
    fn restore(profile: &Profile, text: &str) -> anyhow::Result<String> {
        let backup = budz_core::backup::Backup::from_text(text)?;
        anyhow::ensure!(profile.is_fresh(), "this device already has GameBudz data");
        budz_core::backup::restore(profile, &backup)?;
        Ok(backup.name)
    }

    fn start(
        profile: &Rc<Profile>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Screen {
        let identity = match profile.identity() {
            Ok(id) => id,
            Err(e) => return Screen::Failed(format!("identity: {e:#}")),
        };
        let hue = profile.hue(&identity);
        let (svc, events) = service::start(NodeConfig {
            identity,
            name: name.clone(),
            hue,
            relays: profile.relays(),
            bind_port: 0,
            data_dir: Some(profile.dir.clone()),
        });
        let profile = profile.clone();
        Screen::Main(cx.new(|cx| {
            let mut ws = Workspace::new(svc, events, profile, name, hue, window, cx);
            ws.start_shortcuts(cx);
            ws.start_game_detection(cx);
            ws
        }))
    }
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let base = div()
            .size_full()
            .bg(t.bg2)
            .text_color(t.text)
            .font_family("Instrument Sans")
            .text_size(px(13.));
        match &self.screen {
            Screen::Main(ws) => base.child(ws.clone()),
            Screen::Welcome(ob, _) => base
                .flex()
                .flex_col()
                .child(welcome_titlebar(
                    &t,
                    components::draws_window_controls(_window),
                ))
                .child(div().flex_1().child(ob.clone())),
            Screen::Failed(e) => base
                .flex()
                .items_center()
                .justify_center()
                .text_color(t.danger_text)
                .child(e.clone()),
        }
    }
}

fn welcome_titlebar(t: &Theme, controls: bool) -> impl IntoElement {
    div()
        .h(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(if cfg!(target_os = "macos") { 76. } else { 12. }))
        .pr(px(if controls { 0. } else { 12. }))
        .bg(t.bg0)
        .border_b_1()
        .border_color(t.border)
        .when(cfg!(target_os = "macos"), |d| {
            d.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.start_window_move()
            })
        })
        .child(components::logo(18.))
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                // Drag region only here, never around the window buttons.
                .when(controls, |d| {
                    d.window_control_area(gpui::WindowControlArea::Drag)
                })
                .text_size(px(12.))
                .text_color(t.text3)
                .child("GameBudz"),
        )
        .when(controls, |d| d.child(components::window_controls(t)))
}

fn main() {
    let profile = match Profile::from_env() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("budz: {e:#}");
            std::process::exit(1);
        }
    };
    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            if let Err(e) = assets::load_fonts(cx) {
                eprintln!("budz: loading fonts: {e:#}");
            }
            let prefs = Prefs::load(&profile);
            // "Match system" is resolved once the window exists.
            cx.set_global(Theme::new(prefs.mode != theme::Mode::Light, prefs.accent));
            input::bind_keys(cx);
            // Closing the last window quits (Windows/Linux have no app menu).
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("ctrl-q", Quit, None),
                KeyBinding::new("escape", Dismiss, Some("Workspace")),
                KeyBinding::new("cmd-f", workspace::FindMessages, Some("Workspace")),
                KeyBinding::new("ctrl-f", workspace::FindMessages, Some("Workspace")),
                KeyBinding::new("cmd-=", workspace::ZoomIn, Some("Workspace")),
                KeyBinding::new("cmd-+", workspace::ZoomIn, Some("Workspace")),
                KeyBinding::new("cmd--", workspace::ZoomOut, Some("Workspace")),
                KeyBinding::new("cmd-0", workspace::ZoomReset, Some("Workspace")),
                KeyBinding::new("ctrl-=", workspace::ZoomIn, Some("Workspace")),
                KeyBinding::new("ctrl-+", workspace::ZoomIn, Some("Workspace")),
                KeyBinding::new("ctrl--", workspace::ZoomOut, Some("Workspace")),
                KeyBinding::new("ctrl-0", workspace::ZoomReset, Some("Workspace")),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());

            // About 80% of the screen, never smaller than the old 1280×800.
            let screen = cx
                .primary_display()
                .map(|d| d.bounds().size)
                .unwrap_or(size(px(1440.), px(900.)));
            let w = (f32::from(screen.width) * 0.8).clamp(1100., 2400.);
            let h = (f32::from(screen.height) * 0.8).clamp(700., 1500.);
            let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("GameBudz".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(12.), px(10.))),
                    }),
                    window_min_size: Some(size(px(960.), px(600.))),
                    ..Default::default()
                },
                move |window, cx| {
                    apply_theme(&prefs, window, cx);
                    cx.new(|cx| Root::new(profile, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
