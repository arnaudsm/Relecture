use super::{Ui, history::EditAction};
use adw::prelude::*;
use gtk::{gdk, graphene, pango};
use relecture::vocabulary::words_for_edit;
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

const GAP: i32 = 5;

pub(super) struct Annotation {
    offset: i32,
    pub(super) card: gtk::Box,
    label: gtk::Label,
    position: Cell<(i32, i32, i32, i32)>,
}

struct Placement<'a> {
    annotation: &'a Annotation,
    x: i32,
    bottom: i32,
    width: i32,
    height: i32,
}

impl Ui {
    pub(super) fn clear_annotations(&self) {
        for annotation in self.annotations.take() {
            self.annotation_layer.remove_overlay(&annotation.card);
        }
        let buffer = self.source.buffer();
        let (start, end) = buffer.bounds();
        buffer.remove_tag(&self.error_tag, &start, &end);
        buffer.remove_tag(&self.annotation_gap, &start, &end);
        self.annotation_width.set(0);
        self.source.queue_draw();
    }

    pub(super) fn update_annotations(self: &Rc<Self>) {
        self.clear_annotations();
        let review = self.review.borrow();
        let Some(review) = review.as_ref() else {
            return;
        };
        let buffer = self.source.buffer();
        let draft = &review.draft;
        // The text buffer omits the surrounding whitespace, while edits use the full draft.
        let visible = draft.text.trim_start();
        let visible_start = draft.text.len() - visible.len();
        let visible_end = visible_start + visible.trim_end().len();
        let hidden_chars = draft.character_offset(visible_start);
        let display_offset = |byte: usize| {
            draft.character_offset(byte.clamp(visible_start, visible_end)) - hidden_chars
        };
        let mut annotations = self.annotations.borrow_mut();
        let mut previous_paragraph = None;

        for (index, edit) in review.correction.edits.iter().enumerate() {
            if review.accepted[index] || review.dismissed[index] || review.blocked[index] {
                continue;
            }
            let mut range = draft.underline_range(index);
            let passage = &draft.text[range.clone()];
            let trimmed = passage.trim();
            if !trimmed.is_empty() {
                range.start += passage.len() - passage.trim_start().len();
                range.end = range.start + trimmed.len();
            }
            let offset = display_offset(range.start);
            let start = buffer.iter_at_offset(offset);
            let end = buffer.iter_at_offset(display_offset(range.end));
            buffer.apply_tag(&self.error_tag, &start, &end);

            if previous_paragraph != Some(start.line()) {
                let mut paragraph = start;
                paragraph.set_line_offset(0);
                let mut next = paragraph;
                next.forward_line();
                buffer.apply_tag(&self.annotation_gap, &paragraph, &next);
                previous_paragraph = Some(start.line());
            }

            let words: Vec<_> = words_for_edit(&review.correction.original, edit).collect();
            let annotation = self.annotation(index, offset, &edit.replacement, &words);
            self.annotation_layer.add_overlay(&annotation.card);
            self.annotation_layer
                .set_measure_overlay(&annotation.card, false);
            self.annotation_layer
                .set_clip_overlay(&annotation.card, true);
            annotations.push(annotation);
        }
    }

    fn annotation(
        self: &Rc<Self>,
        index: usize,
        offset: i32,
        replacement: &str,
        words: &[&str],
    ) -> Annotation {
        let removing = replacement.trim().is_empty();
        let label = gtk::Label::builder()
            .label(if removing { "Remove" } else { replacement })
            .ellipsize(pango::EllipsizeMode::End)
            .single_line_mode(true)
            .max_width_chars(28)
            .build();
        let accept = gtk::Button::builder()
            .child(&label)
            .tooltip_text(if removing {
                "Remove this text"
            } else {
                replacement
            })
            .css_classes(if removing {
                ["annotation-remove"]
            } else {
                ["annotation-accept"]
            })
            .build();
        let dismiss = gtk::Button::builder()
            .label("×")
            .tooltip_text("Dismiss suggestion")
            .css_classes(["annotation-dismiss"])
            .build();
        dismiss.update_property(&[gtk::accessible::Property::Label("Dismiss suggestion")]);
        for (button, action) in [
            (&accept, EditAction::Accept(index)),
            (&dismiss, EditAction::Dismiss(index)),
        ] {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.record_edit(action);
                }
            });
        }
        let card = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        card.add_css_class("inline-annotation");
        card.append(&accept);
        if !words.is_empty() {
            let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let popover = gtk::Popover::builder().child(&menu).build();
            for word in words {
                let label = if words.len() == 1 {
                    "Add to vocabulary".into()
                } else {
                    format!("Add “{word}” to vocabulary")
                };
                let add = gtk::Button::with_label(&label);
                add.add_css_class("flat");
                let weak = Rc::downgrade(self);
                let popover = popover.downgrade();
                let word = word.to_string();
                add.connect_clicked(move |_| {
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                    if let Some(ui) = weak.upgrade() {
                        ui.learn_review_word(&word);
                    }
                });
                menu.append(&add);
            }
            let add = gtk::MenuButton::builder()
                .icon_name("list-add-symbolic")
                .tooltip_text("Add to vocabulary")
                .popover(&popover)
                .build();
            add.update_property(&[gtk::accessible::Property::Label("Add to vocabulary")]);
            card.append(&add);
        }
        card.append(&dismiss);
        let (_, width, _, _) = card.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = card.measure(gtk::Orientation::Vertical, width);
        Annotation {
            offset,
            card,
            label,
            position: Cell::new((0, -10000, width, height)),
        }
    }

    pub(super) fn annotation_rect(
        &self,
        layer: &gtk::Overlay,
        child: &gtk::Widget,
    ) -> Option<gdk::Rectangle> {
        let annotations = self.annotations.borrow();
        let annotation = annotations
            .iter()
            .find(|annotation| annotation.card.upcast_ref::<gtk::Widget>() == child)?;
        let (x, y, width, height) = annotation.position.get();
        let (x, y) = self
            .source
            .buffer_to_window_coords(gtk::TextWindowType::Widget, x, y);
        let point = self
            .source
            .compute_point(layer, &graphene::Point::new(x as f32, y as f32))?;
        Some(gdk::Rectangle::new(
            point.x() as i32,
            point.y() as i32,
            width,
            height,
        ))
    }

    pub(super) fn layout_annotations(&self) {
        let width = self.source.width();
        let annotations = self.annotations.borrow();
        if width <= 0 || self.annotation_width.get() == width || annotations.is_empty() {
            return;
        }

        let buffer = self.source.buffer();
        let left = self.source.left_margin();
        let right = (width - self.source.right_margin()).max(left + 1);
        let mut lines: BTreeMap<i32, Vec<Placement<'_>>> = BTreeMap::new();
        for annotation in annotations.iter() {
            let iter = buffer.iter_at_offset(annotation.offset);
            let rect = self.source.iter_location(&iter);
            let mut first = iter;
            if !self.source.starts_display_line(&first) {
                self.source.backward_display_line_start(&mut first);
            }
            annotation
                .label
                .set_max_width_chars(((right - left - 36) / 10).clamp(4, 28));
            let (_, width, _, _) = annotation.card.measure(gtk::Orientation::Horizontal, -1);
            let (_, height, _, _) = annotation.card.measure(gtk::Orientation::Vertical, width);
            lines.entry(first.offset()).or_default().push(Placement {
                annotation,
                x: rect.x().min(rect.x() + rect.width()),
                bottom: rect.y() + rect.height(),
                width,
                height,
            });
        }
        let mut needed = 0;
        for items in lines.values_mut() {
            items.sort_by_key(|item| item.x);
            let y = items
                .iter()
                .map(|item| item.bottom)
                .max()
                .unwrap_or_default()
                + GAP;
            let row_height = items
                .iter()
                .map(|item| item.height)
                .max()
                .unwrap_or_default()
                + GAP;
            let mut rows = Vec::<i32>::new();
            for item in items {
                let x = item.x.clamp(left, (right - item.width).max(left));
                let row = rows
                    .iter()
                    .position(|end| x.max(*end + GAP) + item.width <= right);
                let (row, x) = match row {
                    Some(row) => {
                        let x = x.max(rows[row] + GAP);
                        rows[row] = x + item.width;
                        (row, x)
                    }
                    None => {
                        rows.push(x + item.width);
                        (rows.len() - 1, x)
                    }
                };
                item.annotation.position.set((
                    x,
                    y + row as i32 * row_height,
                    item.width,
                    item.height,
                ));
            }
            needed = needed.max(rows.len() as i32 * row_height + GAP);
        }

        self.annotation_layer.queue_allocate();
        // Text tags reserve space between wrapped lines and below affected paragraphs.
        // Layout again after changing the gap so later overlays use the new line positions.
        if self.annotation_gap.pixels_below_lines() != needed {
            self.annotation_gap.set_pixels_below_lines(needed);
            self.annotation_gap.set_pixels_inside_wrap(needed);
            return;
        }
        self.annotation_width.set(width);
    }
}
