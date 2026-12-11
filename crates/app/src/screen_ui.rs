//! Screen sharing in voice rooms: capture + JPEG encode on a thread, and a
//! viewer that decodes frames off the UI thread. A child module of `workspace`.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use budz_core::{EndpointId, SpaceId, service::Command};
use gpui::{
    AnyElement, Context, FontWeight, ObjectFit, RenderImage, SharedString, Window, div, img,
    prelude::*,
};

use super::{ToastKind, Workspace};
use crate::{
    components::{Variant, button, icon, spinner},
    theme::{Theme, px},
};

/// Capture rate and size: readable text at modest bandwidth (~1–2 Mbit/s).
const FPS: u64 = 8;
const MAX_WIDTH: u32 = 1600;
const JPEG_QUALITY: u8 = 60;

#[derive(Default)]
pub(super) struct ScreenState {
    /// Set while we share; clearing it stops the capture thread.
    sharing: Option<Arc<AtomicBool>>,
    /// Who is sharing, per space: peer → voice room.
    pub(super) live: HashMap<SpaceId, HashMap<EndpointId, String>>,
    pub(super) watching: Option<EndpointId>,
    image: Option<Arc<RenderImage>>,
    decoding: bool,
    pending: Option<Vec<u8>>,
    /// Replaced frames, freed from the GPU atlas on the next render.
    stale: Vec<Arc<RenderImage>>,
}

impl ScreenState {
    pub(super) fn is_sharing(&self) -> bool {
        self.sharing.is_some()
    }

    pub(super) fn is_live(&self, space: SpaceId, peer: &EndpointId) -> bool {
        self.live.get(&space).is_some_and(|m| m.contains_key(peer))
    }
}

impl Workspace {
    pub(super) fn toggle_screen_share(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = self.screen.sharing.take() {
            stop.store(true, Ordering::SeqCst);
            self.svc.send(Command::StopScreen);
            cx.notify();
            return;
        }
        let Some((space, room)) = self.voice.clone() else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.screen.sharing = Some(stop.clone());
        self.svc.send(Command::StartScreen { space, room });
        let svc = self.svc.clone();
        let (err_tx, err_rx) = std::sync::mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("screen-capture".into())
            .spawn(move || capture_loop(stop, svc, err_tx))
            .expect("spawn capture thread");
        // Surface a capture failure (e.g. no Screen Recording permission).
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                match err_rx.try_recv() {
                    Ok(e) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.screen.sharing.take().is_some() {
                                this.svc.send(Command::StopScreen);
                            }
                            this.toast(ToastKind::Err, e, cx);
                        });
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Stops sharing and watching (leaving voice).
    pub(super) fn end_screen(&mut self) {
        if let Some(stop) = self.screen.sharing.take() {
            stop.store(true, Ordering::SeqCst);
            self.svc.send(Command::StopScreen);
        }
        if self.screen.watching.take().is_some() {
            self.svc.send(Command::StopWatching);
        }
        if let Some(img) = self.screen.image.take() {
            self.screen.stale.push(img);
        }
    }

    pub(super) fn watch(&mut self, space: SpaceId, peer: EndpointId, cx: &mut Context<Self>) {
        if self.screen.watching == Some(peer) {
            return self.stop_watching(cx);
        }
        self.screen.watching = Some(peer);
        if let Some(img) = self.screen.image.take() {
            self.screen.stale.push(img);
        }
        self.svc.send(Command::WatchScreen { space, peer });
        cx.notify();
    }

    pub(super) fn stop_watching(&mut self, cx: &mut Context<Self>) {
        self.screen.watching = None;
        if let Some(img) = self.screen.image.take() {
            self.screen.stale.push(img);
        }
        self.svc.send(Command::StopWatching);
        cx.notify();
    }

    pub(super) fn on_screen_share(
        &mut self,
        space: SpaceId,
        peer: EndpointId,
        room: String,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        let live = self.screen.live.entry(space).or_default();
        if on {
            live.insert(peer, room);
            // Dev hook for screenshots: watch the first share automatically.
            if std::env::var_os("BUDZ_AUTOWATCH").is_some() && self.screen.watching.is_none() {
                self.watch(space, peer, cx);
            }
        } else {
            live.remove(&peer);
            if self.screen.watching == Some(peer) {
                self.stop_watching(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn on_screen_frame(
        &mut self,
        peer: EndpointId,
        jpeg: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if self.screen.watching != Some(peer) {
            return;
        }
        if self.screen.decoding {
            self.screen.pending = Some(jpeg); // keep only the newest
            return;
        }
        self.decode(jpeg, cx);
    }

    fn decode(&mut self, jpeg: Vec<u8>, cx: &mut Context<Self>) {
        self.screen.decoding = true;
        cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { decode_jpeg(&jpeg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.screen.decoding = false;
                if let Some(image) = image
                    && this.screen.watching.is_some()
                    && let Some(old) = this.screen.image.replace(Arc::new(image))
                {
                    this.screen.stale.push(old);
                }
                if let Some(next) = this.screen.pending.take() {
                    this.decode(next, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn on_screen_ended(
        &mut self,
        peer: EndpointId,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.screen.watching == Some(peer) {
            self.screen.watching = None;
            if let Some(img) = self.screen.image.take() {
                self.screen.stale.push(img);
            }
            if let Some(r) = reason {
                self.toast(ToastKind::Err, format!("Screen share unavailable: {r}"), cx);
            }
            cx.notify();
        }
    }

    /// Frees replaced frames; call from render.
    pub(super) fn drop_stale_frames(&mut self, window: &mut Window) {
        for img in self.screen.stale.drain(..) {
            let _ = window.drop_image(img);
        }
    }

    /// The big view of the screen we're watching (or our own share notice).
    pub(super) fn render_screen_stage(
        &self,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let peer = self.screen.watching?;
        let name = self
            .active()
            .map(|s| self.author(Some(s), peer, None, None).0)
            .unwrap_or_default();
        let view: AnyElement = match &self.screen.image {
            // Absolutely placed so the frame's pixel size never drives layout.
            Some(image) => img(image.clone())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(spinner(SharedString::from("screen-spin"), 20., t.text3))
                .into_any_element(),
        };
        Some(
            div()
                .flex_1()
                .min_h(px(240.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(live_badge(t))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{name}'s screen")),
                        )
                        .child(div().flex_1())
                        .child(
                            button(
                                t,
                                "stop-watching",
                                "Stop watching",
                                Some("x"),
                                Variant::Secondary,
                                false,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.stop_watching(cx))),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .min_w(px(0.))
                        .rounded(px(10.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(t.border)
                        .bg(gpui::black())
                        .child(view),
                )
                .into_any_element(),
        )
    }
}

pub(super) fn live_badge(t: &Theme) -> gpui::Div {
    div()
        .h(px(18.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(px(4.))
        .bg(t.danger)
        .text_color(gpui::white())
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .child(icon("monitor-up", 10., gpui::white().into()))
        .child("LIVE")
}

/// Whether this build can capture the screen.
pub(super) const CAN_SHARE: bool = cfg!(not(target_os = "linux"));

#[cfg(target_os = "linux")]
fn capture_loop(
    _stop: Arc<AtomicBool>,
    _svc: budz_core::service::ServiceHandle,
    err: std::sync::mpsc::Sender<String>,
) {
    let _ = err.send(
        "Sharing your screen from Linux isn't supported yet (you can still watch others)".into(),
    );
}

#[cfg(not(target_os = "linux"))]
fn capture_loop(
    stop: Arc<AtomicBool>,
    svc: budz_core::service::ServiceHandle,
    err: std::sync::mpsc::Sender<String>,
) {
    let monitor = match xcap::Monitor::all() {
        Ok(all) => all
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .or(all.first())
            .cloned(),
        Err(e) => {
            let _ = err.send(format!("Screen capture isn't available: {e}"));
            return;
        }
    };
    let Some(monitor) = monitor else {
        let _ = err.send("No screen to capture".into());
        return;
    };
    let every = Duration::from_millis(1000 / FPS);
    let mut failures = 0;
    while !stop.load(Ordering::SeqCst) {
        let started = Instant::now();
        match monitor
            .capture_image()
            .map_err(|e| e.to_string())
            .and_then(encode)
        {
            Ok(jpeg) => {
                failures = 0;
                svc.send(Command::ScreenFrame(jpeg));
            }
            Err(e) => {
                failures += 1;
                if failures >= 5 {
                    let hint = if cfg!(target_os = "macos") {
                        " Allow GameBudz under System Settings › Privacy & Security › Screen Recording."
                    } else {
                        ""
                    };
                    let _ = err.send(format!("Screen capture failed: {e}.{hint}"));
                    return;
                }
            }
        }
        if let Some(rest) = every.checked_sub(started.elapsed()) {
            std::thread::sleep(rest);
        }
    }
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
fn encode(frame: image::RgbaImage) -> Result<Vec<u8>, String> {
    let (w, h) = frame.dimensions();
    let frame = if w > MAX_WIDTH {
        let nh = (h as u64 * MAX_WIDTH as u64 / w as u64) as u32;
        image::imageops::thumbnail(&frame, MAX_WIDTH, nh)
    } else {
        frame
    };
    let rgb = image::DynamicImage::ImageRgba8(frame).to_rgb8();
    let mut out = Vec::with_capacity(256 * 1024);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// JPEG → BGRA image ready for the GPU.
fn decode_jpeg(jpeg: &[u8]) -> Option<RenderImage> {
    let mut rgba = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
        .ok()?
        .to_rgba8();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    Some(RenderImage::new(vec![image::Frame::new(rgba)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_downscaled_jpegs_that_decode_to_bgra() {
        let frame = image::RgbaImage::from_fn(3200, 1800, |x, _| {
            image::Rgba([255, (x % 256) as u8, 0, 255])
        });
        let jpeg = encode(frame).unwrap();
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1600, 900));
        assert!(jpeg.len() < 400_000, "frame too big: {}", jpeg.len());
        let render = decode_jpeg(&jpeg).unwrap();
        // BGRA: red ends up in the third byte.
        let px = &render.as_bytes(0).unwrap()[..4];
        assert!(px[2] > 200 && px[0] < 60, "{px:?}");
    }
}
