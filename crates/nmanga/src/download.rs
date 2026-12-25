//! Downloads, for `update` and for the browser of `epub render`.

use std::io::Read;
use std::time::Duration;

use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::cancel::CancelToken;
use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::typestate::AgentScope;

use crate::console;

const MB: u64 = 1_000_000;

/// With `https_only` it also refuses to be sent on to `http`. Only the tests go without.
pub fn settings(https_only: bool) -> ConfigBuilder<AgentScope> {
    Agent::config_builder()
        .https_only(https_only)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
}

/// Reads a short text, such as a list of versions.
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
                if !asked.starts_with("HEAD ") {
                    let _ = stream.write_all(body);
                }
            }
        });
        address
    }
}
