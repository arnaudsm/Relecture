use super::{Action, Permission};
use crate::Message;
use anyhow::{Context, Result, bail, ensure};
use ashpd::desktop::{
    PersistMode, Session,
    clipboard::{Clipboard, SetSelectionOptions},
    global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut as PortalShortcut},
    remote_desktop::{DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
};
use ashpd::{WindowIdentifier, WindowIdentifierType, zbus::fdo};
use async_channel::Sender;
use futures_util::{StreamExt, pin_mut};
use ksni::TrayMethods;
use relecture::{
    config::Settings,
    edits::{MAX_REVIEW_CHARS, MAX_SELECTION},
};
use std::{
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::unix::pipe,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

const CONFIGURE_SHORTCUTS_VERSION: u32 = 2;
pub const REVIEW_SELECTION_ARGUMENT: &str = "--review-selection";
pub const SHORTCUT_RELEASE_DELAY: Duration = Duration::from_millis(130);
const SHORTCUT: &str = "at.arnaud.Relecture.correct-selection";
const MIME: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const DESKTOP_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

fn window_identifier(handle: Option<String>) -> Option<WindowIdentifier> {
    handle
        .and_then(|handle| handle.parse::<WindowIdentifierType>().ok())
        .map(Into::into)
}

struct Tray(Sender<Message>);

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        relecture::config::ID.into()
    }
    fn title(&self) -> String {
        "Relecture".into()
    }
    fn icon_name(&self) -> String {
        relecture::config::ID.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: 24,
            height: 24,
            data: include_bytes!("../../assets/tray.argb").to_vec(),
        }]
    }

    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.0.try_send(Message::Settings);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};
        vec![
            StandardItem {
                label: "Settings".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.0.try_send(Message::Settings);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.0.try_send(Message::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

struct Shortcut {
    portal: GlobalShortcuts,
    session: Session<GlobalShortcuts>,
    listen: JoinHandle<()>,
}

enum ShortcutRequest<'a> {
    Restore,
    Configure(Option<&'a WindowIdentifier>),
}

fn shortcut_description(shortcuts: &[PortalShortcut]) -> Option<&str> {
    shortcuts
        .iter()
        .find(|shortcut| shortcut.id() == SHORTCUT)
        .map(|shortcut| shortcut.trigger_description())
        .map(|label| label.strip_prefix("Press ").unwrap_or(label))
        .filter(|label| !label.is_empty())
}

fn missing_shortcut_portal(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<ashpd::Error>() {
        Some(ashpd::Error::PortalNotFound(_)) => true,
        Some(ashpd::Error::Zbus(error) | ashpd::Error::Portal(ashpd::PortalError::ZBus(error))) => {
            matches!(
                fdo::Error::from(error.clone()),
                fdo::Error::UnknownInterface(_)
                    | fdo::Error::UnknownMethod(_)
                    | fdo::Error::ServiceUnknown(_)
                    | fdo::Error::NameHasNoOwner(_)
                    | fdo::Error::NotSupported(_)
            )
        }
        _ => false,
    }
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        self.listen.abort();
    }
}

impl Shortcut {
    async fn bind(
        queue: mpsc::Sender<Action>,
        ui: Sender<Message>,
        settings: &Settings,
        request: ShortcutRequest<'_>,
    ) -> Result<Option<Self>> {
        let portal = GlobalShortcuts::new().await?;
        let session = portal.create_session(Default::default()).await?;
        let configured = settings.current().shortcut_configured;
        let (parent, bind_timeout) = match request {
            ShortcutRequest::Restore => {
                if !configured {
                    // Some portals can list persisted bindings before they are active.
                    let listed = timeout(
                        Duration::from_secs(2),
                        portal.list_shortcuts(&session, Default::default()),
                    )
                    .await;
                    let saved = listed
                        .ok()
                        .and_then(Result::ok)
                        .and_then(|reply| reply.response().ok())
                        .is_some_and(|reply| shortcut_description(reply.shortcuts()).is_some());
                    if !saved {
                        let _ = session.close().await;
                        return Ok(None);
                    }
                }
                (None, Duration::from_secs(3))
            }
            ShortcutRequest::Configure(parent) => (parent, Duration::from_secs(120)),
        };
        let requested =
            NewShortcut::new(SHORTCUT, "Review selected text").preferred_trigger("LOGO+w");
        let binding = [requested];
        let result = timeout(
            bind_timeout,
            portal.bind_shortcuts(&session, &binding, parent, Default::default()),
        )
        .await;
        let reply = match result {
            Ok(result) => match result.and_then(|reply| reply.response()) {
                Ok(reply) => reply,
                Err(error) => {
                    let _ = session.close().await;
                    return Err(error.into());
                }
            },
            Err(_) => {
                let _ = session.close().await;
                bail!("The desktop is waiting for approval. Select Configure to try again.");
            }
        };
        let description = shortcut_description(reply.shortcuts());
        if configured != description.is_some()
            && let Err(error) = settings.change(|config| {
                config.shortcut_configured = description.is_some();
            })
        {
            eprintln!("Could not save shortcut status: {error}");
        }
        let Some(description) = description else {
            let _ = session.close().await;
            let _ = ui.send(Message::Shortcut("Not configured".into())).await;
            return Ok(None);
        };
        let _ = ui.send(Message::Shortcut(description.into())).await;
        let activated = portal.receive_activated().await?;
        let deactivated = portal.receive_deactivated().await?;
        let listen = tokio::spawn(async move {
            pin_mut!(activated, deactivated);
            while let Some(event) = activated.next().await {
                if event.shortcut_id() != SHORTCUT {
                    continue;
                }
                let token = event
                    .options()
                    .get("activation_token")
                    .and_then(|value| <&str>::try_from(value).ok())
                    .filter(|token| !token.is_empty())
                    .map(str::to_owned);
                let released = timeout(Duration::from_millis(450), async {
                    while let Some(event) = deactivated.next().await {
                        if event.shortcut_id() == SHORTCUT {
                            return event
                                .options()
                                .get("activation_token")
                                .and_then(|value| <&str>::try_from(value).ok())
                                .filter(|token| !token.is_empty())
                                .map(str::to_owned);
                        }
                    }
                    None
                })
                .await
                .ok()
                .flatten();
                // Give the user a moment to release Super before sending Control+C.
                sleep(SHORTCUT_RELEASE_DELAY).await;
                if queue
                    .send(Action::Capture(released.or(token)))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Some(Self {
            portal,
            session,
            listen,
        }))
    }

    async fn configure(&self, parent: Option<&WindowIdentifier>) -> Result<()> {
        self.portal
            .configure_shortcuts(&self.session, parent, Default::default())
            .await?;
        Ok(())
    }
}

struct Desktop {
    remote: RemoteDesktop,
    clipboard: Arc<Clipboard>,
    session: Arc<Session<RemoteDesktop>>,
    payload: Arc<RwLock<String>>,
    transfer: JoinHandle<()>,
    watch: JoinHandle<()>,
    idle_deadline: Instant,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.transfer.abort();
        self.watch.abort();
    }
}

impl Desktop {
    async fn open(settings: &Settings, parent: Option<&WindowIdentifier>) -> Result<Self> {
        let preferences = settings.current();
        let remote = RemoteDesktop::new().await?;
        let clipboard = Arc::new(Clipboard::new().await?);
        let session = remote.create_session(Default::default()).await?;
        let result = async {
            remote
                .select_devices(
                    &session,
                    SelectDevicesOptions::default()
                        .set_devices(Some(DeviceType::Keyboard.into()))
                        .set_persist_mode(PersistMode::ExplicitlyRevoked)
                        .set_restore_token(preferences.desktop_token.as_deref()),
                )
                .await?
                .response()?;
            clipboard.request(&session, Default::default()).await?;
            let reply = remote
                .start(&session, parent, Default::default())
                .await?
                .response()?;
            ensure!(
                reply.devices().contains(DeviceType::Keyboard) && reply.is_clipboard_enabled(),
                "Allow keyboard and clipboard access in the desktop dialog."
            );
            Ok::<_, anyhow::Error>(reply.restore_token().map(str::to_owned))
        }
        .await;
        let token = match result {
            Ok(token) => token,
            Err(error) => {
                let _ = session.close().await;
                return Err(error);
            }
        };
        if let Err(error) = settings.change(|config| config.desktop_token = token) {
            eprintln!("Could not save desktop permission: {error}");
        }

        let payload = Arc::new(RwLock::new(String::new()));
        let clipboard_worker = clipboard.clone();
        let data = payload.clone();
        let (subscribed, wait_subscription) = oneshot::channel();
        let transfer = tokio::spawn(async move {
            let mut transfer_stream = match clipboard_worker
                .receive_selection_transfer::<RemoteDesktop>()
                .await
            {
                Ok(stream) => {
                    let _ = subscribed.send(Ok(()));
                    Box::pin(stream)
                }
                Err(error) => {
                    let _ = subscribed.send(Err(error));
                    return;
                }
            };
            while let Some((session, mime, serial)) = transfer_stream.next().await {
                let text = data.read().unwrap().clone();
                let result = async {
                    ensure!(MIME.contains(&mime.as_str()), "Unexpected clipboard format");
                    let fd = clipboard_worker.selection_write(&session, serial).await?;
                    let mut file = pipe::Sender::from_owned_fd(fd.into())?;
                    timeout(Duration::from_secs(2), file.write_all(text.as_bytes())).await??;
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                let _ = clipboard_worker
                    .selection_write_done(&session, serial, result.is_ok())
                    .await;
            }
        });
        if let Err(error) = wait_subscription
            .await
            .context("Clipboard worker exited")
            .and_then(|result| result.context("Could not listen for clipboard transfers"))
        {
            let _ = session.close().await;
            return Err(error);
        }
        let session = Arc::new(session);
        let watch = tokio::spawn({
            let session = session.clone();
            async move {
                let Ok(events) = session.receive_closed().await else {
                    return std::future::pending().await;
                };
                pin_mut!(events);
                events.next().await;
            }
        });
        Ok(Self {
            remote,
            clipboard,
            session,
            payload,
            transfer,
            watch,
            idle_deadline: Instant::now() + DESKTOP_IDLE_TIMEOUT,
        })
    }

    async fn chord(&self, key: i32) -> Result<()> {
        const CTRL_L: i32 = 0xffe3;
        let notify = |symbol, state| {
            self.remote
                .notify_keyboard_keysym(&self.session, symbol, state, Default::default())
        };
        notify(CTRL_L, KeyState::Pressed).await?;
        let pressed = notify(key, KeyState::Pressed).await;
        let released = notify(key, KeyState::Released).await;
        let control = notify(CTRL_L, KeyState::Released).await;
        pressed?;
        released?;
        control?;
        Ok(())
    }

    async fn selection(&self) -> Result<String> {
        let changes = self
            .clipboard
            .receive_selection_owner_changed::<RemoteDesktop>()
            .await?;
        pin_mut!(changes);
        self.chord(i32::from(b'c'))
            .await
            .context("Desktop keyboard access is unavailable")?;
        timeout(Duration::from_millis(1100), async {
            while let Some((_, owner)) = changes.next().await {
                if owner.session_is_owner() == Some(true) {
                    continue;
                }
                let Some(mime) = MIME
                    .iter()
                    .copied()
                    .find(|mime| owner.mime_types().iter().any(|entry| entry == mime))
                else {
                    continue;
                };
                let fd = self.clipboard.selection_read(&self.session, mime).await?;
                let mut file =
                    pipe::Receiver::from_owned_fd(fd.into())?.take(MAX_SELECTION as u64 + 1);
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).await?;
                // A bounded prefix is enough for the review to reject very large selections.
                if bytes.len() > MAX_SELECTION
                    && let Err(error) = std::str::from_utf8(&bytes)
                    && error.error_len().is_none()
                {
                    bytes.truncate(error.valid_up_to());
                }
                let text = String::from_utf8(bytes).context("The selection is not UTF-8 text.")?;
                ensure!(
                    !text.trim().is_empty() || text.chars().nth(MAX_REVIEW_CHARS).is_some(),
                    "The selection is empty."
                );
                return Ok(text);
            }
            bail!("The desktop clipboard is unavailable.")
        })
        .await
        .context("No text was copied. Select text and try again.")?
    }

    async fn apply(&self, original: &str, replacement: &str) -> Result<()> {
        // The main window has just been hidden. Re-copy from the resumed editor before pasting.
        sleep(Duration::from_millis(225)).await;
        ensure!(
            self.selection().await? == original,
            "The active selection has changed."
        );
        *self.payload.write().unwrap() = replacement.to_owned();
        self.clipboard
            .set_selection(
                &self.session,
                SetSelectionOptions::default().set_mime_types(MIME),
            )
            .await?;
        self.chord(i32::from(b'v'))
            .await
            .context("Could not paste the corrected text")
    }
}

async fn shortcuts(
    ui: Sender<Message>,
    actions: mpsc::Sender<Action>,
    mut configure: mpsc::Receiver<Option<String>>,
    settings: Arc<Settings>,
) {
    let restored = Shortcut::bind(
        actions.clone(),
        ui.clone(),
        &settings,
        ShortcutRequest::Restore,
    )
    .await;
    if restored.as_ref().is_err_and(missing_shortcut_portal) {
        let _ = ui.send(Message::ManualShortcut { configure: false }).await;
    }
    let mut shortcut = restored.ok().flatten();
    while let Some(parent) = configure.recv().await {
        let parent = window_identifier(parent);
        if let Some(item) = &shortcut {
            let item: &Shortcut = item;
            if item.portal.version() < CONFIGURE_SHORTCUTS_VERSION {
                let _ = ui.send(Message::ShortcutSettings).await;
            } else if let Err(error) = item.configure(parent.as_ref()).await {
                let _ = ui
                    .send(Message::Shortcut(format!(
                        "Could not configure the shortcut. {error}"
                    )))
                    .await;
            }
        } else {
            match Shortcut::bind(
                actions.clone(),
                ui.clone(),
                &settings,
                ShortcutRequest::Configure(parent.as_ref()),
            )
            .await
            {
                Ok(item) => shortcut = item,
                Err(error) if missing_shortcut_portal(&error) => {
                    let _ = ui.send(Message::ManualShortcut { configure: true }).await;
                }
                Err(error) => {
                    let _ = ui
                        .send(Message::Shortcut(format!(
                            "Global shortcut unavailable. {error}"
                        )))
                        .await;
                }
            }
        }
    }
}

async fn desktop_for_action<'a>(
    desktop: &'a mut Option<Desktop>,
    settings: &Settings,
    ui: &Sender<Message>,
) -> Result<&'a mut Desktop> {
    if desktop.is_none() {
        ensure!(
            settings.current().desktop_token.is_some(),
            "Allow desktop access to continue."
        );
        *desktop = Some(Desktop::open(settings, None).await?);
        let _ = ui
            .send(Message::DesktopPermission(Permission::Granted))
            .await;
    }
    Ok(desktop.as_mut().unwrap())
}

pub async fn run(
    ui: Sender<Message>,
    actions: mpsc::Sender<Action>,
    mut requests: mpsc::Receiver<Action>,
    settings: Arc<Settings>,
) {
    tokio::spawn({
        let ui = ui.clone();
        async move {
            match Tray(ui.clone())
                .disable_dbus_name(true)
                .assume_sni_available(true)
                .spawn()
                .await
            {
                Ok(_handle) => std::future::pending::<()>().await,
                Err(error) => eprintln!("Tray icon: {error}"),
            }
        }
    });
    let (configure, configurations) = mpsc::channel(1);
    tokio::spawn(shortcuts(
        ui.clone(),
        actions,
        configurations,
        settings.clone(),
    ));
    let mut desktop: Option<Desktop> = None;
    loop {
        let next = if let Some(session) = &mut desktop {
            tokio::select! {
                biased;
                _ = &mut session.watch => {
                    desktop = None;
                    let _ = ui.send(Message::DesktopPermission(Permission::Unavailable(
                        "Desktop access ended. Allow access to continue.".into(),
                    ))).await;
                    continue;
                }
                _ = sleep_until(session.idle_deadline) => {
                    match timeout(Duration::from_secs(2), session.session.close()).await {
                        Ok(Ok(())) => {
                            desktop = None;
                            if settings.current().desktop_token.is_none() {
                                let _ = ui.send(Message::DesktopPermission(Permission::Unavailable(
                                    "Allow desktop access to continue.".into(),
                                ))).await;
                            }
                        }
                        result => {
                            eprintln!("Could not close the idle desktop session: {result:?}");
                            session.idle_deadline = Instant::now() + Duration::from_secs(1);
                        }
                    }
                    continue;
                }
                next = requests.recv() => next,
            }
        } else {
            requests.recv().await
        };
        let Some(action) = next else { break };
        match action {
            Action::Enable(parent) => {
                if desktop.is_some() {
                    let _ = ui
                        .send(Message::DesktopPermission(Permission::Granted))
                        .await;
                    continue;
                }
                let _ = ui
                    .send(Message::DesktopPermission(Permission::Waiting))
                    .await;
                let parent = window_identifier(parent);
                let permission = match Desktop::open(&settings, parent.as_ref()).await {
                    Ok(session) => {
                        desktop = Some(session);
                        Permission::Granted
                    }
                    Err(error) => {
                        Permission::Unavailable(format!("Desktop access unavailable. {error}"))
                    }
                };
                let _ = ui.send(Message::DesktopPermission(permission)).await;
            }
            Action::ConfigureShortcut(parent) => {
                let _ = configure.try_send(parent);
            }
            Action::Capture(token) => {
                let session = match desktop_for_action(&mut desktop, &settings, &ui).await {
                    Ok(session) => session,
                    Err(_) => {
                        let _ = ui.send(Message::NeedsDesktop(token)).await;
                        continue;
                    }
                };
                let result = session.selection().await;
                session.idle_deadline = Instant::now() + DESKTOP_IDLE_TIMEOUT;
                match result {
                    Ok(text) => {
                        let _ = ui
                            .send(Message::Selection {
                                text,
                                token,
                                can_paste: true,
                            })
                            .await;
                    }
                    Err(error) => {
                        let _ = ui
                            .send(Message::CaptureFailed {
                                token,
                                reason: error.to_string(),
                            })
                            .await;
                    }
                }
            }
            Action::Apply {
                original,
                replacement,
            } => {
                let result = match desktop_for_action(&mut desktop, &settings, &ui).await {
                    Ok(session) => {
                        let result = session.apply(&original, &replacement).await;
                        session.idle_deadline = Instant::now() + DESKTOP_IDLE_TIMEOUT;
                        result
                    }
                    Err(error) => Err(error),
                };
                let response = match result {
                    Ok(()) => Message::Applied,
                    Err(error) => Message::PasteFailed {
                        text: replacement,
                        reason: format!("{error:#}"),
                    },
                };
                let _ = ui.send(response).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_shortcut_is_for_missing_portals() {
        let absent = ashpd::Error::PortalNotFound(
            "org.freedesktop.portal.GlobalShortcuts".try_into().unwrap(),
        );
        assert!(missing_shortcut_portal(&absent.into()));
        let unknown = ashpd::PortalError::ZBus(
            fdo::Error::UnknownMethod("CreateSession is unavailable".into()).into(),
        );
        assert!(missing_shortcut_portal(
            &ashpd::Error::Portal(unknown).into()
        ));
        let denied = ashpd::PortalError::NotAllowed("The user denied the request".into());
        assert!(!missing_shortcut_portal(
            &ashpd::Error::Portal(denied).into()
        ));
    }
}
