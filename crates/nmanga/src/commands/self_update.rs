//! What is behind `update`: `manifest.json` has the releases that can be installed, with a signature
//! for each file. `scripts/publish_update.py` writes it, and `docs/dev/releasing.md` has the whole way.

use std::env::consts::{ARCH, EXE_SUFFIX, OS};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use color_eyre::eyre::{OptionExt, WrapErr, bail, ensure};
use minisign_verify::{PublicKey, Signature};
use nmanga_core::cancel::CancelToken;
use semver::Version;
use serde_json::Value;
use tempfile::{NamedTempFile, TempPath};
use ureq::Agent;
use zip::ZipArchive;

use crate::{console, download};

/// Every release has this address inside, so files have to stay reachable there.
const ADDRESS: &str = "https://ember.serik.at/nmanga";
/// The public half of the key that releases are signed with.
const KEY: &str = include_str!("../../update.pub");

pub fn run(check: bool) -> color_eyre::Result<()> {
    let updater = Updater::new()?;
    let latest = updater.latest().wrap_err("cannot look for updates")?;
    let Some(latest) = latest else {
        console::done(&format!("nmanga {} is the newest version", updater.current));
        return Ok(());
    };
    console::info(&format!(
        "nmanga {} is out, this is {}\n{}",
        latest.version, updater.current, latest.notes
    ));
    if check {
        console::info("`nmanga update` installs it");
        return Ok(());
    }

    let program = program()?;
    let cancel = console::watch_ctrl_c()?;
    let mut progress = download::on_console(latest.size);
    let installed = updater.install(&latest, &program, &cancel, &mut progress);
    // It would be drawn over what is said next.
    drop(progress);
    if cancel.is_cancelled() && installed.is_err() {
        return Err(console::stopped("nothing was changed"));
    }
    installed.wrap_err("cannot update nmanga")?;
    console::done(&format!(
        "Updated {} to {}",
        program.display(),
        latest.version
    ));
    Ok(())
}

/// A newer release, for the window.
#[cfg(feature = "gui")]
pub fn look() -> color_eyre::Result<Option<nmanga_gui::Offer>> {
    let updater = Updater::new()?;
    let Some(latest) = updater.latest()? else {
        return Ok(None);
    };
    // Asked for now, as Linux gives another name once the file is replaced.
    let program = program()?;
    Ok(Some(nmanga_gui::Offer {
        name: format!("nmanga {}", latest.version),
        notes: latest.notes.clone(),
        size: latest.size,
        install: Box::new(move |cancel, progress| {
            let installed = updater.install(&latest, &program, cancel, progress);
            installed.map_err(|error| format!("{error:#}"))
        }),
    }))
}

/// Where this program is. Not the link, but what it leads to.
fn program() -> color_eyre::Result<PathBuf> {
    std::env::current_exe()
        .and_then(fs::canonicalize)
        .wrap_err("cannot tell where nmanga is installed")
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

/// What `manifest.json` says of a release. Only the signature is trusted, and that only after it was
/// checked.
struct Latest {
    version: Version,
    notes: String,
    path: String,
    size: u64,
    signature: String,
    format: Format,
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    /// `nmanga` itself.
    Exe,
    /// `nmanga` and what goes next to it, such as `nmanga-gui`.
    Zip,
}

impl Format {
    /// As in the manifest and the signature.
    fn name(self) -> &'static str {
        match self {
            Self::Exe => "exe",
            Self::Zip => "zip",
        }
    }
}

impl Updater<'static> {
    fn new() -> color_eyre::Result<Self> {
        Ok(Self {
            address: ADDRESS,
            key: KEY,
            platform: platform().ok_or_eyre(
                "there are no releases for this kind of computer\n\
                 Update your copy of the repository and run `cargo install` again.",
            )?,
            current: Version::parse(env!("CARGO_PKG_VERSION"))?,
        })
    }
}

impl Updater<'_> {
    fn agent(&self) -> Agent {
        download::settings(self.address.starts_with("https:"))
            .user_agent(concat!("nmanga/", env!("CARGO_PKG_VERSION")))
            .build()
            .into()
    }

    /// The newest release that this version can install, if there is a newer one at all.
    fn latest(&self) -> color_eyre::Result<Option<Latest>> {
        let url = format!("{}/manifest.json", self.address);
        let text = download::text(&self.agent(), &url)?;
        let found: Value =
            serde_json::from_str(&text).wrap_err_with(|| format!("{url} is not JSON"))?;
        let releases = found["releases"].as_array();
        let mut newer: Vec<_> = releases
            .ok_or_eyre(format!("{url} has no `releases`"))?
            .iter()
            .filter_map(|release| Some((version(&release["version"])?, release)))
            .filter(|(version, _)| *version > self.current && version.pre.is_empty())
            .collect();
        newer.sort_by(|(one, _), (other, _)| other.cmp(one));
        let usable = newer
            .iter()
            .find_map(|(version, release)| self.usable(version, release));
        if let (None, Some((version, release))) = (&usable, newer.first()) {
            let notes = release["notes"].as_str().unwrap_or_default();
            bail!("nmanga {version} is out, but this version cannot install it\n{notes}");
        }
        Ok(usable)
    }

    /// `None` if it needs a newer version, or has no file for this one. What is not known is left out,
    /// so that later releases can have more in the manifest.
    fn usable(&self, version: &Version, release: &Value) -> Option<Latest> {
        let needs = &release["needs"];
        if !needs.is_null() && self::version(needs)? > self.current {
            return None;
        }
        release["files"].as_array()?.iter().find_map(|file| {
            let format = [Format::Exe, Format::Zip]
                .into_iter()
                .find(|format| file["format"] == format.name())?;
            (file["platform"] == self.platform).then_some(())?;
            Some(Latest {
                version: version.clone(),
                notes: release["notes"].as_str().unwrap_or_default().to_owned(),
                path: file["path"].as_str()?.to_owned(),
                size: file["size"].as_u64()?,
                signature: file["signature"].as_str()?.to_owned(),
                format,
            })
        })
    }

    /// Puts the release in the place of `program`, once it was checked and has run. The other files at
    /// the top of a zip go next to it.
    fn install(
        &self,
        latest: &Latest,
        program: &Path,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64),
    ) -> color_eyre::Result<()> {
        let key = PublicKey::decode(self.key).wrap_err("this build has no key to check with")?;
        let signature = Signature::decode(&latest.signature).wrap_err("the signature is broken")?;
        // Or an older release, or the one for another computer, could be passed off as this one.
        let format = latest.format.name();
        let expected = format!("nmanga {} {} {format}", latest.version, self.platform);
        ensure!(
            signature.trusted_comment() == expected,
            "the signature is for `{}` and not for `{expected}`",
            signature.trusted_comment()
        );
        let mut check = key.verify_stream(&signature)?;

        // In the same folder, so that it can be moved into place. This also shows whether that
        // folder can be changed before anything is downloaded.
        let folder = program.parent().ok_or_eyre("nmanga is in no folder")?;
        let temporary = || {
            tempfile::Builder::new()
                .prefix(".nmanga-")
                .suffix(&format!(".tmp{EXE_SUFFIX}"))
                .tempfile_in(folder)
                .wrap_err_with(|| {
                    format!(
                        "cannot write to {}\nRun this as someone who can, or move nmanga elsewhere.",
                        folder.display()
                    )
                })
        };
        let mut file = temporary()?;

        let url = format!("{}/{}", self.address, latest.path);
        download::file(&self.agent(), &url, latest.size, cancel, progress, |data| {
            check.update(data);
            file.write_all(data)
                .wrap_err_with(|| format!("cannot write to {}", folder.display()))
        })?;
        check
            .finalize()
            .wrap_err_with(|| format!("{url} is not what was signed"))?;

        let permissions = fs::metadata(program)?.permissions();
        let ready = |file: NamedTempFile| -> color_eyre::Result<TempPath> {
            file.as_file().set_permissions(permissions.clone())?;
            file.as_file().sync_all()?;
            // Closed, as Linux does not run a file that is open for writing.
            Ok(file.into_temp_path())
        };
        let mut others = Vec::new();
        let file = if latest.format == Format::Zip {
            let own = format!("nmanga{EXE_SUFFIX}");
            let cannot = || format!("cannot unpack {url}");
            let mut archive = ZipArchive::new(file.as_file()).wrap_err_with(cannot)?;
            let mut new = None;
            for index in 0..archive.len() {
                let mut packed = archive.by_index(index).wrap_err_with(cannot)?;
                let name = packed.name().wrap_err_with(cannot)?.into_owned();
                // Not what is in a folder, such as a license, and nothing that leads elsewhere.
                if !packed.is_file() || Path::new(&name).file_name() != Some(name.as_ref()) {
                    continue;
                }
                let mut unpacked = temporary()?;
                io::copy(&mut packed, &mut unpacked).wrap_err_with(cannot)?;
                let unpacked = ready(unpacked)?;
                if name == own {
                    new = Some(unpacked);
                } else {
                    others.push((unpacked, folder.join(name)));
                }
            }
            new.ok_or_eyre(format!("{url} has no {own} in it"))?
        } else {
            ready(file)?
        };
        try_out(&file, &latest.version)?;
        cancel.check()?;
        // First, so that the next update does all of it again if one of them fails.
        for (new, place) in others {
            replace_other(new, &place)
                .wrap_err_with(|| format!("cannot replace {}", place.display()))?;
        }
        replace(file, program).wrap_err_with(|| format!("cannot replace {}", program.display()))
    }
}

fn version(text: &Value) -> Option<Version> {
    Version::parse(text.as_str()?).ok()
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
fn replace(new: TempPath, program: &Path) -> io::Result<()> {
    new.persist(program).map_err(|error| error.error)
}

/// Windows does not replace a program that runs, but renames it. `program` is this one.
#[cfg(windows)]
fn replace(new: TempPath, _program: &Path) -> io::Result<()> {
    self_replace::self_replace(&new)
}

/// `nmanga-gui` may have started this window, and then still runs. Windows only renames it, and the next
/// update deletes it.
fn replace_other(new: TempPath, place: &Path) -> io::Result<()> {
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let old = place.with_file_name(format!(".{name}.old"));
    let moved = match fs::rename(place, &old) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let done = new.persist(place).map_err(|error| error.error);
    if moved {
        // Neither can be helped if it fails.
        let _ = match done {
            Ok(()) => fs::remove_file(&old),
            Err(_) => fs::rename(&old, place),
        };
    }
    done
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Mutex, PoisonError};

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::download::tests::serve;

    /// A key of `minisign` that signed the programs of the tests as `nmanga 9.9.9 test exe`.
    const TEST_KEY: &str = include_str!("../../tests/data/update.pub");
    const GOOD: &[u8] = b"#!/bin/sh\necho nmanga v9.9.9 - test\n";
    const GOOD_SIGNATURE: &str = include_str!("../../tests/data/update-good.minisig");

    struct Release<'a> {
        version: &'a str,
        platform: &'a str,
        file: &'a [u8],
        size: usize,
        signature: &'a str,
        format: &'a str,
    }

    impl Default for Release<'_> {
        fn default() -> Self {
            Self {
                version: "9.9.9",
                platform: "test",
                file: GOOD,
                size: GOOD.len(),
                signature: GOOD_SIGNATURE,
                format: "exe",
            }
        }
    }

    impl Release<'_> {
        /// Installs this over a program in a folder of its own, and gives what is there then.
        fn install(&self, key: &str, cancel: &CancelToken) -> (color_eyre::Result<()>, Vec<u8>) {
            // One at a time: a program that another test starts has the files of this one open for a
            // moment, and Linux does not run a file that is open for writing.
            static ALONE: Mutex<()> = Mutex::new(());
            let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);

            let platform = self.platform;
            let manifest = json!({"releases": [{
                "version": self.version,
                "notes": "https://example.com/",
                "files": [{
                    "platform": platform, "format": self.format,
                    "path": "v9/program", "size": self.size, "signature": self.signature,
                }],
            }]});
            let address = serve(HashMap::from([
                ("/manifest.json".into(), manifest.to_string().into_bytes()),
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
            let starter = folder.path().join(format!("nmanga-gui{EXE_SUFFIX}"));
            fs::write(&starter, "old").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let latest = updater.latest().unwrap().unwrap();
            assert_eq!(latest.version.to_string(), self.version);
            let mut done = 0;
            let result = updater.install(&latest, &program, cancel, &mut |now| done = now);
            assert!(result.is_err() || done == latest.size);
            // Nothing but the programs is left in their folder, whatever happened.
            assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
            let is_new = fs::read(&starter).unwrap() != b"old";
            assert_eq!(is_new, self.format == "zip" && result.is_ok());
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
    fn a_signed_zip_replaces_both_programs() {
        const ZIP: &[u8] = include_bytes!("../../tests/data/update.zip");
        let release = Release {
            file: ZIP,
            size: ZIP.len(),
            signature: include_str!("../../tests/data/update-zip.minisig"),
            format: "zip",
            ..Release::default()
        };
        let (result, program) = release.install(TEST_KEY, &CancelToken::default());
        result.unwrap();
        assert_eq!(program, GOOD);
    }

    #[test]
    fn a_missing_program_is_added() {
        let folder = TempDir::new().unwrap();
        let new = NamedTempFile::new_in(folder.path()).unwrap();
        fs::write(new.path(), "new").unwrap();
        let starter = folder.path().join("nmanga-gui");
        replace_other(new.into_temp_path(), &starter).unwrap();
        assert_eq!(fs::read(&starter).unwrap(), b"new");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_run_is_not_kept() {
        const BROKEN: &[u8] = b"#!/bin/sh\nexit 3\n";
        const SIGNATURE: &str = include_str!("../../tests/data/update-broken.minisig");
        let release = Release {
            file: BROKEN,
            size: BROKEN.len(),
            signature: SIGNATURE,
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
                "the signature is for `nmanga 9.9.9 test exe`",
            ),
            (
                "the file of another computer",
                Release {
                    platform: "other",
                    ..Release::default()
                },
                "and not for `nmanga 9.9.9 other exe`",
            ),
            (
                "a program as a zip",
                Release {
                    format: "zip",
                    ..Release::default()
                },
                "and not for `nmanga 9.9.9 test zip`",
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

    /// What `latest` of version 1.0.0 gives for this manifest.
    fn latest(manifest: Option<&str>) -> Result<Option<Latest>, String> {
        let files = manifest.map(|text| ("/manifest.json".to_owned(), text.as_bytes().to_vec()));
        let updater = Updater {
            address: &serve(files.into_iter().collect()),
            key: TEST_KEY,
            platform: "test",
            current: Version::new(1, 0, 0),
        };
        updater.latest().map_err(|error| format!("{error:#}"))
    }

    #[test]
    fn a_missing_or_strange_list_is_told_of() {
        for (manifest, expected) in [
            (None, "404"),
            (Some("<html>"), "is not JSON"),
            (Some("{}"), "has no `releases`"),
        ] {
            let error = latest(manifest).err().unwrap();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn the_newest_release_that_can_be_installed_is_taken() {
        let file = |platform: &str, format: &str| {
            json!({
                "platform": platform, "format": format, "path": format, "size": 1, "signature": "",
            })
        };
        let zip = [file("test", "zip")];
        let release = |version: &str, needs: &str, files: &[Value]| json!({"version": version, "notes": "the notes", "needs": needs, "files": files});
        for (releases, expected) in [
            (vec![], Ok(None)),
            (vec![release("1.0.0", "0.1.0", &zip)], Ok(None)),
            (vec![release("2.0.0-beta.1", "0.1.0", &zip)], Ok(None)),
            // In any order, and by the number.
            (
                vec![
                    release("1.9.0", "1.0.0", &zip),
                    release("1.10.0", "1.0.0", &zip),
                    release("0.9.0", "0.1.0", &zip),
                ],
                Ok(Some(("1.10.0", "zip"))),
            ),
            // First to the one that can install the newest.
            (
                vec![
                    release("3.0.0", "2.0.0", &zip),
                    release("2.0.0", "1.0.0", &zip),
                ],
                Ok(Some(("2.0.0", "zip"))),
            ),
            // What a later version may add.
            (
                vec![
                    json!({"version": "next", "files": zip}),
                    json!({"version": "2.0.0", "more": true, "files": [
                        file("other", "zip"), file("test", "tar.zst"), {"platform": "test"},
                        file("test", "exe"), file("test", "zip"),
                    ]}),
                ],
                Ok(Some(("2.0.0", "exe"))),
            ),
            (vec![release("3.0.0", "2.0.0", &zip)], Err("3.0.0 is out")),
            (
                vec![release("3.0.0", "1.0.0", &[file("other", "zip")])],
                Err("cannot install it\nthe notes"),
            ),
        ] {
            let manifest = json!({"releases": releases}).to_string();
            match (latest(Some(&manifest)), expected) {
                (Ok(None), Ok(None)) => {}
                (Ok(Some(found)), Ok(Some((version, path)))) => {
                    assert_eq!(found.version.to_string(), version, "{manifest}");
                    assert_eq!(found.path, path, "{manifest}");
                }
                (Err(error), Err(expected)) => assert!(error.contains(expected), "{error}"),
                _ => panic!("{manifest}"),
            }
        }
    }
}
