//! The notification-area icon and its menu, identical on Windows and Linux.
//!
//! The menu is the operating system's own (no custom popup), with four
//! entries: open the window, mute the microphone, disconnect, quit.

use std::sync::Arc;

use crate::icon::Icon;

/// Something the user chose from the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Show the main window (also a left click on the icon).
    Open,
    /// Mute or unmute the microphone.
    ToggleMute,
    /// End the current call.
    Disconnect,
    /// Quit the application.
    Quit,
}

/// Menu texts, in the user's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    /// Show the window.
    pub open: String,
    /// Mute the microphone.
    pub mute: String,
    /// End the call.
    pub disconnect: String,
    /// Quit.
    pub quit: String,
}

/// Everything shown by the tray at a given moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    /// Menu texts.
    pub labels: TrayLabels,
    /// Whether the microphone is muted (the entry is checked).
    pub muted: bool,
    /// Whether a call is running (the disconnect entry is enabled).
    pub connected: bool,
    /// Text shown when hovering the icon.
    pub tooltip: String,
    /// The icon.
    pub icon: Icon,
}

/// Called from a system thread when the user picks something.
pub type Sink = Arc<dyn Fn(TrayEvent) + Send + Sync>;

/// A tray icon. Create it on the main thread and keep it alive.
#[derive(Debug)]
pub struct Tray {
    inner: imp::Inner,
}

impl Tray {
    /// Shows the icon. Fails when the desktop has no notification area.
    pub fn new(state: &TrayState, sink: Sink) -> Result<Self, String> {
        Ok(Self {
            inner: imp::Inner::new(state, sink)?,
        })
    }

    /// Applies a new state (texts, check mark, icon).
    pub fn update(&mut self, state: &TrayState) {
        self.inner.update(state);
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use ksni::MenuItem;
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{CheckmarkItem, StandardItem};

    use super::{Sink, TrayEvent, TrayState};

    struct Model {
        state: TrayState,
        sink: Sink,
    }

    impl std::fmt::Debug for Model {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Model").finish_non_exhaustive()
        }
    }

    impl ksni::Tray for Model {
        fn id(&self) -> String {
            "dualvoice".to_string()
        }

        fn title(&self) -> String {
            self.state.tooltip.clone()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            let size = i32::try_from(self.state.icon.size).unwrap_or(32);
            vec![ksni::Icon {
                width: size,
                height: size,
                data: self.state.icon.argb(),
            }]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            (self.sink)(TrayEvent::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let labels = &self.state.labels;
            vec![
                StandardItem {
                    label: labels.open.clone(),
                    activate: Box::new(|tray: &mut Self| (tray.sink)(TrayEvent::Open)),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                CheckmarkItem {
                    label: labels.mute.clone(),
                    checked: self.state.muted,
                    activate: Box::new(|tray: &mut Self| (tray.sink)(TrayEvent::ToggleMute)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: labels.disconnect.clone(),
                    enabled: self.state.connected,
                    activate: Box::new(|tray: &mut Self| (tray.sink)(TrayEvent::Disconnect)),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: labels.quit.clone(),
                    activate: Box::new(|tray: &mut Self| (tray.sink)(TrayEvent::Quit)),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }

    pub struct Inner {
        handle: Handle<Model>,
    }

    impl std::fmt::Debug for Inner {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Inner").finish_non_exhaustive()
        }
    }

    impl Inner {
        pub fn new(state: &TrayState, sink: Sink) -> Result<Self, String> {
            let handle = Model {
                state: state.clone(),
                sink,
            }
            .spawn()
            .map_err(|e| e.to_string())?;
            Ok(Self { handle })
        }

        pub fn update(&mut self, state: &TrayState) {
            let _ = self.handle.update(|model| model.state = state.clone());
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::{self, JoinHandle};

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{Sink, TrayEvent, TrayState};
    use crate::icon::Icon;

    /// The Windows message loop, the only unsafe code of the project. The tray
    /// lives on its own thread so that it keeps working while the main window
    /// is hidden.
    #[allow(unsafe_code)]
    mod pump {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage, WM_APP,
            WM_QUIT,
        };

        pub fn current_thread() -> u32 {
            // SAFETY: takes no argument and only reads the calling thread's id.
            unsafe { GetCurrentThreadId() }
        }

        /// Wakes the loop of `thread`, which then calls its `on_wake`.
        pub fn wake(thread: u32) {
            // SAFETY: plain value arguments; a dead thread only makes the call fail.
            unsafe {
                PostThreadMessageW(thread, WM_APP, 0, 0);
            }
        }

        /// Makes the loop of `thread` return.
        pub fn quit(thread: u32) {
            // SAFETY: as in `wake`.
            unsafe {
                PostThreadMessageW(thread, WM_QUIT, 0, 0);
            }
        }

        /// Dispatches messages until [`quit`]; `on_wake` runs after each [`wake`].
        pub fn run(mut on_wake: impl FnMut()) {
            let mut message = MSG::default();
            loop {
                // SAFETY: `message` is a valid MSG owned by this frame; a null
                // window handle selects all the messages of this thread.
                let status = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
                if status <= 0 {
                    break;
                }
                if message.message == WM_APP && message.hwnd.is_null() {
                    on_wake();
                    continue;
                }
                // SAFETY: `message` was just filled in by GetMessageW.
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }

    struct Native {
        icon: TrayIcon,
        open: MenuItem,
        mute: CheckMenuItem,
        disconnect: MenuItem,
        quit: MenuItem,
        shown: Icon,
        tooltip: String,
    }

    fn convert(icon: &Icon) -> Result<tray_icon::Icon, String> {
        tray_icon::Icon::from_rgba(icon.rgba.clone(), icon.size, icon.size)
            .map_err(|e| e.to_string())
    }

    impl Native {
        fn new(state: &TrayState, sink: Sink) -> Result<Self, String> {
            let labels = &state.labels;
            let open = MenuItem::new(&labels.open, true, None);
            let mute = CheckMenuItem::new(&labels.mute, true, state.muted, None);
            let disconnect = MenuItem::new(&labels.disconnect, state.connected, None);
            let quit = MenuItem::new(&labels.quit, true, None);
            let menu = Menu::new();
            menu.append_items(&[
                &open,
                &PredefinedMenuItem::separator(),
                &mute,
                &disconnect,
                &PredefinedMenuItem::separator(),
                &quit,
            ])
            .map_err(|e| e.to_string())?;

            let (open_id, mute_id, disconnect_id, quit_id) = (
                open.id().clone(),
                mute.id().clone(),
                disconnect.id().clone(),
                quit.id().clone(),
            );
            let menu_sink = sink.clone();
            MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
                let chosen = if event.id == open_id {
                    TrayEvent::Open
                } else if event.id == mute_id {
                    TrayEvent::ToggleMute
                } else if event.id == disconnect_id {
                    TrayEvent::Disconnect
                } else if event.id == quit_id {
                    TrayEvent::Quit
                } else {
                    return;
                };
                menu_sink(chosen);
            }));
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                let open = match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } => true,
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => true,
                    _ => false,
                };
                if open {
                    sink(TrayEvent::Open);
                }
            }));

            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_icon(convert(&state.icon)?)
                .with_tooltip(&state.tooltip)
                .build()
                .map_err(|e| e.to_string())?;
            Ok(Self {
                icon,
                open,
                mute,
                disconnect,
                quit,
                shown: state.icon.clone(),
                tooltip: state.tooltip.clone(),
            })
        }

        fn update(&mut self, state: &TrayState) {
            self.open.set_text(&state.labels.open);
            self.mute.set_text(&state.labels.mute);
            self.mute.set_checked(state.muted);
            self.disconnect.set_text(&state.labels.disconnect);
            self.disconnect.set_enabled(state.connected);
            self.quit.set_text(&state.labels.quit);
            if self.shown != state.icon
                && let Ok(icon) = convert(&state.icon)
            {
                let _ = self.icon.set_icon(Some(icon));
                self.shown = state.icon.clone();
            }
            if self.tooltip != state.tooltip {
                let _ = self.icon.set_tooltip(Some(&state.tooltip));
                self.tooltip = state.tooltip.clone();
            }
        }
    }

    pub struct Inner {
        updates: Sender<TrayState>,
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    }

    impl std::fmt::Debug for Inner {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Inner").finish_non_exhaustive()
        }
    }

    impl Inner {
        pub fn new(state: &TrayState, sink: Sink) -> Result<Self, String> {
            let (update_tx, update_rx): (Sender<TrayState>, Receiver<TrayState>) = mpsc::channel();
            let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
            let first = state.clone();
            let thread = thread::Builder::new()
                .name("dv-tray".to_string())
                .spawn(move || {
                    let mut native = match Native::new(&first, sink) {
                        Ok(native) => native,
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(pump::current_thread()));
                    pump::run(|| {
                        // Only the latest state matters.
                        let mut latest = None;
                        while let Ok(state) = update_rx.try_recv() {
                            latest = Some(state);
                        }
                        if let Some(state) = latest {
                            native.update(&state);
                        }
                    });
                })
                .map_err(|e| e.to_string())?;
            let thread_id = ready_rx.recv().map_err(|e| e.to_string())??;
            Ok(Self {
                updates: update_tx,
                thread_id,
                thread: Some(thread),
            })
        }

        pub fn update(&mut self, state: &TrayState) {
            if self.updates.send(state.clone()).is_ok() {
                pump::wake(self.thread_id);
            }
        }
    }

    impl Drop for Inner {
        fn drop(&mut self) {
            pump::quit(self.thread_id);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use super::{Sink, TrayState};

    #[derive(Debug)]
    pub struct Inner;

    impl Inner {
        pub fn new(_state: &TrayState, _sink: Sink) -> Result<Self, String> {
            Err("no tray icon on this system".to_string())
        }

        pub fn update(&mut self, _state: &TrayState) {}
    }
}
