//! Set-up through a link gives agents the path of the program itself. The
//! packages put `ducttape` in the PATH as such a link.

// Tests may use the disk in temporary folders.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::Command;

#[test]
fn setup_through_a_link_registers_the_program_itself() {
    let folder = tempfile::tempdir().unwrap();
    let link = folder.path().join("ducttape");
    symlink(env!("CARGO_BIN_EXE_ducttape"), &link).unwrap();
    // An agent that writes down how it was called.
    let calls = folder.path().join("calls");
    let agent = folder.path().join("claude");
    let script = format!("#!/bin/sh\necho \"$@\" >> '{}'\n", calls.display());
    fs::write(&agent, script).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();

    Command::new(&link)
        .args(["mcp", "setup", "claude"])
        .env("PATH", folder.path())
        .env("HOME", folder.path())
        .env("CLAUDE_CONFIG_DIR", folder.path())
        .output()
        .unwrap();

    let program = fs::canonicalize(env!("CARGO_BIN_EXE_ducttape")).unwrap();
    let added = format!("mcp add --scope user ducttape -- {} mcp", program.display());
    let calls = fs::read_to_string(calls).unwrap();
    assert!(calls.lines().any(|call| call == added), "{calls}");
}
