//! The JSON config, shared with the Python version of nmanga.
//!
//! Both read and write the same file, so keys this version does not know are kept.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Serializer, Value, ser::PrettyFormatter};

use crate::naming::MANGA_PUBLICATION_TYPES;

/// The `defaults` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Defaults {
    pub bracket_type: String,
    pub ripper_credit: String,
    pub ripper_email: String,
    pub chapter_add_c_prefix: bool,
    pub chapter_special_tag: String,
    pub release_publication_type: String,
    pub release_chapter_publication_type: String,
    pub lq_threshold: u32,
    pub hq_threshold: u32,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            bracket_type: "round".to_owned(),
            ripper_credit: "nao".to_owned(),
            ripper_email: "noaione@protonmail.ch".to_owned(),
            chapter_add_c_prefix: false,
            chapter_special_tag: "x".to_owned(),
            release_publication_type: "digital".to_owned(),
            release_chapter_publication_type: "digital".to_owned(),
            lq_threshold: 1500,
            hq_threshold: 2000,
        }
    }
}

/// The `experimentals` section.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Experimentals {
    pub png_tag: bool,
}

/// The whole config. [`Config::default`] is what a missing file reads as.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub defaults: Defaults,
    pub experimentals: Experimentals,
    /// `_is_first_time` in the file: the user has not been through the config menu yet.
    pub is_first_time: bool,
    /// The file as it was read, so unknown keys survive a save.
    document: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            defaults: Defaults::default(),
            experimentals: Experimentals::default(),
            is_first_time: true,
            document: Map::new(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read the config {}: {error}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("the config {} is not valid JSON: {error}", path.display())]
    Json {
        path: PathBuf,
        #[source]
        error: serde_json::Error,
    },
    #[error("`{key}` in the config {} must be {expected}", path.display())]
    WrongType {
        path: PathBuf,
        key: String,
        expected: &'static str,
    },
    #[error("cannot save the config {}: {error}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
}

/// Where the Python version keeps the config. `None` when the home folder is unknown.
pub fn default_path() -> Option<PathBuf> {
    let folder = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA").filter(|value| !value.is_empty())?)
    } else {
        std::env::home_dir()?.join(".config")
    };
    Some(folder.join("nmanga").join("config.json"))
}

const PUBLICATION_TYPE: &str = "one of the choices of `--publication-type`";

/// A key and what it should have been.
type Mismatch = (String, &'static str);

fn section<'a>(
    document: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a Map<String, Value>>, Mismatch> {
    document
        .get(name)
        .map(|value| value.as_object().ok_or((name.to_owned(), "an object")))
        .transpose()
}

/// Replaces `field` with the value of `section.key`, if there is one.
fn read<T>(
    (name, section): (&str, Option<&Map<String, Value>>),
    key: &str,
    field: &mut T,
    expected: &'static str,
    convert: impl Fn(&Value) -> Option<T>,
) -> Result<(), Mismatch> {
    if let Some(value) = section.and_then(|section| section.get(key)) {
        *field = convert(value).ok_or_else(|| (format!("{name}.{key}"), expected))?;
    }
    Ok(())
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn number(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|value| u32::try_from(value).ok())
}

/// Overwrites the known keys of a section, leaving the others where they are.
fn write<const N: usize>(
    document: &mut Map<String, Value>,
    name: &str,
    values: [(&str, Value); N],
) {
    let section = document.entry(name).or_insert(Value::Null);
    if !section.is_object() {
        *section = Value::Object(Map::new());
    }
    if let Value::Object(section) = section {
        for (key, value) in values {
            section.insert(key.to_owned(), value);
        }
    }
}

impl Config {
    /// Reads the config at `path`. A missing file gives the defaults and is not created.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                let path = path.to_owned();
                return Err(ConfigError::Read { path, error });
            }
        };
        let document = serde_json::from_str(&text).map_err(|error| ConfigError::Json {
            path: path.to_owned(),
            error,
        })?;
        Self::from_document(document).map_err(|(key, expected)| ConfigError::WrongType {
            path: path.to_owned(),
            key,
            expected,
        })
    }

    fn from_document(document: Value) -> Result<Self, Mismatch> {
        let Value::Object(document) = document else {
            return Err(("the top level".to_owned(), "an object"));
        };
        // Nothing reads `executables` any more, but the Python version refuses other types.
        section(&document, "executables")?;

        let mut defaults = Defaults::default();
        let found = ("defaults", section(&document, "defaults")?);
        for (key, field) in [
            ("bracket_type", &mut defaults.bracket_type),
            ("ripper_credit", &mut defaults.ripper_credit),
            ("ripper_email", &mut defaults.ripper_email),
            ("chapter_special_tag", &mut defaults.chapter_special_tag),
            (
                "release_publication_type",
                &mut defaults.release_publication_type,
            ),
            (
                "release_chapter_publication_type",
                &mut defaults.release_chapter_publication_type,
            ),
        ] {
            read(found, key, field, "a string", string)?;
        }
        read(
            found,
            "chapter_add_c_prefix",
            &mut defaults.chapter_add_c_prefix,
            "true or false",
            Value::as_bool,
        )?;
        for (key, field) in [
            ("lq_threshold", &mut defaults.lq_threshold),
            ("hq_threshold", &mut defaults.hq_threshold),
        ] {
            read(found, key, field, "a whole number", number)?;
        }

        // Checked here, or an option would be blamed for its default.
        let publication = |name: &str| MANGA_PUBLICATION_TYPES.iter().any(|kind| kind.name == name);
        for (key, fine, expected) in [
            (
                "bracket_type",
                ["round", "square", "curly"].contains(&&*defaults.bracket_type),
                "round, square or curly",
            ),
            (
                "release_publication_type",
                publication(&defaults.release_publication_type),
                PUBLICATION_TYPE,
            ),
            (
                "release_chapter_publication_type",
                publication(&defaults.release_chapter_publication_type),
                PUBLICATION_TYPE,
            ),
        ] {
            if !fine {
                return Err((format!("defaults.{key}"), expected));
            }
        }

        let mut experimentals = Experimentals::default();
        read(
            ("experimentals", section(&document, "experimentals")?),
            "png_tag",
            &mut experimentals.png_tag,
            "true or false",
            Value::as_bool,
        )?;

        let is_first_time = match document.get("_is_first_time") {
            Some(value) => value
                .as_bool()
                .ok_or(("_is_first_time".to_owned(), "true or false"))?,
            None => false,
        };
        Ok(Self {
            defaults,
            experimentals,
            is_first_time,
            document,
        })
    }

    fn to_document(&self) -> Map<String, Value> {
        let mut document = self.document.clone();
        let defaults = &self.defaults;
        write(
            &mut document,
            "defaults",
            [
                ("bracket_type", defaults.bracket_type.clone().into()),
                ("ripper_credit", defaults.ripper_credit.clone().into()),
                ("ripper_email", defaults.ripper_email.clone().into()),
                ("chapter_add_c_prefix", defaults.chapter_add_c_prefix.into()),
                (
                    "chapter_special_tag",
                    defaults.chapter_special_tag.clone().into(),
                ),
                (
                    "release_publication_type",
                    defaults.release_publication_type.clone().into(),
                ),
                (
                    "release_chapter_publication_type",
                    defaults.release_chapter_publication_type.clone().into(),
                ),
                ("lq_threshold", defaults.lq_threshold.into()),
                ("hq_threshold", defaults.hq_threshold.into()),
            ],
        );
        write(&mut document, "executables", []);
        write(
            &mut document,
            "experimentals",
            [("png_tag", self.experimentals.png_tag.into())],
        );
        document.insert("_is_first_time".to_owned(), self.is_first_time.into());
        document
    }

    /// Writes the config through a temporary file, creating the folder if needed.
    ///
    /// When `path` is a symlink, the link stays and the file it points to is replaced.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.try_save(path).map_err(|error| ConfigError::Write {
            path: path.to_owned(),
            error,
        })
    }

    fn try_save(&self, path: &Path) -> io::Result<()> {
        let target = follow_links(path)?;
        let folder = match target.parent() {
            Some(folder) if !folder.as_os_str().is_empty() => folder,
            _ => Path::new("."),
        };
        fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        // Four spaces, as Python writes it.
        let formatter = PrettyFormatter::with_indent(b"    ");
        self.to_document()
            .serialize(&mut Serializer::with_formatter(&mut file, formatter))?;
        if let Ok(metadata) = fs::metadata(&target) {
            file.as_file().set_permissions(metadata.permissions())?;
        }
        file.as_file().sync_all()?;
        file.persist(&target)?;
        Ok(())
    }
}

/// The file a chain of symlinks ends at, whether or not it exists.
fn follow_links(path: &Path) -> io::Result<PathBuf> {
    let mut target = path.to_owned();
    // The limit Linux uses.
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&target) else {
            return Ok(target);
        };
        target = match target.parent() {
            Some(folder) => folder.join(next),
            None => next,
        };
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.json");
        fs::write(&path, text).unwrap();
        (folder, path)
    }

    #[test]
    fn missing_file_is_first_time_and_is_not_created() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nmanga").join("config.json");
        let config = Config::load(&path).unwrap();
        assert_eq!(config, Config::default());
        assert!(config.is_first_time);
        assert!(!path.parent().unwrap().exists());
    }

    #[test]
    fn missing_keys_get_defaults() {
        for text in ["{}", r#"{"defaults": {}, "experimentals": {}}"#] {
            let (_folder, path) = file(text);
            let config = Config::load(&path).unwrap();
            assert_eq!(config.defaults, Defaults::default());
            assert_eq!(config.experimentals, Experimentals::default());
            assert!(!config.is_first_time);
        }
    }

    #[test]
    fn every_key_is_read_back() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("nmanga").join("config.json");
        let mut config = Config {
            defaults: Defaults {
                bracket_type: "curly".into(),
                ripper_credit: "ねこ".into(),
                ripper_email: "a@b.c".into(),
                chapter_add_c_prefix: true,
                chapter_special_tag: "#".into(),
                release_publication_type: "web".into(),
                release_chapter_publication_type: "none".into(),
                lq_threshold: 100,
                hq_threshold: 200,
            },
            experimentals: Experimentals { png_tag: true },
            is_first_time: false,
            ..Config::default()
        };
        config.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.defaults, config.defaults);
        assert_eq!(loaded.experimentals, config.experimentals);
        assert!(!loaded.is_first_time);

        config.is_first_time = true;
        config.save(&path).unwrap();
        assert!(Config::load(&path).unwrap().is_first_time);
    }

    #[test]
    fn unknown_keys_and_their_order_are_kept() {
        let text = r#"{
    "zz": [1, 2],
    "defaults": {
        "mine": true,
        "ripper_credit": "me"
    },
    "executables": {
        "magick_path": "/usr/bin/magick"
    },
    "experimentals": {
        "other": null
    }
}"#;
        let (_folder, path) = file(text);
        let mut config = Config::load(&path).unwrap();
        config.defaults.ripper_credit = "you".into();
        config.save(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with(
            "{\n    \"zz\": [\n        1,\n        2\n    ],\n    \"defaults\": {\n        \
             \"mine\": true,\n        \"ripper_credit\": \"you\","
        ));
        let value: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(value["executables"]["magick_path"], "/usr/bin/magick");
        assert_eq!(value["experimentals"]["other"], Value::Null);
        assert_eq!(value["experimentals"]["png_tag"], false);
        assert_eq!(value["_is_first_time"], false);
    }

    #[test]
    fn wrong_types_name_the_key() {
        for (text, key) in [
            ("[]", "the top level"),
            (r#"{"defaults": 1}"#, "defaults"),
            (r#"{"executables": []}"#, "executables"),
            (r#"{"experimentals": null}"#, "experimentals"),
            (
                r#"{"defaults": {"bracket_type": 1}}"#,
                "defaults.bracket_type",
            ),
            (
                r#"{"defaults": {"bracket_type": "wide"}}"#,
                "defaults.bracket_type",
            ),
            (
                r#"{"defaults": {"release_publication_type": "print"}}"#,
                "defaults.release_publication_type",
            ),
            (
                r#"{"defaults": {"ripper_credit": null}}"#,
                "defaults.ripper_credit",
            ),
            (
                r#"{"defaults": {"chapter_add_c_prefix": "yes"}}"#,
                "defaults.chapter_add_c_prefix",
            ),
            (
                r#"{"defaults": {"lq_threshold": "1"}}"#,
                "defaults.lq_threshold",
            ),
            (
                r#"{"defaults": {"hq_threshold": -1}}"#,
                "defaults.hq_threshold",
            ),
            (
                r#"{"experimentals": {"png_tag": 0}}"#,
                "experimentals.png_tag",
            ),
            (r#"{"_is_first_time": 1}"#, "_is_first_time"),
        ] {
            let (_folder, path) = file(text);
            let error = Config::load(&path).unwrap_err();
            assert!(
                matches!(&error, ConfigError::WrongType { key: found, .. } if found == key),
                "{text}: {error}"
            );
            assert!(error.to_string().contains(key));
        }
        let (_folder, path) = file("{");
        assert!(matches!(Config::load(&path), Err(ConfigError::Json { .. })));
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_symlink_keeps_the_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().join("dotfiles").join("nmanga.json");
        fs::create_dir(real.parent().unwrap()).unwrap();
        let link = folder.path().join("config.json");
        // Relative, and not there yet.
        symlink("dotfiles/nmanga.json", &link).unwrap();
        Config::default().save(&link).unwrap();
        assert!(link.is_symlink());
        assert!(real.is_file());

        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let mut config = Config::load(&link).unwrap();
        config.defaults.ripper_credit = "linked".into();
        config.save(&link).unwrap();
        assert!(link.is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("linked"));
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}
