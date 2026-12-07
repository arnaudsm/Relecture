use crate::Message;
use anyhow::{Result, anyhow};
use relecture::{
    config::Settings,
    edits::{Correction, MAX_REVIEW_CHARS},
    model::{self, CorrectionCache, Engine},
    vocabulary::{InvalidWord, words_for_edit},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    io::Read,
    net::ToSocketAddrs,
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const ADDRESS: &str = "127.0.0.1:39150";
const LIBREOFFICE_STATUS_PATH: &str = "/libreoffice/status";
const LIBREOFFICE_REVIEW_PATH: &str = "/libreoffice/review";
const LIBREOFFICE_VOCABULARY_PATH: &str = "/libreoffice/vocabulary";
const LIBREOFFICE_AGENT: &str = "RelectureLibreOffice/1.0";
const ORIGIN: &str = "file://";
const WORKERS: usize = 2;
const MAX_JSON: usize = 8192;
const STATUS_PATH: &str = "/onlyoffice/status";
const REVIEW_PATH: &str = "/onlyoffice/review";
const DOWNLOAD_PATH: &str = "/onlyoffice/download";
const VOCABULARY_PATH: &str = "/onlyoffice/vocabulary";

pub(crate) struct Bridge {
    listener: Arc<Server>,
    stopping: Arc<AtomicBool>,
}

impl Bridge {
    pub(crate) fn start(
        engine: Arc<Mutex<Engine>>,
        settings: Arc<Settings>,
        messages: async_channel::Sender<Message>,
    ) -> Result<Self> {
        Self::bind(ADDRESS, engine, settings, messages)
    }

    pub(crate) fn bind(
        address: impl ToSocketAddrs,
        engine: Arc<Mutex<Engine>>,
        settings: Arc<Settings>,
        messages: async_channel::Sender<Message>,
    ) -> Result<Self> {
        let listener = Arc::new(Server::http(address).map_err(|error| anyhow!("{error}"))?);
        let stopping = Arc::new(AtomicBool::new(false));
        let correction_cache = engine.lock().unwrap().correction_cache();
        let service = Arc::new(Service {
            engine,
            correction_cache,
            settings,
            messages,
        });
        let bridge = Self { listener, stopping };
        for _ in 0..WORKERS {
            let listener = bridge.listener.clone();
            let stopping = bridge.stopping.clone();
            let service = service.clone();
            thread::Builder::new()
                .name("editor-bridge".into())
                .spawn(move || {
                    while !stopping.load(Ordering::Acquire) {
                        let Ok(request) = listener.recv() else { break };
                        if !stopping.load(Ordering::Acquire) {
                            service.handle(request);
                        }
                    }
                })?;
        }
        Ok(bridge)
    }

    #[cfg(test)]
    pub(crate) fn local_addr(&self) -> std::net::SocketAddr {
        self.listener.server_addr().to_ip().unwrap()
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        for _ in 0..WORKERS {
            self.listener.unblock();
        }
    }
}

struct Service {
    engine: Arc<Mutex<Engine>>,
    correction_cache: CorrectionCache,
    settings: Arc<Settings>,
    messages: async_channel::Sender<Message>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VocabularyWord {
    word: String,
}

impl Service {
    fn handle(&self, mut request: Request) {
        let host = header(&request, "Host");
        let origin = header(&request, "Origin");
        let agent = header(&request, "User-Agent");
        let onlyoffice = allowed_onlyoffice(host, origin, agent);
        let (code, body) = if onlyoffice {
            self.dispatch_onlyoffice(&mut request)
        } else if allowed_libreoffice(host, origin, agent) {
            match (request.method(), request.url()) {
                (&Method::Get, LIBREOFFICE_STATUS_PATH) => self.status(),
                (&Method::Post, LIBREOFFICE_REVIEW_PATH) if is_json(&request) => {
                    self.review(&mut request)
                }
                (&Method::Post, LIBREOFFICE_VOCABULARY_PATH) if is_json(&request) => {
                    self.add_vocabulary_word(&mut request)
                }
                _ => error(
                    403,
                    "This integration is available to the installed editor add-ons.",
                ),
            }
        } else {
            error(
                403,
                "This integration is available to the installed editor add-ons.",
            )
        };
        let bytes = if code == 204 {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let mut response = Response::from_data(bytes).with_status_code(StatusCode(code));
        for (name, value) in [
            ("Content-Type", "application/json"),
            ("Cache-Control", "no-store"),
            ("X-Content-Type-Options", "nosniff"),
        ] {
            response.add_header(make_header(name, value));
        }
        if onlyoffice {
            for (name, value) in [
                ("Access-Control-Allow-Origin", ORIGIN),
                ("Access-Control-Allow-Methods", "GET, POST, OPTIONS"),
                ("Access-Control-Allow-Headers", "Content-Type"),
                ("Access-Control-Allow-Private-Network", "true"),
                ("Vary", "Origin, User-Agent"),
            ] {
                response.add_header(make_header(name, value));
            }
        }
        let _ = request.respond(response);
    }

    fn dispatch_onlyoffice(&self, request: &mut Request) -> (u16, Value) {
        match (request.method(), request.url()) {
            (&Method::Options, STATUS_PATH | REVIEW_PATH | DOWNLOAD_PATH | VOCABULARY_PATH) => {
                (204, Value::Null)
            }
            (&Method::Get, STATUS_PATH) => self.status(),
            (&Method::Post, DOWNLOAD_PATH) if is_json(request) => {
                if model::locally_present() {
                    return (200, json!({"modelReady": true}));
                }
                if self.messages.try_send(Message::DownloadRequested).is_err() {
                    return error(503, "Relecture is busy. Try again shortly.");
                }
                (202, json!({"modelReady": false}))
            }
            (&Method::Post, REVIEW_PATH) if is_json(request) => self.review(request),
            (&Method::Post, VOCABULARY_PATH) if is_json(request) => {
                self.add_vocabulary_word(request)
            }
            (&Method::Post, REVIEW_PATH | DOWNLOAD_PATH | VOCABULARY_PATH) => {
                error(415, "Expected an application/json request.")
            }
            _ => error(404, "Unknown endpoint."),
        }
    }

    fn status(&self) -> (u16, Value) {
        (
            200,
            json!({
                "modelReady": model::locally_present(),
                "vocabularyRevision": self.settings.vocabulary_revision(),
            }),
        )
    }

    fn add_vocabulary_word(&self, request: &mut Request) -> (u16, Value) {
        let input: VocabularyWord = match read_payload(request.as_reader(), "vocabulary") {
            Ok(input) => input,
            Err(response) => return response,
        };
        if let Err(problem) = self
            .correction_cache
            .learn_word(&self.settings, &input.word)
        {
            let code = if problem.downcast_ref::<InvalidWord>().is_some() {
                422
            } else {
                500
            };
            return error(code, &problem.to_string());
        }
        let _ = self.messages.try_send(Message::VocabularyChanged);
        (
            200,
            json!({"vocabularyRevision": self.settings.vocabulary_revision()}),
        )
    }

    fn review(&self, request: &mut Request) -> (u16, Value) {
        let input: Review = match read_payload(request.as_reader(), "review") {
            Ok(input) => input,
            Err(response) => return response,
        };
        if input.text.trim().is_empty()
            || input.text.chars().count() > MAX_REVIEW_CHARS
            || input.text.contains(['\n', '\r', '\0'])
        {
            return error(422, "Choose one paragraph of up to 500 characters.");
        }
        if !model::locally_present() {
            return error(412, model::MODEL_MISSING);
        }
        let mut engine = match self.engine.try_lock() {
            Ok(engine) => engine,
            Err(TryLockError::WouldBlock) => {
                return error(409, "Relecture is checking another passage.");
            }
            Err(TryLockError::Poisoned(_)) => {
                return error(503, "Restart the Relecture desktop app.");
            }
        };
        match engine.correct(input.text, &self.settings.current()) {
            Ok((result, _)) => {
                let vocabulary = self.settings.current().vocabulary;
                let protected = vocabulary.filter(result);
                (200, corrections_json(protected, &vocabulary.revision()))
            }
            Err(problem) => error(502, &problem.to_string()),
        }
    }
}

// Chromium sends the literal file origin for an installed ONLYOFFICE plugin.
// A null origin can also belong to a sandboxed page loaded from the internet.
fn allowed_onlyoffice(host: Option<&str>, origin: Option<&str>, agent: Option<&str>) -> bool {
    host == Some(ADDRESS)
        && origin == Some(ORIGIN)
        && agent.is_some_and(|agent| {
            agent
                .split_ascii_whitespace()
                .any(|product| product.starts_with("AscDesktopEditor/"))
        })
}

fn allowed_libreoffice(host: Option<&str>, origin: Option<&str>, agent: Option<&str>) -> bool {
    host == Some(ADDRESS) && origin.is_none() && agent == Some(LIBREOFFICE_AGENT)
}

fn corrections_json(result: Correction, vocabulary_revision: &str) -> Value {
    let utf16 = |end| result.original[..end].encode_utf16().count();
    let edits: Vec<_> = result
        .edits
        .into_iter()
        .map(|edit| {
            let words: Vec<_> = words_for_edit(&result.original, &edit).collect();
            json!({
                "start": utf16(edit.range.start),
                "end": utf16(edit.range.end),
                "replacement": edit.replacement,
                "vocabularyWords": words
            })
        })
        .collect();
    json!({"edits": edits, "vocabularyRevision": vocabulary_revision})
}

fn read_payload<T: DeserializeOwned>(reader: impl Read, name: &str) -> Result<T, (u16, Value)> {
    let mut bytes = Vec::new();
    if reader
        .take(MAX_JSON as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Err(error(400, &format!("Could not read the {name} request.")));
    }
    if bytes.len() > MAX_JSON {
        return Err(error(413, &format!("The {name} request is too large.")));
    }
    serde_json::from_slice(&bytes).map_err(|_| error(400, &format!("Invalid {name} request.")))
}

fn is_json(request: &Request) -> bool {
    header(request, "Content-Type").is_some_and(|value| {
        let media_type = value
            .split_once(';')
            .map_or(value, |(media_type, _)| media_type);
        media_type.trim().eq_ignore_ascii_case("application/json")
    })
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|item| item.field.equiv(name))
        .map(|item| item.value.as_str())
}

fn make_header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid HTTP header")
}

fn error(status: u16, message: &str) -> (u16, Value) {
    (status, json!({"error": message}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_the_desktop_file_origin_without_a_pairing_code() {
        let agent = Some("Mozilla/5.0 AscDesktopEditor/10.0.0.169 Safari/537.36");
        assert!(allowed_onlyoffice(Some(ADDRESS), Some(ORIGIN), agent));
        assert!(!allowed_onlyoffice(Some(ADDRESS), Some("null"), agent));
        assert!(!allowed_onlyoffice(
            Some(ADDRESS),
            Some("https://example.com"),
            agent
        ));
        assert!(!allowed_onlyoffice(Some(ADDRESS), None, agent));
        assert!(!allowed_onlyoffice(
            Some("example.com"),
            Some(ORIGIN),
            agent
        ));
        assert!(!allowed_onlyoffice(
            Some(ADDRESS),
            Some(ORIGIN),
            Some("Chrome/109.0.0.0")
        ));
    }

    #[test]
    fn checks_json_limits_before_parsing() {
        let body = r#"{"text":"Étoilune"}"#.as_bytes();
        let mut exact = body.to_vec();
        exact.resize(MAX_JSON, b' ');
        assert_eq!(
            read_payload::<Review>(exact.as_slice(), "review")
                .unwrap()
                .text,
            "Étoilune"
        );
        exact.push(b' ');
        assert_eq!(
            read_payload::<Review>(exact.as_slice(), "review")
                .err()
                .unwrap()
                .0,
            413
        );
        assert_eq!(
            read_payload::<Review>(br#"{"text":null}"#.as_slice(), "review")
                .err()
                .unwrap()
                .0,
            400
        );
    }

    #[test]
    fn accepts_the_native_libreoffice_client_without_browser_origins() {
        let agent = Some(LIBREOFFICE_AGENT);
        assert!(allowed_libreoffice(Some(ADDRESS), None, agent));
        assert!(!allowed_libreoffice(Some(ADDRESS), Some("null"), agent));
        assert!(!allowed_libreoffice(Some(ADDRESS), Some(ORIGIN), agent));
        assert!(!allowed_libreoffice(Some("example.com"), None, agent));
        assert!(!allowed_libreoffice(Some(ADDRESS), None, Some("Firefox")));
    }
}
