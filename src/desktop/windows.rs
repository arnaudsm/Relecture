use super::{Action, Permission};
use crate::Message;
use anyhow::{Context, Result, ensure};
use async_channel::Sender;
use enigo::{Direction, Enigo, Key, Keyboard};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gtk::{gdk, glib, prelude::*};
use relecture::{config::Settings, edits::MAX_SELECTION};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem},
};

pub const DEFAULT_SHORTCUT: &str = "Ctrl+Alt+W";

use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow},
};

type Editor = HWND;

fn foreground() -> Option<Editor> {
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    if !window.is_null() {
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
    }
    (pid != 0 && pid != std::process::id()).then_some(window)
}

fn focus(editor: Editor) {
    unsafe { SetForegroundWindow(editor) };
}

struct Tray {
    _icon: TrayIcon,
    settings: MenuItem,
    quit: MenuItem,
}

impl Tray {
    fn new() -> Result<Self> {
        let pixels = include_bytes!("../../assets/tray.argb")
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[1], pixel[2], pixel[3], pixel[0]])
            .collect();
        let menu = Menu::new();
        let settings = MenuItem::new("Settings", true, None);
        let quit = MenuItem::new("Quit", true, None);
        menu.append_items(&[&settings, &quit])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("Relecture")
            .with_icon(Icon::from_rgba(pixels, 24, 24)?)
            .with_menu(Box::new(menu))
            .build()?;
        Ok(Self {
            _icon: icon,
            settings,
            quit,
        })
    }

    fn handle_menu_events(&self, ui: &Sender<Message>) {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let message = if event.id == *self.settings.id() {
                Message::Settings
            } else if event.id == *self.quit.id() {
                Message::Quit
            } else {
                continue;
            };
            let _ = ui.try_send(message);
        }
    }
}

fn rebind(manager: &GlobalHotKeyManager, previous: Option<HotKey>, next: HotKey) -> Result<()> {
    if previous != Some(next) {
        manager
            .register(next)
            .context("Could not register the shortcut")?;
        if let Some(previous) = previous {
            if let Err(error) = manager.unregister(previous) {
                let _ = manager.unregister(next);
                return Err(error).context("Could not release the previous shortcut");
            }
        }
    }
    Ok(())
}

fn chord(key: Key) -> Result<()> {
    let mut input = Enigo::new(&enigo::Settings {
        open_prompt_to_get_permissions: false,
        ..Default::default()
    })
    .map_err(|error| anyhow::anyhow!("Can't access desktop keyboard input: {error}"))?;
    input.key(Key::Control, Direction::Press)?;
    let typed = input.key(key, Direction::Click);
    let released = input.key(Key::Control, Direction::Release);
    typed?;
    released?;
    Ok(())
}

async fn selection(clipboard: &gdk::Clipboard, editor: Editor) -> Result<String> {
    ensure!(
        foreground() == Some(editor),
        "The editor no longer has focus."
    );
    let (changed, changes) = async_channel::bounded(1);
    let signal = clipboard.connect_changed(move |_| {
        let _ = changed.try_send(());
    });
    let copied = async {
        chord(Key::Unicode('c'))?;
        let text = glib::future_with_timeout(Duration::from_millis(900), async {
            let _ = changes.recv().await;
            clipboard.read_text_future().await
        })
        .await
        .context("Select text in an app that allows copying")??;
        let text = text.context("The selection is empty")?;
        ensure!(!text.trim().is_empty(), "The selection is empty.");
        ensure!(
            text.len() <= MAX_SELECTION,
            "The selection exceeds the 16 KB limit."
        );
        ensure!(
            foreground() == Some(editor),
            "The editor no longer has focus."
        );
        Ok(text.to_string())
    }
    .await;
    clipboard.disconnect(signal);
    copied
}

async fn paste(
    clipboard: &gdk::Clipboard,
    editor: Editor,
    original: &str,
    replacement: &str,
) -> Result<()> {
    focus(editor);
    glib::timeout_future(Duration::from_millis(225)).await;
    ensure!(
        selection(clipboard, editor).await? == original,
        "The active selection has changed."
    );
    clipboard.set_text(replacement);
    chord(Key::Unicode('v'))
}

pub async fn run(
    ui: Sender<Message>,
    actions: mpsc::Sender<Action>,
    mut requests: mpsc::Receiver<Action>,
    settings: Arc<Settings>,
) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let clipboard = display.clipboard();
    let manager = GlobalHotKeyManager::new();
    let tray = Tray::new()
        .inspect_err(|error| eprintln!("Tray icon: {error}"))
        .ok();
    let mut hotkey = None;
    let mut editor = None;
    let _ = ui.try_send(Message::DesktopPermission(Permission::Granted));
    if let Some(saved) = settings.current().shortcut {
        hotkey = set_shortcut(&ui, &manager, None, &saved).ok();
    }
    loop {
        let action = futures_util::future::select(
            Box::pin(requests.recv()),
            glib::timeout_future(Duration::from_millis(35)),
        )
        .await;
        let action = match action {
            futures_util::future::Either::Left((Some(action), _)) => action,
            futures_util::future::Either::Left((None, _)) => break,
            futures_util::future::Either::Right(_) => {
                if let Some(tray) = &tray {
                    tray.handle_menu_events(&ui);
                }
                while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                    if event.state == HotKeyState::Released
                        && hotkey.is_some_and(|key| key.id() == event.id())
                    {
                        let _ = actions.try_send(Action::Capture(None));
                    }
                }
                continue;
            }
        };
        let message = match action {
            Action::Enable => Message::DesktopPermission(Permission::Granted),
            Action::SetShortcut(label) => {
                if let Ok(key) = set_shortcut(&ui, &manager, hotkey, &label) {
                    hotkey = Some(key);
                    if let Err(error) = settings.change(|config| config.shortcut = Some(label)) {
                        let _ = ui.try_send(Message::Shortcut(format!(
                            "Could not save the shortcut. {error}"
                        )));
                    }
                }
                continue;
            }
            Action::Capture(token) => {
                editor = None;
                if let Some(target) = foreground() {
                    glib::timeout_future(Duration::from_millis(100)).await;
                    match selection(&clipboard, target).await {
                        Ok(text) => {
                            editor = Some(target);
                            Message::Selection {
                                text,
                                token,
                                can_paste: true,
                                editor_window: target as usize,
                            }
                        }
                        Err(error) => Message::CaptureFailed {
                            token,
                            reason: error.to_string(),
                        },
                    }
                } else {
                    continue;
                }
            }
            Action::Apply {
                original,
                replacement,
            } => {
                let result = match editor.take() {
                    Some(editor) => paste(&clipboard, editor, &original, &replacement).await,
                    None => Err(anyhow::anyhow!("The editor is no longer available.")),
                };
                match result {
                    Ok(()) => Message::Applied,
                    Err(error) => Message::PasteFailed {
                        text: replacement,
                        reason: error.to_string(),
                    },
                }
            }
        };
        let _ = ui.try_send(message);
    }
}

fn set_shortcut(
    ui: &Sender<Message>,
    manager: &global_hotkey::Result<GlobalHotKeyManager>,
    previous: Option<HotKey>,
    label: &str,
) -> Result<HotKey> {
    let result = (|| {
        let manager = manager
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let key = label
            .parse::<HotKey>()
            .context("Enter a shortcut such as Ctrl+Alt+W")?;
        ensure!(
            !key.mods.is_empty(),
            "Include Ctrl, Alt, Shift or Super in the shortcut."
        );
        rebind(manager, previous, key)?;
        Ok(key)
    })();
    let status = match &result {
        Ok(_) => label.into(),
        Err(error) => format!("{error:#}."),
    };
    let _ = ui.try_send(Message::Shortcut(status));
    result
}
