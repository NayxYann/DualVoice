//! The call runtime: one thread that owns the voice socket, the call state
//! machine and the audio session.
//!
//! The interface talks to it with [`Command`]s and reads [`UiEvent`]s, so no
//! window code ever touches a socket, and the whole thing can be tested with a
//! fake sound card.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dualvoice_audio::{AudioEvent, Controls, EncodedFrame, Engine};
use dualvoice_core::identity::{Fingerprint, Identity, PublicKey};
use dualvoice_core::link::{CloseReason, Config, Event, Link, Output, PeerKind, Phase};
use dualvoice_core::trust::TrustStore;
use dualvoice_core::wire::{self, Datagram, MAX_DATAGRAM};

use crate::discovery::{Discovery, DiscoveryConfig, PeerTable};

/// Minimum gap between two accepted incoming handshakes (all sources).
const INCOMING_MIN_GAP: Duration = Duration::from_millis(100);
/// How long one loop iteration waits for a datagram.
const RECEIVE_WAIT: Duration = Duration::from_millis(2);

/// A running audio session, as the runtime sees it.
pub trait Audio: Send {
    /// Plays a packet received from the peer.
    fn deliver(&self, seq: u32, data: Vec<u8>);
    /// Next frame captured from the microphone, if any.
    fn next_frame(&self) -> Option<EncodedFrame>;
    /// Next device problem, if any.
    fn next_event(&self) -> Option<AudioEvent>;
    /// Switches microphone.
    fn set_input(&self, id: Option<String>);
    /// Switches speakers.
    fn set_output(&self, id: Option<String>);
}

/// Opens an audio session when a call starts.
pub trait AudioBackend: Send + Sync {
    /// Opens microphone and speakers (`None` = default).
    fn start(
        &self,
        input: Option<String>,
        output: Option<String>,
    ) -> Result<Box<dyn Audio>, String>;
}

/// The real sound cards.
#[derive(Debug, Clone)]
pub struct SoundCards {
    controls: Arc<Controls>,
}

impl SoundCards {
    /// Uses `controls` for mute, volume and noise suppression.
    pub fn new(controls: Arc<Controls>) -> Self {
        Self { controls }
    }
}

struct RealAudio {
    engine: Engine,
    frames: Receiver<EncodedFrame>,
    events: Receiver<AudioEvent>,
}

impl Audio for RealAudio {
    fn deliver(&self, seq: u32, data: Vec<u8>) {
        self.engine.deliver(seq, data);
    }
    fn next_frame(&self) -> Option<EncodedFrame> {
        self.frames.try_recv().ok()
    }
    fn next_event(&self) -> Option<AudioEvent> {
        self.events.try_recv().ok()
    }
    fn set_input(&self, id: Option<String>) {
        self.engine.set_input(id);
    }
    fn set_output(&self, id: Option<String>) {
        self.engine.set_output(id);
    }
}

impl AudioBackend for SoundCards {
    fn start(
        &self,
        input: Option<String>,
        output: Option<String>,
    ) -> Result<Box<dyn Audio>, String> {
        let (engine, frames, events) =
            Engine::start(input, output, self.controls.clone()).map_err(|e| e.to_string())?;
        Ok(Box::new(RealAudio {
            engine,
            frames,
            events,
        }))
    }
}

/// Everything the runtime needs at start.
pub struct RuntimeConfig {
    /// This machine's identity.
    pub identity: Arc<Identity>,
    /// Paired machines.
    pub trusted: TrustStore,
    /// Name announced to the others.
    pub name: String,
    /// Chosen microphone (`None` = default).
    pub input: Option<String>,
    /// Chosen speakers (`None` = default).
    pub output: Option<String>,
    /// Audio implementation.
    pub audio: Arc<dyn AudioBackend>,
    /// UDP port for voice traffic.
    pub voice_port: u16,
    /// UDP port for discovery.
    pub discovery_port: u16,
    /// Local address to bind.
    pub bind: Ipv4Addr,
    /// Extra discovery destinations (tests).
    pub discovery_targets: Vec<SocketAddr>,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// What the interface can ask for.
#[derive(Debug, Clone)]
pub enum Command {
    /// Call a machine. `interactive` is false for automatic connections, which
    /// never pair with a stranger.
    Connect {
        /// Voice address of the machine.
        addr: SocketAddr,
        /// Name from discovery, if known.
        name: Option<String>,
        /// Whether a person can confirm an unknown machine.
        interactive: bool,
    },
    /// Answer to [`UiEvent::Confirm`].
    Confirm(bool),
    /// Take part in the call (the link is up, the audio starts once both
    /// sides have joined).
    Join,
    /// Leave the call without ending it for the other side; ends it
    /// completely when the other side is not taking part either.
    Leave,
    /// End the link altogether.
    Hangup,
    /// Change the announced name.
    SetName(String),
    /// Change the microphone.
    SetInput(Option<String>),
    /// Change the speakers.
    SetOutput(Option<String>),
    /// Forget a paired machine.
    Revoke(PublicKey),
    /// Stop the runtime.
    Shutdown,
}

/// What the interface is told.
#[derive(Debug, Clone)]
pub enum UiEvent {
    /// The call state changed.
    Phase(Phase),
    /// A machine needs to be confirmed by comparing fingerprints.
    Confirm {
        /// Its key.
        key: PublicKey,
        /// What both users compare.
        fingerprint: Fingerprint,
        /// Why it is being asked.
        kind: PeerKind,
        /// Name from discovery, if known.
        name: Option<String>,
    },
    /// The call is established.
    Connected {
        /// Peer address.
        addr: SocketAddr,
        /// Peer name from discovery, if known.
        name: Option<String>,
    },
    /// Who is taking part in the call. The audio runs while both are.
    Presence {
        /// This machine has joined.
        local: bool,
        /// The other machine has joined.
        remote: bool,
    },
    /// Round-trip time.
    Latency(Duration),
    /// The call ended (also sent when a call never got established).
    Closed(CloseReason),
    /// Microphone or speakers could not be opened for the call.
    AudioStartFailed(String),
    /// A device failed during the call.
    Audio(AudioEvent),
    /// The list of paired machines changed: save it.
    Trust(TrustStore),
}

/// A handle on the running runtime. Stops it when dropped.
#[derive(Debug)]
pub struct Runtime {
    commands: Sender<Command>,
    events: Receiver<UiEvent>,
    peers: PeerTable,
    thread: Option<JoinHandle<()>>,
    _discovery: Discovery,
}

impl Runtime {
    /// Binds the sockets and starts the threads.
    pub fn start(config: RuntimeConfig) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(SocketAddr::new(IpAddr::V4(config.bind), config.voice_port))?;
        socket.set_read_timeout(Some(RECEIVE_WAIT))?;
        let name = Arc::new(Mutex::new(config.name.clone()));
        let discovery = Discovery::start(DiscoveryConfig {
            port: config.discovery_port,
            audio_port: config.voice_port,
            fingerprint: config.identity.fingerprint(),
            name: name.clone(),
            bind: config.bind,
            extra_targets: config.discovery_targets.clone(),
        })?;
        let peers = discovery.peers();
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let state = State::new(config, socket, name, peers.clone(), event_tx);
        let thread = thread::Builder::new()
            .name("dv-runtime".to_string())
            .spawn(move || state.run(&command_rx))?;
        Ok(Self {
            commands: command_tx,
            events: event_rx,
            peers,
            thread: Some(thread),
            _discovery: discovery,
        })
    }

    /// Sends a command (ignored once the runtime has stopped).
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// A cloneable sender for commands, for threads that cannot borrow the runtime.
    pub fn commander(&self) -> Sender<Command> {
        self.commands.clone()
    }

    /// Next event, if any.
    pub fn next_event(&self) -> Option<UiEvent> {
        self.events.try_recv().ok()
    }

    /// Waits up to `timeout` for the next event.
    pub fn wait_event(&self, timeout: Duration) -> Option<UiEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    /// The machines currently visible on the network.
    pub fn peers(&self) -> &PeerTable {
        &self.peers
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Call {
    link: Link,
    addr: SocketAddr,
    name: Option<String>,
    audio: Option<Box<dyn Audio>>,
    phase: Phase,
    ended: bool,
    /// The link is established (the other side is authenticated).
    linked: bool,
    /// Join as soon as the link is up (the side that called).
    join_when_linked: bool,
    local_joined: bool,
    remote_joined: bool,
    last_presence: Option<Duration>,
}

struct State {
    identity: Arc<Identity>,
    trusted: TrustStore,
    name: Arc<Mutex<String>>,
    input: Option<String>,
    output: Option<String>,
    audio: Arc<dyn AudioBackend>,
    socket: UdpSocket,
    peers: PeerTable,
    events: Sender<UiEvent>,
    started: Instant,
    call: Option<Call>,
    last_incoming: Option<Duration>,
    stopping: bool,
}

fn random_session_id() -> u32 {
    RandomState::new().build_hasher().finish() as u32
}

impl State {
    fn new(
        config: RuntimeConfig,
        socket: UdpSocket,
        name: Arc<Mutex<String>>,
        peers: PeerTable,
        events: Sender<UiEvent>,
    ) -> Self {
        Self {
            identity: config.identity,
            trusted: config.trusted,
            name,
            input: config.input,
            output: config.output,
            audio: config.audio,
            socket,
            peers,
            events,
            started: Instant::now(),
            call: None,
            last_incoming: None,
            stopping: false,
        }
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    fn emit(&self, event: UiEvent) {
        let _ = self.events.send(event);
    }

    fn run(mut self, commands: &Receiver<Command>) {
        let mut buffer = [0u8; MAX_DATAGRAM + 1];
        while !self.stopping {
            while let Ok(command) = commands.try_recv() {
                self.command(command);
            }
            self.receive(&mut buffer);
            self.tick();
        }
        if let Some(mut call) = self.call.take() {
            let outputs = call.link.hangup(self.now());
            self.send_outputs(call.addr, &outputs);
        }
    }

    fn command(&mut self, command: Command) {
        let now = self.now();
        match command {
            Command::Connect {
                addr,
                name,
                interactive,
            } => {
                if self.call.is_some() {
                    return;
                }
                let name = name.or_else(|| self.peers.by_ip(addr.ip()).map(|p| p.name));
                let mut link = self.new_link(interactive, name.clone());
                let outputs = link.connect(now, random_session_id());
                self.call = Some(Call {
                    link,
                    addr,
                    name,
                    audio: None,
                    phase: Phase::Idle,
                    ended: false,
                    linked: false,
                    join_when_linked: true,
                    local_joined: false,
                    remote_joined: false,
                    last_presence: None,
                });
                self.handle_outputs(outputs);
            }
            Command::Confirm(accept) => {
                if let Some(call) = self.call.as_mut() {
                    let outputs = call.link.confirm(now, accept);
                    self.handle_outputs(outputs);
                }
            }
            Command::Join => {
                if let Some(call) = self.call.as_mut()
                    && call.linked
                {
                    call.local_joined = true;
                    self.presence_changed();
                }
            }
            Command::Leave => {
                let remote_joined = self.call.as_ref().is_some_and(|c| c.remote_joined);
                if remote_joined {
                    if let Some(call) = self.call.as_mut()
                        && call.local_joined
                    {
                        call.local_joined = false;
                        self.presence_changed();
                    }
                } else if let Some(call) = self.call.as_mut() {
                    let outputs = call.link.hangup(now);
                    self.handle_outputs(outputs);
                }
            }
            Command::Hangup => {
                if let Some(call) = self.call.as_mut() {
                    let outputs = call.link.hangup(now);
                    self.handle_outputs(outputs);
                }
            }
            Command::SetName(name) => {
                if wire::validate_name(&name).is_ok() {
                    *self
                        .name
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = name;
                }
            }
            Command::SetInput(id) => {
                if let Some(audio) = self.call.as_ref().and_then(|c| c.audio.as_ref()) {
                    audio.set_input(id.clone());
                }
                self.input = id;
            }
            Command::SetOutput(id) => {
                if let Some(audio) = self.call.as_ref().and_then(|c| c.audio.as_ref()) {
                    audio.set_output(id.clone());
                }
                self.output = id;
            }
            Command::Revoke(key) => {
                if self.trusted.revoke(&key) {
                    self.emit(UiEvent::Trust(self.trusted.clone()));
                }
            }
            Command::Shutdown => self.stopping = true,
        }
    }

    fn new_link(&self, interactive: bool, peer_name: Option<String>) -> Link {
        Link::new(Config {
            identity: self.identity.clone(),
            trusted: self.trusted.clone(),
            interactive,
            accept_incoming: true,
            peer_name,
        })
    }

    fn receive(&mut self, buffer: &mut [u8; MAX_DATAGRAM + 1]) {
        let Ok((length, from)) = self.socket.recv_from(buffer) else {
            // Timeouts are the idle case; resets from unreachable hosts are harmless.
            return;
        };
        let Some(data) = buffer.get(..length) else {
            return;
        };
        let now = self.now();
        if let Some(call) = self.call.as_mut() {
            if from == call.addr {
                let outputs = call.link.receive(now, data);
                self.handle_outputs(outputs);
            }
            return;
        }
        // Nobody is being called: only a handshake offer can start something.
        if !matches!(wire::parse(data), Ok(Datagram::Handshake { step: 1, .. })) {
            return;
        }
        if self
            .last_incoming
            .is_some_and(|last| now.saturating_sub(last) < INCOMING_MIN_GAP)
        {
            return;
        }
        self.last_incoming = Some(now);
        let name = self.peers.by_ip(from.ip()).map(|p| p.name);
        let mut link = self.new_link(true, name.clone());
        let outputs = link.receive(now, data);
        if matches!(link.phase(), Phase::Idle) {
            return; // Ignored (malformed): leave no trace.
        }
        self.call = Some(Call {
            link,
            addr: from,
            name,
            audio: None,
            phase: Phase::Idle,
            ended: false,
            linked: false,
            join_when_linked: false,
            local_joined: false,
            remote_joined: false,
            last_presence: None,
        });
        self.handle_outputs(outputs);
    }

    fn tick(&mut self) {
        let now = self.now();
        let Some(call) = self.call.as_mut() else {
            return;
        };
        let outputs = call.link.poll(now);
        if call.linked
            && call
                .last_presence
                .is_none_or(|at| now.saturating_sub(at) >= Duration::from_secs(1))
        {
            call.last_presence = Some(now);
            let joined = call.local_joined;
            let mut buffer = [0u8; MAX_DATAGRAM];
            if let Ok(length) = call.link.send_presence(joined, &mut buffer)
                && let Some(bytes) = buffer.get(..length)
            {
                let _ = self.socket.send_to(bytes, call.addr);
            }
        }
        let mut frames = Vec::new();
        if let Some(audio) = call.audio.as_ref() {
            while let Some(frame) = audio.next_frame() {
                frames.push(frame);
                if frames.len() >= 16 {
                    break;
                }
            }
        }
        let mut audio_events = Vec::new();
        if let Some(audio) = call.audio.as_ref() {
            while let Some(event) = audio.next_event() {
                audio_events.push(event);
            }
        }
        let addr = call.addr;
        let mut buffer = [0u8; MAX_DATAGRAM];
        for frame in frames {
            if let Some(call) = self.call.as_mut()
                && let Ok(length) = call.link.send_audio(frame.seq, &frame.data, &mut buffer)
                && let Some(bytes) = buffer.get(..length)
            {
                let _ = self.socket.send_to(bytes, addr);
            }
        }
        for event in audio_events {
            self.emit(UiEvent::Audio(event));
        }
        self.handle_outputs(outputs);
    }

    fn send_outputs(&self, addr: SocketAddr, outputs: &[Output]) {
        for output in outputs {
            if let Output::Send(bytes) = output {
                let _ = self.socket.send_to(bytes, addr);
            }
        }
    }

    fn handle_outputs(&mut self, outputs: Vec<Output>) {
        let Some(addr) = self.call.as_ref().map(|call| call.addr) else {
            return;
        };
        self.send_outputs(addr, &outputs);
        for output in outputs {
            if let Output::Event(event) = output {
                self.handle_event(event);
            }
        }
        self.publish_phase();
        if self.call.as_ref().is_some_and(|call| call.ended) {
            self.call = None;
            self.publish_idle();
        }
    }

    fn publish_phase(&mut self) {
        let Some(call) = self.call.as_mut() else {
            return;
        };
        let phase = call.link.phase();
        if phase != call.phase {
            call.phase = phase.clone();
            let _ = self.events.send(UiEvent::Phase(phase));
        }
    }

    fn publish_idle(&self) {
        self.emit(UiEvent::Phase(Phase::Idle));
    }

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::ConfirmPeer {
                key,
                fingerprint,
                kind,
            } => {
                let name = self.call.as_ref().and_then(|c| c.name.clone());
                self.emit(UiEvent::Confirm {
                    key,
                    fingerprint,
                    kind,
                    name,
                });
            }
            Event::Connected {
                remote,
                trusted_before,
            } => self.connected(remote, trusted_before),
            Event::Audio { seq, data } => {
                if let Some(audio) = self.call.as_ref().and_then(|c| c.audio.as_ref()) {
                    audio.deliver(seq, data);
                }
            }
            Event::Presence(joined) => {
                if let Some(call) = self.call.as_mut()
                    && call.remote_joined != joined
                {
                    call.remote_joined = joined;
                    self.presence_changed();
                }
            }
            Event::Latency(rtt) => self.emit(UiEvent::Latency(rtt)),
            Event::Closed(reason) => {
                if let Some(call) = self.call.as_mut() {
                    call.audio = None;
                    call.ended = true;
                }
                self.emit(UiEvent::Closed(reason));
            }
        }
    }

    fn connected(&mut self, remote: PublicKey, trusted_before: bool) {
        let (addr, name) = match self.call.as_ref() {
            Some(call) => (call.addr, call.name.clone()),
            None => return,
        };
        if !trusted_before {
            let label = name
                .clone()
                .unwrap_or_else(|| format!("Machine {}", remote.fingerprint()));
            let label = label.chars().take(wire::MAX_NAME_CHARS).collect::<String>();
            if self.trusted.trust(remote, &label).is_ok() {
                self.emit(UiEvent::Trust(self.trusted.clone()));
            }
        }
        if let Some(call) = self.call.as_mut() {
            call.linked = true;
            call.local_joined = call.join_when_linked;
        }
        self.emit(UiEvent::Connected { addr, name });
        self.presence_changed();
    }

    /// Tells the other side and the interface who is in the call, and starts
    /// or stops the audio: it only runs while both sides take part.
    fn presence_changed(&mut self) {
        let now = self.now();
        let Some(call) = self.call.as_mut() else {
            return;
        };
        let (local, remote) = (call.local_joined, call.remote_joined);
        let addr = call.addr;
        let mut buffer = [0u8; MAX_DATAGRAM];
        if let Ok(length) = call.link.send_presence(local, &mut buffer)
            && let Some(bytes) = buffer.get(..length)
        {
            call.last_presence = Some(now);
            let _ = self.socket.send_to(bytes, addr);
        }
        let live = local && remote;
        if !live {
            call.audio = None;
        } else if call.audio.is_none() {
            match self.audio.start(self.input.clone(), self.output.clone()) {
                Ok(audio) => {
                    if let Some(call) = self.call.as_mut() {
                        call.audio = Some(audio);
                    }
                }
                Err(error) => {
                    self.emit(UiEvent::AudioStartFailed(error));
                    if let Some(call) = self.call.as_mut() {
                        call.local_joined = false;
                    }
                    self.emit(UiEvent::Presence {
                        local: false,
                        remote,
                    });
                    return;
                }
            }
        }
        self.emit(UiEvent::Presence { local, remote });
    }
}
