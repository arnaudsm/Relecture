use adw::prelude::*;
use gtk::glib;
use std::{
    cell::{Cell, RefCell},
    f64::consts::{FRAC_PI_2, TAU},
    rc::Rc,
};

pub(super) fn pad(widget: &impl IsA<gtk::Widget>, x: i32, y: i32) {
    widget.set_margin_start(x);
    widget.set_margin_end(x);
    widget.set_margin_top(y);
    widget.set_margin_bottom(y);
}

pub(super) fn pane(
    body: &impl IsA<gtk::Widget>,
    settings: &gtk::Button,
    apply: &gtk::Button,
) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("review-card");
    card.set_overflow(gtk::Overflow::Hidden);
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    pad(&footer, 12, 12);
    footer.set_margin_top(0);
    footer.set_halign(gtk::Align::End);
    footer.append(settings);
    footer.append(apply);
    card.append(body);
    card.append(&footer);
    card
}

pub(super) fn download_progress_ring(fraction: Rc<Cell<f64>>) -> gtk::DrawingArea {
    let ring = gtk::DrawingArea::builder()
        .content_width(28)
        .content_height(28)
        .can_target(false)
        .accessible_role(gtk::AccessibleRole::ProgressBar)
        .build();
    ring.add_css_class("model-download-progress");
    ring.update_property(&[
        gtk::accessible::Property::Label("Model download progress"),
        gtk::accessible::Property::ValueMin(0.0),
        gtk::accessible::Property::ValueMax(100.0),
    ]);
    ring.set_draw_func(move |widget, cr, width, height| {
        let x = f64::from(width) / 2.0;
        let y = f64::from(height) / 2.0;
        let radius = x.min(y) - 3.0;
        let color = widget.color();
        let (red, green, blue) = (
            color.red().into(),
            color.green().into(),
            color.blue().into(),
        );
        cr.set_line_width(3.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_source_rgba(red, green, blue, f64::from(color.alpha()) * 0.22);
        cr.arc(x, y, radius, 0.0, TAU);
        let _ = cr.stroke();
        if fraction.get() > 0.0 {
            cr.set_source_rgba(red, green, blue, color.alpha().into());
            cr.arc(x, y, radius, -FRAC_PI_2, TAU * fraction.get() - FRAC_PI_2);
            let _ = cr.stroke();
        }
    });
    ring
}

pub(super) fn suggestion_skeleton() -> gtk::DrawingArea {
    let skeleton = gtk::DrawingArea::builder()
        .can_target(false)
        .content_height(62)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    skeleton.add_css_class("suggestion-skeleton");
    let phase = Rc::new(Cell::new(None::<f64>));
    let tick = Rc::new(RefCell::new(None));
    skeleton.set_draw_func({
        let phase = phase.clone();
        move |widget, cr, width, _| {
            let width = (f64::from(width) - 38.0).max(0.0);
            let color = widget.color();
            let wave_width = (width * 0.18).clamp(34.0, 82.0);
            let highlight_alpha = if adw::StyleManager::default().is_dark() {
                0.28
            } else {
                0.52
            };
            cr.set_line_width(10.0);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            for (row, (y, fraction)) in [(17.0, 0.87), (33.0, 0.68), (49.0, 0.46)]
                .into_iter()
                .enumerate()
            {
                let bar_width = width * fraction;
                cr.move_to(19.0, y);
                cr.line_to(19.0 + bar_width, y);
                cr.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    color.alpha().into(),
                );
                if let Some(phase) = phase.get() {
                    let progress = (phase - row as f64 * 0.075).rem_euclid(1.0);
                    let left = 19.0 - wave_width + progress * (bar_width + 2.0 * wave_width);
                    let wave = gtk::cairo::LinearGradient::new(left, 0.0, left + wave_width, 0.0);
                    wave.set_extend(gtk::cairo::Extend::None);
                    wave.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.0);
                    wave.add_color_stop_rgba(0.25, 1.0, 1.0, 1.0, highlight_alpha * 0.3);
                    wave.add_color_stop_rgba(0.53, 1.0, 1.0, 1.0, highlight_alpha);
                    wave.add_color_stop_rgba(0.78, 1.0, 1.0, 1.0, highlight_alpha * 0.35);
                    wave.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
                    let _ = cr.stroke_preserve();
                    let _ = cr.set_source(wave);
                }
                let _ = cr.stroke();
            }
        }
    });
    skeleton.connect_map({
        let phase = phase.clone();
        let tick = tick.clone();
        move |widget| {
            let settings = WidgetExt::settings(widget);
            if !settings.is_gtk_enable_animations() {
                return;
            }
            let started = Cell::new(None);
            let phase = phase.clone();
            let active_tick = tick.clone();
            let callback = widget.add_tick_callback(move |widget, clock| {
                if !settings.is_gtk_enable_animations() {
                    phase.set(None);
                    widget.queue_draw();
                    let _ = active_tick.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                let now = clock.frame_time();
                let origin = started.get().unwrap_or(now);
                started.set(Some(origin));
                phase.set(Some(((now - origin) as f64 / 1_650_000.0).rem_euclid(1.0)));
                widget.queue_draw();
                glib::ControlFlow::Continue
            });
            *tick.borrow_mut() = Some(callback);
        }
    });
    skeleton.connect_unmap(move |_| {
        phase.set(None);
        if let Some(active) = tick.borrow_mut().take() {
            active.remove();
        }
    });
    skeleton
}

pub(super) fn action_button(icon_name: &str, title: &str, key: &str, tooltip: &str) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&gtk::Image::from_icon_name(icon_name));
    content.append(&gtk::Label::new(Some(title)));
    let keycap = gtk::Label::new(Some(key));
    keycap.add_css_class("keycap");
    content.append(&keycap);
    gtk::Button::builder()
        .child(&content)
        .tooltip_text(tooltip)
        .build()
}

pub(super) fn toolbar(title: &str) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    let header = adw::HeaderBar::builder()
        .decoration_layout(":close")
        .build();
    let title = adw::WindowTitle::new(title, "");
    header.set_show_title(false);
    title.set_margin_start(12);
    header.pack_start(&title);
    view.add_top_bar(&header);
    view
}

pub(super) fn settings_row(title: &str, subtitle: &str, button: &gtk::Button) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .build();
    button.set_valign(gtk::Align::Center);
    row.add_suffix(button);
    row.set_activatable_widget(Some(button));
    row
}
