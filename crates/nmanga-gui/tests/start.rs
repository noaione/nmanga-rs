//! The small program that starts `nmanga gui`.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

use tempfile::TempDir;

#[test]
fn the_nmanga_next_to_it_is_started() {
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("programs");
    fs::create_dir(&folder).unwrap();
    let program = folder.join("nmanga-gui");
    fs::copy(env!("CARGO_BIN_EXE_nmanga-gui"), &program).unwrap();
    let nmanga = folder.join("nmanga");
    fs::write(&nmanga, "#!/bin/sh\nprintf '%s|' \"$@\"\nexit 7\n").unwrap();
    fs::set_permissions(&nmanga, fs::Permissions::from_mode(0o755)).unwrap();
    // Also through a link from another folder.
    let link = dir.path().join("window");
    symlink(&program, &link).unwrap();
    for program in [program, link] {
        let ran = Command::new(program)
            .arg("some file.json")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "gui|some file.json|");
        assert_eq!(ran.status.code(), Some(7));
    }
}
