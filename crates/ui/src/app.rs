//! The window: draws the latest snapshot and sends commands.
//! Visually it follows PlayNow: top bar with pill navigation, tinted cards,
//! Inter and Lucide fonts.

use std::sync::atomic::Ordering;
use std::time::Duration;

use dualvoice_core::link::{CloseReason, PeerKind, Phase};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    vec2,
};

use crate::controller::{
    ConfirmInfo, Handle, Notice, Snapshot, UiCommand, hide_window, parse_address,
};
use crate::fonts;
use crate::i18n::{K, Lang, tr};
use crate::icons;
use crate::settings::{Settings, clean_name};
use crate::theme::{self, ThemeColor, ThemeMode, p};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Machines,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Audio,
    Appearance,
    Security,
    About,
}

impl Page {
    const ALL: [Page; 5] = [
        Page::General,
        Page::Audio,
        Page::Appearance,
        Page::Security,
        Page::About,
    ];

    fn label(self, lang: Lang) -> &'static str {
        tr(
            lang,
            match self {
                Page::General => K::PageGeneral,
                Page::Audio => K::PageAudio,
                Page::Appearance => K::PageAppearance,
                Page::Security => K::PageSecurity,
                Page::About => K::PageAbout,
            },
        )
    }

    fn icon(self) -> &'static str {
        match self {
            Page::General => icons::SLIDERS,
            Page::Audio => icons::LAYERS,
            Page::Appearance => icons::PALETTE,
            Page::Security => icons::LINK,
            Page::About => icons::INFO,
        }
    }
}

/// The main window.
#[derive(Debug)]
pub struct App {
    handle: Handle,
    detected: Lang,
    tab: Tab,
    page: Page,
    manual: String,
    manual_invalid: bool,
    name_buffer: Option<String>,
    themed: Option<(ThemeColor, bool, Color32)>,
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
            page: Page::General,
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
        let dark = theme::resolve_dark(ctx, snap.settings.theme_mode);
        let look = (
            snap.settings.theme_color,
            dark,
            snap.settings.custom_color32(),
        );
        if self.themed != Some(look) {
            theme::apply(ctx, look.0, look.1, look.2);
            self.themed = Some(look);
        }
        self.handle_close(ctx, &snap);

        let mut settings = snap.settings.clone();
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(p().panel)
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| self.header(ui, &snap, lang));
        if self.tab == Tab::Settings {
            egui::SidePanel::left("pages")
                .exact_width(190.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(p().panel)
                        .inner_margin(egui::Margin::symmetric(12, 14)),
                )
                .show(ctx, |ui| {
                    for page in Page::ALL {
                        if sidebar_item(ui, self.page == page, page.icon(), page.label(lang))
                            .clicked()
                        {
                            self.page = page;
                        }
                    }
                });
        }
        if let Some(notice) = &snap.notice {
            egui::TopBottomPanel::bottom("notice")
                .frame(
                    egui::Frame::new()
                        .fill(p().panel)
                        .inner_margin(egui::Margin::symmetric(16, 8)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(notice_text(lang, notice)).color(p().orange));
                        if ui.button(tr(lang, K::Dismiss)).clicked() {
                            self.send(UiCommand::DismissNotice);
                        }
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p().bg)
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::Machines => self.machines(ui, &snap, &mut settings, lang),
                        Tab::Settings => self.settings_page(ui, &snap, &mut settings, lang),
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

    fn header(&mut self, ui: &mut egui::Ui, snap: &Snapshot, lang: Lang) {
        let (text, color) = match (&snap.phase, snap.call.as_ref()) {
            (Phase::Connected, Some(call)) if call.local_joined && call.remote_joined => {
                (tr(lang, K::InCall).to_string(), p().green)
            }
            (Phase::Connected, Some(call)) => {
                let who = call
                    .name
                    .clone()
                    .unwrap_or_else(|| call.addr.ip().to_string());
                if call.local_joined {
                    (tr(lang, K::WaitingFor).replace("{}", &who), p().orange)
                } else {
                    (tr(lang, K::IsCalling).replace("{}", &who), p().orange)
                }
            }
            (Phase::Connected, None) => (tr(lang, K::InCall).to_string(), p().green),
            (Phase::Connecting, _) => (tr(lang, K::StatusConnecting).to_string(), p().orange),
            (Phase::AwaitingConfirmation, _) => {
                (tr(lang, K::StatusWaiting).to_string(), p().orange)
            }
            (Phase::Idle | Phase::Closed(_), _) => (tr(lang, K::StatusIdle).to_string(), p().muted),
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("DualVoice")
                    .family(fonts::semibold_family())
                    .size(18.0)
                    .color(p().text),
            );
            ui.add_space(18.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            if nav_button(
                ui,
                self.tab == Tab::Machines,
                icons::LINK,
                tr(lang, K::TabMachines),
            )
            .clicked()
            {
                self.tab = Tab::Machines;
            }
            if nav_button(
                ui,
                self.tab == Tab::Settings,
                icons::SETTINGS,
                tr(lang, K::TabSettings),
            )
            .clicked()
            {
                self.tab = Tab::Settings;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(text).color(p().text));
                let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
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
        page_title(ui, tr(lang, K::TabMachines));
        if busy && secondary_button(ui, tr(lang, K::Disconnect)).clicked() {
            self.send(UiCommand::Hangup);
        }

        // Online machines, then favorites that are not on the network.
        let mut rows = 0;
        for peer in &snap.peers {
            rows += 1;
            let favorite = settings.favorites.contains(&peer.name);
            let paired = snap.paired.iter().any(|p| p.name == peer.name);
            row_card(ui, |ui| {
                if star(ui, favorite, lang).clicked() {
                    toggle_favorite(settings, &peer.name);
                }
                ui.label(
                    RichText::new(&peer.name)
                        .family(fonts::semibold_family())
                        .size(15.0),
                );
                if paired {
                    ui.label(
                        RichText::new(format!("({})", tr(lang, K::Paired)))
                            .size(12.0)
                            .color(p().muted),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(!busy, primary_button(tr(lang, K::Connect)))
                        .clicked()
                    {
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
            row_card(ui, |ui| {
                if star(ui, true, lang).clicked() {
                    toggle_favorite(settings, &favorite);
                }
                ui.label(RichText::new(&favorite).color(p().muted));
                ui.label(
                    RichText::new(format!("({})", tr(lang, K::Offline)))
                        .size(12.0)
                        .color(p().muted),
                );
            });
        }
        if rows == 0 {
            hint(ui, tr(lang, K::NoMachines));
            ui.add_space(12.0);
        }

        ui.add_space(8.0);
        group(ui, tr(lang, K::ManualTitle), |ui| {
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut self.manual)
                    .hint_text(tr(lang, K::ManualHint))
                    .desired_width(200.0)
                    .margin(vec2(10.0, 6.0));
                let response = ui.add(edit);
                let submit = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui
                    .add_enabled(!busy, primary_button(tr(lang, K::Connect)))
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
                ui.label(RichText::new(tr(lang, K::ManualInvalid)).color(p().red));
            }
        });
    }

    fn call_card(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        latency: Option<Duration>,
        settings: &mut Settings,
        lang: Lang,
    ) {
        let Some(call) = snap.call.as_ref() else {
            return;
        };
        let name = call
            .name
            .clone()
            .unwrap_or_else(|| call.addr.ip().to_string());
        let live = call.local_joined && call.remote_joined;
        page_title(ui, &name);
        if live {
            group(ui, tr(lang, K::InCall), |ui| {
                if let Some(rtt) = latency {
                    hint(
                        ui,
                        &format!("{} : {} ms", tr(lang, K::Latency), rtt.as_millis()),
                    );
                    ui.add_space(4.0);
                }
                ui.horizontal(|ui| {
                    let label = if snap.muted { K::Unmute } else { K::Mute };
                    let button = if snap.muted {
                        danger_button(tr(lang, label))
                    } else {
                        secondary(tr(lang, label))
                    };
                    if ui.add(button).clicked() {
                        self.send(UiCommand::SetMuted(!snap.muted));
                    }
                    if ui.add(secondary(tr(lang, K::Leave))).clicked() {
                        self.send(UiCommand::Leave);
                    }
                });
                ui.add_space(8.0);
                ui.label(fonts_label(tr(lang, K::Volume)));
                full_slider(ui, &mut settings.volume_percent, 0..=200);
            });
            group(ui, tr(lang, K::GroupLevels), |ui| {
                ui.label(
                    RichText::new(tr(lang, K::Microphone))
                        .size(12.0)
                        .color(p().muted),
                );
                level_bar(ui, snap.input_level as f32 / 1000.0);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(lang, K::Speakers))
                        .size(12.0)
                        .color(p().muted),
                );
                level_bar(ui, snap.output_level as f32 / 1000.0);
            });
        } else if call.local_joined {
            group(ui, &tr(lang, K::WaitingFor).replace("{}", &name), |ui| {
                hint(ui, &tr(lang, K::WaitingHint).replace("{}", &name));
                ui.add_space(8.0);
                if ui.add(secondary(tr(lang, K::Leave))).clicked() {
                    self.send(UiCommand::Leave);
                }
            });
        } else {
            group(ui, &tr(lang, K::IsCalling).replace("{}", &name), |ui| {
                hint(ui, tr(lang, K::IsCallingHint));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button(tr(lang, K::Connect))).clicked() {
                        self.send(UiCommand::Join);
                    }
                    if ui.add(secondary(tr(lang, K::Decline))).clicked() {
                        self.send(UiCommand::Hangup);
                    }
                });
            });
        }
    }

    fn settings_page(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snapshot,
        settings: &mut Settings,
        lang: Lang,
    ) {
        page_title(ui, self.page.label(lang));
        match self.page {
            Page::General => {
                group(ui, tr(lang, K::SectionYou), |ui| {
                    ui.label(fonts_label(tr(lang, K::MachineName)));
                    let buffer = self
                        .name_buffer
                        .get_or_insert_with(|| settings.name.clone());
                    let response = ui.add(
                        egui::TextEdit::singleline(buffer)
                            .desired_width(260.0)
                            .margin(vec2(10.0, 6.0)),
                    );
                    if response.lost_focus() {
                        if let Some(name) = clean_name(buffer) {
                            settings.name = name;
                        }
                        self.name_buffer = None;
                    }
                    ui.add_space(8.0);
                    ui.label(fonts_label(tr(lang, K::Language)));
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(
                            settings
                                .language
                                .map_or(tr(lang, K::LanguageAuto), Lang::native_name),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut settings.language,
                                None,
                                tr(lang, K::LanguageAuto),
                            );
                            for option in Lang::ALL {
                                ui.selectable_value(
                                    &mut settings.language,
                                    Some(option),
                                    option.native_name(),
                                );
                            }
                        });
                });
                group(ui, tr(lang, K::SectionStartup), |ui| {
                    switch_row(
                        ui,
                        tr(lang, K::LaunchAtLogin),
                        &mut settings.launch_at_login,
                        true,
                    );
                    switch_row(
                        ui,
                        tr(lang, K::ConnectFavorites),
                        &mut settings.connect_favorites_at_startup,
                        true,
                    );
                    switch_row(
                        ui,
                        tr(lang, K::StartMinimized),
                        &mut settings.start_minimized,
                        true,
                    );
                    switch_row(
                        ui,
                        tr(lang, K::CloseToTray),
                        &mut settings.close_to_tray,
                        snap.tray_available,
                    );
                    if !snap.tray_available {
                        hint(ui, tr(lang, K::NoTray));
                    }
                });
            }
            Page::Audio => {
                group(ui, tr(lang, K::SectionAudio), |ui| {
                    device_picker(
                        ui,
                        tr(lang, K::Microphone),
                        "mic",
                        &snap.inputs,
                        &mut settings.input,
                        lang,
                    );
                    ui.add_space(6.0);
                    device_picker(
                        ui,
                        tr(lang, K::Speakers),
                        "speakers",
                        &snap.outputs,
                        &mut settings.output,
                        lang,
                    );
                    ui.add_space(8.0);
                    if secondary_button(
                        ui,
                        &format!("{}  {}", icons::REFRESH, tr(lang, K::RefreshDevices)),
                    )
                    .clicked()
                    {
                        self.send(UiCommand::RefreshDevices);
                    }
                });
                group(ui, tr(lang, K::GroupNoise), |ui| {
                    switch_row(
                        ui,
                        tr(lang, K::NoiseSuppression),
                        &mut settings.denoise,
                        true,
                    );
                    ui.add_space(6.0);
                    ui.add_enabled_ui(settings.denoise, |ui| {
                        let gap = 8.0;
                        let width = ((ui.available_width() - 2.0 * gap) / 3.0).max(80.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (label, percent) in [
                                (K::NoiseLow, 40),
                                (K::NoiseBalanced, 70),
                                (K::NoiseStrong, 100),
                            ] {
                                let selected = settings.denoise_percent == percent;
                                if preset_chip(ui, width, tr(lang, label), percent, selected)
                                    .clicked()
                                {
                                    settings.denoise_percent = percent;
                                }
                            }
                        });
                        ui.add_space(8.0);
                        ui.label(fonts_label(tr(lang, K::FineTune)));
                        full_slider(ui, &mut settings.denoise_percent, 0..=100);
                    });
                    ui.add_space(4.0);
                    hint(ui, tr(lang, K::NoiseHint));
                });
            }
            Page::Appearance => {
                group(ui, tr(lang, K::GroupMode), |ui| {
                    ui.horizontal(|ui| {
                        for mode in ThemeMode::ALL {
                            let (icon, key) = match mode {
                                ThemeMode::System => (icons::MONITOR, K::ThemeSystem),
                                ThemeMode::Light => (icons::SUN, K::ThemeLight),
                                ThemeMode::Dark => (icons::MOON, K::ThemeDark),
                            };
                            ui.selectable_value(
                                &mut settings.theme_mode,
                                mode,
                                format!("{icon}  {}", tr(lang, key)),
                            );
                        }
                    });
                    hint(ui, tr(lang, K::ModeHint));
                });
                group(ui, tr(lang, K::GroupColor), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        let custom = settings.custom_color32();
                        for color in ThemeColor::ALL {
                            let key = match color {
                                ThemeColor::Blue => K::ColorBlue,
                                ThemeColor::Green => K::ColorGreen,
                                ThemeColor::Pink => K::ColorPink,
                                ThemeColor::Gray => K::ColorGray,
                                ThemeColor::Custom => K::ColorCustom,
                            };
                            if color_swatch(
                                ui,
                                color,
                                tr(lang, key),
                                settings.theme_color == color,
                                custom,
                            )
                            .clicked()
                            {
                                settings.theme_color = color;
                            }
                        }
                    });
                    hint(ui, tr(lang, K::ColorHint));
                    if settings.theme_color == ThemeColor::Custom {
                        ui.add_space(6.0);
                        ui.separator();
                        ui.label(fonts_label(tr(lang, K::CustomColor)));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for [r, g, b] in [
                                [138, 99, 255],
                                [88, 166, 255],
                                [0, 188, 212],
                                [62, 207, 142],
                                [255, 193, 7],
                                [255, 128, 64],
                                [244, 67, 54],
                                [255, 105, 180],
                                [102, 192, 244],
                                [160, 160, 170],
                            ] {
                                let color = Color32::from_rgb(r, g, b);
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
                                ui.painter().circle_filled(rect.center(), 11.0, color);
                                if settings.custom_color == [r, g, b] {
                                    ui.painter().circle_stroke(
                                        rect.center(),
                                        12.5,
                                        Stroke::new(2.0_f32, p().text),
                                    );
                                }
                                if resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    settings.custom_color = [r, g, b];
                                }
                            }
                            ui.add_space(8.0);
                            ui.label(RichText::new(tr(lang, K::OtherColor)).color(p().muted));
                            ui.color_edit_button_srgb(&mut settings.custom_color);
                        });
                    }
                });
            }
            Page::Security => {
                group(ui, tr(lang, K::MyFingerprint), |ui| {
                    ui.horizontal(|ui| {
                        let fingerprint = snap.own_fingerprint.to_string();
                        ui.label(RichText::new(&fingerprint).monospace().strong().size(16.0));
                        if secondary_button(ui, tr(lang, K::Copy)).clicked() {
                            ui.ctx().copy_text(fingerprint);
                        }
                    });
                    hint(ui, tr(lang, K::FingerprintHelp));
                });
                group(ui, tr(lang, K::TrustedMachines), |ui| {
                    if snap.paired.is_empty() {
                        hint(ui, tr(lang, K::NoneTrusted));
                    }
                    for peer in &snap.paired {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&peer.name).family(fonts::semibold_family()));
                            ui.label(
                                RichText::new(peer.fingerprint.to_string())
                                    .monospace()
                                    .size(12.0)
                                    .color(p().muted),
                            );
                            if secondary_button(ui, tr(lang, K::Forget)).clicked() {
                                self.send(UiCommand::Forget(peer.key));
                            }
                        });
                    }
                });
            }
            Page::About => {
                group(ui, "DualVoice", |ui| {
                    ui.label(format!("DualVoice {}", env!("CARGO_PKG_VERSION")));
                    hint(ui, tr(lang, K::AboutText));
                });
            }
        }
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
                    ui.colored_label(p().red, tr(lang, K::ConfirmChanged).replace("{}", &who));
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button(tr(lang, K::Accept))).clicked() {
                        self.send(UiCommand::Confirm(true));
                    }
                    if ui.add(secondary(tr(lang, K::Refuse))).clicked() {
                        self.send(UiCommand::Confirm(false));
                    }
                });
            });
    }
}

fn page_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .family(fonts::semibold_family())
            .size(24.0)
            .color(p().text),
    );
    ui.add_space(10.0);
}

fn fonts_label(text: &str) -> RichText {
    RichText::new(text)
        .family(fonts::semibold_family())
        .size(14.0)
        .color(p().text)
}

/// A framed block of settings with a title.
fn group(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p().section)
        .stroke(Stroke::new(1.0_f32, p().card))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().min(720.0));
            ui.label(
                RichText::new(title)
                    .family(fonts::semibold_family())
                    .size(15.0)
                    .color(p().text),
            );
            ui.add_space(4.0);
            add(ui);
        });
    ui.add_space(12.0);
}

/// A card for one row (a machine).
fn row_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p().section)
        .stroke(Stroke::new(1.0_f32, p().card))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().min(720.0));
            ui.horizontal(add);
        });
    ui.add_space(8.0);
}

/// A percentage slider that uses the whole width of its block.
fn full_slider(ui: &mut egui::Ui, value: &mut u32, range: std::ops::RangeInclusive<u32>) {
    let width = (ui.available_width() - 90.0).max(120.0);
    ui.spacing_mut().slider_width = width;
    ui.add(egui::Slider::new(value, range).suffix(" %"));
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(p().muted));
}

fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(p().on_accent))
        .fill(p().accent)
        .corner_radius(CornerRadius::same(8))
}

fn danger_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(Color32::WHITE))
        .fill(p().red.gamma_multiply(0.85))
        .corner_radius(CornerRadius::same(8))
}

fn secondary(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(p().text))
        .corner_radius(CornerRadius::same(8))
}

fn secondary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(secondary(text))
}

/// A pill of the top navigation.
fn nav_button(ui: &mut egui::Ui, selected: bool, icon: &str, label: &str) -> egui::Response {
    let font = if selected {
        fonts::semibold(14.0)
    } else {
        FontId::proportional(14.0)
    };
    let color = if selected { p().on_accent } else { p().text };
    let galley = ui
        .painter()
        .layout_no_wrap(format!("{icon}  {label}"), font, color);
    let size = galley.size() + vec2(26.0, 14.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let radius = CornerRadius::same(p().radius.min(8));
    if selected {
        ui.painter().rect_filled(rect, radius, p().accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, radius, p().button);
    }
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// An entry of the settings side menu.
fn sidebar_item(ui: &mut egui::Ui, selected: bool, icon: &str, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let painter = ui.painter();
    let radius = CornerRadius::same(p().radius.min(8));
    if selected {
        painter.rect_filled(rect, radius, p().accent.gamma_multiply(0.16));
    } else if resp.hovered() {
        painter.rect_filled(rect, radius, p().button.gamma_multiply(0.7));
    }
    painter.text(
        Pos2::new(rect.left() + 16.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(16.0),
        if selected { p().accent } else { p().muted },
    );
    painter.text(
        Pos2::new(rect.left() + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        if selected {
            fonts::semibold(14.5)
        } else {
            FontId::proportional(14.5)
        },
        p().text,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A label with an on / off switch on the right.
fn switch_row(ui: &mut egui::Ui, label: &str, on: &mut bool, enabled: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(if enabled { p().text } else { p().muted }));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(enabled, |ui| toggle(ui, on));
        });
    });
    ui.add_space(2.0);
}

/// On / off switch.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let bg = if *on { p().accent } else { p().button_hover };
    let r = rect.height() / 2.0;
    ui.painter()
        .rect_filled(rect, CornerRadius::same(r as u8), bg);
    let x = egui::lerp((rect.left() + r)..=(rect.right() - r), t);
    ui.painter().circle_filled(
        Pos2::new(x, rect.center().y),
        r - 3.0,
        if *on { p().on_accent } else { p().text },
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A framed choice for the noise suppression level.
fn preset_chip(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    percent: u32,
    selected: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 54.0), Sense::click());
    let painter = ui.painter();
    let radius = CornerRadius::same(10);
    let fill = if selected {
        p().accent.gamma_multiply(0.18)
    } else if resp.hovered() {
        p().button_hover
    } else {
        p().button
    };
    painter.rect_filled(rect, radius, fill);
    let stroke = if selected {
        Stroke::new(2.0_f32, p().accent)
    } else {
        Stroke::new(1.0_f32, p().card)
    };
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    painter.text(
        Pos2::new(rect.center().x, rect.center().y - 8.0),
        Align2::CENTER_CENTER,
        label,
        fonts::semibold(14.0),
        p().text,
    );
    painter.text(
        Pos2::new(rect.center().x, rect.center().y + 11.0),
        Align2::CENTER_CENTER,
        format!("{percent} %"),
        FontId::proportional(12.0),
        p().muted,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A framed level bar: green, then orange, then red near the top.
fn level_bar(ui: &mut egui::Ui, level: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same(5);
    painter.rect_filled(rect, radius, p().field);
    let inner = rect.shrink(2.0);
    let level = level.clamp(0.0, 1.0);
    let segments = [
        (0.0, 0.7, p().green),
        (0.7, 0.9, p().orange),
        (0.9, 1.0, p().red),
    ];
    for (from, to, color) in segments {
        if level > from {
            let right = inner.left() + inner.width() * level.min(to);
            let left = inner.left() + inner.width() * from;
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(left, inner.top()),
                    Pos2::new(right, inner.bottom()),
                ),
                CornerRadius::same(3),
                color,
            );
        }
    }
    for tick in [0.25, 0.5, 0.75] {
        let x = inner.left() + inner.width() * tick;
        painter.line_segment(
            [
                Pos2::new(x, rect.bottom() - 4.0),
                Pos2::new(x, rect.bottom() - 1.0),
            ],
            Stroke::new(1.0_f32, p().muted),
        );
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, p().muted),
        StrokeKind::Inside,
    );
}

/// A clickable preview of a theme color (background, panel and accent, in the current mode).
fn color_swatch(
    ui: &mut egui::Ui,
    color: ThemeColor,
    label: &str,
    selected: bool,
    custom: Color32,
) -> egui::Response {
    let pal = theme::palette(color, p().dark, custom);
    let (rect, resp) = ui.allocate_exact_size(vec2(96.0, 86.0), Sense::click());
    let painter = ui.painter();
    let preview = Rect::from_min_size(rect.min, vec2(96.0, 58.0));
    let r = CornerRadius::same(pal.radius.min(8));
    painter.rect_filled(preview, r, pal.bg);
    painter.rect_filled(
        Rect::from_min_size(preview.min, vec2(26.0, preview.height())),
        r,
        pal.panel,
    );
    painter.rect_filled(
        Rect::from_min_size(preview.min + vec2(34.0, 10.0), vec2(22.0, 32.0)),
        CornerRadius::same(3),
        pal.card,
    );
    painter.rect_filled(
        Rect::from_min_size(preview.min + vec2(62.0, 10.0), vec2(22.0, 32.0)),
        CornerRadius::same(3),
        pal.card,
    );
    painter.circle_filled(preview.min + vec2(13.0, 14.0), 5.0, pal.accent);
    painter.rect_filled(
        Rect::from_min_size(preview.min + vec2(34.0, 46.0), vec2(50.0, 4.0)),
        CornerRadius::same(2),
        pal.accent,
    );
    let stroke = if selected {
        Stroke::new(2.5_f32, p().accent)
    } else if resp.hovered() {
        Stroke::new(1.5_f32, p().muted)
    } else {
        Stroke::new(1.0_f32, p().card)
    };
    painter.rect_stroke(preview, r, stroke, StrokeKind::Outside);
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 12.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.0),
        if selected { p().text } else { p().muted },
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn star(ui: &mut egui::Ui, favorite: bool, lang: Lang) -> egui::Response {
    let (glyph, hint) = if favorite {
        ("★", tr(lang, K::FavoriteRemove))
    } else {
        ("☆", tr(lang, K::FavoriteAdd))
    };
    let color = if favorite { p().orange } else { p().muted };
    ui.add(egui::Button::new(RichText::new(glyph).size(18.0).color(color)).frame(false))
        .on_hover_text(hint)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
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
    ui.vertical(|ui| {
        ui.label(fonts_label(label));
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
