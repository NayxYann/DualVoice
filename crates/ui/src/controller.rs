//! The brain of the application, running on its own thread.
//!
//! The window only draws a [`Snapshot`] and sends [`UiCommand`]s. Everything
//! that must keep working while the window is hidden (automatic connection at
//! startup, the tray, saving settings) lives here, so it never depends on the
//! window being redrawn.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use dualvoice_audio::{AudioEvent, Controls, DeviceInfo, list_inputs, list_outputs};
use dualvoice_core::identity::{Fingerprint, Identity, PublicKey};
use dualvoice_core::link::{CloseReason, PeerKind, Phase};
use dualvoice_core::startup::{Outcome, StartupConnector};
use dualvoice_core::trust::TrustStore;
use dualvoice_core::{AUDIO_PORT, DISCOVERY_PORT};
use dualvoice_net::{Command, PeerInfo, Runtime, RuntimeConfig, SoundCards, UiEvent};
use dualvoice_platform::tray::{Sink, Tray, TrayEvent, TrayLabels, TrayState};
use dualvoice_platform::{Icon, autostart, store};
use eframe::egui;

use crate::i18n::{K, Lang, tr};
use crate::logging;
use crate::settings::Settings;

/// Time the network gets to find the favorites before the first automatic attempt.
const STARTUP_GRACE: Duration = Duration::from_secs(4);
/// Settings are written at most this often.
const SAVE_EVERY: Duration = Duration::from_millis(400);

/// What the user asks the controller to do.
#[derive(Debug, Clone)]
pub enum UiCommand {
    /// Call a machine seen on the network.
    Connect {
        /// Its voice address.
        addr: SocketAddr,
        /// Its name.
        name: String,
    },
    /// Call an address typed by hand.
    ConnectManual(String),
    /// Answer to a fingerprint check.
    Confirm(bool),
    /// Take part in the call (the other side is calling, or waiting).
    Join,
    /// Leave the call: the other side stays in it, waiting.
    Leave,
    /// End the link altogether (refuse, or give up waiting).
    Hangup,
    /// Mute or unmute.
    SetMuted(bool),
    /// Flip the mute state (tray).
    ToggleMute,
    /// New settings.
    Apply(Settings),
    /// Forget a paired computer.
    Forget(PublicKey),
    /// Look for sound devices again.
    RefreshDevices,
    /// Hide the current message.
    DismissNotice,
    /// Quit the application.
    Quit,
}

/// A running call, as shown.
#[derive(Debug, Clone, PartialEq)]
pub struct CallInfo {
    /// Peer address.
    pub addr: SocketAddr,
    /// Peer name, if known.
    pub name: Option<String>,
    /// Round-trip time.
    pub latency: Option<Duration>,
    /// This machine is taking part in the call.
    pub local_joined: bool,
    /// The other machine is taking part in the call.
    pub remote_joined: bool,
}

/// A fingerprint to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmInfo {
    /// What both users compare.
    pub fingerprint: Fingerprint,
    /// Name, if known.
    pub name: Option<String>,
    /// Why it is asked.
    pub kind: PeerKind,
}

/// A message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// A call ended or failed.
    Call(CloseReason),
    /// A device problem.
    Audio(String),
    /// The network could not start.
    Ports(String),
}

/// A paired computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedInfo {
    /// Its key.
    pub key: PublicKey,
    /// Its name when paired.
    pub name: String,
    /// Its fingerprint.
    pub fingerprint: Fingerprint,
}

/// Everything the window needs to draw a frame.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Call state.
    pub phase: Phase,
    /// Machines on the network.
    pub peers: Vec<PeerInfo>,
    /// The running call.
    pub call: Option<CallInfo>,
    /// A fingerprint waiting to be checked.
    pub confirm: Option<ConfirmInfo>,
    /// A message to show.
    pub notice: Option<Notice>,
    /// Microphone level, 0 to 1000.
    pub input_level: u32,
    /// Speaker level, 0 to 1000.
    pub output_level: u32,
    /// Microphone muted.
    pub muted: bool,
    /// Paired computers.
    pub paired: Vec<PairedInfo>,
    /// Current settings.
    pub settings: Settings,
    /// Microphones.
    pub inputs: Vec<DeviceInfo>,
    /// Speakers.
    pub outputs: Vec<DeviceInfo>,
    /// Whether the tray icon exists.
    pub tray_available: bool,
    /// Fingerprint of this computer.
    pub own_fingerprint: Fingerprint,
}

/// What `main` gets back.
#[derive(Debug, Clone)]
pub struct Handle {
    /// Send commands here.
    pub commands: Sender<UiCommand>,
    /// Latest state.
    pub snapshot: Arc<Mutex<Snapshot>>,
    /// True once the application is quitting.
    pub quitting: Arc<AtomicBool>,
}

/// Inputs of [`spawn`].
#[derive(Debug)]
pub struct Params {
    /// To wake the window and show or hide it.
    pub ctx: egui::Context,
    /// Folder for settings, key and trust list.
    pub dir: Option<PathBuf>,
    /// Settings at launch.
    pub settings: Settings,
    /// This computer's identity.
    pub identity: Arc<Identity>,
    /// Paired computers at launch.
    pub trusted: TrustStore,
    /// Voice port.
    pub voice_port: u16,
    /// Discovery port.
    pub discovery_port: u16,
}

impl Params {
    /// The standard ports.
    pub fn standard_ports(mut self) -> Self {
        self.voice_port = AUDIO_PORT;
        self.discovery_port = DISCOVERY_PORT;
        self
    }
}

/// The window as the operating system knows it (set once at startup).
static NATIVE_WINDOW: std::sync::OnceLock<dualvoice_platform::NativeWindow> =
    std::sync::OnceLock::new();

/// Remembers the native window so it can be shown and hidden from any thread.
pub fn set_native_window(window: dualvoice_platform::NativeWindow) {
    let _ = NATIVE_WINDOW.set(window);
}

/// Shows and focuses the main window.
pub fn show_window(ctx: &egui::Context) {
    HIDDEN.store(false, Ordering::Relaxed);
    // A hidden window draws nothing, so the commands below would wait for a
    // frame that never comes; the system call works regardless.
    if let Some(window) = NATIVE_WINDOW.get() {
        window.show();
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

/// True while the window is hidden in the tray: nothing is drawn then.
static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Records that the window starts hidden in the tray.
pub fn start_hidden() {
    START_HIDDEN.store(true, Ordering::Relaxed);
}

/// Set when the app was asked to start in the tray; the controller acts on it
/// once it knows whether a tray icon exists.
static START_HIDDEN: AtomicBool = AtomicBool::new(false);

/// Whether the window is currently hidden.
pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::Relaxed)
}

/// Asks for a redraw, unless the window is hidden (a hidden window has
/// nothing to draw and redrawing it would only burn processor time).
pub fn wake(ctx: &egui::Context) {
    if !is_hidden() {
        ctx.request_repaint();
    }
}

/// Hides the main window (minimizes it where hiding is not possible).
pub fn hide_window(ctx: &egui::Context) {
    HIDDEN.store(true, Ordering::Relaxed);
    // A window that is merely hidden is redrawn in a tight loop on Windows
    // (a core at 100 %), whereas a minimized one is left alone. So it is
    // minimized first, and only then taken off the taskbar.
    let hide_visibly = !cfg!(windows) && std::env::var_os("WAYLAND_DISPLAY").is_none();
    if hide_visibly {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        return;
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    ctx.request_repaint();
    if let Some(window) = NATIVE_WINDOW.get().copied() {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            if is_hidden() {
                window.hide();
            }
        });
    }
}

/// Starts the controller thread.
pub fn spawn(params: Params) -> Handle {
    let (command_tx, command_rx) = mpsc::channel();
    let quitting = Arc::new(AtomicBool::new(false));
    let controls = Arc::new(Controls::default());
    let snapshot = Arc::new(Mutex::new(Snapshot::initial(&params, &controls)));
    let handle = Handle {
        commands: command_tx.clone(),
        snapshot: snapshot.clone(),
        quitting: quitting.clone(),
    };
    let spawned = thread::Builder::new()
        .name("dv-controller".to_string())
        .spawn(move || {
            Controller::new(params, controls, snapshot, quitting, command_tx, command_rx).run();
        });
    if let Err(error) = spawned {
        logging::line(format!("cannot start the controller: {error}"));
    }
    handle
}

impl Snapshot {
    fn initial(params: &Params, controls: &Controls) -> Self {
        Self {
            phase: Phase::Idle,
            peers: Vec::new(),
            call: None,
            confirm: None,
            notice: None,
            input_level: 0,
            output_level: 0,
            muted: controls.muted(),
            paired: paired_list(&params.trusted),
            settings: params.settings.clone(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            tray_available: false,
            own_fingerprint: params.identity.fingerprint(),
        }
    }
}

fn paired_list(trusted: &TrustStore) -> Vec<PairedInfo> {
    trusted
        .peers()
        .iter()
        .map(|peer| PairedInfo {
            key: peer.public_key,
            name: peer.name.clone(),
            fingerprint: peer.public_key.fingerprint(),
        })
        .collect()
}

struct Controller {
    ctx: egui::Context,
    dir: Option<PathBuf>,
    settings: Settings,
    saved: Settings,
    last_save: Instant,
    controls: Arc<Controls>,
    runtime: Option<Runtime>,
    trusted: TrustStore,
    tray: Option<Tray>,
    tray_shown: Option<TrayState>,
    snapshot: Arc<Mutex<Snapshot>>,
    quitting: Arc<AtomicBool>,
    commands: Receiver<UiCommand>,
    startup: StartupConnector,
    in_flight: Option<String>,
    started: Instant,
    phase: Phase,
    call: Option<CallInfo>,
    confirm: Option<ConfirmInfo>,
    notice: Option<Notice>,
    inputs: Vec<DeviceInfo>,
    outputs: Vec<DeviceInfo>,
    identity: Arc<Identity>,
    last_peers: Vec<PeerInfo>,
    auto_join_done: bool,
    meter_in: f32,
    meter_out: f32,
    meter_at: Instant,
}

impl Controller {
    fn new(
        params: Params,
        controls: Arc<Controls>,
        snapshot: Arc<Mutex<Snapshot>>,
        quitting: Arc<AtomicBool>,
        command_tx: Sender<UiCommand>,
        commands: Receiver<UiCommand>,
    ) -> Self {
        let Params {
            ctx,
            dir,
            settings,
            identity,
            trusted,
            voice_port,
            discovery_port,
        } = params;
        controls.set_volume_percent(settings.volume_percent);
        controls.set_denoise(settings.denoise);
        controls.set_denoise_percent(settings.denoise_percent);

        let mut notice = None;
        let runtime = match Runtime::start(RuntimeConfig {
            identity: identity.clone(),
            trusted: trusted.clone(),
            name: settings.name.clone(),
            input: settings.input.clone(),
            output: settings.output.clone(),
            audio: Arc::new(SoundCards::new(controls.clone())),
            voice_port,
            discovery_port,
            bind: Ipv4Addr::UNSPECIFIED,
            discovery_targets: Vec::new(),
        }) {
            Ok(runtime) => Some(runtime),
            Err(error) => {
                logging::line(format!("network start failed: {error}"));
                notice = Some(Notice::Ports(error.to_string()));
                None
            }
        };

        let lang = settings.language.unwrap_or_else(Lang::detect);
        let tray = Self::make_tray(&ctx, &controls, &settings, lang, &command_tx);
        let startup = StartupConnector::new(
            settings.connect_favorites_at_startup,
            settings.favorites.clone(),
        );
        Self {
            ctx,
            dir,
            saved: settings.clone(),
            settings,
            last_save: Instant::now(),
            controls,
            runtime,
            trusted,
            tray,
            tray_shown: None,
            snapshot,
            quitting,
            commands,
            startup,
            in_flight: None,
            started: Instant::now(),
            phase: Phase::Idle,
            call: None,
            confirm: None,
            notice,
            inputs: list_inputs(),
            outputs: list_outputs(),
            identity,
            last_peers: Vec::new(),
            auto_join_done: false,
            meter_in: 0.0,
            meter_out: 0.0,
            meter_at: Instant::now(),
        }
    }

    fn tray_state(&self) -> TrayState {
        tray_state(
            &self.settings,
            self.controls.muted(),
            self.call.is_some(),
            self.call.as_ref(),
        )
    }

    fn make_tray(
        ctx: &egui::Context,
        controls: &Controls,
        settings: &Settings,
        lang: Lang,
        commands: &Sender<UiCommand>,
    ) -> Option<Tray> {
        let _ = lang;
        let sink: Sink = {
            let ctx = ctx.clone();
            let commands = commands.clone();
            Arc::new(move |event| match event {
                TrayEvent::Open => show_window(&ctx),
                TrayEvent::Toggle => {
                    if is_hidden() {
                        show_window(&ctx);
                    } else {
                        hide_window(&ctx);
                    }
                }
                TrayEvent::ToggleMute => {
                    let _ = commands.send(UiCommand::ToggleMute);
                }
                TrayEvent::Disconnect => {
                    let _ = commands.send(UiCommand::Leave);
                }
                TrayEvent::Quit => {
                    let _ = commands.send(UiCommand::Quit);
                }
            })
        };
        let state = tray_state(settings, controls.muted(), false, None);
        match Tray::new(&state, sink) {
            Ok(tray) => Some(tray),
            Err(error) => {
                logging::line(format!("no tray icon: {error}"));
                None
            }
        }
    }

    fn run(mut self) {
        logging::line("controller started");
        if START_HIDDEN.swap(false, Ordering::Relaxed) {
            if self.tray.is_some() {
                hide_window(&self.ctx);
            } else {
                show_window(&self.ctx);
            }
        }
        loop {
            match self.commands.recv_timeout(Duration::from_millis(50)) {
                Ok(command) => {
                    if self.command(command) {
                        return;
                    }
                    while let Ok(command) = self.commands.try_recv() {
                        if self.command(command) {
                            return;
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let mut changed = self.pump_runtime();
            self.update_meters();
            self.drive_startup();
            self.refresh_tray();
            self.save_if_needed(false);
            let peers = self
                .runtime
                .as_ref()
                .map(|r| r.peers().snapshot())
                .unwrap_or_default();
            if peers != self.last_peers {
                self.last_peers = peers;
                changed = true;
            }
            self.publish();
            if changed {
                wake(&self.ctx);
            }
        }
    }

    /// Returns true when the controller must stop.
    fn command(&mut self, command: UiCommand) -> bool {
        match command {
            UiCommand::Connect { addr, name } => {
                self.startup.disarm();
                self.notice = None;
                self.send(Command::Connect {
                    addr,
                    name: Some(name),
                    interactive: true,
                });
            }
            UiCommand::ConnectManual(text) => {
                self.startup.disarm();
                self.notice = None;
                if let Some(addr) = parse_address(&text) {
                    self.send(Command::Connect {
                        addr,
                        name: None,
                        interactive: true,
                    });
                }
            }
            UiCommand::Confirm(accept) => {
                self.confirm = None;
                self.send(Command::Confirm(accept));
            }
            UiCommand::Join => self.send(Command::Join),
            UiCommand::Leave => {
                self.startup.disarm();
                self.send(Command::Leave);
            }
            UiCommand::Hangup => {
                self.startup.disarm();
                self.send(Command::Hangup);
            }
            UiCommand::SetMuted(muted) => self.controls.set_muted(muted),
            UiCommand::ToggleMute => self.controls.set_muted(!self.controls.muted()),
            UiCommand::Apply(settings) => self.apply(settings),
            UiCommand::Forget(key) => self.send(Command::Revoke(key)),
            UiCommand::RefreshDevices => {
                self.inputs = list_inputs();
                self.outputs = list_outputs();
            }
            UiCommand::DismissNotice => self.notice = None,
            UiCommand::Quit => {
                self.quit();
                return true;
            }
        }
        self.publish();
        wake(&self.ctx);
        false
    }

    fn send(&self, command: Command) {
        if let Some(runtime) = &self.runtime {
            runtime.send(command);
        }
    }

    fn apply(&mut self, mut new: Settings) {
        new.sanitize();
        if new.name != self.settings.name {
            self.send(Command::SetName(new.name.clone()));
        }
        if new.input != self.settings.input {
            self.send(Command::SetInput(new.input.clone()));
        }
        if new.output != self.settings.output {
            self.send(Command::SetOutput(new.output.clone()));
        }
        if new.favorites != self.settings.favorites {
            self.startup.set_favorites(new.favorites.clone());
        }
        if new.launch_at_login != self.settings.launch_at_login
            && let Err(error) = autostart::set_enabled(new.launch_at_login)
        {
            logging::line(format!("autostart: {error}"));
            self.notice = Some(Notice::Audio(error));
            new.launch_at_login = self.settings.launch_at_login;
        }
        self.controls.set_volume_percent(new.volume_percent);
        self.controls.set_denoise(new.denoise);
        self.controls.set_denoise_percent(new.denoise_percent);
        self.settings = new;
    }

    /// Handles pending network events; true if there were any.
    fn pump_runtime(&mut self) -> bool {
        let mut events = Vec::new();
        if let Some(runtime) = &self.runtime {
            while let Some(event) = runtime.next_event() {
                events.push(event);
            }
        }
        let any = !events.is_empty();
        for event in events {
            self.on_event(event);
        }
        any
    }

    fn on_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::Phase(phase) => self.phase = phase,
            UiEvent::Confirm {
                fingerprint,
                kind,
                name,
                ..
            } => {
                logging::line("a computer needs to be checked");
                self.confirm = Some(ConfirmInfo {
                    fingerprint,
                    name,
                    kind,
                });
                show_window(&self.ctx);
            }
            UiEvent::Connected { addr, name } => {
                logging::line("connected");
                self.confirm = None;
                self.notice = None;
                self.call = Some(CallInfo {
                    addr,
                    name,
                    latency: None,
                    local_joined: false,
                    remote_joined: false,
                });
                self.auto_join_done = false;
                if let Some(favorite) = self.in_flight.take() {
                    self.startup
                        .report(&favorite, Outcome::Connected, self.started.elapsed());
                }
            }
            UiEvent::Presence { local, remote } => {
                if let Some(call) = self.call.as_mut() {
                    call.local_joined = local;
                    call.remote_joined = remote;
                }
                if !local && remote {
                    self.someone_is_waiting();
                }
            }
            UiEvent::Latency(rtt) => {
                if let Some(call) = self.call.as_mut() {
                    call.latency = Some(rtt);
                }
            }
            UiEvent::Closed(reason) => {
                logging::line(format!("call ended: {reason:?}"));
                let was_connected = self.call.take().is_some();
                self.confirm = None;
                if let Some(favorite) = self.in_flight.take()
                    && !was_connected
                {
                    self.startup
                        .report(&favorite, Outcome::DeviceError, self.started.elapsed());
                }
                if !matches!(reason, CloseReason::LocalHangup) {
                    self.notice = Some(Notice::Call(reason));
                }
            }
            UiEvent::AudioStartFailed(text) => {
                logging::line(format!("audio start failed: {text}"));
                self.notice = Some(Notice::Audio(text));
            }
            UiEvent::Audio(event) => {
                let text = match event {
                    AudioEvent::InputFailed(text) | AudioEvent::OutputFailed(text) => text,
                };
                logging::line(format!("audio problem: {text}"));
                self.notice = Some(Notice::Audio(text));
            }
            UiEvent::Trust(store) => {
                self.trusted = store;
                if let Some(dir) = &self.dir {
                    let _ = store::write(&dir.join("trusted.txt"), &self.trusted.to_text(), false);
                }
            }
        }
    }

    /// The other machine is in the call and we are not: join by ourselves if
    /// it is a favorite and automatic connection is on, otherwise tell the
    /// person.
    fn someone_is_waiting(&mut self) {
        let favorite = self
            .call
            .as_ref()
            .and_then(|call| call.name.as_ref())
            .is_some_and(|name| self.settings.favorites.contains(name));
        if self.settings.connect_favorites_at_startup && favorite && !self.auto_join_done {
            self.auto_join_done = true;
            self.send(Command::Join);
        } else if !self.auto_join_done {
            self.auto_join_done = true;
            show_window(&self.ctx);
        }
    }

    fn drive_startup(&mut self) {
        let Some(runtime) = &self.runtime else { return };
        let now = self.started.elapsed();
        let peers = runtime.peers().snapshot();
        let ready = now >= STARTUP_GRACE;
        let connected = matches!(self.phase, Phase::Connected);
        let choice = self.startup.next_attempt(now, ready, connected, |name| {
            peers.iter().any(|peer| peer.name == name)
        });
        if let Some(favorite) = choice {
            match peers.iter().find(|peer| peer.name == favorite) {
                Some(peer) => {
                    logging::line("automatic connection to a favorite");
                    runtime.send(Command::Connect {
                        addr: peer.addr,
                        name: Some(peer.name.clone()),
                        interactive: false,
                    });
                    self.in_flight = Some(favorite);
                }
                None => self.startup.report(&favorite, Outcome::Unavailable, now),
            }
        }
    }

    fn refresh_tray(&mut self) {
        let state = self.tray_state();
        if self.tray_shown.as_ref() != Some(&state) {
            if let Some(tray) = self.tray.as_mut() {
                tray.update(&state);
            }
            self.tray_shown = Some(state);
        }
    }

    fn save_if_needed(&mut self, force: bool) {
        if self.settings == self.saved || (!force && self.last_save.elapsed() < SAVE_EVERY) {
            return;
        }
        if let Some(dir) = &self.dir {
            let _ = store::write(&dir.join("settings.json"), &self.settings.to_json(), false);
        }
        self.saved = self.settings.clone();
        self.last_save = Instant::now();
    }

    /// Moves the level bars: they jump up to the loudest peak heard since the
    /// last look and fall back smoothly, on a decibel scale like a mixer.
    fn update_meters(&mut self) {
        let dt = self.meter_at.elapsed().as_secs_f32();
        if dt < 0.02 {
            return;
        }
        self.meter_at = Instant::now();
        let fall = 0.5f32.powf(dt / 0.2);
        self.meter_in = self
            .meter_in
            .mul_add(fall, 0.0)
            .max(meter_scale(self.controls.take_input_peak()));
        self.meter_out = self
            .meter_out
            .mul_add(fall, 0.0)
            .max(meter_scale_range(self.controls.take_output_peak(), 45.0));
    }

    fn publish(&self) {
        let (peers, fallback) = match &self.runtime {
            Some(runtime) => (runtime.peers().snapshot(), false),
            None => (Vec::new(), true),
        };
        let _ = fallback;
        let snapshot = Snapshot {
            phase: self.phase.clone(),
            peers,
            call: self.call.clone(),
            confirm: self.confirm.clone(),
            notice: self.notice.clone(),
            input_level: (self.meter_in * 1000.0) as u32,
            output_level: (self.meter_out * 1000.0) as u32,
            muted: self.controls.muted(),
            paired: paired_list(&self.trusted),
            settings: self.settings.clone(),
            inputs: self.inputs.clone(),
            outputs: self.outputs.clone(),
            tray_available: self.tray.is_some(),
            own_fingerprint: self.identity.fingerprint(),
        };
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = snapshot;
    }

    fn quit(&mut self) {
        logging::line("quitting");
        self.quitting.store(true, Ordering::Relaxed);
        self.send(Command::Hangup);
        // Give the goodbye a moment to leave.
        thread::sleep(Duration::from_millis(250));
        self.save_if_needed(true);
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        wake(&self.ctx);
        // The window may be hidden and unable to process the close request.
        thread::spawn(|| {
            thread::sleep(Duration::from_secs(2));
            std::process::exit(0);
        });
    }
}

fn tray_state(
    settings: &Settings,
    muted: bool,
    connected: bool,
    call: Option<&CallInfo>,
) -> TrayState {
    let lang = settings.language.unwrap_or_else(Lang::detect);
    let tooltip = match call.and_then(|c| c.name.as_deref()) {
        Some(name) => format!("DualVoice — {name}"),
        None => "DualVoice".to_string(),
    };
    TrayState {
        labels: TrayLabels {
            open: tr(lang, K::TrayOpen).to_string(),
            mute: tr(lang, K::TrayMute).to_string(),
            disconnect: tr(lang, K::TrayDisconnect).to_string(),
            quit: tr(lang, K::TrayQuit).to_string(),
        },
        muted,
        connected,
        tooltip,
        icon: Icon::microphone(
            32,
            crate::theme::accent_rgb(
                settings.theme_color,
                settings.theme_mode,
                settings.custom_color32(),
            ),
            muted,
        ),
    }
}

/// Parses `192.168.1.20` or `192.168.1.20:39472`.
pub fn parse_address(text: &str) -> Option<SocketAddr> {
    let text = text.trim();
    if let Ok(addr) = text.parse::<SocketAddr>() {
        return addr.is_ipv4().then_some(addr);
    }
    let ip: Ipv4Addr = text.parse().ok()?;
    Some(SocketAddr::new(ip.into(), AUDIO_PORT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_parsed() {
        assert_eq!(
            parse_address("192.168.1.20"),
            Some("192.168.1.20:39472".parse().unwrap())
        );
        assert_eq!(
            parse_address(" 10.0.0.5:4000 "),
            Some("10.0.0.5:4000".parse().unwrap())
        );
        assert_eq!(parse_address("999.1.1.1"), None);
        assert_eq!(parse_address("hello"), None);
        assert_eq!(parse_address("::1"), None);
        assert_eq!(parse_address("[::1]:5"), None);
        assert_eq!(parse_address(""), None);
    }
}

/// A peak (0 to 1) on a bar from -60 dB (empty) to 0 dB (full).
fn meter_scale(peak: f32) -> f32 {
    meter_scale_range(peak, 60.0)
}

/// A peak on a bar covering the `range` decibels below full scale. The
/// speaker bar uses a shorter range so that a normally set volume fills it.
fn meter_scale_range(peak: f32, range: f32) -> f32 {
    if peak <= 0.0005 {
        return 0.0;
    }
    (1.0 + 20.0 * peak.log10() / range).clamp(0.0, 1.0)
}

#[cfg(test)]
mod meter_tests {
    use super::meter_scale;

    #[test]
    fn quiet_speech_still_moves_the_bar() {
        assert_eq!(meter_scale(0.0), 0.0);
        assert!((meter_scale(1.0) - 1.0).abs() < 1e-6);
        let speech = meter_scale(0.05);
        assert!(speech > 0.4 && speech < 0.7, "{speech}");
        assert!(meter_scale(0.2) > meter_scale(0.05));
    }
}
