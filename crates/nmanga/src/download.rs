//! Downloads, for `update`.

#[cfg(feature = "gui")]
use std::fs;
use std::io::Read;
#[cfg(feature = "gui")]
use std::io::Write;
#[cfg(feature = "gui")]
use std::path::Path;
use std::time::Duration;

use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::cancel::CancelToken;
use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;

#[cfg(feature = "self-update")]
use crate::console;

#[cfg(feature = "self-update")]
const MB: u64 = 1_000_000;

/// With `https_only` it also refuses to be sent on to `http`. Only the tests go without.
pub fn settings(https_only: bool) -> ConfigBuilder<AgentScope> {
    Agent::config_builder()
        .https_only(https_only)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
}

/// Reads a short text, such as a list of versions.
#[cfg(feature = "self-update")]
pub fn text(agent: &Agent, url: &str) -> color_eyre::Result<String> {
    agent
        .get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .call()
        .and_then(|mut answer| answer.body_mut().read_to_string())
        .wrap_err_with(|| format!("cannot read {url}"))
}

/// A progress line for [`file`].
#[cfg(feature = "self-update")]
pub fn on_console(size: u64) -> impl FnMut(u64) {
    let (mut line, mut shown) = (None, 0);
    move |done| {
        let line = line
            .get_or_insert_with(|| console::progress("Downloading MB", Some(size.div_ceil(MB))));
        while shown < done.min(size).div_ceil(MB) {
            shown += 1;
            line.inc();
        }
    }
}

/// Gives a file of `size` bytes to `write` in pieces, and tells `progress` how many there were. A file of
/// another size is an error, but `write` has had some of it by then.
pub fn file(
    agent: &Agent,
    url: &str,
    size: u64,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64),
    mut write: impl FnMut(&[u8]) -> color_eyre::Result<()>,
) -> color_eyre::Result<()> {
    let failed = || format!("cannot download {url}");
    let answer = agent.get(url).call().wrap_err_with(failed)?;
    let mut body = answer.into_body().into_reader().take(size + 1);
    let mut done = 0;
    progress(done);
    let mut buffer = vec![0; 1 << 16];
    loop {
        cancel.check()?;
        let count = body.read(&mut buffer).wrap_err_with(failed)?;
        if count == 0 {
            break;
        }
        write(&buffer[..count])?;
        done += count as u64;
        progress(done);
    }
    ensure!(
        done == size,
        "{url} does not have the {size} bytes it should have"
    );
    Ok(())
}

/// The official PP-OCRv6 small reader model, as the official ONNX file.
#[cfg(feature = "gui")]
const READER_MODEL_URL: &str =
    "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/main/inference.onnx";
/// The SHA-256 of that file.
#[cfg(feature = "gui")]
const READER_MODEL_SHA256: &str =
    "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634";

/// Downloads the reader model to `dest`, after checking its size and SHA-256.
#[cfg(feature = "gui")]
pub fn reader_model(
    dest: &Path,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64),
) -> color_eyre::Result<()> {
    let agent = settings(true)
        .user_agent(concat!("nmanga/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    reader_model_from(
        &agent,
        READER_MODEL_URL,
        nmanga_gui::READER_MODEL_BYTES,
        READER_MODEL_SHA256,
        dest,
        cancel,
        progress,
    )
}

#[cfg(feature = "gui")]
fn reader_model_from(
    agent: &Agent,
    url: &str,
    size: u64,
    expected: &str,
    dest: &Path,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64),
) -> color_eyre::Result<()> {
    use color_eyre::eyre::eyre;
    use sha2::{Digest, Sha256};

    let folder = dest
        .parent()
        .ok_or_else(|| eyre!("{} has no folder", dest.display()))?;
    fs::create_dir_all(folder)
        .wrap_err_with(|| format!("cannot make the folder {}", folder.display()))?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".nmanga-model-")
        .suffix(".tmp")
        .tempfile_in(folder)
        .wrap_err_with(|| format!("cannot write to {}", folder.display()))?;
    let mut hash = Sha256::new();
    let mut write_file = |data: &[u8]| -> color_eyre::Result<()> {
        hash.update(data);
        temporary
            .write_all(data)
            .wrap_err_with(|| format!("cannot write to {}", folder.display()))
    };
    file(agent, url, size, cancel, progress, &mut write_file)?;
    let digest = hash.finalize();
    let got: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    ensure!(
        got == expected,
        "the downloaded reader model has the wrong checksum"
    );
    temporary
        .as_file()
        .sync_all()
        .wrap_err_with(|| format!("cannot write to {}", folder.display()))?;
    if dest.symlink_metadata().is_ok() {
        fs::remove_file(dest).wrap_err_with(|| format!("cannot replace {}", dest.display()))?;
    }
    temporary
        .persist(dest)
        .map_err(|error| eyre!("cannot save {}: {}", dest.display(), error.error))?;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Gives these files until the test ends, and gives its address.
    pub fn serve(files: HashMap<String, Vec<u8>>) -> String {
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
    #[cfg(feature = "gui")]
    #[test]
    fn a_reader_model_is_checked_and_written() {
        use std::fs;

        use nmanga_core::cancel::CancelToken;
        use sha2::{Digest, Sha256};

        use super::{reader_model_from, settings};

        let data = b"a small reader model";
        let digest = Sha256::digest(data);
        let expected: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let address = serve(HashMap::from([("/model".into(), data.to_vec())]));
        let agent: ureq::Agent = settings(false).build().into();
        let dir = tempfile::TempDir::new().unwrap();
        let dest = dir.path().join("models").join("reader.onnx");
        let mut done = 0;
        let result = reader_model_from(
            &agent,
            &format!("{address}/model"),
            data.len() as u64,
            &expected,
            &dest,
            &CancelToken::default(),
            &mut |now| done = now,
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(done, data.len() as u64);
        assert_eq!(fs::read(&dest).unwrap(), data);

        let wrong = reader_model_from(
            &agent,
            &format!("{address}/model"),
            data.len() as u64,
            "0000",
            &dir.path().join("other.onnx"),
            &CancelToken::default(),
            &mut |_| {},
        );
        assert!(wrong.unwrap_err().to_string().contains("checksum"));
    }
}
