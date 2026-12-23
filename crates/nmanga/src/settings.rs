//! The config, read once. A broken one leaves the defaults and the reason, so that help can
//! still be shown.

use std::sync::LazyLock;

use nmanga_core::config::{self, Config, ConfigError, Defaults};

pub struct Settings {
    pub config: Config,
    pub error: Option<ConfigError>,
}

pub static SETTINGS: LazyLock<Settings> = LazyLock::new(|| {
    // Unit tests must not read the config of whoever runs them.
    let path = config::default_path().filter(|_| !cfg!(test));
    match path.map_or_else(|| Ok(Config::default()), |path| Config::load(&path)) {
        Ok(config) => Settings {
            config,
            error: None,
        },
        Err(error) => Settings {
            config: Config::default(),
            error: Some(error),
        },
    }
});

/// What options default to.
pub fn defaults() -> &'static Defaults {
    &SETTINGS.config.defaults
}
