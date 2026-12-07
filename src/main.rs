#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod desktop;
mod editor_bridge;
mod ui;

use crate::ui::{Ui, load_styles};
use gtk::{gio, glib, prelude::*};
use relecture::{
    config::{self, Settings},
    edits::Correction,
    model::DownloadProgress,
};
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};
use tokio::sync::mpsc;

pub enum Message {
    Settings,
    Quit,
    Shortcut(String),
    #[cfg(target_os = "linux")]
    ShortcutSettings,
    DesktopPermission(desktop::Permission),
    #[cfg(target_os = "linux")]
    NeedsDesktop(Option<String>),
    CaptureFailed {
        token: Option<String>,
        reason: String,
    },
    Selection {
        text: String,
        token: Option<String>,
        can_paste: bool,
        #[cfg(target_os = "windows")]
        editor_window: usize,
    },
    PasteFailed {
        text: String,
        reason: String,
    },
    Applied,
    VocabularyChanged,
    DownloadRequested,
    DownloadProgress(DownloadProgress),
    DownloadFinished(Result<(), String>),
    Corrected {
        id: u64,
        result: Result<(Correction, String), String>,
    },
}

#[cfg(target_os = "windows")]
fn configure_bundle() {
    let Ok(resources) = config::bundled_dir().and_then(|path| Ok(path.canonicalize()?)) else {
        return;
    };
    let fonts = resources.join("fonts/fonts.conf");
    if fonts.is_file() {
        unsafe { std::env::set_var("FONTCONFIG_FILE", fonts) };
    }
}

fn main() -> glib::ExitCode {
    #[cfg(target_os = "windows")]
    configure_bundle();
    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_keep_alive(Duration::from_secs(660))
        .enable_all()
        .build()
        .expect("Failed to start the Tokio runtime");
    let (messages, incoming) = async_channel::bounded(64);
    let (actions, requests) = mpsc::channel(8);
    let settings = Arc::new(Settings::load());
    let mut flags = gio::ApplicationFlags::HANDLES_COMMAND_LINE;
    if config::is_flatpak() {
        // An explicitly requested restart can hand over the app ID to a fresh sandbox.
        flags |= gio::ApplicationFlags::ALLOW_REPLACEMENT;
    }
    let app = adw::Application::builder()
        .application_id(config::ID)
        .flags(flags)
        .build();
    let background_option = desktop::startup::BACKGROUND_ARGUMENT.trim_start_matches("--");
    app.add_main_option(
        background_option,
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Start without opening Settings",
        None,
    );
    let ui_slot: Rc<RefCell<Option<Rc<Ui>>>> = Rc::new(RefCell::new(None));
    let pending = RefCell::new(Some((incoming, requests)));
    let editor_bridge = Rc::new(RefCell::new(None));
    let async_handle = executor.handle().clone();
    let launch = Rc::new({
        let ui_slot = ui_slot.clone();
        let editor_bridge = editor_bridge.clone();
        move |app: &adw::Application, background: bool| {
            if let Some(ui) = ui_slot.borrow().as_ref() {
                if !background {
                    ui.show_settings(None);
                }
                return;
            }
            if background && settings.current().launch_at_startup == Some(false) {
                return;
            }
            let Some((incoming, requests)) = pending.borrow_mut().take() else {
                return;
            };
            load_styles();
            let ui = Ui::new(
                app.clone().upcast(),
                settings.clone(),
                async_handle.clone(),
                messages.clone(),
                actions.clone(),
            );
            match ui.start_editor_bridge() {
                Ok(bridge) => *editor_bridge.borrow_mut() = Some(bridge),
                Err(error) => eprintln!("Could not start the editor integration: {error}"),
            }
            if !background {
                ui.show_settings(None);
            }
            let hold = app.hold();
            let desktop = desktop::run(
                messages.clone(),
                actions.clone(),
                requests,
                settings.clone(),
            );
            #[cfg(target_os = "linux")]
            async_handle.spawn(desktop);
            #[cfg(target_os = "windows")]
            glib::spawn_future_local(desktop);
            glib::MainContext::default().spawn_local({
                let ui = ui.clone();
                async move {
                    let _hold = hold;
                    while let Ok(message) = incoming.recv().await {
                        ui.receive(message);
                    }
                }
            });
            if !relecture::model::download_on_demand() {
                ui.download_model();
            }
            *ui_slot.borrow_mut() = Some(ui);
        }
    });
    app.connect_activate({
        let launch = launch.clone();
        move |app| launch(app, false)
    });
    app.connect_command_line(move |app, command| {
        if command.options_dict().contains(background_option) {
            launch(app, true);
        } else {
            app.activate();
        }
        glib::ExitCode::SUCCESS
    });
    let result = app.run();
    editor_bridge.borrow_mut().take();
    executor.shutdown_timeout(Duration::from_millis(350));
    result
}
