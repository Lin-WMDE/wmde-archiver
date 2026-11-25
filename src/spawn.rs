// SPDX-License-Identifier: GPL-3.0-only

//! Starting programs that outlive this one.

use std::{io, process};

/// Runs `command` fully detached: no shared stdio, a session of its own, and no zombie left
/// behind, since the intermediate child is reaped here and the grandchild belongs to init.
///
/// Taken from `spawn_detached` in wmde-files, which took it from the `open` crate; that code
/// keeps its MIT license.
pub fn detached(command: &mut process::Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt as _;

    command
        .stdin(process::Stdio::null())
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null());

    // SAFETY: only async-signal-safe calls (fork, _exit, setsid) run between fork and exec.
    unsafe {
        command.pre_exec(move || {
            match libc::fork() {
                -1 => return Err(io::Error::last_os_error()),
                0 => (),
                _ => libc::_exit(0),
            }
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()?.wait().map(|_| ())
}
