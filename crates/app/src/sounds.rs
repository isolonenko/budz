//! Short UI sounds (friend joined / left), played on a dedicated audio thread.

use std::{io::Cursor, sync::OnceLock, sync::mpsc};

#[derive(Clone, Copy)]
pub enum Sound {
    Join,
    Leave,
}

static PLAYER: OnceLock<mpsc::Sender<Sound>> = OnceLock::new();

/// Plays `sound` without blocking. The audio device opens on first use;
/// if there is none, sounds are silently skipped.
pub fn play(sound: Sound) {
    let tx = PLAYER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Sound>();
        std::thread::Builder::new()
            .name("budz-sounds".into())
            .spawn(move || {
                // Let the device pick its buffer size: rodio's fixed ~50 ms request
                // (2048 frames) is rejected by many Bluetooth headsets (max 1024).
                let sink = rodio::DeviceSinkBuilder::from_default_device()
                    .and_then(|b| {
                        b.with_buffer_size(rodio::cpal::BufferSize::Default)
                            .open_stream()
                    })
                    .or_else(|_| rodio::DeviceSinkBuilder::open_default_sink());
                let mut sink = match sink {
                    Ok(sink) => sink,
                    Err(e) => {
                        eprintln!("budz: no audio output ({e}); sounds disabled");
                        return;
                    }
                };
                sink.log_on_drop(false);
                for sound in rx {
                    let path = match sound {
                        Sound::Join => "sounds/join.mp3",
                        Sound::Leave => "sounds/leave.mp3",
                    };
                    let Some(file) = crate::assets::Assets::get(path) else {
                        continue;
                    };
                    if let Ok(player) =
                        rodio::play(sink.mixer(), Cursor::new(file.data.into_owned()))
                    {
                        player.detach();
                    }
                }
            })
            .expect("spawn sound thread");
        tx
    });
    let _ = tx.send(sound);
}
