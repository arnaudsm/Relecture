mod annotations;
mod history;
mod review;
mod review_text;
mod settings;
#[cfg(test)]
mod tests;
mod vocabulary;
mod widgets;

use crate::{Message, desktop};
use adw::prelude::*;
use annotations::Annotation;
#[cfg(target_os = "linux")]
use ashpd::WindowIdentifier;
use async_channel::Sender;
use gtk::{gdk, glib, pango};
use history::EditHistory;
use relecture::{
    config::{self, Compute, ModelIdleTimeout, Settings},
    edits::{Correction, Draft},
    model,
};
use review_text::{ERROR_TAG, text_view};
use settings::ModelStatus;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
};
use widgets::{
    action_button, download_progress_ring, pad, pane, settings_row, suggestion_skeleton, toolbar,
};

const REVIEW_WIDTH: i32 = 640;

struct Review {
    correction: Correction,
    accepted: Vec<bool>,
    dismissed: Vec<bool>,
    blocked: Vec<bool>,
    draft: Draft,
    history: EditHistory,
    can_paste: bool,
}

impl Review {
    fn included(&self, full: bool, blocked: &[bool]) -> Vec<bool> {
        blocked
            .iter()
            .enumerate()
            .map(|(index, blocked)| {
                !blocked
                    && if full {
                        !self.dismissed[index]
                    } else {
                        self.accepted[index]
                    }
            })
            .collect()
    }

    fn refresh_draft(&mut self) {
        let included = self.included(false, &self.blocked);
        self.draft = Draft::new(&self.correction.original, &self.correction.edits, &included);
    }
}

pub(super) struct Ui {
    app: gtk::Application,
    window: adw::ApplicationWindow,
    #[cfg(target_os = "windows")]
    review_placement: Cell<Option<desktop::ReviewPlacement>>,
    #[cfg(target_os = "windows")]
    review_had_focus: Cell<bool>,
    settings_window: adw::ApplicationWindow,
    settings_toasts: adw::ToastOverlay,
    vocabulary_list: glib::WeakRef<gtk::ListBox>,
    source: gtk::TextView,
    review_content: gtk::Stack,
    annotation_layer: gtk::Overlay,
    review_card: gtk::Box,
    suggestion_error: gtk::Label,
    apply: gtk::Button,
    error_tag: gtk::TextTag,
    annotation_gap: gtk::TextTag,
    annotations: RefCell<Vec<Annotation>>,
    annotation_width: Cell<i32>,
    model_status: adw::ActionRow,
    model_indicator: gtk::Stack,
    model_spinner: gtk::Spinner,
    model_progress: gtk::DrawingArea,
    model_download_fraction: Rc<Cell<f64>>,
    model_icon: gtk::Image,
    model_storage_busy: Cell<bool>,
    model_restart_required: Cell<bool>,
    warming_model: Cell<bool>,
    desktop_status: adw::ActionRow,
    shortcut_status: adw::ActionRow,
    download: gtk::Button,
    clear_cache: gtk::Button,
    delete_model: gtk::Button,
    enable: gtk::Button,
    review: RefCell<Option<Review>>,
    #[cfg(target_os = "linux")]
    parent: RefCell<Option<WindowIdentifier>>,
    generation: Cell<u64>,
    can_paste: Cell<bool>,
    settings: Arc<Settings>,
    settings_closed_since: watch::Sender<Option<Instant>>,
    engine: Arc<Mutex<model::Engine>>,
    correction_cache: model::CorrectionCache,
    actions: mpsc::Sender<desktop::Action>,
    messages: Sender<Message>,
    executor: Handle,
}

impl Ui {
    pub(super) fn new(
        app: gtk::Application,
        settings: Arc<Settings>,
        executor: Handle,
        messages: Sender<Message>,
        actions: mpsc::Sender<desktop::Action>,
    ) -> Rc<Self> {
        let window = adw::ApplicationWindow::builder()
            .application(&app)
            .title("Relecture")
            .default_width(REVIEW_WIDTH)
            .decorated(false)
            .resizable(false)
            .hide_on_close(true)
            .build();
        // AdwApplicationWindow requests at least 360 × 200 by default.
        window.set_size_request(-1, -1);
        window.add_css_class("review-window");
        let settings_button = gtk::Button::with_label("Settings");
        let source = text_view();
        source.set_cursor_visible(true);
        source.update_property(&[gtk::accessible::Property::Label("Original")]);
        source.set_accepts_tab(false);
        let apply = action_button(
            "object-select-symbolic",
            "Apply",
            "Enter",
            "Apply remaining corrections (Enter)",
        );
        apply.add_css_class("suggested-action");
        apply.update_property(&[gtk::accessible::Property::Label("Apply corrections")]);
        let skeleton = suggestion_skeleton();
        let annotation_layer = gtk::Overlay::builder().child(&source).build();
        let review_content = gtk::Stack::builder()
            .vhomogeneous(false)
            .interpolate_size(true)
            .transition_duration(200)
            .build();
        review_content.add_named(&annotation_layer, Some("text"));
        review_content.add_named(&skeleton, Some("loading"));
        let review_overlay = gtk::Overlay::builder()
            .child(&review_content)
            .vexpand(true)
            .build();
        let close_button = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text("Close review")
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(7)
            .margin_end(8)
            .css_classes(["flat", "circular"])
            .build();
        close_button.update_property(&[gtk::accessible::Property::Label("Close review")]);
        review_overlay.add_overlay(&close_button);
        let suggestion_error = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .selectable(true)
            .visible(false)
            .css_classes(["review-error"])
            .build();
        pad(&suggestion_error, source.left_margin(), 8);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&review_overlay);
        body.append(&suggestion_error);
        let review_card = pane(&body, &settings_button, &apply);
        window.set_content(Some(&review_card));

        let error_tag = gtk::TextTag::builder().name(ERROR_TAG).build();
        let annotation_gap = gtk::TextTag::builder().build();
        let tags = source.buffer().tag_table();
        tags.add(&error_tag);
        tags.add(&annotation_gap);

        let settings_title = "Relecture";
        let settings_window = adw::ApplicationWindow::builder()
            .application(&app)
            .title(settings_title)
            .default_width(520)
            .default_height(710)
            .hide_on_close(true)
            .build();
        let settings_toolbar = toolbar(settings_title);
        let page = adw::PreferencesPage::new();
        let engine_group = adw::PreferencesGroup::new();
        let download = gtk::Button::with_label("Retry");
        let model_status = settings_row("", "", &download);
        let model_indicator = gtk::Stack::builder()
            .valign(gtk::Align::Center)
            .width_request(28)
            .height_request(28)
            .build();
        let model_spinner = gtk::Spinner::new();
        let model_download_fraction = Rc::new(Cell::new(0.0));
        let model_progress = download_progress_ring(model_download_fraction.clone());
        let model_icon = gtk::Image::new();
        model_indicator.add_child(&model_spinner);
        model_indicator.add_child(&model_progress);
        model_indicator.add_child(&model_icon);
        model_status.add_prefix(&model_indicator);
        engine_group.add(&model_status);
        let vocabulary = adw::ActionRow::builder()
            .title("Vocabulary")
            .activatable(true)
            .build();
        vocabulary.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        engine_group.add(&vocabulary);
        page.add(&engine_group);

        let (addon_group, addon_buttons) = settings::addon_controls();
        page.add(&addon_group);

        let popup_group = adw::PreferencesGroup::builder()
            .title("Popup")
            .description("Select text from any app and open the correction popup")
            .build();
        let configure = gtk::Button::with_label("Configure");
        let shortcut_status = settings_row("Keyboard shortcut", "Not configured", &configure);
        let enable = gtk::Button::with_label("Grant");
        let desktop_status = settings_row(
            "Permissions",
            "Allow desktop access to copy and replace selected text.",
            &enable,
        );
        popup_group.add(&shortcut_status);
        popup_group.add(&desktop_status);
        page.add(&popup_group);

        let compute_group = adw::PreferencesGroup::builder().title("Advanced").build();
        let prefs = settings.current();
        let launch_at_startup = adw::SwitchRow::builder()
            .title("Launch at startup")
            .active(prefs.launch_at_startup.unwrap_or(true))
            .build();
        compute_group.add(&launch_at_startup);
        let compute_choices = gtk::StringList::new(Compute::LABELS);
        let compute = adw::ComboRow::builder()
            .title("Compute Backend")
            .model(&compute_choices)
            .build();
        compute.set_selected(
            Compute::ALL
                .iter()
                .position(|mode| *mode == prefs.compute)
                .unwrap_or_default() as u32,
        );
        let threads_row = adw::ActionRow::builder()
            .title("Maximum CPU threads")
            .build();
        let threads = gtk::SpinButton::with_range(1.0, config::max_threads() as f64, 1.0);
        // Disable the spin button's wheel handler so the page can still scroll.
        let controllers = threads.observe_controllers();
        for index in 0..controllers.n_items() {
            if let Some(controller) = controllers
                .item(index)
                .and_then(|item| item.downcast::<gtk::EventControllerScroll>().ok())
            {
                controller.set_propagation_phase(gtk::PropagationPhase::None);
            }
        }
        threads.set_valign(gtk::Align::Center);
        threads.set_value(prefs.threads as f64);
        threads_row.add_suffix(&threads);
        threads_row.set_activatable_widget(Some(&threads));
        let unload_choices =
            gtk::StringList::new(&ModelIdleTimeout::ALL.map(ModelIdleTimeout::label));
        let unload_after = adw::ComboRow::builder()
            .title("Unload model after")
            .model(&unload_choices)
            .selected(
                ModelIdleTimeout::ALL
                    .iter()
                    .position(|choice| *choice == prefs.unload_model_after)
                    .unwrap_or_default() as u32,
            )
            .build();
        compute_group.add(&unload_after);
        compute_group.add(&compute);
        compute_group.add(&threads_row);
        let clear_cache = gtk::Button::with_label("Clear Cache");
        compute_group.add(&settings_row("Correction Cache", "", &clear_cache));
        let delete_model = gtk::Button::new();
        delete_model.add_css_class("destructive-action");
        compute_group.add(&settings_row("Local Model", "", &delete_model));
        compute_group.add(&settings::licence_notices_row(&settings_window));

        page.add(&compute_group);
        let version = gtk::Label::builder()
            .label(concat!("Version ", env!("CARGO_PKG_VERSION")))
            .css_classes(["dim-label", "caption"])
            .build();
        let footer = adw::PreferencesGroup::new();
        footer.add(&version);
        page.add(&footer);

        let settings_toasts = adw::ToastOverlay::new();
        settings_toasts.set_child(Some(&page));
        settings_toolbar.set_content(Some(&settings_toasts));
        settings_window.set_content(Some(&settings_toolbar));

        let (settings_closed_since, visibility) = watch::channel(Some(Instant::now()));
        let engine = model::Engine::with_sentence_cache();
        let correction_cache = engine.correction_cache();
        let ui = Rc::new(Self {
            app,
            window,
            #[cfg(target_os = "windows")]
            review_placement: Cell::new(None),
            #[cfg(target_os = "windows")]
            review_had_focus: Cell::new(false),
            settings_window,
            settings_toasts,
            vocabulary_list: glib::WeakRef::new(),
            source,
            review_content,
            annotation_layer,
            review_card,
            suggestion_error,
            apply,
            error_tag,
            annotation_gap,
            annotations: RefCell::new(Vec::new()),
            annotation_width: Cell::new(0),
            model_status,
            model_indicator,
            model_spinner,
            model_progress,
            model_download_fraction,
            model_icon,
            model_storage_busy: Cell::new(false),
            model_restart_required: Cell::new(false),
            warming_model: Cell::new(false),
            desktop_status,
            shortcut_status,
            download,
            clear_cache,
            delete_model,
            enable,
            review: RefCell::new(None),
            #[cfg(target_os = "linux")]
            parent: RefCell::new(None),
            generation: Cell::new(0),
            can_paste: Cell::new(false),
            settings,
            settings_closed_since,
            engine: Arc::new(Mutex::new(engine)),
            correction_cache,
            actions,
            messages,
            executor,
        });
        ui.watch_model_idle(visibility);
        ui.connect_launch_at_startup(&launch_at_startup);
        let weak = Rc::downgrade(&ui);
        ui.settings_window.connect_visible_notify(move |window| {
            if let Some(ui) = weak.upgrade() {
                let visible = window.is_visible();
                ui.settings_closed_since
                    .send_replace((!visible).then(Instant::now));
                if visible {
                    ui.warm_model();
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        settings_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.show_settings(None);
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.window.connect_close_request(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close_review();
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(&ui);
        close_button.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.close_review();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.window.connect_is_active_notify(move |window| {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let active = window.is_active();
            #[cfg(target_os = "windows")]
            if active || !ui.review_had_focus.get() {
                ui.review_had_focus.set(active);
                return;
            }
            if !active && window.is_visible() {
                ui.close_review();
            }
        });
        #[cfg(target_os = "windows")]
        {
            let weak = Rc::downgrade(&ui);
            ui.window.connect_realize(move |window| {
                if let Some(surface) = window.surface() {
                    let weak = weak.clone();
                    surface.connect_layout(move |_, _, _| {
                        if let Some(ui) = weak.upgrade()
                            && ui.window.is_visible()
                            && let Some(placement) = ui.review_placement.get()
                        {
                            placement.place(&ui.window);
                        }
                    });
                }
            });
        }
        let weak = Rc::downgrade(&ui);
        ui.apply.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.apply(true);
            }
        });
        ui.window.add_controller(ui.review_keys());
        let weak = Rc::downgrade(&ui);
        ui.annotation_layer
            .connect_get_child_position(move |layer, child| {
                weak.upgrade()?.annotation_rect(layer, child)
            });
        let weak = Rc::downgrade(&ui);
        ui.source.add_tick_callback(move |_, _| {
            let Some(ui) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            ui.layout_annotations();
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(&ui);
        ui.download.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                if ui.model_restart_required.get() {
                    ui.restart_flatpak();
                } else {
                    ui.download_model();
                }
            }
        });
        let weak = Rc::downgrade(&ui);
        vocabulary.connect_activated(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.show_vocabulary();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.clear_cache.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.clear_correction_cache();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.delete_model.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.confirm_model_removal();
            }
        });
        let weak = Rc::downgrade(&ui);
        ui.enable.connect_clicked(move |button| {
            if let Some(ui) = weak.upgrade() {
                button.set_sensitive(false);
                ui.request_desktop();
            }
        });
        for (button, addon) in addon_buttons {
            let weak = Rc::downgrade(&ui);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.handle_addon(addon);
                }
            });
        }
        let weak = Rc::downgrade(&ui);
        configure.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.configure_shortcut();
            }
        });
        let weak = Rc::downgrade(&ui);
        compute.connect_selected_notify(move |widget| {
            if let Some(ui) = weak.upgrade()
                && let Some(&mode) = Compute::ALL.get(widget.selected() as usize)
            {
                ui.save(|config| config.compute = mode);
                ui.warm_model();
            }
        });
        let weak = Rc::downgrade(&ui);
        threads.connect_value_changed(move |widget| {
            if let Some(ui) = weak.upgrade() {
                ui.save(|config| config.threads = widget.value_as_int() as usize);
                ui.warm_model();
            }
        });
        let weak = Rc::downgrade(&ui);
        unload_after.connect_selected_notify(move |widget| {
            if let Some(ui) = weak.upgrade()
                && let Some(&choice) = ModelIdleTimeout::ALL.get(widget.selected() as usize)
            {
                ui.save(|config| config.unload_model_after = choice);
            }
        });
        ui.set_model_status(if model::locally_present() {
            ModelStatus::Available
        } else if model::download_on_demand() {
            ModelStatus::Missing
        } else {
            ModelStatus::Pending
        });
        if prefs.desktop_token.is_some() {
            ui.set_desktop_permission(desktop::Permission::Granted);
        }
        ui.apply.set_sensitive(false);
        ui
    }

    pub(super) fn start_editor_bridge(&self) -> anyhow::Result<crate::editor_bridge::Bridge> {
        crate::editor_bridge::Bridge::start(
            self.engine.clone(),
            self.settings.clone(),
            self.messages.clone(),
        )
    }

    pub(super) fn receive(self: &Rc<Self>, message: Message) {
        match message {
            Message::VocabularyChanged => self.vocabulary_changed(),
            Message::Settings => self.show_settings(None),
            Message::Quit => self.app.quit(),
            Message::Shortcut(text) => self.shortcut_status.set_subtitle(&text),
            #[cfg(target_os = "linux")]
            Message::ManualShortcut { configure } => {
                self.shortcut_status
                    .set_subtitle("Set up in system settings");
                if configure && self.settings_window.is_visible() {
                    self.show_manual_shortcut();
                }
            }
            #[cfg(target_os = "linux")]
            Message::ShortcutSettings => {
                let gnome = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
                    desktop
                        .split(':')
                        .any(|name| name.eq_ignore_ascii_case("GNOME"))
                });
                let text = if gnome {
                    "Edit the shortcut in Settings → Apps → Relecture → Global Shortcuts."
                } else {
                    "Edit the shortcut in your desktop’s shortcut settings."
                };
                let dialog = adw::AlertDialog::new(Some("Keyboard shortcut"), Some(text));
                dialog.add_response("close", "Close");
                dialog.set_close_response("close");
                dialog.present(Some(&self.settings_window));
            }
            Message::DesktopPermission(permission) => self.set_desktop_permission(permission),
            #[cfg(target_os = "linux")]
            Message::NeedsDesktop(token) => {
                self.set_desktop_permission(desktop::Permission::Unavailable(
                    "Allow desktop access, then select the text again.".into(),
                ));
                self.show_settings(token);
            }
            Message::CaptureFailed { token, reason } => {
                self.show_settings(token);
                self.settings_toasts.add_toast(adw::Toast::new(&reason));
            }
            Message::Selection {
                text,
                token,
                can_paste,
                #[cfg(target_os = "windows")]
                editor_window,
            } => {
                #[cfg(target_os = "windows")]
                self.review_placement
                    .set(desktop::ReviewPlacement::new(Some(editor_window)));
                self.start_review(text, token, can_paste);
            }
            Message::PasteFailed { text, reason } => {
                WidgetExt::display(&self.window).clipboard().set_text(&text);
                self.set_review_error(Some(&format!(
                    "{reason} The correction was copied to the clipboard."
                )));
                self.present_review();
            }
            Message::Applied if !self.window.is_visible() => self.close_review(),
            Message::DownloadRequested => {
                self.show_settings(None);
                self.download_model();
            }
            Message::DownloadProgress(progress) => {
                self.set_model_status(ModelStatus::Downloading(progress))
            }
            Message::DownloadFinished(result) => match result {
                Ok(()) if model::locally_present() => {
                    self.set_model_status(ModelStatus::Available);
                    self.warm_model();
                }
                Ok(()) => self.set_model_status(ModelStatus::Error("The model files are missing.")),
                Err(error) => self.set_model_status(ModelStatus::Error(&error)),
            },
            Message::Corrected { id, result } if id == self.generation.get() => {
                self.finish_review(result)
            }
            _ => {}
        }
    }
}

pub(super) fn load_styles() {
    if let Some(display) = gdk::Display::default() {
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("../../assets/style.css"));
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
