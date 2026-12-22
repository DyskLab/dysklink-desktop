//! Commands phones may run on this PC (`pc-commands`), as on the Mac: the user saves them here, with a name and a
//! command line, in `commands.json` next to the pairings. Phones only see names and IDs, and only phones allowed on
//! their page see them at all. A command runs through `cmd.exe /c` on Windows and `/bin/sh -c` elsewhere, in the home
//! folder, with nothing to read, stderr with stdout, for at most 60 seconds; only the last 4096 bytes go back.

use crate::proto::CommandItem;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MAX_NAME: usize = 60;
pub const MAX_COMMAND: usize = 2_000;
pub const MAX_COMMANDS: usize = 50;
pub const TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_OUTPUT_BYTES: usize = 4_096;
/// `exitCode` when the command didn't run: not allowed, unknown, or the shell didn't start.
pub const NOT_RUN: i32 = -1;
/// `exitCode` when it was stopped after [TIMEOUT].
pub const TIMED_OUT: i32 = -2;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedCommand {
    pub id: String,
    pub name: String,
    pub command: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CommandResult {
    pub id: String,
    pub exit_code: i32,
    pub output: String,
}

/// Why a command couldn't be added.
#[derive(Debug, PartialEq, Eq)]
pub enum AddError {
    Empty,
    TooLong,
    TooMany,
}

impl std::fmt::Display for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            AddError::Empty => "Give it a name and a command line.",
            AddError::TooLong => "The name or the command line is too long.",
            AddError::TooMany => "There are 50 commands already. Remove one first.",
        })
    }
}

pub struct CommandStore {
    file: PathBuf,
    list: Mutex<Vec<SavedCommand>>,
}

impl CommandStore {
    /// The commands in [file]; none when it's missing or unreadable. The Kotlin build kept the same file.
    pub fn load(file: PathBuf) -> CommandStore {
        let list = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        CommandStore {
            file,
            list: Mutex::new(list),
        }
    }

    pub fn list(&self) -> Vec<SavedCommand> {
        self.list.lock().unwrap().clone()
    }

    /// What phones see: names and IDs, never the command lines.
    pub fn items(&self) -> Vec<CommandItem> {
        self.list()
            .into_iter()
            .map(|c| CommandItem {
                id: c.id,
                name: c.name,
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<SavedCommand> {
        self.list
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.id == id)
            .cloned()
    }

    pub fn add(&self, name: &str, command: &str) -> Result<SavedCommand, AddError> {
        let (name, command) = (name.trim(), command.trim());
        if name.is_empty() || command.is_empty() {
            return Err(AddError::Empty);
        }
        if name.chars().count() > MAX_NAME || command.chars().count() > MAX_COMMAND {
            return Err(AddError::TooLong);
        }
        let mut list = self.list.lock().unwrap();
        if list.len() >= MAX_COMMANDS {
            return Err(AddError::TooMany);
        }
        let saved = SavedCommand {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            command: command.into(),
        };
        list.push(saved.clone());
        self.save(&list);
        Ok(saved)
    }

    pub fn remove(&self, id: &str) {
        let mut list = self.list.lock().unwrap();
        list.retain(|c| c.id != id);
        self.save(&list);
    }

    fn save(&self, list: &[SavedCommand]) {
        let Ok(json) = serde_json::to_vec_pretty(list) else {
            return;
        };
        if let Err(error) = write_private(&self.file, &json) {
            log::warn!("Couldn't save the commands: {error}");
        }
    }
}

/// Only this user may read what the commands do.
pub fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(data)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, data)
    }
}

/// The shell with the command line: `cmd.exe /c` on Windows, `/bin/sh -c` elsewhere.
#[cfg(windows)]
fn shell(line: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let comspec = std::env::var("ComSpec")
        .ok()
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "cmd.exe".into());
    let mut process = Command::new(comspec);
    // Raw, as cmd doesn't know the \" that an ordinary argument gets for each quote in it. With /s it takes off just
    // the outer quotes and runs the rest as it was typed.
    process.arg("/s").arg("/c").raw_arg(format!("\"{line}\""));
    process
}

#[cfg(not(windows))]
fn shell(line: &str) -> Command {
    let mut process = Command::new("/bin/sh");
    process.arg("-c").arg(line);
    process
}

/// The last [max] bytes of [bytes], as text, not starting in the middle of a character.
pub fn tail_text(bytes: &[u8], max: usize) -> String {
    let mut start = bytes.len().saturating_sub(max);
    // Skip UTF-8 continuation bytes at the cut.
    while start < bytes.len() && start > 0 && (bytes[start] & 0xC0) == 0x80 {
        start += 1;
    }
    String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// Runs [command] and waits for it, at most [timeout].
pub fn run(command: &SavedCommand, timeout: Duration) -> CommandResult {
    let result = |exit_code, output: String| CommandResult {
        id: command.id.clone(),
        exit_code,
        output,
    };
    let Ok((reader, writer)) = std::io::pipe() else {
        return result(NOT_RUN, "The shell couldn't be started.".into());
    };
    let Ok(writer2) = writer.try_clone() else {
        return result(NOT_RUN, "The shell couldn't be started.".into());
    };
    let mut process = shell(&command.command);
    process
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(writer2);
    if let Some(home) = crate::platform::home_dir().filter(|h| h.is_dir()) {
        process.current_dir(home);
    }
    #[cfg(unix)]
    {
        // Its own process group, so a timeout stops what it started too.
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        process.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(error) => {
            log::warn!("COMMAND_START_FAILED {error}");
            return result(NOT_RUN, "The shell couldn't be started.".into());
        }
    };
    // The process holds the only write ends now, so the reader ends when it (and what it left running) closes them.
    drop(process);
    let output = std::sync::Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = output.clone();
    let reading = std::thread::spawn(move || {
        let mut reader = reader;
        let mut buffer = [0u8; 8192];
        while let Ok(count) = reader.read(&mut buffer) {
            if count == 0 {
                break;
            }
            let mut all = sink.lock().unwrap();
            all.extend_from_slice(&buffer[..count]);
            if all.len() > MAX_OUTPUT_BYTES * 4 {
                let cut = all.len() - MAX_OUTPUT_BYTES;
                all.drain(..cut);
            }
        }
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= timeout => break None,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    if status.is_none() {
        kill_tree(&mut child);
    }
    // Something it left running in the background can keep the output open; that isn't waited for.
    let deadline = Instant::now() + Duration::from_secs(1);
    while !reading.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = tail_text(&output.lock().unwrap(), MAX_OUTPUT_BYTES);
    match status {
        Some(status) => result(status.code().unwrap_or(NOT_RUN), text),
        None => {
            let note = format!("Stopped after {} seconds.", timeout.as_secs());
            result(
                TIMED_OUT,
                format!("{}\n{note}", text.trim_end())
                    .trim_start()
                    .to_string(),
            )
        }
    }
}

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // `--` matters: without it some `kill` programs (procps 3.3.17, on Ubuntu 22.04) read the negative group as -1
        // and kill every process of the user.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .status();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_commands_private_and_checked() {
        let file =
            std::env::temp_dir().join(format!("dysklink-commands-{}.json", uuid::Uuid::new_v4()));
        let store = CommandStore::load(file.clone());
        assert_eq!(store.add(" ", "ls"), Err(AddError::Empty));
        assert_eq!(store.add(&"n".repeat(61), "ls"), Err(AddError::TooLong));
        let saved = store.add("List", " ls -la ").unwrap();
        assert_eq!(saved.command, "ls -la");
        assert_eq!(
            store.items(),
            vec![CommandItem {
                id: saved.id.clone(),
                name: "List".into()
            }]
        );
        let again = CommandStore::load(file.clone());
        assert_eq!(again.get(&saved.id).map(|c| c.name), Some("List".into()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        again.remove(&saved.id);
        assert!(CommandStore::load(file.clone()).list().is_empty());
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn tail_cuts_at_a_character() {
        assert_eq!(tail_text("héllo".as_bytes(), 4), "llo");
        assert_eq!(tail_text(b"abc", 10), "abc");
    }

    /// Quotes reach cmd as they were typed: around a program's path, around an argument, or both.
    #[cfg(windows)]
    #[test]
    fn quotes_reach_cmd() {
        let run = |line: &str| {
            let done = run(&SavedCommand { id: "c".into(), name: "c".into(), command: line.into() }, TIMEOUT);
            (done.exit_code, done.output.trim_end().to_string())
        };
        assert_eq!(run("echo \"a b\""), (0, "\"a b\"".into()));
        let folder = std::env::temp_dir().join(format!("dysk link {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let script = folder.join("say it.cmd");
        std::fs::write(&script, "@echo off\r\necho got %~1\r\nexit /b 4\r\n").unwrap();
        assert_eq!(run(&format!("\"{}\" \"x y\"", script.display())), (4, "got x y".into()));
        assert_eq!(run("echo one& exit 3"), (3, "one".into()));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn runs_with_stderr_and_a_timeout() {
        let command = |line: &str| SavedCommand {
            id: "c".into(),
            name: "c".into(),
            command: line.into(),
        };
        let done = run(&command("echo out; echo err 1>&2; exit 3"), TIMEOUT);
        assert_eq!(done.exit_code, 3);
        assert_eq!(done.output, "out\nerr\n");
        let long = run(&command("printf 'x%.0s' $(seq 1 5000)"), TIMEOUT);
        assert_eq!(long.output.len(), MAX_OUTPUT_BYTES);
        let stopped = run(&command("echo begun; sleep 30"), Duration::from_millis(300));
        assert_eq!(stopped.exit_code, TIMED_OUT);
        assert_eq!(stopped.output, "begun\nStopped after 0 seconds.");
    }
}
