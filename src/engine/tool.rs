// SPDX-License-Identifier: GPL-3.0-only

//! Running the helper programs - 7z, and RARLAB's rar - with input on standard input,
//! percentages followed on standard output, and a kill as soon as the job is cancelled.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use super::{Control, Error};

/// What a finished run left behind.
pub struct Run {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Run {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Runs `command`, writing `input` to its standard input, reporting percentages to `control`
/// when `progress` is set, and killing the program as soon as `control` is cancelled.
pub fn run(mut command: Command, input: &str, control: Option<&Control>, progress: bool) -> Result<Run, Error> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::Tool(format!("{} is not installed", command.get_program().to_string_lossy()))
        } else {
            Error::Io(error)
        }
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        // A program that never asks closes its end; that is not an error here.
        let _ = stdin.write_all(input.as_bytes());
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (code, stdout, stderr) = thread::scope(|scope| {
        let stderr = scope.spawn(move || read_all(stderr));
        let stdout = scope.spawn(move || match (progress, control) {
            (true, Some(control)) => {
                control.set_total(100);
                read_percent(stdout, control);
                Vec::new()
            }
            _ => read_all(stdout),
        });
        let code = wait(&mut child, control);
        (
            code,
            stdout.join().unwrap_or_default(),
            stderr.join().unwrap_or_default(),
        )
    });
    let code = code?;
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    if control.is_some_and(Control::is_cancelled) {
        return Err(Error::Cancelled);
    }
    Ok(Run { code, stdout, stderr })
}

fn read_all(stream: Option<impl Read>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        let _ = stream.read_to_end(&mut bytes);
    }
    bytes
}

/// Follows `-bsp1` output - percentages redrawn in place with backspaces - into `control`.
fn read_percent(stream: Option<impl Read>, control: &Control) {
    let Some(mut stream) = stream else {
        return;
    };
    let mut number = None::<u64>;
    let mut buffer = [0u8; 4096];
    while let Ok(n) = stream.read(&mut buffer) {
        if n == 0 {
            break;
        }
        for &byte in &buffer[..n] {
            match byte {
                b'0'..=b'9' => number = Some(number.unwrap_or(0) * 10 + u64::from(byte - b'0')),
                b'%' => {
                    if let Some(percent) = number.take() {
                        control.set_done(percent.min(100));
                    }
                }
                _ => number = None,
            }
        }
    }
}

fn wait(child: &mut Child, control: Option<&Control>) -> Result<Option<i32>, Error> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        if control.is_some_and(Control::is_cancelled) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

