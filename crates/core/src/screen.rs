//! Screen sharing transport. The app captures and JPEG-encodes frames; here we
//! only announce the share and stream the newest frame to each viewer over a
//! direct (or relayed) QUIC connection between members, like voice.
//!
//! Frames go out as `u32 big-endian length ‖ JPEG`. A slow viewer just misses
//! frames: each send waits for the next new frame, never queues old ones.

use std::sync::Arc;

use anyhow::{Context, ensure};
use budz_proto::{SCREEN_ALPN, ScreenHello, Signal, Wire};
use iroh::{
    EndpointAddr, EndpointId,
    endpoint::Connection,
    protocol::{AcceptError, ProtocolHandler},
};
use iroh_gossip::TopicId;
use tokio::sync::watch;

use super::{Inner, Node, accept_err};
use crate::model::{CoreEvent, SpaceId};

/// Largest frame we accept (a 1600-wide JPEG is usually 100–300 KB).
const MAX_FRAME: usize = 4 << 20;

pub(super) struct Sharing {
    pub(super) space: SpaceId,
    pub(super) room: String,
    frames: watch::Sender<Option<bytes::Bytes>>,
}

impl Node {
    /// Starts sharing our screen in a room; push frames with [`Node::screen_frame`].
    pub async fn start_screen(&self, space: SpaceId, room: &str) -> anyhow::Result<()> {
        ensure!(
            self.inner.is_active_member(space),
            "not a member of that space"
        );
        let (frames, _) = watch::channel(None);
        *self.inner.screen.lock().unwrap() = Some(Sharing {
            space,
            room: room.to_owned(),
            frames,
        });
        self.inner.signal_screen(space, room, true).await;
        Ok(())
    }

    pub async fn stop_screen(&self) {
        let old = self.inner.screen.lock().unwrap().take();
        if let Some(s) = old {
            // Dropping the sender ends every viewer's stream.
            self.inner.signal_screen(s.space, &s.room, false).await;
        }
    }

    /// The newest captured frame (JPEG). Cheap to call at any rate.
    pub fn screen_frame(&self, jpeg: Vec<u8>) {
        if let Some(s) = self.inner.screen.lock().unwrap().as_ref() {
            s.frames.send_replace(Some(jpeg.into()));
        }
    }

    /// Starts receiving `peer`'s screen as [`CoreEvent::ScreenFrame`]s
    /// (replacing any screen we were watching).
    pub fn watch_screen(&self, space: SpaceId, peer: EndpointId) {
        self.stop_watching();
        let inner = self.inner.clone();
        let task = tokio::spawn(async move {
            let reason = inner
                .receive_screen(space, peer)
                .await
                .err()
                .map(|e| format!("{e:#}"));
            inner.emit(CoreEvent::ScreenEnded { peer, reason }).await;
        });
        *self.inner.watching.lock().unwrap() = Some(task.abort_handle());
    }

    pub fn stop_watching(&self) {
        if let Some(t) = self.inner.watching.lock().unwrap().take() {
            t.abort();
        }
    }
}

impl Inner {
    fn is_active_member(&self, space: SpaceId) -> bool {
        let me = self.me();
        self.rt
            .lock()
            .unwrap()
            .get(&space)
            .is_some_and(|rt| rt.membership.is_active(&me))
    }

    pub(super) async fn signal_screen(&self, space: SpaceId, room: &str, on: bool) {
        let signal = Signal::Screen {
            room: room.to_owned(),
            on,
        };
        let sender = self
            .spaces
            .lock()
            .unwrap()
            .get(&space)
            .map(|s| s.sender.clone());
        if let (Some(sender), Some(bytes)) = (
            sender,
            self.seal_ephemeral(space, b"signal", &signal.encode()),
        ) {
            let _ = sender.broadcast(bytes.into()).await;
        }
    }

    /// Re-announces an ongoing share so members who just came online see it.
    pub(super) async fn reannounce_screen(&self) {
        let current = self
            .screen
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| (s.space, s.room.clone()));
        if let Some((space, room)) = current {
            self.signal_screen(space, &room, true).await;
        }
    }

    async fn receive_screen(&self, space: SpaceId, peer: EndpointId) -> anyhow::Result<()> {
        let conn = self
            .endpoint
            .connect(EndpointAddr::new(peer), SCREEN_ALPN)
            .await
            .context("couldn't reach them")?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(
            &ScreenHello {
                topic: *space.as_bytes(),
            }
            .encode(),
        )
        .await?;
        send.finish()?;
        loop {
            let mut len = [0u8; 4];
            if recv.read_exact(&mut len).await.is_err() {
                return Ok(()); // they stopped sharing
            }
            let len = u32::from_be_bytes(len) as usize;
            ensure!(len <= MAX_FRAME, "frame too large");
            let mut jpeg = vec![0u8; len];
            recv.read_exact(&mut jpeg).await?;
            // Never block networking on a busy UI: drop the frame instead.
            let _ = self.events.try_send(CoreEvent::ScreenFrame { peer, jpeg });
        }
    }
}

/// Streams our screen to members of the space we're sharing in.
pub(super) struct ScreenHandler(pub(super) Arc<Inner>);

impl std::fmt::Debug for ScreenHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScreenHandler")
    }
}

impl ProtocolHandler for ScreenHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote = connection.remote_id();
        let (mut send, mut recv) = connection.accept_bi().await?;
        let hello = ScreenHello::decode(&recv.read_to_end(1024).await.map_err(accept_err)?)
            .map_err(accept_err)?;
        let topic = TopicId::from_bytes(hello.topic);
        let member = self
            .0
            .rt
            .lock()
            .unwrap()
            .get(&topic)
            .is_some_and(|rt| rt.membership.is_active(&remote));
        let frames = self
            .0
            .screen
            .lock()
            .unwrap()
            .as_ref()
            .filter(|s| s.space == topic && member)
            .map(|s| s.frames.subscribe());
        let Some(mut frames) = frames else {
            connection.close(404u32.into(), b"not sharing");
            return Ok(());
        };
        // Send the current frame right away, then each new one.
        frames.mark_changed();
        while frames.changed().await.is_ok() {
            let frame = frames.borrow_and_update().clone();
            if let Some(jpeg) = frame {
                let len = (jpeg.len() as u32).to_be_bytes();
                if send.write_all(&len).await.is_err() || send.write_all(&jpeg).await.is_err() {
                    break;
                }
            }
        }
        let _ = send.finish();
        connection.closed().await;
        Ok(())
    }
}
