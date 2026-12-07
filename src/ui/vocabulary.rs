use super::{Ui, widgets::toolbar};
use adw::prelude::*;
use std::rc::Rc;

impl Ui {
    pub(super) fn show_vocabulary(self: &Rc<Self>) {
        let input = adw::EntryRow::builder().title("New word").build();
        let add = gtk::Button::builder()
            .label("Add")
            .valign(gtk::Align::Center)
            .sensitive(false)
            .build();
        add.add_css_class("suggested-action");
        input.add_suffix(&add);
        let add_group = adw::PreferencesGroup::new();
        add_group.add(&input);

        let empty = gtk::Label::builder()
            .label("No words added")
            .margin_top(18)
            .margin_bottom(18)
            .build();
        empty.add_css_class("dim-label");
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .build();
        list.add_css_class("boxed-list");
        list.set_placeholder(Some(&empty));
        self.vocabulary_list.set(Some(&list));
        self.populate_vocabulary(&list);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(16)
            .margin_end(16)
            .build();
        content.append(&add_group);
        content.append(&list);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&scroller));
        let view = toolbar("Vocabulary");
        view.set_content(Some(&toasts));

        let button = add.downgrade();
        input.connect_changed(move |input| {
            if let Some(button) = button.upgrade() {
                button.set_sensitive(!input.text().trim().is_empty());
            }
        });
        let button = add.downgrade();
        input.connect_entry_activated(move |_| {
            if let Some(button) = button.upgrade().filter(|button| button.is_sensitive()) {
                button.emit_clicked();
            }
        });
        let weak = Rc::downgrade(self);
        let input = input.downgrade();
        let toasts = toasts.downgrade();
        add.connect_clicked(move |_| {
            let (Some(ui), Some(input)) = (weak.upgrade(), input.upgrade()) else {
                return;
            };
            match ui.correction_cache.learn_word(&ui.settings, &input.text()) {
                Ok(_) => {
                    input.set_text("");
                    ui.vocabulary_changed();
                }
                Err(error) => {
                    if let Some(toasts) = toasts.upgrade() {
                        toasts.add_toast(adw::Toast::new(&error.to_string()));
                    }
                }
            }
        });
        adw::Dialog::builder()
            .title("Vocabulary")
            .child(&view)
            .content_width(460)
            .content_height(420)
            .build()
            .present(Some(&self.settings_window));
    }

    fn populate_vocabulary(self: &Rc<Self>, list: &gtk::ListBox) {
        while let Some(row) = list.row_at_index(0) {
            list.remove(&row);
        }
        for word in self.settings.current().vocabulary.entries() {
            let row = adw::ActionRow::builder()
                .title(word)
                .use_markup(false)
                .build();
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .valign(gtk::Align::Center)
                .tooltip_text(format!("Remove {word}"))
                .build();
            remove.add_css_class("flat");
            remove.update_property(&[gtk::accessible::Property::Label(&format!("Remove {word}"))]);
            let weak = Rc::downgrade(self);
            let weak_list = list.downgrade();
            let word = word.to_owned();
            remove.connect_clicked(move |_| {
                let Some(ui) = weak.upgrade() else { return };
                if let Err(error) = ui.settings.remove_vocabulary_word(&word) {
                    if let Some(toasts) = weak_list.upgrade().and_then(|list| {
                        list.ancestor(adw::ToastOverlay::static_type())
                            .and_downcast::<adw::ToastOverlay>()
                    }) {
                        toasts.add_toast(adw::Toast::new(&error.to_string()));
                    }
                } else {
                    ui.vocabulary_changed();
                }
            });
            row.add_suffix(&remove);
            list.append(&row);
        }
    }

    pub(super) fn vocabulary_changed(self: &Rc<Self>) {
        if let Some(list) = self.vocabulary_list.upgrade() {
            self.populate_vocabulary(&list);
        }
        self.refresh_review_vocabulary();
    }

    pub(super) fn learn_review_word(self: &Rc<Self>, word: &str) {
        match self.correction_cache.learn_word(&self.settings, word) {
            Ok(_) => {
                self.vocabulary_changed();
                self.source.grab_focus();
            }
            Err(error) => gtk::AlertDialog::builder()
                .message("Could not save the word")
                .detail(error.to_string())
                .modal(true)
                .build()
                .show(Some(&self.window)),
        }
    }
}
