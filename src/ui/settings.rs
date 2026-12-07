use super::{
    Ui,
    widgets::{settings_row, toolbar},
};
use crate::{Message, desktop};
use adw::prelude::*;
use anyhow::{Context, Result};
#[cfg(target_os = "linux")]
use ashpd::WindowIdentifier;
use gtk::{gio, glib};
use relecture::{
    config,
    model::{self, DownloadProgress},
};
use std::{borrow::Cow, fs, future, path::Path, rc::Rc, sync::Arc, time::Instant};
use tokio::sync::watch;

#[derive(Clone, Copy)]
pub(super) enum Addon {
    OnlyOffice,
    LibreOffice,
}

pub(super) enum ModelStatus<'a> {
    Pending,
    Downloading(DownloadProgress),
    Removing,
    Missing,
    Available,
    Loading,
    Ready,
    Error(&'a str),
}

#[derive(Clone, Copy)]
enum StorageAction {
    ClearCache,
    DeleteModel,
}

impl Addon {
    fn filename(self) -> &'static str {
        match self {
            Self::OnlyOffice => "Relecture.plugin",
            Self::LibreOffice => "Relecture.oxt",
        }
    }
}

pub(super) fn addon_controls() -> (
    adw::PreferencesGroup,
    impl IntoIterator<Item = (gtk::Button, Addon)>,
) {
    let group = adw::PreferencesGroup::builder().title("Plugins").build();
    let libreoffice = gtk::Button::with_label("Install");
    group.add(&settings_row("LibreOffice", "", &libreoffice));
    let onlyoffice = gtk::Button::with_label("Install");
    group.add(&settings_row("OnlyOffice", "", &onlyoffice));
    (
        group,
        [
            (libreoffice, Addon::LibreOffice),
            (onlyoffice, Addon::OnlyOffice),
        ],
    )
}

pub(super) fn licence_notices_row(window: &adw::ApplicationWindow) -> adw::ActionRow {
    let view = gtk::Button::with_label("View Notices");
    let row = settings_row("Full licence notices", "", &view);
    let window = window.downgrade();
    view.connect_clicked(move |_| {
        let Some(window) = window.upgrade() else {
            return;
        };
        let notices = match config::bundled_dir().and_then(|path| {
            fs::read_to_string(path.join("THIRD_PARTY_NOTICES.txt"))
                .context("Reading the bundled licence notices")
        }) {
            Ok(notices) => notices,
            Err(error) => {
                gtk::AlertDialog::builder()
                    .message("Could not open the licence notices")
                    .detail(format!("{error:#}"))
                    .modal(true)
                    .build()
                    .show(Some(&window));
                return;
            }
        };
        let summary = adw::PreferencesGroup::builder()
            .margin_top(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        for (component, licence) in [
            ("Relecture LoRA", "AGPL-3.0-only"),
            ("Qwen3.5-2B", "Apache-2.0"),
            ("llama.cpp and Ollama", "MIT"),
            ("GTK, GLib and libadwaita", "LGPL-2.1-or-later"),
        ] {
            summary.add(
                &adw::ActionRow::builder()
                    .title(component)
                    .subtitle(licence)
                    .build(),
            );
        }
        let text = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .left_margin(14)
            .right_margin(14)
            .top_margin(12)
            .bottom_margin(12)
            .build();
        text.buffer().set_text(&notices);
        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&text)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&summary);
        content.append(&scroller);
        let view = toolbar("Full licence notices");
        view.set_content(Some(&content));
        adw::Dialog::builder()
            .title("Full licence notices")
            .child(&view)
            .content_width(660)
            .content_height(520)
            .build()
            .present(Some(&window));
    });
    row
}

impl Ui {
    fn desktop_action(&self, action: desktop::Action) {
        if let Err(error) = self.actions.try_send(action) {
            let busy = "The desktop is busy. Try again in a moment.";
            match error.into_inner() {
                #[cfg(target_os = "linux")]
                desktop::Action::Enable(_) => {
                    self.set_desktop_permission(desktop::Permission::Unavailable(busy.into()));
                }
                #[cfg(target_os = "windows")]
                desktop::Action::Enable => {
                    self.set_desktop_permission(desktop::Permission::Unavailable(busy.into()));
                }
                #[cfg(target_os = "linux")]
                desktop::Action::ConfigureShortcut(_) => self.set_shortcut_status(busy.into()),
                _ => {}
            }
        }
    }

    pub(super) fn set_shortcut_status(&self, subtitle: String) {
        if self.desktop_granted.get() {
            self.popup_setup.set_subtitle(&subtitle);
        }
        self.shortcut_subtitle.replace(subtitle);
    }

    pub(super) fn set_desktop_permission(&self, permission: desktop::Permission) {
        self.desktop_granted
            .set(matches!(&permission, desktop::Permission::Granted));
        let shortcut_subtitle = self.shortcut_subtitle.borrow();
        let (title, button, enabled, subtitle) = match &permission {
            #[cfg(target_os = "linux")]
            desktop::Permission::Waiting => (
                "Permission",
                "Grant",
                false,
                "Waiting for desktop permission…",
            ),
            desktop::Permission::Granted => {
                ("Shortcut", "Configure", true, shortcut_subtitle.as_str())
            }
            desktop::Permission::Unavailable(reason) => {
                ("Permission", "Grant", true, reason.as_str())
            }
        };
        self.popup_setup.set_title(title);
        self.popup_setup.set_subtitle(subtitle);
        self.popup_action.set_label(button);
        self.popup_action.set_sensitive(enabled);
    }

    #[cfg(target_os = "linux")]
    fn desktop_dialog(self: &Rc<Self>, action: fn(Option<String>) -> desktop::Action) {
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let needs_parent = ui.parent.borrow().is_none();
            if needs_parent {
                let parent = WindowIdentifier::from_native(&ui.settings_window).await;
                if ui.parent.borrow().is_none() {
                    ui.parent.replace(parent);
                }
            }
            let parent = ui.parent.borrow().as_ref().map(ToString::to_string);
            ui.desktop_action(action(parent));
        });
    }

    pub(super) fn request_desktop(self: &Rc<Self>) {
        #[cfg(target_os = "linux")]
        self.desktop_dialog(desktop::Action::Enable);
        #[cfg(target_os = "windows")]
        self.desktop_action(desktop::Action::Enable);
    }

    pub(super) fn configure_shortcut(self: &Rc<Self>) {
        #[cfg(target_os = "linux")]
        self.desktop_dialog(desktop::Action::ConfigureShortcut);
        #[cfg(target_os = "windows")]
        {
            let dialog = adw::AlertDialog::builder()
                .heading("Keyboard shortcut")
                .body("Use a shortcut such as Ctrl+Alt+W.")
                .build();
            let entry = gtk::Entry::builder().activates_default(true).build();
            let settings = self.settings.current();
            entry.set_text(
                settings
                    .shortcut
                    .as_deref()
                    .unwrap_or(desktop::DEFAULT_SHORTCUT),
            );
            dialog.set_extra_child(Some(&entry));
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("save", "Save");
            dialog.set_default_response(Some("save"));
            dialog.set_close_response("cancel");
            dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
            let ui = Rc::downgrade(self);
            dialog.connect_response(Some("save"), move |_, _| {
                if let Some(ui) = ui.upgrade() {
                    ui.desktop_action(desktop::Action::SetShortcut(entry.text().trim().into()));
                }
            });
            dialog.present(Some(&self.settings_window));
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn show_manual_shortcut(&self) {
        let argument = desktop::REVIEW_SELECTION_ARGUMENT;
        let command = if config::is_flatpak() {
            format!("flatpak run {} {argument}", config::ID)
        } else {
            format!("relecture {argument}")
        };
        let dialog = adw::AlertDialog::new(
            Some("Keyboard shortcut"),
            Some("Settings > Keyboards > View Shortcuts > Custom Shortcuts > Add Shortcut"),
        );
        let entry = gtk::Entry::builder()
            .text(&command)
            .editable(false)
            .hexpand(true)
            .width_chars(command.len().min(42) as i32)
            .build();
        entry.add_css_class("monospace");
        entry.update_property(&[gtk::accessible::Property::Label("Shortcut command")]);
        let copy = gtk::Button::with_label("Copy");
        copy.connect_clicked(move |button| {
            button.clipboard().set_text(&command);
            button.set_label("Copied");
        });
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.add_css_class("linked");
        row.append(&entry);
        row.append(&copy);
        dialog.set_extra_child(Some(&row));
        dialog.add_response("close", "Close");
        dialog.set_close_response("close");
        dialog.present(Some(&self.settings_window));
    }

    pub(super) fn save(&self, update: impl FnOnce(&mut config::Config)) {
        if let Err(error) = self.settings.change(update) {
            self.settings_toasts.add_toast(adw::Toast::new(&format!(
                "Could not save settings. {error}"
            )));
        }
    }

    pub(super) fn connect_launch_at_startup(self: &Rc<Self>, row: &adw::SwitchRow) {
        let ui = Rc::downgrade(self);
        row.connect_active_notify(move |row| {
            if row.is_sensitive()
                && let Some(ui) = ui.upgrade()
            {
                ui.change_launch_at_startup(row, row.is_active());
            }
        });
        let ui = Rc::downgrade(self);
        let row = row.clone();
        self.settings_window.connect_map(move |_| {
            if let Some(ui) = ui.upgrade()
                && ui.settings.current().launch_at_startup.is_none()
                && row.is_sensitive()
            {
                ui.change_launch_at_startup(&row, true);
            }
        });
    }

    async fn apply_launch_at_startup(&self, enabled: bool) -> Result<bool> {
        #[cfg(target_os = "linux")]
        {
            let parent = WindowIdentifier::from_native(&self.settings_window).await;
            self.executor
                .spawn(desktop::startup::set_enabled(enabled, parent))
                .await?
        }
        #[cfg(target_os = "windows")]
        desktop::startup::set_enabled(enabled)
    }

    fn change_launch_at_startup(self: &Rc<Self>, row: &adw::SwitchRow, enabled: bool) {
        row.set_sensitive(false);
        let row = row.clone();
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let previous = ui.settings.current().launch_at_startup;
            let active = match ui.apply_launch_at_startup(enabled).await {
                Ok(active) => {
                    match ui
                        .settings
                        .change(|prefs| prefs.launch_at_startup = Some(active))
                    {
                        Ok(()) => {
                            if active != enabled {
                                ui.settings_toasts.add_toast(adw::Toast::new(
                                    "The desktop did not allow this startup change.",
                                ));
                            }
                            active
                        }
                        Err(error) => {
                            ui.settings_toasts.add_toast(adw::Toast::new(&format!(
                                "Could not save settings. {error}"
                            )));
                            let previous = previous.unwrap_or(false);
                            match ui.apply_launch_at_startup(previous).await {
                                Ok(restored) => restored,
                                Err(error) => {
                                    eprintln!("Could not restore the startup setting: {error:#}");
                                    active
                                }
                            }
                        }
                    }
                }
                Err(error) => {
                    ui.settings_toasts.add_toast(adw::Toast::new(&format!(
                        "Could not change Launch at startup. {error:#}"
                    )));
                    if previous.is_none() {
                        ui.save(|prefs| prefs.launch_at_startup = Some(false));
                    }
                    previous.unwrap_or(false)
                }
            };
            row.set_active(active);
            row.set_sensitive(true);
        });
    }

    pub(crate) fn show_settings(&self, token: Option<String>) {
        if let Some(token) = token {
            self.settings_window.set_startup_id(&token);
        }
        if config::flatpak_storage_detached() {
            self.set_model_status(ModelStatus::Error(config::STORAGE_RESTART_REQUIRED));
        }
        self.settings_window.present();
    }

    pub(super) fn handle_addon(&self, addon: Addon) {
        if matches!(addon, Addon::OnlyOffice) {
            show_onlyoffice_guide(&self.settings_window);
            return;
        }
        let window = self.settings_window.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Err(error) = install_libreoffice_addon(&window).await {
                gtk::AlertDialog::builder()
                    .message("Could not prepare the addon")
                    .detail(format!("{error:#}"))
                    .modal(true)
                    .build()
                    .show(Some(&window));
            }
        });
    }

    pub(super) fn set_model_status(&self, status: ModelStatus<'_>) {
        let restart_required = config::flatpak_storage_detached();
        self.model_restart_required.set(restart_required);
        let status = if restart_required {
            ModelStatus::Error(config::STORAGE_RESTART_REQUIRED)
        } else {
            status
        };
        self.model_storage_busy.set(matches!(
            status,
            ModelStatus::Downloading(_) | ModelStatus::Removing
        ));
        let (title, icon): (Cow<'_, str>, _) = match status {
            ModelStatus::Pending => ("Downloading the base model…".into(), None),
            ModelStatus::Downloading(progress) => (progress.to_string().into(), None),
            ModelStatus::Removing => ("Deleting the local model…".into(), None),
            ModelStatus::Missing => (
                "Local model not downloaded".into(),
                Some("go-down-symbolic"),
            ),
            ModelStatus::Available => ("Model downloaded".into(), Some("go-down-symbolic")),
            ModelStatus::Loading => ("Loading the local model…".into(), None),
            ModelStatus::Ready => ("Engine ready".into(), Some("object-select-symbolic")),
            ModelStatus::Error(reason) => (reason.into(), Some("dialog-error-symbolic")),
        };
        let show_download = matches!(status, ModelStatus::Missing | ModelStatus::Error(_));
        self.model_status.set_title(&title);
        self.model_status.set_subtitle(model::DISPLAY_NAME);
        self.model_spinner
            .set_spinning(icon.is_none() && !matches!(status, ModelStatus::Downloading(_)));
        if let ModelStatus::Downloading(progress) = status {
            let fraction = progress.fraction();
            self.model_download_fraction.set(fraction);
            self.model_progress
                .update_property(&[gtk::accessible::Property::ValueNow(fraction * 100.0)]);
            self.model_progress.queue_draw();
            self.model_indicator.set_visible_child(&self.model_progress);
        } else if let Some(icon) = icon {
            self.model_icon.set_icon_name(Some(icon));
            self.model_icon.set_css_classes(match status {
                ModelStatus::Ready => &["engine-ready"],
                ModelStatus::Error(_) => &["error"],
                _ => &[],
            });
            self.model_indicator.set_visible_child(&self.model_icon);
        } else {
            self.model_indicator.set_visible_child(&self.model_spinner);
        }
        self.download.set_label(if restart_required {
            "Restart"
        } else if matches!(status, ModelStatus::Missing) {
            "Download"
        } else {
            "Retry"
        });
        self.download.set_visible(show_download);
        self.download
            .set_sensitive(show_download || matches!(status, ModelStatus::Pending));

        let size = model::local_model_size();
        self.delete_model.set_label(&format!(
            "Delete Local LLM ({:.2} GB)",
            size.unwrap_or_default() as f64 / 1e9
        ));
        self.delete_model.set_sensitive(
            size.is_some()
                && matches!(
                    status,
                    ModelStatus::Ready | ModelStatus::Error(_) | ModelStatus::Missing
                ),
        );
    }

    pub(super) fn warm_model(self: &Rc<Self>) {
        if !self.settings_window.is_visible()
            || self.model_storage_busy.get()
            || !model::locally_present()
            || self.warming_model.replace(true)
        {
            return;
        }

        self.set_model_status(ModelStatus::Loading);
        let engine = self.engine.clone();
        let settings = self.settings.current();
        let requested = (settings.compute, settings.threads);
        let job = self.executor.spawn_blocking(move || {
            engine
                .lock()
                .map_err(|_| anyhow::anyhow!("Restart Relecture to access the local model."))?
                .preload(&settings)
        });
        let ui = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = job
                .await
                .context("Loading the local model")
                .and_then(|result| result);
            let Some(ui) = ui.upgrade() else {
                return;
            };
            ui.warming_model.set(false);
            let settings = ui.settings.current();
            if requested != (settings.compute, settings.threads) && ui.settings_window.is_visible()
            {
                ui.warm_model();
            } else {
                match result {
                    Ok(()) => ui.set_model_status(ModelStatus::Ready),
                    Err(error) => ui.set_model_status(ModelStatus::Error(&format!("{error:#}"))),
                }
            }
        });
    }

    pub(super) fn watch_model_idle(
        &self,
        mut settings_closed_since: watch::Receiver<Option<Instant>>,
    ) {
        let mut activity = self.engine.lock().unwrap().backend_activity();
        let engine = Arc::downgrade(&self.engine);
        let settings = self.settings.clone();
        self.executor.spawn(async move {
            loop {
                let deadline = model::Engine::idle_deadline(
                    *activity.borrow_and_update(),
                    *settings_closed_since.borrow_and_update(),
                    settings.current().unload_model_after.duration(),
                );
                let timeout = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                        None => future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    result = activity.changed() => if result.is_err() { break },
                    result = settings_closed_since.changed() => if result.is_err() { break },
                    _ = timeout => {
                        let engine = engine.clone();
                        let visibility = settings_closed_since.clone();
                        let settings = settings.clone();
                        // Check again under the engine lock after any in-flight review.
                        let job = tokio::task::spawn_blocking(move || {
                            let engine = engine.upgrade()?;
                            let mut engine = engine.lock().ok()?;
                            let closed_since = *visibility.borrow();
                            let unload_after = settings.current().unload_model_after.duration();
                            engine.unload_if_idle(closed_since, unload_after);
                            Some(())
                        });
                        if !matches!(job.await, Ok(Some(()))) { break }
                    }
                }
            }
        });
    }

    pub(super) fn clear_correction_cache(self: &Rc<Self>) {
        if self.clear_cache.is_sensitive() {
            self.run_storage_action(StorageAction::ClearCache);
        }
    }

    pub(super) fn confirm_model_removal(self: &Rc<Self>) {
        if !self.delete_model.is_sensitive() {
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Delete the local model?")
            .body("You can download the model again from Settings.")
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("delete", "Delete");
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let ui = Rc::downgrade(self);
        dialog.connect_response(Some("delete"), move |_, _| {
            if let Some(ui) = ui.upgrade()
                && ui.delete_model.is_sensitive()
            {
                ui.run_storage_action(StorageAction::DeleteModel);
            }
        });
        dialog.present(Some(&self.settings_window));
    }

    fn run_storage_action(self: &Rc<Self>, action: StorageAction) {
        match action {
            StorageAction::ClearCache => self.clear_cache.set_sensitive(false),
            StorageAction::DeleteModel => self.set_model_status(ModelStatus::Removing),
        }
        let engine = self.engine.clone();
        let job = self.executor.spawn_blocking(move || {
            let mut engine = engine
                .lock()
                .map_err(|_| anyhow::anyhow!("Restart Relecture to access local storage."))?;
            match action {
                StorageAction::ClearCache => engine.clear_cache(),
                StorageAction::DeleteModel => engine.delete_local_model(),
            }
        });
        let ui = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let result = job
                .await
                .context("Completing the storage operation")
                .and_then(|result| result);
            if let Some(ui) = ui.upgrade() {
                ui.finish_storage_action(action, result);
            }
        });
    }

    fn finish_storage_action(self: &Rc<Self>, action: StorageAction, result: Result<()>) {
        let success = match action {
            StorageAction::ClearCache => {
                self.clear_cache.set_sensitive(true);
                "Cache cleared"
            }
            StorageAction::DeleteModel => {
                self.set_model_status(if model::locally_present() {
                    ModelStatus::Available
                } else {
                    ModelStatus::Missing
                });
                self.warm_model();
                "Local model deleted"
            }
        };
        let message = result.map_or_else(|error| format!("{error:#}"), |()| success.into());
        self.settings_toasts.add_toast(adw::Toast::new(&message));
    }

    pub(crate) fn download_model(self: &Rc<Self>) {
        if config::flatpak_storage_detached() {
            self.set_model_status(ModelStatus::Error(config::STORAGE_RESTART_REQUIRED));
            return;
        }
        if !self.download.is_sensitive() {
            return;
        }
        if model::locally_present() {
            self.warm_model();
            return;
        }
        self.set_model_status(ModelStatus::Downloading(DownloadProgress::Starting));
        let messages = self.messages.clone();
        self.executor.spawn_blocking(move || {
            let result = model::download_with_progress(|progress| {
                let _ = messages.try_send(Message::DownloadProgress(progress));
            })
            .map_err(|error| format!("{error:#}"));
            let _ = messages.send_blocking(Message::DownloadFinished(result));
        });
    }

    pub(super) fn restart_flatpak(self: &Rc<Self>) {
        self.download.set_sensitive(false);
        let job = self.executor.spawn_blocking(|| -> Result<()> {
            let status = std::process::Command::new("flatpak-spawn")
                .args([
                    "--latest-version",
                    "--directory=/",
                    "/app/bin/relecture",
                    "--gapplication-replace",
                ])
                .status()
                .context("Starting a fresh Flatpak instance")?;
            anyhow::ensure!(status.success(), "Relecture exited with {status}");
            Ok(())
        });
        let ui = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = job.await.context("Restarting Relecture").and_then(|r| r);
            if let Some(ui) = ui.upgrade() {
                ui.download.set_sensitive(true);
                if let Err(error) = result {
                    ui.settings_toasts.add_toast(adw::Toast::new(&format!(
                        "Quit and reopen Relecture. {error:#}"
                    )));
                }
            }
        });
    }
}

fn show_onlyoffice_guide(window: &adw::ApplicationWindow) {
    let downloads = glib::user_special_dir(glib::UserDirectory::Downloads)
        .unwrap_or_else(|| glib::home_dir().join("Downloads"));
    let guide = gtk::Box::new(gtk::Orientation::Vertical, 8);
    for step in [
        "Step 1 : OnlyOffice > AI Tools > Accept and Install",
        "Step 2 : Plugins Tab > Plugin Manager > Install Plugin Manually > Downloads/Relecture.plugin",
    ] {
        guide.append(
            &gtk::Label::builder()
                .label(step)
                .max_width_chars(46)
                .xalign(0.0)
                .wrap(true)
                .build(),
        );
    }

    let dialog = adw::AlertDialog::builder()
        .heading("Install the OnlyOffice plugin")
        .extra_child(&guide)
        .build();
    if let Err(error) = export_addon(Addon::OnlyOffice, &downloads) {
        guide.append(
            &gtk::Label::builder()
                .label(format!("Could not save Relecture.plugin. {error:#}"))
                .css_classes(["error"])
                .max_width_chars(46)
                .xalign(0.0)
                .wrap(true)
                .build(),
        );
    }
    dialog.add_response("close", "Close");
    dialog.set_default_response(Some("close"));
    dialog.set_close_response("close");
    dialog.present(Some(window));
}

fn export_addon(addon: Addon, folder: &Path) -> Result<gio::File> {
    let filename = addon.filename();
    let archive =
        fs::read(config::bundled_dir()?.join(filename)).context("Reading the bundled addon")?;
    fs::create_dir_all(folder).context("Creating the addon folder")?;
    let file = gio::File::for_path(folder.join(filename));
    file.replace_contents(
        &archive,
        None,
        false,
        gio::FileCreateFlags::REPLACE_DESTINATION,
        gio::Cancellable::NONE,
    )
    .context("Exporting the bundled addon")?;
    Ok(file)
}

async fn install_libreoffice_addon(window: &adw::ApplicationWindow) -> Result<()> {
    let folder = config::data_dir().join("libreoffice-addon");
    let file = export_addon(Addon::LibreOffice, &folder)?;
    let launcher = gtk::FileLauncher::new(Some(&file));
    // Opening an .oxt asks LibreOffice's Extension Manager to install it.
    match launcher.launch_future(Some(window)).await {
        Ok(()) => return Ok(()),
        Err(error) if error.matches(gtk::DialogError::Dismissed) => return Ok(()),
        Err(_) => {}
    }
    launcher
        .open_containing_folder_future(Some(window))
        .await
        .context("Opening the addon folder in the file manager")
}
