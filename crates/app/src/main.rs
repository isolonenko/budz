mod input;
mod theme;
mod workspace;

use budz_core::{NodeConfig, Profile, service};
use gpui::{
    App, Bounds, Context, Entity, Focusable, KeyBinding, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, actions, div, point, prelude::*, px, size,
};
use gpui_platform::application;

use crate::{
    input::{Submit, TextInput},
    workspace::Workspace,
};

actions!(budz, [Quit]);

enum Screen {
    Onboarding {
        name: Entity<TextInput>,
        _sub: Subscription,
    },
    Main(Entity<Workspace>),
    /// Startup failed; `Root::error` explains why.
    Failed,
}

struct Root {
    profile: Profile,
    screen: Screen,
    error: Option<String>,
}

impl Root {
    fn new(profile: Profile, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut root = Self {
            profile,
            screen: Screen::Failed,
            error: None,
        };
        root.screen = match root.profile.name() {
            Some(name) => root.start(name, window, cx),
            None => {
                let name = cx.new(|cx| TextInput::new("Your name", cx));
                let sub = cx.subscribe_in(
                    &name,
                    window,
                    |this: &mut Self, input, _: &Submit, window, cx| {
                        let name = input.read(cx).text().trim().to_owned();
                        if name.is_empty() {
                            return;
                        }
                        if let Err(e) = this.profile.set_name(&name) {
                            this.error = Some(format!("{e:#}"));
                            cx.notify();
                            return;
                        }
                        this.screen = this.start(name, window, cx);
                        cx.notify();
                    },
                );
                window.focus(&name.focus_handle(cx), cx);
                Screen::Onboarding { name, _sub: sub }
            }
        };
        root
    }

    fn start(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) -> Screen {
        let identity = match self.profile.identity() {
            Ok(id) => id,
            Err(e) => {
                self.error = Some(format!("identity: {e:#}"));
                return Screen::Failed;
            }
        };
        let (svc, events) = service::start(NodeConfig {
            identity,
            name: name.clone(),
            relays: self.profile.relays(),
            bind_port: 0,
            data_dir: Some(self.profile.dir.clone()),
        });
        Screen::Main(cx.new(|cx| Workspace::new(svc, events, name, window, cx)))
    }
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = div()
            .size_full()
            .bg(theme::BG_MAIN)
            .text_color(theme::TEXT)
            .text_size(px(14.));
        match &self.screen {
            Screen::Main(ws) => base.child(ws.clone()),
            Screen::Failed => base
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::ERROR)
                .child(self.error.clone().unwrap_or_default()),
            Screen::Onboarding { name, .. } => base.flex().items_center().justify_center().child(
                div()
                    .w(px(360.))
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .bg(theme::BG_SIDEBAR)
                    .border_1()
                    .border_color(theme::BORDER)
                    .rounded(px(10.))
                    .child(div().text_size(px(20.)).child("Welcome to budz"))
                    .child(
                        div()
                            .text_color(theme::TEXT_DIM)
                            .child("Pick a display name. No account, no email."),
                    )
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .bg(theme::BG_INPUT)
                            .rounded(px(6.))
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .text_color(theme::TEXT_MUTED)
                            .child("Press Enter to continue"),
                    )
                    .children(
                        self.error
                            .clone()
                            .map(|e| div().text_color(theme::ERROR).child(e)),
                    ),
            ),
        }
    }
}

fn main() {
    let profile = match Profile::from_env() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("budz: {e:#}");
            std::process::exit(1);
        }
    };
    application().run(move |cx: &mut App| {
        input::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("budz".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(14.))),
                }),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Root::new(profile, window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
