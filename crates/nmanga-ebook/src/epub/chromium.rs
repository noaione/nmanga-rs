//! A Chromium browser that the user has, driven through its DevTools protocol.
//!
//! `chromey_cdp` only has the types of the protocol. The connection is a plain blocking one: one
//! page, one command at a time, and what the page asks for is answered while a command waits.

use std::env::{self, consts::EXE_SUFFIX};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Program, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use chromey_cdp::cdp::browser_protocol::{fetch, inspector, network, target};
use chromey_types::{
    Binary, CallId, CdpJsonEventMessage, Command, Message as Answer, MethodCall, Response,
};
use tempfile::TempDir;
use tungstenite::client::client_with_config;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error, Message, WebSocket};

/// How long the browser has to start on a cold launch (Windows CI can be slow when tests run in parallel).
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the browser has to do one command.
pub const TIMEOUT: Duration = Duration::from_secs(20);

/// The programs to look for on the `PATH`.
const NAMES: [&str; 18] = [
    "google-chrome-stable",
    "google-chrome-beta",
    "google-chrome-dev",
    "google-chrome-unstable",
    "chromium",
    "chromium-browser",
    "microsoft-edge-stable",
    "microsoft-edge-beta",
    "microsoft-edge-dev",
    "chrome",
    "chrome-browser",
    "msedge",
    "microsoft-edge",
    "vivaldi-stable",
    "vivaldi",
    "vivaldi-snapshot",
    "helium",
    "helium-browser",
];

const ARGUMENTS: [&str; 24] = [
    "--headless",
    "--disable-gpu",
    // Chromium picks a free port and says which.
    "--remote-debugging-port=0",
    // Nothing listens there, for what is not asked through the page.
    "--proxy-server=127.0.0.1:1",
    "--proxy-bypass-list=<-loopback>",
    "--host-resolver-rules=MAP * ~NOTFOUND",
    "--blink-settings=scriptEnabled=false",
    "--hide-scrollbars",
    "--force-color-profile=srgb",
    // A browser that does nothing on its own, and does not touch the passwords of the user.
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-breakpad",
    "--disable-component-extensions-with-background-pages",
    "--disable-default-apps",
    "--disable-dev-shm-usage",
    "--disable-extensions",
    "--disable-renderer-backgrounding",
    "--disable-sync",
    "--metrics-recording-only",
    "--no-default-browser-check",
    "--no-first-run",
    "--password-store=basic",
    "--use-mock-keychain",
];

/// The browser of the user: what `CHROME` says, or the first one that is installed.
pub fn find() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CHROME").filter(|path| !path.is_empty()) {
        return Some(path.into());
    }
    let folders = env::var_os("PATH").unwrap_or_default();
    // A relative one depends on where nmanga runs, which can be a folder that was downloaded.
    let folders: Vec<_> = env::split_paths(&folders)
        .filter(|folder| folder.is_absolute())
        .collect();
    NAMES
        .iter()
        .flat_map(|name| {
            let name = format!("{name}{}", env::consts::EXE_SUFFIX);
            folders.iter().map(move |folder| folder.join(&name))
        })
        .chain(installed())
        .find(|path| path.is_file())
}

/// What Google calls the program that is only for other programs.
pub const HEADLESS_SHELL: &str = "chrome-headless-shell";

/// `159.0.8154.112` as numbers. `None` for anything else, as it is the name of a folder.
pub fn version_numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

/// The newest browser in `folder`, where `nmanga` puts one that it downloads: a folder for each version.
// shortcut: it is used until someone deletes it, look for a newer one when it draws something wrong. It
// runs no scripts and cannot reach the network.
pub fn downloaded(folder: &Path) -> Option<PathBuf> {
    let versions = fs::read_dir(folder).ok()?.filter_map(|entry| {
        let path = entry.ok()?.path();
        Some((
            version_numbers(path.file_name()?.to_str()?)?,
            program_in(&path)?,
        ))
    });
    versions.max().map(|(_, program)| program)
}

/// The archive has everything in a folder with the name of the platform.
pub fn program_in(version: &Path) -> Option<PathBuf> {
    let mut inside = fs::read_dir(version).ok()?.filter_map(Result::ok);
    inside.find_map(|entry| {
        let program = entry.path().join(format!("{HEADLESS_SHELL}{EXE_SUFFIX}"));
        program.is_file().then_some(program)
    })
}

/// Where browsers are that are not on the `PATH`.
fn installed() -> Vec<PathBuf> {
    if cfg!(windows) {
        let programs = [
            r"Google\Chrome\Application\chrome.exe",
            r"Chromium\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
            r"Vivaldi\Application\vivaldi.exe",
            r"imput\Helium\Application\chrome.exe",
        ];
        let folders: Vec<_> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .collect();
        programs
            .iter()
            .flat_map(|program| folders.iter().map(move |folder| folder.join(program)))
            .collect()
    } else if cfg!(target_os = "macos") {
        [
            "Google Chrome",
            "Google Chrome Beta",
            "Google Chrome Dev",
            "Google Chrome Canary",
            "Chromium",
            "Microsoft Edge",
            "Microsoft Edge Beta",
            "Microsoft Edge Dev",
            "Microsoft Edge Canary",
            "Vivaldi",
            "Vivaldi Snapshot",
            "Helium",
        ]
        .iter()
        .map(|name| format!("/Applications/{name}.app/Contents/MacOS/{name}").into())
        .collect()
    } else {
        Vec::new()
    }
}

/// The running program and its profile, which is never the one of the user. Both are gone when this
/// is dropped.
struct Process {
    child: Child,
    profile: TempDir,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Helpers of the browser can still write into it for a moment after it is closed.
        for _ in 0..50 {
            match fs::remove_dir_all(self.profile.path()) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
    }
}

/// Gives the type and the data for an address, or `None` to refuse it.
type Files = dyn Fn(&str) -> Option<(&'static str, Vec<u8>)>;

/// A headless browser with one empty page, which gets every file from `files` and none from
/// anywhere else.
pub struct Browser {
    socket: WebSocket<TcpStream>,
    /// The page that commands are for, once there is one.
    session: Option<String>,
    calls: usize,
    files: Box<Files>,
    _process: Process,
}

impl Browser {
    pub fn launch(program: &Path, files: Box<Files>) -> Result<Self, String> {
        let profile = TempDir::with_prefix("nmanga-chromium-").map_err(say)?;
        let mut child = Program::new(program)
            .args(ARGUMENTS)
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(say)?;
        let stderr = child.stderr.take();
        let process = Process { child, profile };

        let (sender, address) = mpsc::channel();
        // Reads until the browser is closed, which would wait for a reader if the pipe were full.
        thread::spawn(move || {
            let mut last = String::new();
            let lines = stderr
                .into_iter()
                .flat_map(|e| BufReader::new(e).split(b'\n'));
            for line in lines.map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim().to_owned();
                if let Some((_, address)) = line.split_once("listening on ws://") {
                    let _ = sender.send(Ok(address.to_owned()));
                } else if !line.is_empty() {
                    last = line;
                }
            }
            let _ = sender.send(Err(last));
        });
        let address = match address.recv_timeout(START_TIMEOUT) {
            Ok(Ok(address)) => address,
            Ok(Err(last)) => return Err(format!("it stopped. {last}").trim_end().to_owned()),
            Err(_) => return Err("it takes too long to start".into()),
        };

        let host = address.split('/').next().unwrap_or_default();
        let stream = TcpStream::connect(host).map_err(say)?;
        stream.set_nodelay(true).map_err(say)?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(say)?;
        stream.set_write_timeout(Some(TIMEOUT)).map_err(say)?;
        // A screenshot is one message, and larger than what is allowed by default.
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let url = format!("ws://{address}");
        let (socket, _) = client_with_config(url, stream, Some(config)).map_err(say)?;

        let mut browser = Self {
            socket,
            session: None,
            calls: 0,
            files,
            _process: process,
        };
        let mut page = target::CreateTargetParams::new("about:blank");
        // Vivaldi never shows a tab that its own interface did not open, and would draw nothing. Not
        // for the others: Chrome on Linux and Windows stopped answering on the CI with a hidden one.
        let name = program.file_name().unwrap_or_default().to_string_lossy();
        page.hidden = Some(name.to_lowercase().contains("vivaldi"));
        let page = browser.call(page)?;
        let mut attach = target::AttachToTargetParams::new(page.target_id);
        attach.flatten = Some(true);
        browser.session = Some(browser.call(attach)?.session_id.into());
        browser.call(fetch::EnableParams::default())?;
        Ok(browser)
    }

    /// Does `command` and waits for its answer.
    pub fn call<C: Command>(&mut self, command: C) -> Result<C::Response, String> {
        let id = self.send(&command)?;
        let end = Instant::now() + TIMEOUT;
        loop {
            let answer = self.read(end)?;
            let answer = answer.ok_or_else(|| {
                let name = command.identifier();
                format!("the browser takes too long to answer to {name}")
            })?;
            match answer {
                Answer::Response(Response {
                    id: of,
                    result,
                    error,
                }) if of == id => {
                    return match error {
                        Some(error) => Err(error.message),
                        None => C::response_from_value(result.unwrap_or_default()).map_err(say),
                    };
                }
                // Of a file that was sent, and nobody waits for it.
                Answer::Response(_) => {}
                Answer::Event(event) => self.handle(&event)?,
            }
        }
    }

    fn send<C: Command>(&mut self, command: &C) -> Result<CallId, String> {
        self.calls += 1;
        let id = CallId::new(self.calls);
        let call = MethodCall {
            id,
            method: command.identifier(),
            session_id: self.session.clone(),
            params: serde_json::to_value(command).map_err(say)?,
        };
        let call = serde_json::to_string(&call).map_err(say)?;
        self.socket.send(Message::text(call)).map_err(say)?;
        Ok(id)
    }

    /// The next message, or `None` if there is none until `end`.
    fn read(&mut self, end: Instant) -> Result<Option<Answer>, String> {
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let stream = self.socket.get_ref();
            stream.set_read_timeout(Some(left)).map_err(say)?;
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(&text).map(Some).map_err(say);
                }
                Ok(Message::Close(_)) => return Err("the browser was closed".into()),
                Ok(_) => {}
                Err(Error::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(say(error)),
            }
        }
    }

    fn handle(&mut self, event: &CdpJsonEventMessage) -> Result<(), String> {
        match &*event.method {
            fetch::EventRequestPaused::IDENTIFIER => {
                // Not as `EventRequestPaused`, which cannot be read when a newer browser says
                // something in it that `chromey_cdp` does not know. The page would wait forever.
                let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
                let id = text(&event.params["requestId"]).ok_or("the browser asks for nothing")?;
                let url = text(&event.params["request"]["url"]).unwrap_or_default();
                match (self.files)(&url) {
                    Some((kind, data)) => {
                        let mut file = fetch::FulfillRequestParams::new(id, 200);
                        file.response_headers =
                            Some(vec![fetch::HeaderEntry::new("Content-Type", kind)]);
                        file.body = Some(Binary(BASE64_STANDARD.encode(data)));
                        self.send(&file)?;
                    }
                    None => {
                        let reason = network::ErrorReason::BlockedByClient;
                        self.send(&fetch::FailRequestParams::new(id, reason))?;
                    }
                }
                Ok(())
            }
            inspector::EventTargetCrashed::IDENTIFIER => Err("the page crashed".into()),
            _ => Ok(()),
        }
    }
}

fn say(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use chromey_cdp::cdp::browser_protocol::page::{CrashParams, NavigateParams};

    use super::*;

    #[test]
    fn a_page_that_crashes_does_not_wait_for_the_timeout() {
        let Some(program) = find() else {
            return;
        };
        let mut browser = Browser::launch(&program, Box::new(|_| None)).unwrap();
        let profile = browser._process.profile.path().to_path_buf();
        assert!(profile.is_dir());
        let refused = browser.call(NavigateParams::new("https://example.com/"));
        let refused = refused.unwrap().error_text.unwrap();
        assert!(refused.contains("BLOCKED_BY_CLIENT"), "{refused}");
        // Chrome on Linux did not tell of this crash on the CI, see `docs/dev/known-issues.md`.
        if !cfg!(target_os = "linux") {
            let start = Instant::now();
            assert_eq!(
                browser.call(CrashParams::default()).unwrap_err(),
                "the page crashed"
            );
            assert!(start.elapsed() < TIMEOUT / 2);
        }
        drop(browser);
        assert!(!profile.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_is_no_browser_is_told_of() {
        let start = Instant::now();
        let error = |program: &str| {
            Browser::launch(Path::new(program), Box::new(|_| None))
                .map(drop)
                .unwrap_err()
        };
        // It writes that it does not know the first option.
        let stopped = error("/bin/sh");
        assert!(stopped.starts_with("it stopped. "), "{stopped}");
        assert!(stopped.contains("option"), "{stopped}");
        assert!(error("/nothing/here").contains("No such file"));
        assert!(start.elapsed() < TIMEOUT / 2);
    }
}
