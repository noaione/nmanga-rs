//! What is behind `update`: `latest.json` says what the newest release is, and has a signature for
//! each file. `scripts/publish_update.py` writes it, and `docs/dev/releasing.md` has the whole way.

use std::env::consts::{ARCH, EXE_SUFFIX, OS};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use color_eyre::eyre::{OptionExt, WrapErr, bail, ensure};
use minisign_verify::{PublicKey, Signature};
use nmanga_core::cancel::CancelToken;
use semver::Version;
use serde_json::Value;
use ureq::Agent;

use crate::console;

/// Every release has this address inside, so files have to stay reachable there.
const ADDRESS: &str = "https://ember.serik.at/nmanga";
/// The public half of the key that releases are signed with.
const KEY: &str = include_str!("../../update.pub");

const MB: u64 = 1_000_000;

pub fn run(check: bool) -> color_eyre::Result<()> {
    let updater = Updater {
        address: ADDRESS,
        key: KEY,
        platform: platform().ok_or_eyre(
            "there are no releases for this kind of computer\n\
             Update your copy of the repository and run `cargo install` again.",
        )?,
        current: Version::parse(env!("CARGO_PKG_VERSION"))?,
    };
    let latest = updater.latest().wrap_err("cannot look for updates")?;
    if latest.version <= updater.current {
        console::done(&format!("nmanga {} is the newest version", updater.current));
        return Ok(());
    }
    console::info(&format!(
        "nmanga {} is out, this is {}\n{}",
        latest.version, updater.current, latest.notes
    ));
    if check {
        console::info("`nmanga update` installs it");
        return Ok(());
    }

    // Not the link, but what it leads to.
    let program = std::env::current_exe()
        .and_then(fs::canonicalize)
        .wrap_err("cannot tell where nmanga is installed")?;
    let cancel = console::watch_ctrl_c()?;
    let installed = updater.install(&latest, &program, &cancel);
    if cancel.is_cancelled() && installed.is_err() {
        return Err(console::stopped("nothing was changed"));
    }
    installed.wrap_err("cannot update, nothing was changed")?;
    console::done(&format!(
        "Updated {} to {}",
        program.display(),
        latest.version
    ));
    Ok(())
}

/// The name of this kind of computer in the files of a release.
fn platform() -> Option<&'static str> {
    match (OS, ARCH) {
        ("linux", "x86_64") => Some("linux-x64"),
        ("windows", "x86_64") => Some("windows-x64"),
        ("macos", "aarch64") => Some("macos-arm64"),
        _ => None,
    }
}

struct Updater<'a> {
    address: &'a str,
    key: &'a str,
    platform: &'a str,
    current: Version,
}

/// What `latest.json` says. Only the signature is trusted, and that only after it was checked.
struct Latest {
    version: Version,
    notes: String,
    path: String,
    size: u64,
    signature: String,
}

impl Updater<'_> {
    fn agent(&self) -> Agent {
        Agent::config_builder()
            // Only the tests have another address. This also refuses to be sent on to `http`.
            .https_only(self.address.starts_with("https:"))
            .user_agent(concat!("nmanga/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .build()
            .into()
    }

    fn latest(&self) -> color_eyre::Result<Latest> {
        let url = format!("{}/latest.json", self.address);
        let text = self
            .agent()
            .get(&url)
            .config()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .call()
            .and_then(|mut answer| answer.body_mut().read_to_string())
            .wrap_err_with(|| format!("cannot read {url}"))?;
        let found: Value =
            serde_json::from_str(&text).wrap_err_with(|| format!("{url} is not JSON"))?;
        let file = &found["files"][self.platform];
        let get = |from: &Value, name: &str| {
            let text = from[name].as_str().map(str::to_owned);
            text.ok_or_eyre(format!("{url} has no `{name}` for {}", self.platform))
        };
        let version = get(&found, "version")?;
        Ok(Latest {
            version: Version::parse(&version)
                .wrap_err_with(|| format!("{url} has the version `{version}`"))?,
            notes: get(&found, "notes")?,
            path: get(file, "path")?,
            size: file["size"]
                .as_u64()
                .ok_or_eyre(format!("{url} has no `size` for {}", self.platform))?,
            signature: get(file, "signature")?,
        })
    }

    /// Puts the release in the place of `program`, once it was checked and has run.
    fn install(
        &self,
        latest: &Latest,
        program: &Path,
        cancel: &CancelToken,
    ) -> color_eyre::Result<()> {
        let key = PublicKey::decode(self.key).wrap_err("this build has no key to check with")?;
        let signature = Signature::decode(&latest.signature).wrap_err("the signature is broken")?;
        // Or an older release, or the one for another computer, could be passed off as this one.
        let expected = format!("nmanga {} {}", latest.version, self.platform);
        ensure!(
            signature.trusted_comment() == expected,
            "the signature is for `{}` and not for `{expected}`",
            signature.trusted_comment()
        );
        let mut check = key.verify_stream(&signature)?;

        // In the same folder, so that it can be moved into place. This also shows whether that
        // folder can be changed before anything is downloaded.
        let folder = program.parent().ok_or_eyre("nmanga is in no folder")?;
        let mut file = tempfile::Builder::new()
            .prefix(".nmanga-")
            .suffix(&format!(".tmp{EXE_SUFFIX}"))
            .tempfile_in(folder)
            .wrap_err_with(|| {
                format!(
                    "cannot write to {}\nRun this as someone who can, or move nmanga elsewhere.",
                    folder.display()
                )
            })?;

        let url = format!("{}/{}", self.address, latest.path);
        let answer = self.agent().get(&url).call();
        let answer = answer.wrap_err_with(|| format!("cannot download {url}"))?;
        let mut body = answer.into_body().into_reader().take(latest.size + 1);
        let progress = console::progress("Downloading MB", Some(latest.size.div_ceil(MB)));
        let (mut size, mut shown) = (0, 0);
        let mut buffer = vec![0; 1 << 16];
        loop {
            cancel.check()?;
            let count = body
                .read(&mut buffer)
                .wrap_err_with(|| format!("cannot download {url}"))?;
            if count == 0 {
                break;
            }
            check.update(&buffer[..count]);
            file.write_all(&buffer[..count])
                .wrap_err_with(|| format!("cannot write to {}", folder.display()))?;
            size += count as u64;
            while shown < size.min(latest.size).div_ceil(MB) {
                shown += 1;
                progress.inc();
            }
        }
        drop(progress);
        ensure!(
            size == latest.size,
            "{url} does not have the {} bytes it should have",
            latest.size
        );
        check
            .finalize()
            .wrap_err_with(|| format!("{url} is not what was signed"))?;

        let permissions = fs::metadata(program)?.permissions();
        file.as_file().set_permissions(permissions)?;
        file.as_file().sync_all()?;
        // Closed, as Linux does not run a file that is open for writing.
        let file = file.into_temp_path();
        try_out(&file, &latest.version)?;
        cancel.check()?;
        replace(file, program).wrap_err_with(|| format!("cannot replace {}", program.display()))
    }
}

/// Runs the new program before the old one is gone. It could need a newer system than this.
fn try_out(program: &Path, version: &Version) -> color_eyre::Result<()> {
    let ran = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .wrap_err("the new version does not run on this computer")?;
    let said = String::from_utf8_lossy(&ran.stdout);
    if !ran.status.success() || !said.contains(&format!("v{version} ")) {
        let error = String::from_utf8_lossy(&ran.stderr);
        bail!(
            "the new version does not run on this computer, it ended with {}\n{}",
            ran.status,
            error.trim()
        );
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace(new: tempfile::TempPath, program: &Path) -> std::io::Result<()> {
    new.persist(program).map_err(|error| error.error)
}

/// Windows does not replace a program that runs, but renames it. `program` is this one.
#[cfg(windows)]
fn replace(new: tempfile::TempPath, _program: &Path) -> std::io::Result<()> {
    self_replace::self_replace(&new)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    /// A key of `minisign` that signed the two programs below, both as `nmanga 9.9.9 test`.
    const TEST_KEY: &str = "untrusted comment: minisign public key B66129EC7866C8DE\n\
        RWTeyGZ47ClhtoNJ6YDvVw+FrBWKUGZDeuI+jB/GBdy2IkLRCKi1/pLi\n";
    const GOOD: &[u8] = b"#!/bin/sh\necho nmanga v9.9.9 - test\n";
    const GOOD_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\n\
        RUTeyGZ47ClhtlhfHaNf4g5NkndlQSt1dBrlOLecHevM7oNVOsLLAi6THcybWthFVLiakTZOJI/WXjzgqtn3\
        z2QUfRW/xSMeRwQ=\n\
        trusted comment: nmanga 9.9.9 test\n\
        KMs5jP03mYN6bXcv9G7ogatZhIHL3BSnBTOwcYN+y0cAzRAxCHGoFW4QfhisVy6726oLOBtKhSt3QEYzZVKI\
        Cg==\n";
    const BROKEN: &[u8] = b"#!/bin/sh\nexit 3\n";
    const BROKEN_SIGNATURE: &str = "untrusted comment: signature from minisign secret key\n\
        RUTeyGZ47ClhtvRRYmSrj8caEYPKbQu/q6Ehy9ffe/7AGK//ItZZC1lWXBldJSxREzt7xDae+PfWtOhryYvE\
        f5Dk7F66XXT3VAQ=\n\
        trusted comment: nmanga 9.9.9 test\n\
        E6/TSwyGEyLuhVprl2PrTVQ9UJqyTRyi8UtLrh3W6KL9HAWEHP7aeO0y/XtUUA6fbm1f1T8dtQDfmlMyvodH\
        Bg==\n";

    /// Gives these files until the test ends, and gives its address.
    fn serve(files: HashMap<String, Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(Result::ok) {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let asked = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                let file = files.get(asked.split(' ').nth(1).unwrap());
                let (status, body) = match file {
                    Some(body) => ("200 OK", &body[..]),
                    None => ("404 Not Found", &b""[..]),
                };
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(body);
            }
        });
        address
    }

    struct Release<'a> {
        version: &'a str,
        platform: &'a str,
        file: &'a [u8],
        size: usize,
        signature: &'a str,
    }

    impl Default for Release<'_> {
        fn default() -> Self {
            Self {
                version: "9.9.9",
                platform: "test",
                file: GOOD,
                size: GOOD.len(),
                signature: GOOD_SIGNATURE,
            }
        }
    }

    impl Release<'_> {
        /// Installs this over a program in a folder of its own, and gives what is there then.
        fn install(&self, key: &str, cancel: &CancelToken) -> (color_eyre::Result<()>, Vec<u8>) {
            let platform = self.platform;
            let manifest = json!({
                "version": self.version,
                "notes": "https://example.com/",
                "files": {platform: {
                    "path": "v9/program", "size": self.size, "signature": self.signature,
                }},
            });
            let address = serve(HashMap::from([
                ("/latest.json".into(), manifest.to_string().into_bytes()),
                ("/v9/program".into(), self.file.to_vec()),
            ]));
            let updater = Updater {
                address: &address,
                key,
                platform,
                current: Version::new(1, 0, 0),
            };
            let folder = TempDir::new().unwrap();
            let program = folder.path().join("nmanga");
            fs::write(&program, "old").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let latest = updater.latest().unwrap();
            assert_eq!(latest.version.to_string(), self.version);
            let result = updater.install(&latest, &program, cancel);
            // Nothing but the program is left in its folder, whatever happened.
            assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
            (result, fs::read(&program).unwrap())
        }

        fn refused(&self, key: &str) -> String {
            let (result, program) = self.install(key, &CancelToken::default());
            assert_eq!(program, b"old");
            format!("{:#}", result.unwrap_err())
        }
    }

    // Windows cannot run the scripts, and would replace the program that runs the tests.
    #[cfg(unix)]
    #[test]
    fn a_signed_release_replaces_the_program() {
        let (result, program) = Release::default().install(TEST_KEY, &CancelToken::default());
        result.unwrap();
        assert_eq!(program, GOOD);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_run_is_not_kept() {
        let release = Release {
            file: BROKEN,
            size: BROKEN.len(),
            signature: BROKEN_SIGNATURE,
            ..Release::default()
        };
        let error = release.refused(TEST_KEY);
        assert!(error.contains("does not run on this computer"), "{error}");
    }

    #[test]
    fn what_was_not_signed_is_refused() {
        let mut changed = GOOD.to_vec();
        changed[20] ^= 1;
        let longer = [GOOD, b"\nrm -rf /\n"].concat();
        for (what, release, expected) in [
            (
                "another file",
                Release {
                    file: &changed,
                    ..Release::default()
                },
                "is not what was signed",
            ),
            (
                "a longer file",
                Release {
                    file: &longer,
                    ..Release::default()
                },
                "bytes it should have",
            ),
            (
                "half a file",
                Release {
                    file: &GOOD[..9],
                    ..Release::default()
                },
                "bytes it should have",
            ),
            (
                "an old release as a new one",
                Release {
                    version: "10.0.0",
                    ..Release::default()
                },
                "the signature is for `nmanga 9.9.9 test`",
            ),
            (
                "the file of another computer",
                Release {
                    platform: "other",
                    ..Release::default()
                },
                "and not for `nmanga 9.9.9 other`",
            ),
            (
                "a changed comment",
                Release {
                    version: "10.0.0",
                    signature: &GOOD_SIGNATURE.replace("9.9.9", "10.0.0"),
                    ..Release::default()
                },
                "is not what was signed",
            ),
        ] {
            let error = release.refused(TEST_KEY);
            assert!(error.contains(expected), "{what}: {error}");
        }

        // The same key under another number.
        let (comment, key) = TEST_KEY.split_once('\n').unwrap();
        let another = format!("{comment}\n{}AAAA{}", &key[..4], &key[8..]);
        let error = Release::default().refused(&another);
        assert!(error.contains("different key"), "{error}");
        let error = Release::default().refused("untrusted comment: none\nnone yet\n");
        assert!(error.contains("no key to check with"), "{error}");
    }

    #[test]
    fn a_stopped_update_changes_nothing() {
        let cancel = CancelToken::default();
        cancel.cancel();
        let (result, program) = Release::default().install(TEST_KEY, &cancel);
        assert!(result.is_err());
        assert_eq!(program, b"old");
    }

    #[test]
    fn a_missing_or_strange_list_is_told_of() {
        let latest = |list: Option<&str>| {
            let files = list.map(|list| ("/latest.json".to_owned(), list.as_bytes().to_vec()));
            let updater = Updater {
                address: &serve(files.into_iter().collect()),
                key: TEST_KEY,
                platform: "test",
                current: Version::new(1, 0, 0),
            };
            format!("{:#}", updater.latest().err().unwrap())
        };
        assert!(latest(None).contains("404"));
        assert!(latest(Some("<html>")).contains("is not JSON"));
        assert!(latest(Some("{}")).contains("no `version`"));
        let other = r#"{"version": "2.0.0", "notes": "", "files": {}}"#;
        assert!(latest(Some(other)).contains("no `path` for test"));
    }
}
