//! The window: draws the latest snapshot and sends commands.

use std::sync::atomic::Ordering;
use std::time::Duration;

use dualvoice_core::link::{CloseReason, PeerKind, Phase};
use eframe::egui::{self, Color32, RichText};

use crate::controller::{
    ConfirmInfo, Handle, Notice, Snapshot, UiCommand, hide_window, parse_address,
};
use crate::i18n::{K, Lang, tr};
use crate::settings::{Accent, Settings, clean_name};
use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Machines,
    Settings,
}

/// The main window.
#[derive(Debug)]
pub struct App {
    handle: Handle,
    detected: Lang,
    tab: Tab,
    manual: String,
    manual_invalid: bool,
    name_buffer: Option<String>,
    themed: Option<(bool, Accent)>,
}

impl App {
    /// Creates the window state.
    pub fn new(handle: Handle) -> Self {
        let manual = handle
            .snapshot
            .lock()
            .map(|s| s.settings.manual_address.clone())
            .unwrap_or_default();
        Self {
            handle,
            detected: Lang::detect(),
            tab: Tab::Machines,
            manual,
            manual_invalid: false,
            name_buffer: None,
            themed: None,
        }
    }

    fn send(&self, command: UiCommand) {
        let _ = self.handle.commands.send(command);
    }

    fn snapshot(&self) -> Option<Snapshot> {
        self.handle
            .snapshot
            .lock()
            .ok()
            .map(|snapshot| snapshot.clone())
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let Some(snap) = self.snapshot() else { return };
        let lang = snap.settings.language.unwrap_or(self.detected);
        let look = (snap.settings.dark, snap.settings.accent);
        if self.themed != Some(look) {
            theme::apply(ctx, look.0, look.1);
            self.themed = Some(look);
        }
        self.handle_close(ctx, &snap);

        let mut settings = snap.settings.clone();
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.add_space(6.0);
            self.header(ui, &snap, lang);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Machines, tr(lang, K::TabMachines));
                ui.selectable_value(&mut self.tab, Tab::Settings, tr(lang, K::TabSettings));
            });
            ui.add_space(4.0);
        });
        if let Some(notice) = &snap.notice {
            egui::TopBottomPanel::bottom("notice").show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(Color32::from_rgb(230, 140, 40), notice_text(lang, notice));
                    if ui.button(tr(lang, K::Dismiss)).clicked() {
                        self.send(UiCommand::DismissNotice);
                    }
                });
                ui.add_space(4.0);
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match self.tab {
                    Tab::Machines => self.machines(ui, &snap, &mut settings, lang),
                    Tab::Settings => self.settings_tab(ui, &snap, &mut settings, lang),
                });
        });
        if let Some(confirm) = &snap.confirm {
            self.confirm_window(ctx, confirm, lang);
        }
        if settings != snap.settings {
            self.send(UiCommand::Apply(settings));
        }
        // Levels and latency change continuously during a call; otherwise the
        // controller wakes the window when something changes.
        let busy = snap.call.is_some() || !matches!(snap.phase, Phase::Idle | Phase::Closed(_));
        if !crate::controller::is_hidden() {
            ctx.request_repaint_after(Duration::from_millis(if busy { 100 } else { 1000 }));
        }
    }
}

impl App {
    fn handle_close(&self, ctx: &egui::Context, snap: &Snapshot) {
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        if self.handle.quitting.load(Ordering::Relaxed) {
            return; // The controller asked for it: let the window close.
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if snap.settings.close_to_tray && snap.tray_available {
            hide_window(ctx);
        } else {
            self.send(UiCommand::Quit);
        }
    }

    fn header(&self, ui: &mut egui::Ui, snap: &Snapshot, lang: Lang) {
        let (text, color) = match &snap.phase {
            Phase::Connected => {
                let who = snap
                    .call
                    .as_ref()
                    .and_then(|call| {
                        call.name
                            .clone()
                            .or_else(|| Some(call.addr.ip().to_string()))
                    })
                    .unwrap_or_default();
                (
                    tr(lang, K::StatusConnected).replace("{}", &who),
                    Color32::from_rgb(40, 170, 90),
                )
            }
            Phase::Connecting => (
                tr(lang, K::StatusConnecting).to_string(),
                Color32::from_rgb(220, 160, 30),
            ),
            Phase::AwaitingConfirmation => (
                tr(lang, K::StatusWaiting).to_string(),
                Color32::from_rgb(220, 160, 30),
            ),
            Phase::Idle | Phase::Closed(_) => {
                (tr(lang, K::StatusIdle).to_string(), Color32::from_gray(140))
            }
        };
        ui.horizontal(|ui| {
            ui.heading("DualVoice");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(text).color(color));
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 5.0, color);
            });
        });
    }

    fn machines(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        settings: &mut Settings,
        lang: Lang,
    ) {
        if let Some(call) = &snap.call {
            self.call_card(ui, snap, call.latency, settings, lang);
            return;
        }
        let busy = !matches!(snap.phase, Phase::Idle | Phase::Closed(_));
        if busy {
            if ui.button(tr(lang, K::Disconnect)).clicked() {
                self.send(UiCommand::Hangup);
            }
            ui.add_space(6.0);
        }

        // Online machines, then favorites that are not on the network.
        let mut rows = 0;
        for peer in &snap.peers {
            rows += 1;
            let favorite = settings.favorites.contains(&peer.name);
            let paired = snap.paired.iter().any(|p| p.name == peer.name);
            ui.horizontal(|ui| {
                if star(ui, favorite, lang).clicked() {
                    toggle_favorite(settings, &peer.name);
                }
                ui.label(RichText::new(&peer.name).strong());
                if paired {
                    ui.label(
                        RichText::new(format!("({})", tr(lang, K::Paired)))
                            .small()
                            .weak(),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let connect = egui::Button::new(tr(lang, K::Connect))
                        .fill(theme::accent_color(settings.accent));
                    if ui.add_enabled(!busy, connect).clicked() {
                        self.send(UiCommand::Connect {
                            addr: peer.addr,
                            name: peer.name.clone(),
                        });
                    }
                });
            });
        }
        for favorite in settings.favorites.clone() {
            if snap.peers.iter().any(|peer| peer.name == favorite) {
                continue;
            }
            rows += 1;
            ui.horizontal(|ui| {
                if star(ui, true, lang).clicked() {
                    toggle_favorite(settings, &favorite);
                }
                ui.label(RichText::new(&favorite).weak());
                ui.label(
                    RichText::new(format!("({})", tr(lang, K::Offline)))
                        .small()
                        .weak(),
                );
            });
        }
        if rows == 0 {
            ui.add_space(12.0);
            ui.label(RichText::new(tr(lang, K::NoMachines)).weak());
        }

        ui.add_space(16.0);
        ui.separator();
        ui.label(RichText::new(tr(lang, K::ManualTitle)).strong());
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.manual)
                .hint_text(tr(lang, K::ManualHint))
                .desired_width(180.0);
            let response = ui.add(edit);
            let submit = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(!busy, egui::Button::new(tr(lang, K::Connect)))
                .clicked()
                || submit)
                && !busy
            {
                if parse_address(&self.manual).is_some() {
                    self.manual_invalid = false;
                    settings.manual_address = self.manual.trim().to_string();
                    self.send(UiCommand::ConnectManual(self.manual.clone()));
                } else {
                    self.manual_invalid = true;
                }
            }
        });
        if self.manual_invalid {
            ui.colored_label(Color32::from_rgb(220, 70, 70), tr(lang, K::ManualInvalid));
        }
    }

    fn call_card(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        latency: Option<Duration>,
        settings: &mut Settings,
        lang: Lang,
    ) {
        let name = snap
            .call
            .as_ref()
            .and_then(|call| {
                call.name
                    .clone()
                    .or_else(|| Some(call.addr.ip().to_string()))
            })
            .unwrap_or_default();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(name).heading());
            if let Some(rtt) = latency {
                ui.label(
                    RichText::new(format!("{} : {} ms", tr(lang, K::Latency), rtt.as_millis()))
                        .weak(),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if snap.muted { K::Unmute } else { K::Mute };
                let mut button = egui::Button::new(tr(lang, label));
                if snap.muted {
                    button = button.fill(Color32::from_rgb(190, 60, 60));
                }
                if ui.add(button).clicked() {
                    self.send(UiCommand::SetMuted(!snap.muted));
                }
                if ui.button(tr(lang, K::Disconnect)).clicked() {
                    self.send(UiCommand::Hangup);
                }
            });
            ui.add_space(8.0);
            ui.label(tr(lang, K::Volume));
            ui.add(egui::Slider::new(&mut settings.volume_percent, 0..=200).suffix(" %"));
            ui.add_space(4.0);
            ui.label(tr(lang, K::Microphone));
            ui.add(egui::ProgressBar::new(snap.input_level as f32 / 1000.0).desired_height(8.0));
            ui.label(tr(lang, K::Speakers));
            ui.add(egui::ProgressBar::new(snap.output_level as f32 / 1000.0).desired_height(8.0));
        });
    }

    fn settings_tab(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        settings: &mut Settings,
        lang: Lang,
    ) {
        section(ui, tr(lang, K::SectionYou));
        ui.label(tr(lang, K::MachineName));
        let buffer = self
            .name_buffer
            .get_or_insert_with(|| settings.name.clone());
        let response = ui.add(egui::TextEdit::singleline(buffer).desired_width(240.0));
        if response.lost_focus() {
            if let Some(name) = clean_name(buffer) {
                settings.name = name;
            }
            self.name_buffer = None;
        }

        section(ui, tr(lang, K::SectionAppearance));
        ui.horizontal(|ui| {
            ui.label(tr(lang, K::Language));
            egui::ComboBox::from_id_salt("language")
                .selected_text(
                    settings
                        .language
                        .map_or(tr(lang, K::LanguageAuto), Lang::native_name),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut settings.language, None, tr(lang, K::LanguageAuto));
                    for option in Lang::ALL {
                        ui.selectable_value(
                            &mut settings.language,
                            Some(option),
                            option.native_name(),
                        );
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut settings.dark, true, tr(lang, K::ThemeDark));
            ui.selectable_value(&mut settings.dark, false, tr(lang, K::ThemeLight));
        });
        ui.horizontal(|ui| {
            ui.label(tr(lang, K::Accent));
            for accent in Accent::ALL {
                let selected = settings.accent == accent;
                let color = theme::accent_color(accent);
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                ui.painter().circle_filled(rect.center(), 9.0, color);
                if selected {
                    ui.painter().circle_stroke(
                        rect.center(),
                        11.0,
                        egui::Stroke::new(2.0_f32, ui.visuals().text_color()),
                    );
                }
                if response.clicked() {
                    settings.accent = accent;
                }
            }
        });

        section(ui, tr(lang, K::SectionAudio));
        device_picker(
            ui,
            tr(lang, K::Microphone),
            "mic",
            &snap.inputs,
            &mut settings.input,
            lang,
        );
        device_picker(
            ui,
            tr(lang, K::Speakers),
            "speakers",
            &snap.outputs,
            &mut settings.output,
            lang,
        );
        if ui.small_button(tr(lang, K::RefreshDevices)).clicked() {
            self.send(UiCommand::RefreshDevices);
        }
        ui.checkbox(&mut settings.denoise, tr(lang, K::NoiseSuppression));
        ui.add_enabled_ui(settings.denoise, |ui| {
            ui.horizontal(|ui| {
                ui.horizontal(|ui| {
                    for (label, percent) in [
                        (K::NoiseLow, 40),
                        (K::NoiseBalanced, 70),
                        (K::NoiseStrong, 100),
                    ] {
                        ui.selectable_value(
                            &mut settings.denoise_percent,
                            percent,
                            tr(lang, label),
                        );
                    }
                });
                ui.label(tr(lang, K::NoiseIntensity));
                ui.add(egui::Slider::new(&mut settings.denoise_percent, 0..=100).suffix(" %"));
            });
        });

        section(ui, tr(lang, K::SectionStartup));
        ui.checkbox(&mut settings.launch_at_login, tr(lang, K::LaunchAtLogin));
        ui.checkbox(
            &mut settings.connect_favorites_at_startup,
            tr(lang, K::ConnectFavorites),
        );
        ui.checkbox(&mut settings.start_minimized, tr(lang, K::StartMinimized));
        ui.add_enabled(
            snap.tray_available,
            egui::Checkbox::new(&mut settings.close_to_tray, tr(lang, K::CloseToTray)),
        );
        if !snap.tray_available {
            ui.label(RichText::new(tr(lang, K::NoTray)).small().weak());
        }

        section(ui, tr(lang, K::SectionSecurity));
        ui.label(tr(lang, K::MyFingerprint));
        ui.horizontal(|ui| {
            let fingerprint = snap.own_fingerprint.to_string();
            ui.label(RichText::new(&fingerprint).monospace().strong());
            if ui.small_button(tr(lang, K::Copy)).clicked() {
                ui.ctx().copy_text(fingerprint);
            }
        });
        ui.label(RichText::new(tr(lang, K::FingerprintHelp)).small().weak());
        ui.add_space(6.0);
        ui.label(RichText::new(tr(lang, K::TrustedMachines)).strong());
        if snap.paired.is_empty() {
            ui.label(RichText::new(tr(lang, K::NoneTrusted)).weak());
        }
        for peer in &snap.paired {
            ui.horizontal(|ui| {
                ui.label(&peer.name);
                ui.label(
                    RichText::new(peer.fingerprint.to_string())
                        .monospace()
                        .small()
                        .weak(),
                );
                if ui.small_button(tr(lang, K::Forget)).clicked() {
                    self.send(UiCommand::Forget(peer.key));
                }
            });
        }

        section(ui, tr(lang, K::About));
        ui.label(format!("DualVoice {}", env!("CARGO_PKG_VERSION")));
        ui.label(RichText::new(tr(lang, K::AboutText)).small().weak());
    }

    fn confirm_window(&self, ctx: &egui::Context, confirm: &ConfirmInfo, lang: Lang) {
        let who = confirm
            .name
            .clone()
            .unwrap_or_else(|| tr(lang, K::UnknownMachine).to_string());
        egui::Window::new(tr(lang, K::ConfirmTitle))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.label(tr(lang, K::ConfirmBody).replace("{}", &who));
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(confirm.fingerprint.to_string())
                            .monospace()
                            .size(20.0)
                            .strong(),
                    );
                });
                if matches!(confirm.kind, PeerKind::KeyChanged { .. }) {
                    ui.add_space(8.0);
                    ui.colored_label(
                        Color32::from_rgb(220, 70, 70),
                        tr(lang, K::ConfirmChanged).replace("{}", &who),
                    );
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button(tr(lang, K::Accept)).clicked() {
                        self.send(UiCommand::Confirm(true));
                    }
                    if ui.button(tr(lang, K::Refuse)).clicked() {
                        self.send(UiCommand::Confirm(false));
                    }
                });
            });
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).strong().size(15.0));
    ui.separator();
}

fn star(ui: &mut egui::Ui, favorite: bool, lang: Lang) -> egui::Response {
    let (glyph, hint) = if favorite {
        ("★", tr(lang, K::FavoriteRemove))
    } else {
        ("☆", tr(lang, K::FavoriteAdd))
    };
    ui.add(egui::Button::new(RichText::new(glyph).size(18.0)).frame(false))
        .on_hover_text(hint)
}

fn toggle_favorite(settings: &mut Settings, name: &str) {
    if let Some(position) = settings.favorites.iter().position(|f| f == name) {
        settings.favorites.remove(position);
    } else {
        settings.favorites.push(name.to_string());
    }
}

fn device_picker(
    ui: &mut egui::Ui,
    label: &str,
    id: &str,
    devices: &[dualvoice_audio::DeviceInfo],
    selected: &mut Option<String>,
    lang: Lang,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        let shown = selected
            .as_ref()
            .and_then(|id| devices.iter().find(|d| &d.id == id).map(|d| d.name.clone()))
            .unwrap_or_else(|| tr(lang, K::DefaultDevice).to_string());
        egui::ComboBox::from_id_salt(id)
            .selected_text(shown)
            .width(260.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(selected, None, tr(lang, K::DefaultDevice));
                for device in devices {
                    ui.selectable_value(selected, Some(device.id.clone()), &device.name);
                }
            });
    });
}

fn notice_text(lang: Lang, notice: &Notice) -> String {
    match notice {
        Notice::Call(reason) => match reason {
            CloseReason::Timeout => tr(lang, K::ErrTimeout),
            CloseReason::PeerTimeout => tr(lang, K::ErrPeerTimeout),
            CloseReason::RemoteHangup => tr(lang, K::ErrRemoteHangup),
            CloseReason::Rejected => tr(lang, K::ErrRejected),
            CloseReason::UntrustedPeer => tr(lang, K::ErrUntrusted),
            CloseReason::HandshakeFailed => tr(lang, K::ErrHandshake),
            CloseReason::LocalHangup => "",
        }
        .to_string(),
        Notice::Audio(text) => tr(lang, K::ErrAudio).replace("{}", text),
        Notice::Ports(text) => tr(lang, K::ErrPorts).replace("{}", text),
    }
}
