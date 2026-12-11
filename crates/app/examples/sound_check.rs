//! Diagnoses sound playback on the default output device.
use std::io::Cursor;

use rodio::{
    DeviceSinkBuilder,
    cpal::{
        self,
        traits::{DeviceTrait, HostTrait},
    },
};

fn main() {
    let host = cpal::default_host();
    let dev = host
        .default_output_device()
        .expect("no default output device");
    println!(
        "device: {:?}",
        dev.description().map(|d| d.name().to_owned())
    );
    println!("default config: {:?}", dev.default_output_config());

    let attempts: [(&str, Option<cpal::BufferSize>); 3] = [
        ("rodio default (fixed ~50 ms)", None),
        ("device default buffer", Some(cpal::BufferSize::Default)),
        ("fixed 512", Some(cpal::BufferSize::Fixed(512))),
    ];
    for (label, buf) in attempts {
        let builder = DeviceSinkBuilder::from_default_device().unwrap();
        let builder = match buf {
            Some(b) => builder.with_buffer_size(b),
            None => builder,
        };
        match builder.open_stream() {
            Ok(sink) => {
                println!("{label}: OK");
                let clip = std::fs::read(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/assets/sounds/join.mp3"
                ))
                .unwrap();
                if let Ok(p) = rodio::play(sink.mixer(), Cursor::new(clip)) {
                    p.sleep_until_end();
                }
                return;
            }
            Err(e) => println!("{label}: FAILED {e:?}"),
        }
    }
}
