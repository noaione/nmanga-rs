//! A browser for `epub render` when the computer has none: Chrome Headless Shell, which Google makes for
//! programs that need Chrome without a window. It is one folder, and nothing is installed.

use std::env::consts::{ARCH, EXE_SUFFIX, OS};
use std::fs;
use std::io::{IsTerminal, Seek, Write, stderr, stdin};
use std::path::{Path, PathBuf};

use color_eyre::eyre::{OptionExt, WrapErr, ensure};
use nmanga_core::cancel::CancelToken;
use nmanga_ebook::epub::render::find_browser;
use serde_json::Value;
use ureq::Agent;
use zip::ZipArchive;

use crate::{console, download, progress};

/// The newest version of each channel, with where its files are.
const LIST: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const NAME: &str = "chrome-headless-shell";

/// The browser of the user, or the one that was downloaded before. Without either, this asks whether to
/// download one. `None` if there is still none.
pub fn find_or_download(cancel: &CancelToken) -> color_eyre::Result<Option<PathBuf>> {
    let folder = nmanga_core::config::local_folder().map(|folder| folder.join("chromium"));
    let there = find_browser().or_else(|| downloaded(folder.as_deref()?));
    let can_ask = stdin().is_terminal() && stderr().is_terminal();
    let (None, true, Some(folder), Some(platform)) = (&there, can_ask, folder, platform()) else {
        return Ok(there);
    };
    let agent: Agent = download::settings(true).build().into();
    let release = Release::newest(&agent, LIST, platform).wrap_err("cannot look for a browser")?;
    let question = format!(
        "There is no Chromium browser to draw the pages with. Download Chrome Headless Shell {} from \
         Google ({} MB)?",
        release.version,
        release.size.div_ceil(1_000_000)
    );
    // Or a progress line would be drawn over the question.
    let mut answer = Ok(false);
    progress::suspend(|| answer = console::confirm(&question, true));
    if !answer? {
        return Ok(None);
    }
    let program = release
        .install(&agent, &folder, cancel)
        .wrap_err("cannot download a browser")?;
    console::done(&format!("Saved the browser to {}", folder.display()));
    Ok(Some(program))
}

/// What Google calls this kind of computer.
fn platform() -> Option<&'static str> {
    match (OS, ARCH) {
        ("linux", "x86_64") => Some("linux64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("windows", "x86_64") => Some("win64"),
        _ => None,
    }
}

/// `159.0.8154.112` as numbers. `None` for anything else, as it is the name of a folder.
fn numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

/// The newest one in `folder`.
// shortcut: it is used until someone deletes it, look for a newer one when it draws something wrong. It
// runs no scripts and cannot reach the network.
fn downloaded(folder: &Path) -> Option<PathBuf> {
    let versions = fs::read_dir(folder).ok()?.filter_map(|entry| {
        let path = entry.ok()?.path();
        Some((numbers(path.file_name()?.to_str()?)?, program_in(&path)?))
    });
    versions.max().map(|(_, program)| program)
}

/// The archive has everything in a folder with the name of the platform.
fn program_in(version: &Path) -> Option<PathBuf> {
    let mut inside = fs::read_dir(version).ok()?.filter_map(Result::ok);
    inside.find_map(|entry| {
        let program = entry.path().join(format!("{NAME}{EXE_SUFFIX}"));
        program.is_file().then_some(program)
    })
}

struct Release {
    version: String,
    url: String,
    size: u64,
}

impl Release {
    fn newest(agent: &Agent, list: &str, platform: &str) -> color_eyre::Result<Self> {
        let found: Value = serde_json::from_str(&download::text(agent, list)?)
            .wrap_err_with(|| format!("{list} is not JSON"))?;
        let stable = &found["channels"]["Stable"];
        let version = stable["version"].as_str().unwrap_or_default();
        ensure!(numbers(version).is_some(), "{list} has no version");
        let url = stable["downloads"][NAME]
            .as_array()
            .into_iter()
            .flatten()
            .find(|file| file["platform"] == platform)
            .and_then(|file| file["url"].as_str())
            .ok_or_eyre(format!("{list} has no browser for {platform}"))?;
        let answer = agent.head(url).call();
        let answer = answer.wrap_err_with(|| format!("cannot find {url}"))?;
        let size = answer.headers().get("content-length");
        Ok(Self {
            version: version.to_owned(),
            url: url.to_owned(),
            size: size
                .and_then(|size| size.to_str().ok()?.parse().ok())
                .ok_or_eyre(format!("{url} does not say how large it is"))?,
        })
    }

    /// Puts it into `folder` under its version, and gives its program.
    fn install(
        &self,
        agent: &Agent,
        folder: &Path,
        cancel: &CancelToken,
    ) -> color_eyre::Result<PathBuf> {
        let cannot = || format!("cannot write to {}", folder.display());
        fs::create_dir_all(folder).wrap_err_with(cannot)?;
        let mut archive = tempfile::tempfile_in(folder).wrap_err_with(cannot)?;
        download::file(agent, &self.url, self.size, cancel, |data| {
            archive.write_all(data).wrap_err_with(cannot)
        })?;
        archive.rewind()?;
        // Its name is no version, so half of a browser is never used.
        let unpacked = tempfile::Builder::new()
            .prefix(".nmanga-")
            .tempdir_in(folder)
            .wrap_err_with(cannot)?;
        ZipArchive::new(archive)
            .and_then(|mut archive| archive.extract(unpacked.path()))
            .wrap_err_with(|| format!("cannot unpack {}", self.url))?;
        ensure!(
            program_in(unpacked.path()).is_some(),
            "{} has no {NAME} in it",
            self.url
        );
        cancel.check()?;
        let place = folder.join(&self.version);
        fs::rename(unpacked.path(), &place).wrap_err_with(cannot)?;
        program_in(&place).ok_or_eyre("the browser is gone")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Cursor;

    use serde_json::json;
    use tempfile::TempDir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    fn archive(name: &str) -> Vec<u8> {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().unix_permissions(0o755);
        archive
            .start_file(format!("{NAME}-test/{name}{EXE_SUFFIX}"), options)
            .unwrap();
        archive.write_all(b"a browser").unwrap();
        archive.finish().unwrap().into_inner()
    }

    /// Installs `file` as `version` into `folder`.
    fn install(folder: &Path, version: &str, file: Vec<u8>) -> color_eyre::Result<PathBuf> {
        let files = download::tests::serve(HashMap::from([("/browser.zip".into(), file)]));
        let list = json!({"channels": {"Stable": {"version": version, "downloads": {NAME: [
            {"platform": "other", "url": "http://127.0.0.1:1/"},
            {"platform": "test", "url": format!("{files}/browser.zip")},
        ]}}}});
        let list = HashMap::from([("/list".into(), list.to_string().into_bytes())]);
        let list = format!("{}/list", download::tests::serve(list));
        let agent: Agent = download::settings(false).build().into();
        Release::newest(&agent, &list, "test")?.install(&agent, folder, &CancelToken::default())
    }

    #[test]
    fn a_downloaded_browser_is_found_again() {
        let folder = TempDir::new().unwrap();
        assert_eq!(downloaded(folder.path()), None);
        let new = install(folder.path(), "100.0.1.2", archive(NAME)).unwrap();
        assert_eq!(fs::read(&new).unwrap(), b"a browser");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(new.metadata().unwrap().permissions().mode() & 0o777, 0o755);
        }
        // Not by the order of the letters.
        install(folder.path(), "99.0.0.0", archive(NAME)).unwrap();
        assert_eq!(downloaded(folder.path()), Some(new));
    }

    #[test]
    fn nothing_is_left_of_a_broken_one() {
        let folder = TempDir::new().unwrap();
        let mut half = archive(NAME);
        half.truncate(half.len() / 2);
        for (version, file, expected) in [
            ("1.0", half, "cannot unpack"),
            ("1.0", archive("chrome"), "has no chrome-headless-shell"),
            ("../1.0", archive(NAME), "has no version"),
        ] {
            let error = format!("{:#}", install(folder.path(), version, file).unwrap_err());
            assert!(error.contains(expected), "{error}");
            assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
        }
    }
}
