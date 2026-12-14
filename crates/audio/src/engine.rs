//! Connects the processing chains to the sound cards.
//!
//! Streams from `cpal` are not `Send` on every platform, so one thread owns
//! them. Samples cross to the processing threads through lock-free ring
//! buffers: the audio callbacks never block, allocate or take a lock.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use dualvoice_core::FRAME_SAMPLES;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::chain::{CaptureChain, Controls, EncodedFrame, PlaybackChain};
use crate::devices;

/// One playback step is 10 ms, like a frame.
const TICK: Duration = Duration::from_millis(10);
/// Playback is kept below this much queued audio, to bound the delay.
const MAX_QUEUED_MS: usize = 80;
/// Size of each ring buffer between a device callback and its thread.
const RING_MS: usize = 250;

/// Reasons the audio could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// No microphone could be opened.
    Input(String),
    /// No speaker could be opened.
    Output(String),
    /// The Opus codec failed to initialize.
    Codec(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Input(e) => write!(f, "microphone: {e}"),
            Self::Output(e) => write!(f, "speakers: {e}"),
            Self::Codec(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Something that happened to the sound devices during a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioEvent {
    /// The microphone stopped working.
    InputFailed(String),
    /// The speakers stopped working.
    OutputFailed(String),
}

enum Command {
    SetInput(Option<String>),
    SetOutput(Option<String>),
}

struct CaptureFeed {
    consumer: Consumer<f32>,
    rate: u32,
}

struct PlaybackFeed {
    producer: Producer<f32>,
    rate: u32,
}

struct Packet {
    seq: u32,
    data: Vec<u8>,
}

/// A running audio session: microphone in, speakers out.
#[derive(Debug)]
pub struct Engine {
    controls: Arc<Controls>,
    commands: Sender<Command>,
    incoming: SyncSender<Packet>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Engine {
    /// Opens the devices and starts the processing threads. `None` selects the
    /// default device. Encoded frames come out of the returned receiver.
    pub fn start(
        input: Option<String>,
        output: Option<String>,
        controls: Arc<Controls>,
    ) -> Result<(Self, Receiver<EncodedFrame>, Receiver<AudioEvent>), EngineError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (frames_tx, frames_rx) = mpsc::sync_channel::<EncodedFrame>(64);
        let (events_tx, events_rx) = mpsc::channel::<AudioEvent>();
        let (commands_tx, commands_rx) = mpsc::channel::<Command>();
        let (capture_tx, capture_rx) = mpsc::channel::<CaptureFeed>();
        let (playback_tx, playback_rx) = mpsc::channel::<PlaybackFeed>();
        let (incoming_tx, incoming_rx) = mpsc::sync_channel::<Packet>(256);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), EngineError>>();

        let mut threads = Vec::new();
        threads.push(spawn("dv-devices", {
            let stop = stop.clone();
            let controls = controls.clone();
            move || {
                device_thread(
                    input,
                    output,
                    controls,
                    stop,
                    commands_rx,
                    capture_tx,
                    playback_tx,
                    events_tx,
                    ready_tx,
                );
            }
        }));
        threads.push(spawn("dv-capture", {
            let stop = stop.clone();
            let controls = controls.clone();
            move || capture_thread(controls, stop, capture_rx, frames_tx)
        }));
        threads.push(spawn("dv-playback", {
            let stop = stop.clone();
            let controls = controls.clone();
            move || playback_thread(controls, stop, playback_rx, incoming_rx)
        }));

        let engine = Self {
            controls,
            commands: commands_tx,
            incoming: incoming_tx,
            stop,
            threads,
        };
        match ready_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok((engine, frames_rx, events_rx)),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(EngineError::Input(
                "timeout while opening the devices".to_string(),
            )),
        }
    }

    /// Shared settings (mute, volume, noise suppression).
    pub fn controls(&self) -> &Arc<Controls> {
        &self.controls
    }

    /// Hands a received packet to playback. Never blocks: a full queue drops it.
    pub fn deliver(&self, seq: u32, data: Vec<u8>) {
        let _ = self.incoming.try_send(Packet { seq, data });
    }

    /// Switches microphone while the call goes on.
    pub fn set_input(&self, id: Option<String>) {
        let _ = self.commands.send(Command::SetInput(id));
    }

    /// Switches speakers while the call goes on.
    pub fn set_output(&self, id: Option<String>) {
        let _ = self.commands.send(Command::SetOutput(id));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> JoinHandle<()> {
    thread::Builder::new()
        .name(name.to_string())
        .spawn(body)
        .unwrap_or_else(|_| {
            // Thread creation only fails when the system is out of resources.
            thread::spawn(|| {})
        })
}

struct Active {
    _stream: Stream,
}

#[allow(clippy::too_many_arguments)]
fn device_thread(
    input: Option<String>,
    output: Option<String>,
    controls: Arc<Controls>,
    stop: Arc<AtomicBool>,
    commands: Receiver<Command>,
    capture: Sender<CaptureFeed>,
    playback: Sender<PlaybackFeed>,
    events: Sender<AudioEvent>,
    ready: Sender<Result<(), EngineError>>,
) {
    let mut input_stream: Option<Active> = None;
    let mut output_stream: Option<Active> = None;

    let first_input = open_input(input.as_deref(), &capture, &events);
    let first_output = open_output(output.as_deref(), &playback, &events, &controls);
    let outcome = match (first_input, first_output) {
        (Ok(i), Ok(o)) => {
            input_stream = Some(i);
            output_stream = Some(o);
            Ok(())
        }
        (Err(e), _) => Err(EngineError::Input(e)),
        (_, Err(e)) => Err(EngineError::Output(e)),
    };
    let failed = outcome.is_err();
    let _ = ready.send(outcome);
    if failed {
        return;
    }

    while !stop.load(Ordering::Relaxed) {
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::SetInput(id)) => {
                input_stream = None;
                match open_input(id.as_deref(), &capture, &events) {
                    Ok(active) => input_stream = Some(active),
                    Err(e) => {
                        let _ = events.send(AudioEvent::InputFailed(e));
                    }
                }
            }
            Ok(Command::SetOutput(id)) => {
                output_stream = None;
                match open_output(id.as_deref(), &playback, &events, &controls) {
                    Ok(active) => output_stream = Some(active),
                    Err(e) => {
                        let _ = events.send(AudioEvent::OutputFailed(e));
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop((input_stream, output_stream));
}

fn open_input(
    id: Option<&str>,
    feed: &Sender<CaptureFeed>,
    events: &Sender<AudioEvent>,
) -> Result<Active, String> {
    let device = devices::open(id, true).ok_or("no microphone found")?;
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let rate = supported.sample_rate();
    let channels = usize::from(supported.channels()).max(1);
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let (producer, consumer) =
        RingBuffer::<f32>::new(usize::try_from(rate).unwrap_or(48_000) * RING_MS / 1000);
    let errors = events.clone();
    let stream = match format {
        SampleFormat::F32 => build_input::<f32>(&device, config, channels, producer, errors),
        SampleFormat::I16 => build_input::<i16>(&device, config, channels, producer, errors),
        SampleFormat::U16 => build_input::<u16>(&device, config, channels, producer, errors),
        SampleFormat::I32 => build_input::<i32>(&device, config, channels, producer, errors),
        SampleFormat::F64 => build_input::<f64>(&device, config, channels, producer, errors),
        other => Err(format!("unsupported sample format {other}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    feed.send(CaptureFeed { consumer, rate })
        .map_err(|_| "audio stopped".to_string())?;
    Ok(Active { _stream: stream })
}

fn build_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    channels: usize,
    mut producer: Producer<f32>,
    errors: Sender<AudioEvent>,
) -> Result<Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _| {
                for frame in data.chunks(channels) {
                    let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                    // A full ring means the processing thread is late: drop.
                    let _ = producer.push(sum / frame.len().max(1) as f32);
                }
            },
            move |error| report(&errors, error, true),
            None,
        )
        .map_err(|e| e.to_string())
}

fn open_output(
    id: Option<&str>,
    feed: &Sender<PlaybackFeed>,
    events: &Sender<AudioEvent>,
    controls: &Arc<Controls>,
) -> Result<Active, String> {
    let device = devices::open(id, false).ok_or("no speakers found")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let rate = supported.sample_rate();
    let channels = usize::from(supported.channels()).max(1);
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let (producer, consumer) =
        RingBuffer::<f32>::new(usize::try_from(rate).unwrap_or(48_000) * RING_MS / 1000);
    let errors = events.clone();
    let controls = controls.clone();
    let stream = match format {
        SampleFormat::F32 => {
            build_output::<f32>(&device, config, channels, consumer, controls, errors)
        }
        SampleFormat::I16 => {
            build_output::<i16>(&device, config, channels, consumer, controls, errors)
        }
        SampleFormat::U16 => {
            build_output::<u16>(&device, config, channels, consumer, controls, errors)
        }
        SampleFormat::I32 => {
            build_output::<i32>(&device, config, channels, consumer, controls, errors)
        }
        SampleFormat::F64 => {
            build_output::<f64>(&device, config, channels, consumer, controls, errors)
        }
        other => Err(format!("unsupported sample format {other}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    feed.send(PlaybackFeed { producer, rate })
        .map_err(|_| "audio stopped".to_string())?;
    Ok(Active { _stream: stream })
}

fn build_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    channels: usize,
    mut consumer: Consumer<f32>,
    controls: Arc<Controls>,
    errors: Sender<AudioEvent>,
) -> Result<Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let gain = controls.volume_percent() as f32 / 100.0;
                let mut peak = 0.0f32;
                for frame in data.chunks_mut(channels) {
                    let sample = (consumer.pop().unwrap_or(0.0) * gain).clamp(-1.0, 1.0);
                    peak = peak.max(sample.abs());
                    for slot in frame {
                        *slot = T::from_sample(sample);
                    }
                }
                controls.store_output_level(peak);
            },
            move |error| report(&errors, error, false),
            None,
        )
        .map_err(|e| e.to_string())
}

fn report(events: &Sender<AudioEvent>, error: cpal::Error, input: bool) {
    // Rerouting and short glitches are handled by the backend.
    if matches!(
        error.kind(),
        cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied
    ) {
        return;
    }
    let text = error.to_string();
    let _ = events.send(if input {
        AudioEvent::InputFailed(text)
    } else {
        AudioEvent::OutputFailed(text)
    });
}

/// Asks the system to schedule an audio thread ahead of ordinary work, so a busy
/// computer does not make the voice stutter. Refusals (no permission) are harmless.
fn raise_priority() {
    let _ = thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max);
}

fn capture_thread(
    controls: Arc<Controls>,
    stop: Arc<AtomicBool>,
    feeds: Receiver<CaptureFeed>,
    frames: SyncSender<EncodedFrame>,
) {
    raise_priority();
    let mut source: Option<Consumer<f32>> = None;
    let mut chain: Option<CaptureChain> = None;
    let mut samples: Vec<f32> = Vec::new();
    let mut encoded: Vec<EncodedFrame> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        while let Ok(feed) = feeds.try_recv() {
            match chain.as_mut() {
                Some(chain) => chain.set_device_rate(feed.rate),
                None => chain = CaptureChain::new(feed.rate).ok(),
            }
            source = Some(feed.consumer);
        }
        if let (Some(consumer), Some(chain)) = (source.as_mut(), chain.as_mut()) {
            samples.clear();
            while let Ok(sample) = consumer.pop() {
                samples.push(sample);
            }
            encoded.clear();
            chain.push(&samples, &controls, &mut encoded);
            for frame in encoded.drain(..) {
                let _ = frames.try_send(frame);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn playback_thread(
    controls: Arc<Controls>,
    stop: Arc<AtomicBool>,
    feeds: Receiver<PlaybackFeed>,
    incoming: Receiver<Packet>,
) {
    raise_priority();
    let started = Instant::now();
    let mut sink: Option<(Producer<f32>, u32)> = None;
    let mut chain: Option<PlaybackChain> = None;
    let mut out: Vec<f32> = Vec::new();
    let mut next_tick = Instant::now() + TICK;
    while !stop.load(Ordering::Relaxed) {
        while let Ok(feed) = feeds.try_recv() {
            match chain.as_mut() {
                Some(chain) => chain.set_device_rate(feed.rate),
                None => chain = PlaybackChain::new(feed.rate).ok(),
            }
            sink = Some((feed.producer, feed.rate));
        }
        let now = started.elapsed();
        while let Ok(packet) = incoming.try_recv() {
            if let Some(chain) = chain.as_mut() {
                chain.push_packet(packet.seq, packet.data, now);
            }
        }
        let wait = next_tick.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            thread::sleep(wait.min(TICK));
            continue;
        }
        // Catch up after a stall, but never replay more than a few ticks.
        let mut steps = 0;
        while next_tick <= Instant::now() && steps < 5 {
            next_tick += TICK;
            steps += 1;
            if let (Some((producer, rate)), Some(chain)) = (sink.as_mut(), chain.as_mut()) {
                out.clear();
                chain.tick(started.elapsed(), &mut out);
                let rate = usize::try_from(*rate).unwrap_or(48_000);
                let capacity = rate * RING_MS / 1000;
                let queued = capacity.saturating_sub(producer.slots());
                if queued > rate * MAX_QUEUED_MS / 1000 {
                    continue; // The device is slower than the stream: drop this step.
                }
                for sample in &out {
                    let _ = producer.push(*sample);
                }
            }
        }
        if next_tick < Instant::now() {
            next_tick = Instant::now() + TICK;
        }
    }
    let _ = (FRAME_SAMPLES, controls);
}
