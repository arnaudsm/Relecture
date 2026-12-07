import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const APP_ID = 'at.arnaud.Relecture';
const REVIEW_TITLE = 'Relecture';

export default class RelectureAlwaysOnTop extends Extension {
    enable() {
        this._pinned = new WeakSet();
        this._mapSignal = global.window_manager.connect('map', (_manager, actor) => {
            this._pinReview(actor.meta_window);
        });

        for (const actor of global.get_window_actors())
            this._pinReview(actor.meta_window);
    }

    disable() {
        global.window_manager.disconnect(this._mapSignal);

        for (const {meta_window: window} of global.get_window_actors()) {
            if (this._pinned.has(window) && window.is_above())
                window.unmake_above();
        }

        this._mapSignal = null;
        this._pinned = null;
    }

    _pinReview(window) {
        if (!window || window.get_title() !== REVIEW_TITLE || window.is_above())
            return;

        if (window.get_sandboxed_app_id() !== APP_ID &&
            window.get_gtk_application_id() !== APP_ID &&
            window.get_wm_class() !== APP_ID)
            return;

        window.make_above();
        this._pinned.add(window);
    }
}
