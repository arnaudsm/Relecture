use super::history::EditAction;
use super::{EditHistory, Review, Ui};
use crate::{Message, desktop};
use adw::prelude::*;
use gtk::{gdk, glib};
use relecture::edits::{self, Correction, Draft};
use std::rc::Rc;

impl Ui {
    pub(super) fn start_review(&self, text: String, token: Option<String>, can_paste: bool) {
        let Some(id) = self.prepare_review(&text, token, can_paste) else {
            return;
        };
        let messages = self.messages.clone();
        let settings = self.settings.current();
        let engine = self.engine.clone();
        self.executor.spawn_blocking(move || {
            let result = engine
                .lock()
                .unwrap()
                .correct(text, &settings)
                .map_err(|error| format!("{error:#}"));
            let _ = messages.send_blocking(Message::Corrected { id, result });
        });
    }

    pub(super) fn prepare_review(
        &self,
        text: &str,
        token: Option<String>,
        can_paste: bool,
    ) -> Option<u64> {
        self.clear_annotations();
        self.can_paste.set(can_paste);
        let id = self.generation.get() + 1;
        self.generation.set(id);
        self.review.borrow_mut().take();
        let overflow = text.char_indices().nth(edits::MAX_REVIEW_CHARS);
        let preview_end = overflow.map_or(text.len(), |(at, _)| at);
        self.source.buffer().set_text(text[..preview_end].trim());
        self.apply.set_sensitive(false);
        let error = overflow.map(|_| {
            format!(
                "Text should be under {} characters",
                edits::MAX_REVIEW_CHARS
            )
        });
        self.set_review_error(error.as_deref());
        self.set_suggestion_loading(overflow.is_none());
        self.present_review(token.as_deref());
        if overflow.is_none() {
            self.review_content.grab_focus();
        } else {
            self.source.grab_focus();
        }
        overflow.is_none().then_some(id)
    }

    pub(super) fn present_review(&self, activation_token: Option<&str>) {
        if !self.window.is_visible() {
            self.review_had_focus.set(false);
        }
        #[cfg(target_os = "windows")]
        if self.review_placement.get().is_none() {
            self.review_placement
                .set(desktop::ReviewPlacement::new(None));
        }
        if let Some(token) = activation_token.filter(|token| !token.is_empty()) {
            self.window.set_startup_id(token);
            #[cfg(target_os = "linux")]
            if WidgetExt::display(&self.window).backend() == gdk::Backend::Wayland {
                // GTK uses the shortcut's token when it maps the window.
                self.window.set_visible(true);
                return;
            }
        }
        self.window.present();
        #[cfg(target_os = "windows")]
        {
            if let Some(placement) = self.review_placement.get() {
                placement.place(&self.window);
            }
            desktop::activate_review(&self.window);
        }
    }

    pub(super) fn finish_review(self: &Rc<Self>, result: Result<(Correction, String), String>) {
        let restore_text_focus = self.review_content.is_focus();
        self.set_suggestion_loading(false);
        if restore_text_focus {
            self.source.grab_focus();
        }
        match result {
            Ok((correction, _)) => {
                let correction = correction.prepare_for_review();
                self.set_review_error(None);
                let accepted = vec![false; correction.edits.len()];
                let dismissed = accepted.clone();
                let blocked = self
                    .settings
                    .current()
                    .vocabulary
                    .blocked_edits(&correction);
                let draft = Draft::new(&correction.original, &correction.edits, &accepted);
                *self.review.borrow_mut() = Some(Review {
                    correction,
                    accepted,
                    dismissed,
                    blocked,
                    draft,
                    history: EditHistory::default(),
                    can_paste: self.can_paste.get(),
                });
                self.apply.set_sensitive(true);
                self.update_annotations();
            }
            Err(error) => {
                self.set_review_error(Some(&error));
            }
        }
    }

    pub(super) fn set_suggestion_loading(&self, loading: bool) {
        self.review_content.set_focusable(loading);
        if loading {
            self.review_content
                .set_visible_child_full("loading", gtk::StackTransitionType::None);
        } else {
            self.review_content
                .set_visible_child_full("text", gtk::StackTransitionType::Crossfade);
        }
        self.review_content
            .update_state(&[gtk::accessible::State::Busy(loading)]);
    }

    pub(super) fn set_review_error(&self, message: Option<&str>) {
        self.suggestion_error.set_text(message.unwrap_or_default());
        self.suggestion_error.set_visible(message.is_some());
        if message.is_some() {
            self.review_card.add_css_class("review-has-error");
        } else {
            self.review_card.remove_css_class("review-has-error");
        }
    }

    pub(super) fn review_keys(self: &Rc<Self>) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            weak.upgrade().map_or(glib::Propagation::Proceed, |ui| {
                ui.handle_review_key(key, mods)
            })
        });
        keys
    }

    pub(super) fn handle_review_key(
        self: &Rc<Self>,
        key: gdk::Key,
        mods: gdk::ModifierType,
    ) -> glib::Propagation {
        use gdk::Key;
        use glib::Propagation::{Proceed, Stop};

        let control = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        let other_modifier = mods.intersects(
            gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK
                | gdk::ModifierType::META_MASK
                | gdk::ModifierType::HYPER_MASK,
        );
        if control && !other_modifier {
            match key {
                Key::z | Key::Z => {
                    self.move_history(shift);
                    return Stop;
                }
                Key::y | Key::Y if !shift => {
                    self.move_history(true);
                    return Stop;
                }
                _ => {}
            }
        }
        let enter = matches!(key, Key::Return | Key::KP_Enter | Key::ISO_Enter);
        let plain_enter = !control && !shift && !other_modifier;
        if enter && !other_modifier && !(control && shift) {
            if plain_enter
                && gtk::prelude::GtkWindowExt::focus(&self.window)
                    .is_some_and(|widget| widget.is::<gtk::Button>())
            {
                return Proceed;
            }
            self.apply(!shift);
            return Stop;
        }
        if key == Key::Escape {
            self.close_review();
            return Stop;
        }
        Proceed
    }

    pub(super) fn record_edit(self: &Rc<Self>, action: EditAction) {
        {
            let mut review = self.review.borrow_mut();
            let Some(review) = review.as_mut() else {
                return;
            };
            let index = match action {
                EditAction::Accept(index) | EditAction::Dismiss(index) => index,
            };
            if index >= review.accepted.len() || review.accepted[index] || review.dismissed[index] {
                return;
            }
            review.history.record(action);
        }
        self.toggle_edit(action);
    }

    fn move_history(self: &Rc<Self>, redo: bool) {
        let action = self
            .review
            .borrow_mut()
            .as_mut()
            .and_then(|review| review.history.step(redo));
        if let Some(action) = action {
            self.toggle_edit(action);
        }
    }

    pub(super) fn refresh_review_vocabulary(self: &Rc<Self>) {
        {
            let mut review = self.review.borrow_mut();
            let Some(review) = review.as_mut() else {
                return;
            };
            let blocked = self
                .settings
                .current()
                .vocabulary
                .blocked_edits(&review.correction);
            if blocked == review.blocked {
                return;
            }
            review.blocked = blocked;
            review.refresh_draft();
            self.source.buffer().set_text(review.draft.text.trim());
        }
        self.update_annotations();
    }

    fn toggle_edit(self: &Rc<Self>, action: EditAction) {
        {
            let mut review = self.review.borrow_mut();
            let Some(review) = review.as_mut() else {
                return;
            };
            match action {
                EditAction::Dismiss(index) => review.dismissed[index] = !review.dismissed[index],
                EditAction::Accept(index) => {
                    review.accepted[index] = !review.accepted[index];
                    review.refresh_draft();
                    self.source.buffer().set_text(review.draft.text.trim());
                }
            }
        }
        self.source.grab_focus();
        self.update_annotations();
    }

    pub(super) fn apply(&self, full: bool) {
        if !self.apply.is_sensitive() {
            return;
        }
        let replacement = {
            let review = self.review.borrow();
            let Some(review) = review.as_ref() else {
                return;
            };
            let correction = &review.correction;
            let blocked = self.settings.current().vocabulary.blocked_edits(correction);
            let include = review.included(full, &blocked);
            if !full && !include.is_empty() && !include.contains(&true) {
                return;
            }
            let corrected = Draft::new(&correction.original, &correction.edits, &include).text;
            (corrected != correction.original)
                .then(|| (correction.original.clone(), corrected, review.can_paste))
        };
        let Some((original, corrected, can_paste)) = replacement else {
            self.close_review();
            return;
        };
        if can_paste {
            self.window.set_visible(false);
            if self
                .actions
                .try_send(desktop::Action::Apply {
                    original,
                    replacement: corrected,
                })
                .is_err()
            {
                self.set_review_error(Some("The desktop is busy. Try again in a moment."));
                self.present_review(None);
            }
        } else {
            WidgetExt::display(&self.window)
                .clipboard()
                .set_text(&corrected);
            self.close_review();
        }
    }

    pub(super) fn close_review(&self) {
        self.generation.set(self.generation.get() + 1);
        self.clear_annotations();
        self.review.borrow_mut().take();
        self.source.buffer().set_text("");
        self.set_suggestion_loading(false);
        self.set_review_error(None);
        self.window.set_visible(false);
    }
}
