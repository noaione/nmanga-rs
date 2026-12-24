//! What the terminal does with Ctrl+C while something is drawn at the bottom of it.

#[cfg(unix)]
use std::sync::{Mutex, PoisonError};

#[cfg(unix)]
static BEFORE: Mutex<Option<rustix::termios::Termios>> = Mutex::new(None);

/// Keeps the terminal from writing `^C` into what is drawn, and from dropping output that it has not
/// shown yet. Either would leave old lines behind. [`restore`] takes it back.
// shortcut: other keys still show up, turn off `ECHO` too if they get in the way. A program that is
// killed leaves the terminal like that, which does not matter for these two.
#[cfg(unix)]
pub fn keep_drawn() {
    use rustix::process::getpgrp;
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcgetpgrp, tcsetattr};

    let input = std::io::stdin();
    // A program in the background would be stopped for this.
    if tcgetpgrp(&input).ok() != Some(getpgrp()) {
        return;
    }
    let mut before = BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
    if before.is_none()
        && let Ok(modes) = tcgetattr(&input)
    {
        let mut quiet = modes.clone();
        quiet.local_modes.remove(LocalModes::ECHOCTL);
        quiet.local_modes.insert(LocalModes::NOFLSH);
        if tcsetattr(&input, OptionalActions::Now, &quiet).is_ok() {
            *before = Some(modes);
        }
    }
}

#[cfg(unix)]
pub fn restore() {
    use rustix::termios::{OptionalActions, tcsetattr};

    let mut before = BEFORE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(modes) = before.take() {
        let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &modes);
    }
}

/// Windows writes nothing for Ctrl+C.
#[cfg(not(unix))]
pub fn keep_drawn() {}

#[cfg(not(unix))]
pub fn restore() {}
