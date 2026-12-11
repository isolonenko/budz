//! Attachments in chat: picking, inline image previews, file chips.
//! A child module of `workspace`.

use std::path::PathBuf;

use budz_core::{ChatMessage, FileRef, SpaceId, service::Command};
use gpui::{
    AnyElement, Context, FontWeight, ObjectFit, PathPromptOptions, SharedString, div, img,
    prelude::*, px,
};

use super::{ToastKind, Workspace};
use crate::{
    components::{icon, spinner},
    theme::Theme,
};

pub(super) enum FileState {
    Loading,
    Ready(PathBuf),
    Failed,
}

fn is_image(file: &FileRef) -> bool {
    file.mime.starts_with("image/")
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

impl Workspace {
    /// Fetch image previews for messages we're about to show.
    pub(super) fn request_previews(&mut self, space: SpaceId, messages: &[ChatMessage]) {
        for m in messages {
            if let Some(file) = m.file.as_ref().filter(|f| is_image(f))
                && !self.files.contains_key(&file.hash)
            {
                self.files.insert(file.hash, FileState::Loading);
                self.svc.send(Command::OpenFile {
                    space,
                    file: file.clone(),
                    author: m.author,
                    reveal: false,
                });
            }
        }
    }

    pub(super) fn attach_file(&mut self, cx: &mut Context<Self>) {
        let (Some(space), Some(room)) = (self.active_space, self.active_room.clone()) else {
            return;
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // Whatever is typed in the composer becomes the caption.
                let caption = this.composer.read(cx).text().trim().to_owned();
                this.svc.send(Command::SendFile {
                    space,
                    room,
                    path,
                    caption,
                });
                this.clear_composer = true;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn on_file_ready(
        &mut self,
        hash: [u8; 32],
        path: PathBuf,
        reveal: bool,
        cx: &mut Context<Self>,
    ) {
        if reveal {
            cx.open_with_system(&path);
        }
        self.files.insert(hash, FileState::Ready(path));
        cx.notify();
    }

    pub(super) fn on_file_failed(&mut self, hash: [u8; 32], error: String, cx: &mut Context<Self>) {
        let was_loading = matches!(self.files.get(&hash), Some(FileState::Loading));
        self.files.insert(hash, FileState::Failed);
        if !was_loading {
            self.toast(ToastKind::Err, format!("Couldn't open file: {error}"), cx);
        }
        cx.notify();
    }

    pub(super) fn render_attachment(
        &self,
        t: &Theme,
        msg: &ChatMessage,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let file = msg.file.clone()?;
        let space = self.active_space?;
        let author = msg.author;
        let open = {
            let file = file.clone();
            cx.listener(move |this, _, _, _| {
                this.svc.send(Command::OpenFile {
                    space,
                    file: file.clone(),
                    author,
                    reveal: true,
                });
            })
        };
        let id = SharedString::from(format!("file-{}", hex_short(&file.hash)));

        if is_image(&file) {
            let frame = div()
                .id(id)
                .mt(px(6.))
                .max_w(px(360.))
                .h(px(200.))
                .w_full()
                .rounded(px(8.))
                .border_1()
                .border_color(t.border)
                .bg(t.bg3)
                .overflow_hidden()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .on_click(open);
            let inner: AnyElement = match self.files.get(&file.hash) {
                Some(FileState::Ready(path)) => img(path.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                Some(FileState::Failed) => div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.))
                    .text_color(t.text3)
                    .child(icon("image", 20., t.text3))
                    .child("Image unavailable: nobody who has it is online")
                    .into_any_element(),
                _ => spinner(
                    SharedString::from(format!("img-spin-{}", hex_short(&file.hash))),
                    16.,
                    t.text3,
                ),
            };
            return Some(frame.child(inner).into_any_element());
        }

        Some(
            div()
                .id(id)
                .mt(px(6.))
                .max_w(px(360.))
                .px(px(12.))
                .py(px(10.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.border)
                .bg(t.bg3)
                .cursor_pointer()
                .hover({
                    let h = t.bg_hover;
                    move |s| s.bg(h)
                })
                .child(icon("file", 20., t.text2))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_ellipsis()
                                .font_weight(FontWeight::MEDIUM)
                                .child(file.name.clone()),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.))
                                .text_color(t.text3)
                                .child(human_size(file.size)),
                        ),
                )
                .children(
                    matches!(self.files.get(&file.hash), Some(FileState::Loading)).then(|| {
                        spinner(
                            SharedString::from(format!("file-spin-{}", hex_short(&file.hash))),
                            14.,
                            t.text3,
                        )
                    }),
                )
                .on_click(open)
                .into_any_element(),
        )
    }
}

fn hex_short(hash: &[u8; 32]) -> String {
    hash[..8].iter().map(|b| format!("{b:02x}")).collect()
}
