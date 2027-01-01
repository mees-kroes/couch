//! Commands for whoever runs this: `couch admin ...`. They use the state folder only, so they need no secrets.
use std::{
    io::{BufRead, IsTerminal, Write},
    path::Path,
    process::{Command, Stdio},
};

use jiff::Timestamp;

use crate::{
    config::Secret,
    diary::clean_terminal_text,
    error::{StoreError, StoreResult},
    keep::Keep,
    server::{CACHE_FILE, KEEP_FILE},
    store::Store,
};

/// Where the running service leaves the names of its households.
pub const HOUSEHOLDS: &str = "households";

pub const USAGE: &str = "usage:
  couch                                   run the service
  couch scenes [socket]                   turn one coded picture into a JPEG over a Unix socket
  couch admin households                  list the households
  couch admin code <household>            make a new code to connect devices with, and show it once
  couch admin devices <household>         list the connected devices
  couch admin remove-device <household> <device>
  couch admin password <household>        set the AIOStreams password, asked for on a prompt
  couch admin troubles [--new] [--json]   list recorded troubles (newest first)
  couch admin trouble <T-id> [--done \"what was repaired\"]
  couch admin plays [--days 7]            list recent plays and how they went
  couch admin diary [--hours 24]          overview of plays, routes, sources and troubles
  couch admin day [YYYY-MM-DD] [--json] [--short] [--zone <IANA>]  plain daily report";

fn problem(text: &str) -> StoreError {
    StoreError::Io(std::io::Error::other(text.to_owned()))
}

/// Shows what someone types again, also when something went wrong in between.
struct Quiet;

impl Quiet {
    fn start() -> StoreResult<Self> {
        if echo("-echo")? {
            Ok(Self)
        } else {
            Err(problem("cannot hide what is typed on this terminal"))
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // There is nothing left to do when even this fails.
        echo("echo").ok();
    }
}

fn echo(mode: &str) -> StoreResult<bool> {
    Ok(Command::new("stty")
        .arg(mode)
        .stdin(Stdio::inherit())
        .status()?
        .success())
}

fn ask_password(out: &mut impl Write) -> StoreResult<Secret> {
    let input = std::io::stdin();
    let mut line = String::new();
    if input.is_terminal() {
        let _quiet = Quiet::start()?;
        write!(out, "Password: ")?;
        out.flush()?;
        input.lock().read_line(&mut line)?;
        writeln!(out)?;
    } else {
        input.lock().read_line(&mut line)?;
    }
    let password = line.trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        return Err(problem("nothing was typed, so nothing changed"));
    }
    Ok(Secret::new(password))
}

fn day(at_ms: i64) -> String {
    let at = Timestamp::from_millisecond(at_ms).unwrap_or(Timestamp::UNIX_EPOCH);
    at.to_string()
        .chars()
        .take(16)
        .collect::<String>()
        .replace('T', " ")
}

/// Writes what someone asked for to `out`. An error says what to do instead.
pub fn run(state_dir: &Path, words: &[&str], out: &mut impl Write) -> StoreResult<()> {
    if crate::diary::read::run(state_dir, words, out)? {
        return Ok(());
    }
    let cache_path = state_dir.join(CACHE_FILE);
    if !cache_path.exists() {
        return Err(problem(
            "nothing here yet: start the service once first, and check COUCH_STATE_DIR",
        ));
    }
    let held = Store::open(&cache_path)?
        .fact(HOUSEHOLDS)?
        .unwrap_or_default();
    let households: Vec<&str> = held.split(',').filter(|label| !label.is_empty()).collect();
    let known = |label: &str| {
        if households.contains(&label) {
            Ok(())
        } else {
            Err(problem("no such household, see: couch admin households"))
        }
    };
    let keep = Keep::open(&state_dir.join(KEEP_FILE))?;
    match words {
        ["households"] => {
            for label in &households {
                writeln!(out, "{}", clean_terminal_text(label, false))?;
            }
        }
        ["code", household] => {
            known(household)?;
            let code = keep.new_code(household)?;
            let (first, last) = code.split_at_checked(4).unwrap_or((&code, ""));
            writeln!(out, "{first} {last}")?;
            writeln!(
                out,
                "Shown only now. The code before it no longer works. Connected devices stay connected."
            )?;
        }
        ["devices", household] => {
            known(household)?;
            for device in keep.devices(household)? {
                writeln!(
                    out,
                    "{}  used {}  added {}  {}",
                    clean_terminal_text(&device.id, false),
                    day(device.seen_at),
                    day(device.made_at),
                    clean_terminal_text(&device.name, false)
                )?;
            }
        }
        ["remove-device", household, device] => {
            known(household)?;
            let was_connected = keep.remove_device(household, device)?;
            // Who logged out is no longer connected, but the logbook still knows the device.
            let was_known = crate::diary::forget_device_in_state_dir(state_dir, household, device);
            if !was_connected && !was_known {
                return Err(problem("no such device in this household"));
            }
            writeln!(out, "Removed.")?;
        }
        ["password", household] => {
            known(household)?;
            let password = ask_password(out)?;
            keep.save_password(household, &password)?;
            writeln!(out, "Saved. The service uses it within five minutes.")?;
        }
        _ => return Err(problem(USAGE)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(dir: &Path, words: &[&str]) -> StoreResult<String> {
        let mut out = Vec::new();
        run(dir, words, &mut out)?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn codes_and_devices_from_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        assert!(said(dir.path(), &["households"]).is_err());
        Store::open(&dir.path().join(CACHE_FILE))
            .unwrap()
            .save_fact(HOUSEHOLDS, "home,other")
            .unwrap();
        assert_eq!(said(dir.path(), &["households"]).unwrap(), "home\nother\n");
        let shown = said(dir.path(), &["code", "home"]).unwrap();
        let keep = Keep::open(&dir.path().join(KEEP_FILE)).unwrap();
        assert_eq!(
            keep.household_of_code(shown.lines().next().unwrap())
                .unwrap()
                .as_deref(),
            Some("home")
        );
        keep.add_device("home", "TV").unwrap().unwrap();
        let listed = said(dir.path(), &["devices", "home"]).unwrap();
        assert!(listed.trim_end().ends_with("TV"));
        assert_eq!(said(dir.path(), &["devices", "other"]).unwrap(), "");
        let id = listed.split_whitespace().next().unwrap();
        assert!(said(dir.path(), &["remove-device", "other", id]).is_err());
        assert!(said(dir.path(), &["remove-device", "home", id]).is_ok());
        for wrong in [
            &["code", "nobody"][..],
            &["code"],
            &["password", "home", "hunter2"],
            &[],
        ] {
            assert!(said(dir.path(), wrong).is_err());
        }
    }
}
