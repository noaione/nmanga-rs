//! `install-completion`
//!
//! The lines added to shell startup files are the ones the Python version adds, so that a line
//! from either version keeps working: the script is asked for with `_NMANGA_COMPLETE`.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use clap::{Command, CommandFactory};
use clap_complete::Shell;
use color_eyre::eyre::{OptionExt, WrapErr, ensure};

use crate::{Cli, console};

const VARIABLE: &str = "_NMANGA_COMPLETE";

/// In front of the flags such as `-vol` while the script is made, see [`script`].
const SHORT_FLAG: &str = "short-flag-";

/// `command` with its flags such as `-vol`, which are hidden aliases for `clap`, in plain sight.
fn with_short_flags(command: Command) -> Command {
    command
        .mut_args(|arg| {
            let names: Vec<String> = arg
                .get_all_aliases()
                .unwrap_or_default()
                .iter()
                .map(|name| format!("{SHORT_FLAG}{name}"))
                .collect();
            arg.visible_aliases(names)
        })
        .mut_subcommands(with_short_flags)
}

fn script(shell: Shell) -> Vec<u8> {
    let cli = Cli::command();
    // The generators also offer what is hidden.
    let mut command = Command::new("nmanga")
        .version(cli.get_version().unwrap_or_default().to_owned())
        .disable_version_flag(cli.is_disable_version_flag_set())
        .disable_help_flag(cli.is_disable_help_flag_set())
        .disable_help_subcommand(cli.is_disable_help_subcommand_set())
        .args(cli.get_arguments())
        .subcommands(
            cli.get_subcommands()
                .filter(|command| !command.is_hide_set()),
        );
    command = with_short_flags(command);
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command, "nmanga", &mut script);
    let script = String::from_utf8_lossy(&script);
    // They write each as `--short-flag-vol`, and fish as `-l short-flag-vol`. Its `-o` is for a long
    // name after one dash.
    script
        .replace(&format!("-l {SHORT_FLAG}"), "-o ")
        .replace(&format!("--{SHORT_FLAG}"), "-")
        .into_bytes()
}

fn shell_from_name(name: &str) -> Option<Shell> {
    match name {
        "bash" => Some(Shell::Bash),
        "zsh" => Some(Shell::Zsh),
        "fish" => Some(Shell::Fish),
        "pwsh" => Some(Shell::PowerShell),
        _ => None,
    }
}

/// The script, when `_NMANGA_COMPLETE` is set to something like `zsh_source`.
pub fn script_from_env() -> Option<Vec<u8>> {
    let value = std::env::var(VARIABLE).ok()?;
    shell_from_name(value.strip_suffix("_source")?).map(script)
}

fn detect(variable: impl Fn(&str) -> Option<String>) -> Option<Shell> {
    let variable = |name| variable(name).filter(|value| !value.is_empty());
    // Only PowerShell 7 is supported, which these give away.
    let pwsh_7 = variable("POWERSHELL_DISTRIBUTION_CHANNEL").is_some()
        || variable("PSModulePath").is_some_and(|paths| {
            let paths = paths.to_lowercase().replace('\\', "/");
            paths.contains("/powershell/7")
        });
    if let Some(shell) = variable("SHELL").or_else(|| variable("STARSHIP_SHELL")) {
        let name = Path::new(&shell)
            .file_name()
            .map(|name| name.to_string_lossy());
        let name = name.unwrap_or_default().to_lowercase();
        let found = shell_from_name(name.strip_suffix(".exe").unwrap_or(&name));
        match found {
            Some(Shell::PowerShell) => return found.filter(|_| pwsh_7),
            Some(_) => return found,
            None => {}
        }
    }
    pwsh_7.then_some(Shell::PowerShell)
}

/// Appends `line` to `file`, unless `marker` is in it already.
fn add_line(file: &Path, marker: &str, line: &str) -> color_eyre::Result<()> {
    let failed = || format!("cannot change {}", file.display());
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error).wrap_err_with(failed),
    };
    if String::from_utf8_lossy(&text).contains(marker) {
        console::skipped(&format!(
            "Skipped {}, completion is already in it",
            file.display()
        ));
        return Ok(());
    }
    let mut file_handle = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .wrap_err_with(failed)?;
    file_handle
        .write_all(format!("\n{line}\n").as_bytes())
        .wrap_err_with(failed)?;
    console::done(&format!("Added completion to {}", file.display()));
    Ok(())
}

/// Replaces a file that only holds our completion.
fn write_file(file: &Path, contents: &[u8]) -> color_eyre::Result<()> {
    let write = || -> std::io::Result<()> {
        let folder = file.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder)?;
        let mut new = tempfile::NamedTempFile::new_in(folder)?;
        new.write_all(contents)?;
        new.persist(file)?;
        Ok(())
    };
    write().wrap_err_with(|| format!("cannot write {}", file.display()))?;
    console::done(&format!("Wrote {}", file.display()));
    Ok(())
}

fn powershell_profile() -> color_eyre::Result<PathBuf> {
    let output = std::process::Command::new("pwsh")
        .args(["-NoProfile", "-Command", "echo $PROFILE"])
        .output()
        .wrap_err("cannot run pwsh to find your profile")?;
    let profile =
        String::from_utf8(output.stdout).wrap_err("pwsh gave a profile path that is not UTF-8")?;
    ensure!(
        output.status.success() && !profile.trim().is_empty(),
        "pwsh did not say where your profile is"
    );
    Ok(PathBuf::from(profile.trim()))
}

pub fn install() -> color_eyre::Result<()> {
    let shell = detect(|name| std::env::var(name).ok()).ok_or_eyre(
        "could not detect a supported shell\n\
         Supported are bash, zsh, fish and PowerShell 7. Nothing was changed.\n\
         To set one up by hand, load what `_NMANGA_COMPLETE=bash_source nmanga` prints \
         (or zsh_source, fish_source, pwsh_source).",
    )?;
    let home = || std::env::home_dir().ok_or_eyre("cannot find your home folder");
    match shell {
        Shell::Bash | Shell::Zsh => {
            let (file, source) = match shell {
                Shell::Bash => (".bashrc", "bash_source"),
                _ => (".zshrc", "zsh_source"),
            };
            let line = format!("eval \"$({VARIABLE}={source} nmanga)\"");
            // zsh reads its files from here instead, if it is set.
            let folder = std::env::var_os("ZDOTDIR")
                .filter(|folder| shell == Shell::Zsh && !folder.is_empty());
            let folder = folder.map_or_else(home, |folder| Ok(folder.into()))?;
            add_line(&folder.join(file), VARIABLE, &line)?;
        }
        Shell::Fish => {
            let file = home()?.join(".config/fish/completions/nmanga.fish");
            let line = format!("{VARIABLE}=fish_source nmanga | source\n");
            write_file(&file, line.as_bytes())?;
        }
        _ => {
            // PowerShell reads the script from a file, so it has to be installed again
            // after an update.
            const NAME: &str = ".nmanga_completion_profile.ps1";
            let profile = powershell_profile()?;
            let file = profile.with_file_name(NAME);
            write_file(&file, &script(shell))?;
            let quoted = file.display().to_string().replace('\'', "''");
            add_line(&profile, NAME, &format!("& '{quoted}'"))?;
        }
    }
    console::done("Shell completion is installed, open a new shell to use it");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect_from(variables: &[(&str, &str)]) -> Option<Shell> {
        detect(|name| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn shells_are_detected() {
        let ps7 = ("PSModulePath", r"C:\Program Files\PowerShell\7\Modules");
        assert_eq!(detect_from(&[("SHELL", "/bin/zsh")]), Some(Shell::Zsh));
        assert_eq!(
            detect_from(&[("SHELL", "/bin/bash"), ps7]),
            Some(Shell::Bash)
        );
        assert_eq!(
            detect_from(&[("STARSHIP_SHELL", "fish")]),
            Some(Shell::Fish)
        );
        assert_eq!(detect_from(&[ps7]), Some(Shell::PowerShell));
        assert_eq!(
            detect_from(&[("SHELL", "pwsh.exe"), ps7]),
            Some(Shell::PowerShell)
        );
        assert_eq!(detect_from(&[("SHELL", "pwsh")]), None);
        assert_eq!(detect_from(&[("SHELL", "/bin/tcsh")]), None);
        assert_eq!(detect_from(&[]), None);
    }
}
