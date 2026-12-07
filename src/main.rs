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
    #[cfg(target_os = "linux")]
    ManualShortcut {
        configure: bool,
    },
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

enum Launch {
    Settings,
    Background,
    #[cfg(target_os = "linux")]
    Review,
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
    #[cfg(target_os = "linux")]
    let review_option = desktop::REVIEW_SELECTION_ARGUMENT.trim_start_matches("--");
    #[cfg(target_os = "linux")]
    const ACTIVATION_TOKEN_OPTION: &str = "review-activation-token";
    #[cfg(target_os = "linux")]
    let review_actions = {
        app.add_main_option(
            review_option,
            glib::Char::from(0),
            glib::OptionFlags::NONE,
            glib::OptionArg::None,
            "Review the selected text",
            None,
        );
        app.connect_handle_local_options(move |_, options| {
            // Forward the launcher's token with the command when another instance is running.
            if options.contains(review_option)
                && let Some(token) = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
                    .into_iter()
                    .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
            {
                options.insert(ACTIVATION_TOKEN_OPTION, token);
            }
            std::ops::ControlFlow::Continue(())
        });
        actions.clone()
    };
    let ui_slot: Rc<RefCell<Option<Rc<Ui>>>> = Rc::new(RefCell::new(None));
    let pending = RefCell::new(Some((incoming, requests)));
    let editor_bridge = Rc::new(RefCell::new(None));
    let async_handle = executor.handle().clone();
    let launch = Rc::new({
        let ui_slot = ui_slot.clone();
        let editor_bridge = editor_bridge.clone();
        move |app: &adw::Application, invocation: Launch| {
            let show_settings = matches!(invocation, Launch::Settings);
            if let Some(ui) = ui_slot.borrow().as_ref() {
                if show_settings {
                    ui.show_settings(None);
                }
                return;
            }
            if matches!(invocation, Launch::Background)
                && settings.current().launch_at_startup == Some(false)
            {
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
            if show_settings {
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
        move |app| launch(app, Launch::Settings)
    });
    app.connect_command_line(move |app, command| {
        let options = command.options_dict();
        #[cfg(target_os = "linux")]
        if options.contains(review_option) {
            launch(app, Launch::Review);
            let token = options
                .lookup::<String>(ACTIVATION_TOKEN_OPTION)
                .ok()
                .flatten()
                .or_else(|| {
                    let data = command.platform_data()?;
                    glib::VariantDict::new(Some(&data))
                        .lookup::<String>("activation-token")
                        .ok()
                        .flatten()
                });
            let actions = review_actions.clone();
            glib::timeout_add_local_once(desktop::SHORTCUT_RELEASE_DELAY, move || {
                let _ = actions.try_send(desktop::Action::Capture(token));
            });
            return glib::ExitCode::SUCCESS;
        }
        if options.contains(background_option) {
            launch(app, Launch::Background);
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
