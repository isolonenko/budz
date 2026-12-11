use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use cpal::{
    SampleFormat, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use opus_pure::{Application, MAX_PACKET_BYTES, OpusDecoder, OpusEncoder};
use sonora::{
    AudioProcessing, Config, StreamConfig as ApmStream,
    config::{AdaptiveDigital, EchoCanceller, GainController2, NoiseSuppression},
};

use crate::{
    PeerId,
    jitter::{JitterBuffer, Pop},
    packet::{BLOCK, FRAME, Packet, SAMPLE_RATE},
    resample::Resampler,
};

/// Keep transmitting this long after speech stops, so word endings aren't clipped.
const HANGOVER: Duration = Duration::from_millis(400);
/// Smoothed speech probability (WebRTC RNN VAD) above which we treat it as speech.
/// Smoothing over ~50 ms stops single-block false positives from opening the mic.
const SPEECH_PROBABILITY: f32 = 0.6;
const SPEECH_SMOOTHING: f32 = 0.25;
/// Upper bound on queued playback audio before we drop to stay low-latency.
const MAX_PLAYBACK_MS: usize = 80;
/// Rough mic-to-speaker delay hint for the echo canceller.
const STREAM_DELAY_MS: i32 = 50;
/// Level above which a decoded peer frame counts as speaking.
const PEER_SPEAKING_DB: f32 = -45.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputMode {
    /// Transmit while the processed mic level is above `threshold_db` (dBFS).
    VoiceActivity { threshold_db: f32 },
    /// Transmit while the push-to-talk key is held.
    PushToTalk,
}

#[derive(Debug, Clone, Copy)]
pub struct EngineConfig {
    pub mode: InputMode,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            mode: InputMode::VoiceActivity {
                threshold_db: -50.0,
            },
            echo_cancellation: true,
            noise_suppression: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PeerLevel {
    pub speaking: bool,
    /// Packets arrived in the last half second.
    pub receiving: bool,
}

/// A snapshot for the UI.
#[derive(Debug, Clone, Default)]
pub struct Levels {
    /// Processed mic level in dBFS (for the settings meter).
    pub input_db: f32,
    /// The speech detector currently hears speech.
    pub speech: bool,
    /// Whether we're currently transmitting.
    pub transmitting: bool,
    pub peers: Vec<(PeerId, PeerLevel)>,
}

struct PeerState {
    jitter: JitterBuffer,
    decoder: OpusDecoder,
    /// Decoded audio waiting to be mixed.
    pending: Vec<f32>,
    speaking: bool,
    last_heard: Instant,
}

struct Shared {
    stop: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    ptt: AtomicBool,
    mode: Mutex<InputMode>,
    peers: Mutex<HashMap<PeerId, PeerState>>,
    /// Per-peer playback gain (1.0 = 100%) and local mute, set from the UI.
    mixes: Mutex<HashMap<PeerId, (f32, bool)>>,
    levels: Mutex<Levels>,
}

/// A running voice session's audio side.
pub struct Engine {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

/// Names of the system default input and output devices.
pub fn default_devices() -> (Option<String>, Option<String>) {
    let host = cpal::default_host();
    let name = |d: cpal::Device| d.description().ok().map(|d| d.name().to_owned());
    (
        host.default_input_device().and_then(name),
        host.default_output_device().and_then(name),
    )
}

/// Names of available input and output devices.
pub fn devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let name = |d: cpal::Device| d.description().ok().map(|d| d.name().to_owned());
    let inputs = host
        .input_devices()
        .map(|ds| ds.filter_map(name).collect())
        .unwrap_or_default();
    let outputs = host
        .output_devices()
        .map(|ds| ds.filter_map(name).collect())
        .unwrap_or_default();
    (inputs, outputs)
}

impl Engine {
    /// Opens the default devices and starts processing. Encoded packets for the
    /// network come out of the returned receiver.
    pub fn start(cfg: EngineConfig) -> anyhow::Result<(Self, mpsc::Receiver<Vec<u8>>)> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            deafened: AtomicBool::new(false),
            ptt: AtomicBool::new(false),
            mode: Mutex::new(cfg.mode),
            peers: Mutex::new(HashMap::new()),
            mixes: Mutex::new(HashMap::new()),
            levels: Mutex::new(Levels::default()),
        });

        // Device streams live on their own thread (cpal streams aren't Send on macOS).
        let (ready_tx, ready_rx) = mpsc::channel();
        let audio_shared = shared.clone();
        let audio = std::thread::Builder::new()
            .name("budz-audio".into())
            .spawn(move || match open_devices() {
                Ok(dev) => {
                    let rates = (dev.in_rate, dev.out_rate);
                    let _ = ready_tx.send(Ok((rates, dev.capture, dev.playback)));
                    while !audio_shared.stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    drop(dev.streams);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        let ((in_rate, out_rate), capture, playback) = ready_rx
            .recv()
            .map_err(|_| anyhow!("audio thread exited"))??;

        let (packets_tx, packets_rx) = mpsc::channel();
        let proc_shared = shared.clone();
        let processing = std::thread::Builder::new()
            .name("budz-voice".into())
            .spawn(move || {
                if let Err(e) = process(
                    proc_shared,
                    cfg,
                    in_rate,
                    out_rate,
                    capture,
                    playback,
                    packets_tx,
                ) {
                    tracing::error!("voice processing stopped: {e:#}");
                }
            })?;

        Ok((
            Self {
                shared,
                threads: vec![audio, processing],
            },
            packets_rx,
        ))
    }

    pub fn push_packet(&self, peer: PeerId, bytes: &[u8]) {
        let Some(packet) = Packet::decode(bytes) else {
            return;
        };
        let mut peers = self.shared.peers.lock().unwrap();
        let state = peers.entry(peer).or_insert_with(|| PeerState {
            jitter: JitterBuffer::default(),
            decoder: OpusDecoder::new(SAMPLE_RATE as i32, 1).expect("48 kHz mono decoder"),
            pending: Vec::with_capacity(FRAME * 2),
            speaking: false,
            last_heard: Instant::now(),
        });
        state.last_heard = Instant::now();
        state.jitter.push(packet.seq, packet.opus, packet.speaking);
    }

    pub fn remove_peer(&self, peer: &PeerId) {
        self.shared.peers.lock().unwrap().remove(peer);
    }

    /// Playback volume for one peer: `gain` 0.0–2.0, `muted` silences them for us only.
    pub fn set_peer_mix(&self, peer: PeerId, gain: f32, muted: bool) {
        self.shared
            .mixes
            .lock()
            .unwrap()
            .insert(peer, (gain.clamp(0.0, 2.0), muted));
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.shared.deafened.store(deafened, Ordering::Relaxed);
    }

    /// Push-to-talk key state.
    pub fn set_ptt(&self, down: bool) {
        self.shared.ptt.store(down, Ordering::Relaxed);
    }

    pub fn set_mode(&self, mode: InputMode) {
        *self.shared.mode.lock().unwrap() = mode;
    }

    pub fn levels(&self) -> Levels {
        self.shared.levels.lock().unwrap().clone()
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

struct Devices {
    in_rate: u32,
    out_rate: u32,
    capture: rtrb::Consumer<f32>,
    playback: rtrb::Producer<f32>,
    streams: (cpal::Stream, cpal::Stream),
}

fn open_devices() -> anyhow::Result<Devices> {
    let host = cpal::default_host();
    let input = host.default_input_device().context("no microphone found")?;
    let output = host
        .default_output_device()
        .context("no audio output found")?;

    let in_cfg = input.default_input_config().context("microphone config")?;
    let out_cfg = output.default_output_config().context("output config")?;
    let (in_rate, out_rate) = (in_cfg.sample_rate(), out_cfg.sample_rate());
    let (in_ch, out_ch) = (in_cfg.channels() as usize, out_cfg.channels() as usize);

    // One second of headroom each way.
    let (mut cap_tx, cap_rx) = rtrb::RingBuffer::<f32>::new(in_rate as usize);
    let (play_tx, mut play_rx) = rtrb::RingBuffer::<f32>::new(out_rate as usize);

    // Device default buffer sizes: fixed requests are rejected by many Bluetooth headsets.
    let in_stream_cfg = StreamConfig {
        channels: in_cfg.channels(),
        sample_rate: in_rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let out_stream_cfg = StreamConfig {
        channels: out_cfg.channels(),
        sample_rate: out_rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let err = |e| tracing::warn!("audio stream error: {e}");

    let mut push_mono = move |frames: &mut dyn Iterator<Item = f32>| {
        let mut acc = 0.0;
        let mut n = 0;
        for s in frames {
            acc += s;
            n += 1;
            if n == in_ch {
                let _ = cap_tx.push(acc / in_ch as f32);
                acc = 0.0;
                n = 0;
            }
        }
    };
    let in_stream = match in_cfg.sample_format() {
        SampleFormat::F32 => input.build_input_stream(
            in_stream_cfg,
            move |data: &[f32], _: &_| push_mono(&mut data.iter().copied()),
            err,
            None,
        )?,
        SampleFormat::I16 => input.build_input_stream(
            in_stream_cfg,
            move |data: &[i16], _: &_| push_mono(&mut data.iter().map(|s| *s as f32 / 32768.0)),
            err,
            None,
        )?,
        other => anyhow::bail!("unsupported microphone sample format {other:?}"),
    };

    let mut pull = move || play_rx.pop().unwrap_or(0.0);
    let out_stream = match out_cfg.sample_format() {
        SampleFormat::F32 => output.build_output_stream(
            out_stream_cfg,
            move |data: &mut [f32], _: &_| {
                for frame in data.chunks_mut(out_ch) {
                    let s = pull();
                    frame.fill(s);
                }
            },
            err,
            None,
        )?,
        SampleFormat::I16 => output.build_output_stream(
            out_stream_cfg,
            move |data: &mut [i16], _: &_| {
                for frame in data.chunks_mut(out_ch) {
                    let s = (pull().clamp(-1.0, 1.0) * 32767.0) as i16;
                    frame.fill(s);
                }
            },
            err,
            None,
        )?,
        other => anyhow::bail!("unsupported output sample format {other:?}"),
    };
    in_stream.play().context("start microphone")?;
    out_stream.play().context("start output")?;
    Ok(Devices {
        in_rate,
        out_rate,
        capture: cap_rx,
        playback: play_tx,
        streams: (in_stream, out_stream),
    })
}

fn db(samples: &[f32]) -> f32 {
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt();
    20.0 * rms.max(1e-6).log10()
}

/// The 10 ms processing loop.
fn process(
    shared: Arc<Shared>,
    cfg: EngineConfig,
    in_rate: u32,
    out_rate: u32,
    mut capture: rtrb::Consumer<f32>,
    mut playback: rtrb::Producer<f32>,
    packets: mpsc::Sender<Vec<u8>>,
) -> anyhow::Result<()> {
    let mut apm = AudioProcessing::builder()
        .config(Config {
            echo_canceller: cfg.echo_cancellation.then(EchoCanceller::default),
            noise_suppression: cfg.noise_suppression.then(NoiseSuppression::default),
            // Adaptive gain brings quiet microphones (common on Windows) up to a
            // normal speech level, so one threshold works across devices.
            gain_controller2: Some(GainController2 {
                adaptive_digital: Some(AdaptiveDigital::default()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .capture_config(ApmStream::new(SAMPLE_RATE, 1))
        .render_config(ApmStream::new(SAMPLE_RATE, 1))
        .build();
    let _ = apm.set_stream_delay_ms(STREAM_DELAY_MS);

    let mut encoder = OpusEncoder::new(SAMPLE_RATE as i32, 1, Application::Voip)
        .map_err(|e| anyhow!("opus encoder: {e:?}"))?;
    encoder.bitrate_bps = 32_000;
    encoder.use_inband_fec = true;
    encoder.packet_loss_perc = 5;

    let mut vad = sonora_agc2::vad_wrapper::VoiceActivityDetectorWrapper::new(
        sonora_simd::detect_backend(),
        SAMPLE_RATE as i32,
    );
    let mut vad_input = vec![0f32; BLOCK];
    let mut speech = false;
    let mut speech_avg = 0f32;
    let mut up = Resampler::new(in_rate, SAMPLE_RATE);
    let mut down = Resampler::new(SAMPLE_RATE, out_rate);
    let max_queued = out_rate as usize * MAX_PLAYBACK_MS / 1000;

    let mut raw = Vec::with_capacity(4096);
    let mut cap48 = Vec::with_capacity(4096);
    let mut to_encode = Vec::with_capacity(FRAME);
    let mut opus_out = vec![0u8; MAX_PACKET_BYTES];
    let mut processed = vec![0f32; BLOCK];
    let mut mix = vec![0f32; BLOCK];
    let mut out_buf = Vec::with_capacity(1024);
    let mut decoded = vec![0f32; FRAME];
    let mut seq: u32 = 0;
    let mut last_voice = Instant::now() - HANGOVER;
    let mut input_db = -90.0f32;
    let mut transmitting = false;

    let tick = Duration::from_millis(10);
    let mut deadline = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        deadline += tick;

        // ── capture ──
        raw.clear();
        while let Ok(s) = capture.pop() {
            raw.push(s);
        }
        up.process(&raw, &mut cap48);
        while cap48.len() >= BLOCK {
            let block: Vec<f32> = cap48.drain(..BLOCK).collect();
            apm.process_capture_f32(&[&block], &mut [&mut processed])
                .map_err(|e| anyhow!("capture processing: {e:?}"))?;
            input_db = db(&processed);
            // The RNN VAD works on 16-bit-scaled floats.
            for (dst, src) in vad_input.iter_mut().zip(&processed) {
                *dst = src * 32768.0;
            }
            let probability = vad.analyze(&vad_input);
            speech_avg += SPEECH_SMOOTHING * (probability - speech_avg);
            speech = speech_avg >= SPEECH_PROBABILITY;

            let muted =
                shared.muted.load(Ordering::Relaxed) || shared.deafened.load(Ordering::Relaxed);
            let wants = match *shared.mode.lock().unwrap() {
                InputMode::PushToTalk => shared.ptt.load(Ordering::Relaxed),
                InputMode::VoiceActivity { threshold_db } => {
                    // Speech, not just sound: the detector ignores keyboards and
                    // fans, the threshold ignores faint voices in the background.
                    if speech && input_db >= threshold_db {
                        last_voice = Instant::now();
                    }
                    last_voice.elapsed() < HANGOVER
                }
            };
            transmitting = wants && !muted;
            if transmitting {
                to_encode.extend_from_slice(&processed);
            } else {
                to_encode.clear();
            }
            if to_encode.len() >= FRAME {
                let n = encoder
                    .encode(&to_encode[..FRAME], FRAME, &mut opus_out)
                    .map_err(|e| anyhow!("opus encode: {e:?}"))?;
                to_encode.drain(..FRAME);
                let packet = Packet {
                    seq,
                    speaking: true,
                    opus: opus_out[..n].to_vec(),
                };
                seq = seq.wrapping_add(1);
                if packets.send(packet.encode()).is_err() {
                    return Ok(()); // network side gone
                }
            }
        }

        // ── playback: one 10 ms block ──
        mix.fill(0.0);
        let mut peer_levels = Vec::new();
        {
            let mixes = shared.mixes.lock().unwrap().clone();
            let mut peers = shared.peers.lock().unwrap();
            for (id, peer) in peers.iter_mut() {
                if peer.pending.len() < BLOCK {
                    // Pull the next 20 ms frame: real packet, concealment, or nothing.
                    let (opus, speaking): (Option<Vec<u8>>, bool) = match peer.jitter.pop() {
                        Pop::Packet(opus, speaking) => (Some(opus), speaking),
                        Pop::Lost => (Some(Vec::new()), peer.speaking),
                        Pop::Silence => (None, false),
                    };
                    if let Some(opus) = opus {
                        let n = peer.decoder.decode(&opus, FRAME, &mut decoded).unwrap_or(0);
                        peer.pending.extend_from_slice(&decoded[..n]);
                    }
                    peer.speaking =
                        speaking && peer.last_heard.elapsed() < Duration::from_millis(200);
                }
                if peer.pending.len() >= BLOCK {
                    let block: Vec<f32> = peer.pending.drain(..BLOCK).collect();
                    if db(&block) < PEER_SPEAKING_DB {
                        peer.speaking = false;
                    }
                    // Speaking reflects them talking, even if we turned them down.
                    let (gain, muted_for_me) = mixes.get(id).copied().unwrap_or((1.0, false));
                    if !muted_for_me {
                        for (m, s) in mix.iter_mut().zip(block) {
                            *m += s * gain;
                        }
                    }
                } else {
                    peer.speaking = false;
                }
                peer_levels.push((
                    *id,
                    PeerLevel {
                        speaking: peer.speaking,
                        receiving: peer.last_heard.elapsed() < Duration::from_millis(500),
                    },
                ));
            }
        }
        if shared.deafened.load(Ordering::Relaxed) {
            mix.fill(0.0);
        }
        for s in mix.iter_mut() {
            *s = s.clamp(-1.0, 1.0);
        }
        // The echo canceller learns what the speakers play.
        apm.process_render_f32(&[&mix.clone()], &mut [&mut mix])
            .map_err(|e| anyhow!("render processing: {e:?}"))?;
        out_buf.clear();
        down.process(&mix, &mut out_buf);
        let queued = playback.buffer().capacity() - playback.slots();
        if queued < max_queued {
            for s in &out_buf {
                let _ = playback.push(*s);
            }
        }

        *shared.levels.lock().unwrap() = Levels {
            input_db,
            speech,
            transmitting,
            peers: peer_levels,
        };

        let now = Instant::now();
        if deadline > now {
            std::thread::sleep(deadline - now);
        } else if now - deadline > Duration::from_millis(200) {
            deadline = now; // fell far behind (e.g. laptop sleep): don't try to catch up
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_roundtrip_preserves_energy() {
        let mut enc = OpusEncoder::new(48_000, 1, Application::Voip).unwrap();
        let mut dec = OpusDecoder::new(48_000, 1).unwrap();
        let mut out = vec![0u8; MAX_PACKET_BYTES];
        let mut pcm = vec![0f32; FRAME];
        let mut energy_in = 0.0;
        let mut energy_out = 0.0;
        for f in 0..50 {
            let frame: Vec<f32> = (0..FRAME)
                .map(|i| {
                    0.3 * (2.0 * std::f32::consts::PI * 440.0 * (f * FRAME + i) as f32 / 48_000.0)
                        .sin()
                })
                .collect();
            let n = enc.encode(&frame, FRAME, &mut out).unwrap();
            let m = dec.decode(&out[..n], FRAME, &mut pcm).unwrap();
            assert_eq!(m, FRAME);
            if f > 5 {
                energy_in += frame.iter().map(|s| s * s).sum::<f32>();
                energy_out += pcm.iter().map(|s| s * s).sum::<f32>();
            }
        }
        let ratio = energy_out / energy_in;
        assert!((0.5..2.0).contains(&ratio), "energy ratio {ratio}");
    }
}
