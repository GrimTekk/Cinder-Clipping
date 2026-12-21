//! `cinder-ctl <action>`: send one action to the running app.
//!
//! Bind these in your compositor, e.g. in hyprland.conf:
//!     bind = ALT, F10, exec, cinder-ctl save-clip
//!     bind = CTRL, F10, exec, cinder-ctl save-clip-30

use cinder_core::ipc::{Action, socket_path};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::Duration;

fn usage() -> String {
    let mut s = String::from("Usage: cinder-ctl <action>\n\nActions:\n");
    for a in Action::ALL {
        s.push_str(&format!("  {:<20} {}\n", a.name(), a.description()));
    }
    s.push_str(&format!("  {:<20} {}\n", "save-clip-<seconds>", "Save only the last <seconds> as a clip, e.g. save-clip-30"));
    s
}

fn main() -> ExitCode {
    let arg = std::env::args().nth(1).unwrap_or_default();
    if arg.is_empty() || arg == "-h" || arg == "--help" {
        print!("{}", usage());
        return if arg.is_empty() { ExitCode::from(2) } else { ExitCode::SUCCESS };
    }
    let Some(action) = Action::parse(&arg) else {
        eprintln!("Unknown action `{arg}`.\n\n{}", usage());
        return ExitCode::from(2);
    };
    let path = socket_path();
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Cinder doesn't seem to be running ({}: {e}).", path.display());
            return ExitCode::from(1);
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    if let Err(e) = writeln!(stream, "{}", action.name()) {
        eprintln!("Could not send the action: {e}");
        return ExitCode::from(1);
    }
    let mut reply = String::new();
    let _ = BufReader::new(&stream).read_line(&mut reply);
    match reply.trim() {
        "ok" => ExitCode::SUCCESS,
        "" => {
            eprintln!("No reply from Cinder.");
            ExitCode::from(1)
        }
        other => {
            eprintln!("{other}");
            ExitCode::from(1)
        }
    }
}
