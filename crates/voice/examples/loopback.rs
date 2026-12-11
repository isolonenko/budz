//! Hear yourself through the full pipeline (AEC, NS, gate, Opus, jitter buffer).
//! Use headphones. Runs for 15 seconds.
//!
//!   cargo run -p budz-voice --example loopback
use std::time::{Duration, Instant};

use budz_voice::{Engine, EngineConfig};

fn main() -> anyhow::Result<()> {
    let (ins, outs) = budz_voice::devices();
    println!("inputs: {ins:?}\noutputs: {outs:?}");
    let (engine, packets) = Engine::start(EngineConfig::default())?;
    println!("speak now (voice activity gate at -40 dBFS)...");
    let start = Instant::now();
    let mut last_print = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        while let Ok(p) = packets.try_recv() {
            engine.push_packet([0; 32], &p);
        }
        if last_print.elapsed() > Duration::from_millis(500) {
            let l = engine.levels();
            println!("mic {:6.1} dBFS  sending {}", l.input_db, l.transmitting);
            last_print = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}
