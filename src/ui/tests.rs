use super::*;
use relecture::edits;
use std::time::Duration;

fn assert_no_change_apply_closes(ui: &Rc<Ui>, requests: &mut mpsc::Receiver<desktop::Action>) {
    let unchanged = "This text is already correct.";
    let clipboard = WidgetExt::display(&ui.window).clipboard();
    clipboard.set_text("Clipboard test marker");
    for can_paste in [true, false] {
        for keyboard in [false, true] {
            assert!(ui.prepare_review(unchanged, None, can_paste).is_some());
            ui.finish_review(Ok((
                Correction {
                    original: unchanged.into(),
                    corrected: unchanged.into(),
                    edits: vec![],
                },
                "CPU".into(),
            )));
            assert!(ui.apply.is_sensitive());
            assert!(ui.window.is_visible());
            if keyboard {
                assert_eq!(
                    ui.handle_review_key(gdk::Key::Return, gdk::ModifierType::empty()),
                    glib::Propagation::Stop
                );
            } else {
                ui.apply.emit_clicked();
            }
            assert!(!ui.window.is_visible());
            assert!(requests.try_recv().is_err());
        }
    }
    let contents = glib::MainContext::default()
        .block_on(clipboard.read_text_future())
        .unwrap();
    assert_eq!(contents.as_deref(), Some("Clipboard test marker"));
}

fn test_ui(
    config_dir: &std::path::Path,
) -> (
    Rc<Ui>,
    tokio::runtime::Runtime,
    mpsc::Receiver<desktop::Action>,
) {
    adw::init().unwrap();
    load_styles();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (actions, requests) = mpsc::channel(8);
    let (messages, _) = async_channel::unbounded();
    let app = adw::Application::builder()
        .application_id("at.arnaud.Relecture.Test")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gtk::gio::Cancellable>).unwrap();
    let ui = Ui::new(
        app.upcast(),
        Arc::new(Settings::load_from(config_dir.join("settings.json"))),
        runtime.handle().clone(),
        messages,
        actions,
    );
    (ui, runtime, requests)
}

#[test]
#[ignore = "requires a graphical display"]
fn popup_setup_follows_desktop_permission() {
    let config_dir = tempfile::tempdir().unwrap();
    let (ui, _runtime, _requests) = test_ui(config_dir.path());
    let popup_group = ui
        .popup_setup
        .ancestor(adw::PreferencesGroup::static_type())
        .and_downcast::<adw::PreferencesGroup>()
        .unwrap();
    assert_eq!(popup_group.title(), "Popup");
    let check = |title: &str, action: &str, enabled: bool, subtitle: &str| {
        assert_eq!(ui.popup_setup.title(), title);
        assert_eq!(ui.popup_action.label().as_deref(), Some(action));
        assert_eq!(ui.popup_action.is_sensitive(), enabled);
        assert_eq!(ui.popup_setup.subtitle().as_deref(), Some(subtitle));
    };

    #[cfg(target_os = "linux")]
    {
        check(
            "Permission",
            "Grant",
            true,
            "Allow desktop access to copy and replace selected text.",
        );
        ui.receive(Message::DesktopPermission(desktop::Permission::Waiting));
    }
    #[cfg(target_os = "windows")]
    check("Shortcut", "Configure", true, "Not configured");

    ui.receive(Message::Shortcut("Super+W".into()));
    #[cfg(target_os = "linux")]
    check(
        "Permission",
        "Grant",
        false,
        "Waiting for desktop permission…",
    );
    ui.receive(Message::DesktopPermission(desktop::Permission::Granted));
    check("Shortcut", "Configure", true, "Super+W");
    ui.receive(Message::Shortcut("Alt+W".into()));
    check("Shortcut", "Configure", true, "Alt+W");
    ui.receive(Message::DesktopPermission(
        desktop::Permission::Unavailable("Desktop access ended.".into()),
    ));
    check("Permission", "Grant", true, "Desktop access ended.");
    ui.receive(Message::DesktopPermission(desktop::Permission::Granted));
    check("Shortcut", "Configure", true, "Alt+W");
}

#[test]
#[ignore = "requires a graphical display"]
fn review_uses_inline_annotations_and_one_card() {
    let config_dir = tempfile::tempdir().unwrap();
    let (ui, _runtime, mut requests) = test_ui(config_dir.path());
    ui.set_model_status(ModelStatus::Ready);
    ui.download_model();
    assert_eq!(ui.settings_window.title().as_deref(), Some("Relecture"));
    assert_eq!(ui.model_status.title(), "Engine ready");
    assert_eq!(
        ui.model_status.subtitle().as_deref(),
        Some("Relecture-V1-2B")
    );
    assert!(ui.model_icon.has_css_class("engine-ready"));
    assert!(!ui.model_spinner.is_spinning());
    assert!(!ui.download.get_visible());
    assert!(!ui.download.is_sensitive());

    ui.set_model_status(ModelStatus::Pending);
    assert_eq!(ui.model_status.title(), "Downloading the base model…");
    assert!(ui.model_spinner.is_spinning());
    assert!(!ui.download.get_visible());
    assert!(ui.download.is_sensitive());
    ui.receive(Message::DownloadProgress(
        model::DownloadProgress::Receiving {
            bytes: 400_000_000,
            total: 1_000_000_000,
        },
    ));
    assert_eq!(ui.model_status.title(), "40% · 0.40 / 1.00 GB");
    assert_eq!(ui.model_download_fraction.get(), 0.4);
    assert_eq!(
        ui.model_indicator.visible_child().as_ref(),
        Some(ui.model_progress.upcast_ref())
    );
    assert!(!ui.model_spinner.is_spinning());
    assert!(!ui.download.is_sensitive());
    ui.receive(Message::DownloadProgress(
        model::DownloadProgress::Verifying,
    ));
    assert_eq!(ui.model_status.title(), "Verifying model files…");
    assert_eq!(ui.model_download_fraction.get(), 1.0);

    ui.receive(Message::DownloadFinished(Err("Connection lost.".into())));
    assert_eq!(ui.model_status.title(), "Connection lost.");
    assert_eq!(
        ui.model_status.subtitle().as_deref(),
        Some("Relecture-V1-2B")
    );
    assert!(!ui.model_spinner.is_spinning());
    assert!(ui.download.get_visible());
    assert_eq!(ui.download.label().as_deref(), Some("Retry"));
    assert!(ui.download.is_sensitive());

    let settle_layout = || {
        let frame = glib::MainLoop::new(None, false);
        let wait = frame.clone();
        let animation_ms = u64::from(ui.review_content.transition_duration());
        glib::timeout_add_local_once(Duration::from_millis(animation_ms + 65), move || {
            wait.quit()
        });
        frame.run();
    };
    let review = |original: &str, corrected: &str| {
        assert!(ui.prepare_review(original, None, true).is_some());
        assert_eq!(
            ui.review_content.visible_child_name().as_deref(),
            Some("loading")
        );
        assert!(!ui.annotation_layer.is_child_visible());
        assert!(!ui.apply.is_sensitive());
        ui.finish_review(Ok((
            Correction {
                original: original.into(),
                corrected: corrected.into(),
                edits: edits::find_edits(original, corrected, &[]),
            },
            "CPU".into(),
        )));
        settle_layout();
        assert_eq!(
            ui.review_content.visible_child_name().as_deref(),
            Some("text")
        );
        assert!(ui.annotation_layer.is_child_visible());
    };
    let current_text = || {
        let buffer = ui.source.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), true)
    };
    let click_chip = |index: usize, dismiss: bool| {
        let card = ui.annotations.borrow()[index].card.clone();
        let button = if dismiss {
            card.last_child()
        } else {
            card.first_child()
        };
        button
            .unwrap()
            .downcast::<gtk::Button>()
            .unwrap()
            .emit_clicked();
    };

    let original = "A mispelled wrd is still readable.";
    let corrected = "A misspelled word is still readable.";
    review(original, corrected);
    assert!(ui.source.is_ancestor(&ui.review_card));
    assert!(ui.apply.is_ancestor(&ui.review_card));
    assert!(ui.review_card.next_sibling().is_none());
    assert!(ui.apply.has_css_class("suggested-action"));
    let keycap = ui
        .apply
        .child()
        .unwrap()
        .last_child()
        .unwrap()
        .downcast::<gtk::Label>()
        .unwrap();
    assert_eq!(keycap.label(), "Enter");
    assert!(ui.apply.is_sensitive());
    assert!(!ui.suggestion_error.is_visible());
    assert_eq!(current_text(), original);
    {
        let annotations = ui.annotations.borrow();
        assert_eq!(annotations.len(), 2);
        let bounds = |index: usize| annotations[index].card.compute_bounds(&ui.source).unwrap();
        let first = bounds(0);
        let second = bounds(1);
        assert!(
            first.y()
                >= ui
                    .source
                    .iter_location(&ui.source.buffer().iter_at_offset(2))
                    .height() as f32
        );
        assert!(
            first.y() + first.height() <= second.y() || first.x() + first.width() <= second.x()
        );
    }
    assert!(ui.source.buffer().iter_at_offset(4).has_tag(&ui.error_tag));

    click_chip(0, true);
    assert_eq!(current_text(), original);
    assert!(!ui.source.buffer().iter_at_offset(4).has_tag(&ui.error_tag));
    assert_eq!(ui.annotations.borrow().len(), 1);
    let press = |key, modifiers| ui.handle_review_key(key, modifiers);
    let control = gdk::ModifierType::CONTROL_MASK;
    assert_eq!(press(gdk::Key::z, control), glib::Propagation::Stop);
    assert_eq!(ui.annotations.borrow().len(), 2);
    assert_eq!(press(gdk::Key::y, control), glib::Propagation::Stop);
    assert_eq!(ui.annotations.borrow().len(), 1);
    assert_eq!(
        press(gdk::Key::Return, gdk::ModifierType::empty()),
        glib::Propagation::Stop
    );
    let desktop::Action::Apply {
        original: selection,
        replacement,
    } = requests.try_recv().unwrap()
    else {
        panic!("expected corrections except the dismissed suggestion");
    };
    assert_eq!(selection, original);
    assert_eq!(replacement, "A mispelled word is still readable.");

    review(original, corrected);
    click_chip(0, false);
    assert_eq!(current_text(), "A misspelled wrd is still readable.");
    assert_eq!(ui.annotations.borrow().len(), 1);
    assert!(requests.try_recv().is_err());
    press(gdk::Key::z, control);
    assert_eq!(current_text(), original);
    press(gdk::Key::y, control);
    assert_eq!(current_text(), "A misspelled wrd is still readable.");
    assert_eq!(
        press(gdk::Key::Return, gdk::ModifierType::SHIFT_MASK),
        glib::Propagation::Stop
    );
    let desktop::Action::Apply { replacement, .. } = requests.try_recv().unwrap() else {
        panic!("expected the accepted correction");
    };
    assert_eq!(replacement, "A misspelled wrd is still readable.");

    review("I am am here.", "I am here.");
    let removal = ui.annotations.borrow()[0]
        .card
        .first_child()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    let label = removal.child().unwrap().downcast::<gtk::Label>().unwrap();
    assert_eq!(label.label(), "Remove");
    assert!(removal.has_css_class("annotation-remove"));
    removal.emit_clicked();
    assert_eq!(current_text(), "I am here.");
    press(gdk::Key::z, control);
    assert_eq!(current_text(), "I am am here.");

    review("Hi there", "Hi there!");
    assert_eq!(ui.annotations.borrow().len(), 1);
    click_chip(0, false);
    assert_eq!(current_text(), "Hi there!");

    review("Don’t stop noww.", "Don't stop now.");
    ui.apply.emit_clicked();
    let desktop::Action::Apply { replacement, .. } = requests.try_recv().unwrap() else {
        panic!("expected the apostrophe-preserving suggestion");
    };
    assert_eq!(replacement, "Don’t stop now.");

    let prefix = "\r\n\t\u{202f}";
    let suffix = " \t\r\n\r\n";
    let padded = format!("{prefix}Une phras.\nUne autre lign.{suffix}");
    let padded_corrected = format!("{prefix}Une phrase.\nUne autre ligne.{suffix}");
    review(&padded, &padded_corrected);
    assert_eq!(current_text(), "Une phras.\nUne autre lign.");
    assert!(ui.source.buffer().iter_at_offset(4).has_tag(&ui.error_tag));
    click_chip(0, false);
    assert_eq!(current_text(), "Une phrase.\nUne autre lign.");
    press(gdk::Key::z, control);
    assert_eq!(current_text(), padded.trim());
    press(gdk::Key::y, control);
    ui.apply(false);
    let desktop::Action::Apply {
        original,
        replacement,
    } = requests.try_recv().unwrap()
    else {
        panic!("expected the accepted correction with surrounding whitespace");
    };
    assert_eq!(original, padded);
    assert_eq!(
        replacement,
        format!("{prefix}Une phrase.\nUne autre lign.{suffix}")
    );
    review(&padded, &padded_corrected);
    ui.apply(true);
    let desktop::Action::Apply { replacement, .. } = requests.try_recv().unwrap() else {
        panic!("expected all corrections with surrounding whitespace");
    };
    assert_eq!(replacement, padded_corrected);

    review("Hi there.", "Hi there.");
    assert!(!ui.window.is_resizable());
    let short_height = ui.window.height();
    let (_, natural_height, _, _) = ui
        .review_card
        .measure(gtk::Orientation::Vertical, ui.review_card.width());
    assert_eq!(ui.review_card.height(), natural_height);
    let at_limit = "🦊".repeat(edits::MAX_REVIEW_CHARS);
    review(&at_limit, &at_limit);
    assert!(ui.window.height() > short_height);
    let (last_y, last_height) = ui.source.line_yrange(&ui.source.buffer().end_iter());
    assert!(ui.source.height() >= last_y + last_height + ui.source.bottom_margin());
    assert!(ui.annotations.borrow().is_empty());
    assert!(!ui.suggestion_error.is_visible());
    assert!(ui.apply.is_sensitive());

    ui.start_review(format!("{at_limit}🦊"), None, true);
    settle_layout();
    assert_eq!(
        ui.suggestion_error.label(),
        "Text should be under 500 characters"
    );
    assert!(ui.review_card.has_css_class("review-has-error"));
    assert_eq!(
        ui.review_content.visible_child_name().as_deref(),
        Some("text")
    );
    assert!(!ui.apply.is_sensitive());
    assert!(ui.annotations.borrow().is_empty());

    review("Hi there.", "Hi there.");
    assert_eq!(ui.window.height(), short_height);
    assert!(!ui.review_card.has_css_class("review-has-error"));
    assert_no_change_apply_closes(&ui, &mut requests);
}

#[test]
#[ignore = "requires a graphical display"]
fn vocabulary_is_shared_by_the_popup_settings_and_both_office_clients() {
    fn find_input(widget: gtk::Widget) -> Option<adw::EntryRow> {
        if let Some(row) = widget.downcast_ref::<adw::EntryRow>()
            && row.title() == "New word"
        {
            return Some(row.clone());
        }
        std::iter::successors(widget.first_child(), gtk::Widget::next_sibling).find_map(find_input)
    }

    adw::init().unwrap();
    load_styles();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (actions, _requests) = mpsc::channel(8);
    let (messages, incoming) = async_channel::unbounded();
    let app = adw::Application::builder()
        .application_id("at.arnaud.Relecture.Test")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gtk::gio::Cancellable>).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    let settings = Arc::new(Settings::load_from(path.clone()));
    let bridge = crate::editor_bridge::Bridge::bind(
        "127.0.0.1:0",
        Arc::new(Mutex::new(model::Engine::default())),
        settings.clone(),
        messages.clone(),
    )
    .unwrap();
    let ui = Ui::new(
        app.upcast(),
        settings.clone(),
        runtime.handle().clone(),
        messages,
        actions,
    );
    let http: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
    for (client, origin, word) in [
        ("libreoffice", None, "cloubard"),
        ("onlyoffice", Some("file://"), "drellin"),
    ] {
        let agent = if client == "libreoffice" {
            "RelectureLibreOffice/1.0"
        } else {
            "AscDesktopEditor/10.0"
        };
        let host = format!("http://{}/{client}/vocabulary", bridge.local_addr());
        let request = http
            .post(host)
            .header("Host", "127.0.0.1:39150")
            .header("User-Agent", agent);
        let request = if let Some(origin) = origin {
            request.header("Origin", origin)
        } else {
            request
        };
        let response = request
            .send_json(serde_json::json!({"word": word}))
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(matches!(
            incoming.try_recv(),
            Ok(Message::VocabularyChanged)
        ));
        assert!(
            Settings::load_from(path.clone())
                .current()
                .vocabulary
                .entries()
                .any(|entry| entry == word)
        );
    }

    let original = "A flooper ran.";
    let corrected = "A flower ran.";
    ui.prepare_review(original, None, false).unwrap();
    ui.finish_review(Ok((
        Correction {
            original: original.into(),
            corrected: corrected.into(),
            edits: edits::find_edits(original, corrected, &[]),
        },
        "Cache".into(),
    )));
    let card = ui.annotations.borrow()[0].card.clone();
    let menu = card
        .first_child()
        .unwrap()
        .next_sibling()
        .unwrap()
        .downcast::<gtk::MenuButton>()
        .unwrap();
    let learn = menu
        .popover()
        .unwrap()
        .child()
        .unwrap()
        .first_child()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    assert_eq!(learn.label().as_deref(), Some("Add to vocabulary"));
    learn.emit_clicked();
    assert!(ui.annotations.borrow().is_empty());
    assert!(
        Settings::load_from(path.clone())
            .current()
            .vocabulary
            .entries()
            .any(|entry| entry == "flooper")
    );
    ui.close_review();

    ui.show_settings(None);
    ui.show_vocabulary();
    let input = find_input(ui.settings_window.clone().upcast()).unwrap();
    input.set_text("étoilune");
    input.emit_by_name::<()>("entry-activated", &[]);
    let list = ui.vocabulary_list.upgrade().unwrap();
    let rows = std::iter::successors(list.row_at_index(0), |row| {
        row.next_sibling().and_downcast::<gtk::ListBoxRow>()
    });
    let row = rows
        .filter_map(|row| row.downcast::<adw::ActionRow>().ok())
        .find(|row| row.title() == "étoilune")
        .unwrap();
    fn find_button(widget: gtk::Widget) -> Option<gtk::Button> {
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            return Some(button.clone());
        }
        std::iter::successors(widget.first_child(), gtk::Widget::next_sibling).find_map(find_button)
    }
    find_button(row.upcast()).unwrap().emit_clicked();
    assert_eq!(
        Settings::load_from(path.clone())
            .current()
            .vocabulary
            .entries()
            .collect::<Vec<_>>(),
        ["cloubard", "drellin", "flooper"]
    );
}
