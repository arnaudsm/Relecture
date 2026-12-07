use adw::prelude::*;
use gtk::{cairo, glib, graphene};

pub(super) const ERROR_TAG: &str = "proofreading-error";

pub(super) fn text_view() -> gtk::TextView {
    let widget = glib::Object::builder::<ReviewText>()
        .property("editable", false)
        .property("wrap-mode", gtk::WrapMode::WordChar)
        .property("left-margin", 14)
        // Keep the text clear of the close button in the top-right corner.
        .property("right-margin", 48)
        .property("top-margin", 12)
        .property("bottom-margin", 12)
        .build();
    widget.add_css_class("review-text");
    widget.upcast()
}

glib::wrapper! {
    pub struct ReviewText(ObjectSubclass<imp::ReviewText>)
        @extends gtk::TextView, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

mod imp {
    use super::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct ReviewText;

    #[glib::object_subclass]
    impl ObjectSubclass for ReviewText {
        const NAME: &'static str = "RelectureReviewText";
        type Type = super::ReviewText;
        type ParentType = gtk::TextView;
    }

    impl ObjectImpl for ReviewText {}
    impl WidgetImpl for ReviewText {}

    impl TextViewImpl for ReviewText {
        fn snapshot_layer(&self, layer: gtk::TextViewLayer, snapshot: gtk::Snapshot) {
            self.parent_snapshot_layer(layer, snapshot.clone());
            if layer == gtk::TextViewLayer::AboveText {
                draw_underlines(self.obj().upcast_ref(), &snapshot);
            }
        }
    }
}

fn draw_underlines(view: &gtk::TextView, snapshot: &gtk::Snapshot) {
    let Some(tag) = view.buffer().tag_table().lookup(ERROR_TAG) else {
        return;
    };
    let visible = view.visible_rect();
    let (mut iter, _) = view.line_at_y(visible.y());
    let bottom = visible.y() + visible.height();
    let (mut end, _) = view.line_at_y(bottom);
    end.forward_line();

    let mut spans = Vec::new();
    while iter < end {
        if !iter.has_tag(&tag) && (!iter.forward_to_tag_toggle(Some(&tag)) || iter >= end) {
            break;
        }
        let rect = view.iter_location(&iter);
        if rect.y() >= bottom {
            break;
        }
        let y = rect.y() + rect.height();
        if y >= visible.y() && rect.width() != 0 {
            let other_edge = rect.x() + rect.width();
            spans.push((y, rect.x().min(other_edge), rect.x().max(other_edge)));
        }
        iter.forward_char();
    }
    if spans.is_empty() {
        return;
    }

    spans.sort_unstable();
    let cr = snapshot.append_cairo(&graphene::Rect::new(
        visible.x() as f32,
        visible.y() as f32,
        visible.width() as f32,
        visible.height() as f32,
    ));
    let blue = if adw::StyleManager::default().is_dark() {
        (0x62, 0xa9, 0xff)
    } else {
        (0x18, 0x69, 0xc4)
    };
    cr.set_source_rgb(
        blue.0 as f64 / 255.0,
        blue.1 as f64 / 255.0,
        blue.2 as f64 / 255.0,
    );
    cr.set_line_width(1.6);
    cr.set_line_cap(cairo::LineCap::Round);

    // Sort by visual position so wrapped lines and bidirectional runs stay separate.
    let mut spans = spans.into_iter().peekable();
    while let Some((y, left, mut right)) = spans.next() {
        while let Some(&(next_y, next_left, next_right)) = spans.peek() {
            if next_y != y || next_left > right {
                break;
            }
            right = right.max(next_right);
            spans.next();
        }
        cr.move_to(f64::from(left), f64::from(y));
        cr.line_to(f64::from(right), f64::from(y));
    }
    let _ = cr.stroke();
}
