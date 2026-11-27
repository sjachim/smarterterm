//! stlocal's own tools: looking at files and folders, searching, and, after asking the user,
//! running a command for its output or changing a file.
//!
//! Paths are taken relative to the session's folder. Reading needs no permission (the model runs
//! on this machine; nothing leaves it); a command or a change to a file is put to the user first,
//! through the agent pane's permission card.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The most of a file, a listing, a search or a command's output handed to the model at once.
const MAX_TEXT: usize = 24 * 1024;
/// Lines of a file read when the model does not say how many.
const DEFAULT_LINES: usize = 400;
/// How long a command may run.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// Folders a search does not go into.
const SKIPPED_DIRS: &[&str] = &[".git", "target", "node_modules", ".venv", "__pycache__"];

pub const READ_FILE: &str = "read_file";
pub const LIST_DIRECTORY: &str = "list_directory";
pub const SEARCH_FILES: &str = "search_files";
pub const RUN_COMMAND: &str = "run_command_for_output";
pub const WRITE_FILE: &str = "write_file";
pub const EDIT_FILE: &str = "edit_file";

/// The tools' descriptions, as Ollama's chat API takes them.
pub fn specs() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": { "type": "object", "properties": properties, "required": required },
            },
        })
    };
    vec![
        tool(
            READ_FILE,
            "Read a text file. Returns its lines, numbered. Paths are relative to the session's folder.",
            json!({
                "path": { "type": "string", "description": "The file" },
                "offset": { "type": "integer", "description": "First line to read, from 1 (default 1)" },
                "limit": { "type": "integer", "description": "How many lines (default 400)" },
            }),
            &["path"],
        ),
        tool(
            LIST_DIRECTORY,
            "List what is in a folder (folders end with /).",
            json!({ "path": { "type": "string", "description": "The folder (default: the session's folder)" } }),
            &[],
        ),
        tool(
            SEARCH_FILES,
            "Search the text files under a folder for a regular expression (grep -E). Returns file:line: text.",
            json!({
                "pattern": { "type": "string", "description": "Extended regular expression" },
                "path": { "type": "string", "description": "Folder or file to search (default: the session's folder)" },
                "ignore_case": { "type": "boolean" },
            }),
            &["pattern"],
        ),
        tool(
            RUN_COMMAND,
            "Run a shell command to find something out, and get its output back. The user is asked first, and \
             does not see the output in the terminal. Use it to look around (git status, ls, a build or test run). \
             To run a command for the user, in their terminal, use run_command_in_current_shell instead.",
            json!({
                "command": { "type": "string", "description": "The command, run with bash -c in the session's folder" },
                "reason": { "type": "string", "description": "Why, in a few words, shown to the user" },
            }),
            &["command"],
        ),
        tool(
            WRITE_FILE,
            "Create or replace a file with the given text. The user is asked first.",
            json!({
                "path": { "type": "string" },
                "content": { "type": "string", "description": "The whole new text of the file" },
            }),
            &["path", "content"],
        ),
        tool(
            EDIT_FILE,
            "Change a file by replacing one piece of its text with another. old_text must occur exactly once. The user is asked first.",
            json!({
                "path": { "type": "string" },
                "old_text": { "type": "string", "description": "Text now in the file, exactly, including spaces" },
                "new_text": { "type": "string" },
            }),
            &["path", "old_text", "new_text"],
        ),
    ]
}

pub fn is_own(name: &str) -> bool {
    [READ_FILE, LIST_DIRECTORY, SEARCH_FILES, RUN_COMMAND, WRITE_FILE, EDIT_FILE].contains(&name)
}

/// The tools that run commands or change files, left out with `--read-only`.
pub fn changes_things(name: &str) -> bool {
    [RUN_COMMAND, WRITE_FILE, EDIT_FILE].contains(&name)
}

/// A call of one of these tools, worked out before it runs: what the agent pane shows of it, and
/// whether the user must allow it.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub title: String,
    /// ACP's tool kind: read, search, execute or edit.
    pub kind: &'static str,
    /// The file concerned, absolute.
    pub path: Option<PathBuf>,
    /// For a change to a file: its text before (None when it is new) and after.
    pub diff: Option<(Option<String>, String)>,
    pub needs_permission: bool,
    /// The command to run, for an `execute` call.
    pub command: Option<String>,
    /// Why, as the model put it, for an `execute` call.
    pub reason: Option<String>,
}

/// Work out a call, or say why it cannot be made (a missing argument, an edit that does not fit).
pub fn plan(name: &str, args: &Value, cwd: &Path) -> Result<Plan, String> {
    let text = |key: &str| args[key].as_str();
    let required = |key: &str| text(key).ok_or_else(|| format!("{name} needs the argument {key:?}"));
    let path_arg = |key: &str, default: bool| -> Result<PathBuf, String> {
        match text(key).filter(|p| !p.trim().is_empty()) {
            Some(p) => Ok(resolve(cwd, p)),
            None if default => Ok(cwd.to_path_buf()),
            None => Err(format!("{name} needs the argument {key:?}")),
        }
    };
    let simple = |title: String, kind, path: Option<PathBuf>| Plan { title, kind, path, diff: None, needs_permission: false, command: None, reason: None };
    Ok(match name {
        READ_FILE => {
            let path = path_arg("path", false)?;
            simple(format!("Read {}", shown(&path, cwd)), "read", Some(path))
        }
        LIST_DIRECTORY => {
            let path = path_arg("path", true)?;
            simple(format!("List {}", shown(&path, cwd)), "read", Some(path))
        }
        SEARCH_FILES => {
            let pattern = required("pattern")?;
            let path = path_arg("path", true)?;
            simple(format!("Search {} for {pattern:?}", shown(&path, cwd)), "search", Some(path))
        }
        RUN_COMMAND => {
            let command = required("command")?.trim().to_string();
            if command.is_empty() {
                return Err("the command is empty".into());
            }
            // Titled by the command, as the pane shows a command; the reason goes beside it.
            let reason = text("reason").map(str::trim).filter(|r| !r.is_empty()).map(capitalised);
            Plan { title: command.clone(), kind: "execute", path: None, diff: None, needs_permission: true, command: Some(command), reason }
        }
        WRITE_FILE => {
            let path = path_arg("path", false)?;
            let content = required("content")?.to_string();
            let old = std::fs::read_to_string(&path).ok();
            let verb = if old.is_some() { "Replace" } else { "Create" };
            Plan { title: format!("{verb} {}", shown(&path, cwd)), kind: "edit", path: Some(path), diff: Some((old, content)), needs_permission: true, command: None, reason: None }
        }
        EDIT_FILE => {
            let path = path_arg("path", false)?;
            let (old_text, new_text) = (required("old_text")?, required("new_text")?);
            let old = std::fs::read_to_string(&path).map_err(|err| format!("{}: {err}", shown(&path, cwd)))?;
            let new = replace_once(&old, old_text, new_text).map_err(|err| format!("{}: {err}", shown(&path, cwd)))?;
            Plan { title: format!("Edit {}", shown(&path, cwd)), kind: "edit", path: Some(path), diff: Some((Some(old), new)), needs_permission: true, command: None, reason: None }
        }
        other => return Err(format!("{other} is not one of stlocal's tools")),
    })
}

/// Carry out a call worked out by [`plan`] (and allowed, where it must be). Returns the text for
/// the model and whether it failed.
pub fn run(name: &str, args: &Value, plan: &Plan, cwd: &Path) -> (String, bool) {
    let result = match name {
        READ_FILE => read_file(plan.path.as_deref().unwrap_or(cwd), args["offset"].as_u64(), args["limit"].as_u64()),
        LIST_DIRECTORY => list_directory(plan.path.as_deref().unwrap_or(cwd), cwd),
        SEARCH_FILES => search(args["pattern"].as_str().unwrap_or_default(), plan.path.as_deref().unwrap_or(cwd), args["ignore_case"].as_bool() == Some(true), cwd),
        RUN_COMMAND => run_command(plan.command.as_deref().unwrap_or_default(), cwd),
        WRITE_FILE | EDIT_FILE => match (&plan.path, &plan.diff) {
            (Some(path), Some((_, new))) => write(path, new).map(|_| format!("{} done.", plan.title)),
            _ => Err("nothing to write".into()),
        },
        other => Err(format!("{other} is not one of stlocal's tools")),
    };
    match result {
        Ok(text) => (text, false),
        Err(text) => (text, true),
    }
}

fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    let path = match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)).unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    };
    if path.is_absolute() { path } else { cwd.join(path) }
}

/// A path as the user would like to read it: relative to the session's folder where it is inside.
fn shown(path: &Path, cwd: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(rest) if rest.as_os_str().is_empty() => ".".into(),
        Ok(rest) => rest.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn cut(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[... cut here: the rest is too long]");
    }
    text
}

fn read_file(path: &Path, offset: Option<u64>, limit: Option<u64>) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return Err(format!("{} is not a text file", path.display()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let first = offset.unwrap_or(1).max(1) as usize;
    let count = limit.map_or(DEFAULT_LINES, |n| n.max(1) as usize);
    let total = text.lines().count();
    let mut out: String = text.lines().enumerate().skip(first - 1).take(count).map(|(n, line)| format!("{:>5}\t{line}\n", n + 1)).collect();
    if total == 0 {
        out.push_str("(the file is empty)\n");
    } else if first > total {
        out = format!("(the file has only {total} lines)\n");
    } else if first - 1 + count < total {
        out.push_str(&format!("[{total} lines in all; read on with offset {}]\n", first + count));
    }
    Ok(cut(out))
}

fn list_directory(path: &Path, cwd: &Path) -> Result<String, String> {
    let mut names: Vec<String> = std::fs::read_dir(path)
        .map_err(|err| format!("{}: {err}", shown(path, cwd)))?
        .filter_map(Result::ok)
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() { format!("{name}/") } else { name }
        })
        .collect();
    names.sort();
    if names.is_empty() {
        return Ok(format!("{} is empty", shown(path, cwd)));
    }
    Ok(cut(names.join("\n")))
}

fn search(pattern: &str, path: &Path, ignore_case: bool, cwd: &Path) -> Result<String, String> {
    let mut command = Command::new("grep");
    command.args(["-rnIE", "--color=never", "-m", "20"]);
    for dir in SKIPPED_DIRS {
        command.arg(format!("--exclude-dir={dir}"));
    }
    if ignore_case {
        command.arg("-i");
    }
    // Relative to the session's folder, so the matches name files as the model names them.
    let target = path.strip_prefix(cwd).ok().filter(|rest| !rest.as_os_str().is_empty()).map_or(path.to_path_buf(), Path::to_path_buf);
    let target = if path == cwd { PathBuf::from(".") } else { target };
    command.arg("-e").arg(pattern).arg("--").arg(&target).current_dir(cwd).stdin(Stdio::null());
    let output = command.output().map_err(|err| format!("grep could not be run: {err}"))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    match output.status.code() {
        Some(0) => Ok(cut(text.lines().map(|l| l.strip_prefix("./").unwrap_or(l)).collect::<Vec<_>>().join("\n"))),
        Some(1) => Ok("No matches.".into()),
        _ => Err(format!("grep: {}", String::from_utf8_lossy(&output.stderr).trim())),
    }
}

fn run_command(command: &str, cwd: &Path) -> Result<String, String> {
    let mut child = Command::new("bash")
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("bash could not be started: {err}"))?;
    // Read both streams as they come, so a full pipe does not stall the command.
    let reader = |stream: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut data = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.by_ref().take(4 * MAX_TEXT as u64).read_to_end(&mut data);
                // Drain the rest so the command is not stopped by a closed pipe.
                let _ = std::io::copy(&mut stream, &mut std::io::sink());
            }
            data
        })
    };
    let stdout = reader(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let stderr = reader(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|err| err.to_string())? {
            break Some(status);
        }
        if started.elapsed() > COMMAND_TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (out, err) = (stdout.join().unwrap_or_default(), stderr.join().unwrap_or_default());
    let mut text = String::from_utf8_lossy(&out).into_owned();
    if !err.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&err));
    }
    let text = cut(text);
    match status {
        None => Err(format!("{text}\n[stopped after {} seconds]", COMMAND_TIMEOUT.as_secs())),
        Some(status) if status.success() => Ok(if text.trim().is_empty() { "(no output)".into() } else { text }),
        Some(status) => Err(format!("{text}\n[exit status {}]", status.code().map_or("killed by a signal".to_string(), |c| c.to_string()))),
    }
}

fn replace_once(text: &str, old: &str, new: &str) -> Result<String, String> {
    if old.is_empty() {
        return Err("old_text is empty".into());
    }
    match text.matches(old).count() {
        1 => Ok(text.replacen(old, new, 1)),
        0 => Err("old_text is not in the file (it must match exactly, spaces too); read the file again".into()),
        n => Err(format!("old_text occurs {n} times; give more of the text around it")),
    }
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    std::fs::write(path, text).map_err(|err| format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stlocal-tools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {\n    println!(\"hello\");\n}\n").unwrap();
        std::fs::write(dir.join(".git/config"), "hello from git\n").unwrap();
        std::fs::write(dir.join("notes.txt"), (1..=500).map(|n| format!("line {n}\n")).collect::<String>()).unwrap();
        dir
    }

    fn call(name: &str, args: Value, cwd: &Path) -> (String, bool) {
        match plan(name, &args, cwd) {
            Ok(plan) => run(name, &args, &plan, cwd),
            Err(err) => (err, true),
        }
    }

    #[test]
    fn files_are_read_numbered_and_in_pieces() {
        let dir = folder("read");
        let (text, failed) = call(READ_FILE, json!({ "path": "src/main.rs" }), &dir);
        assert!(!failed);
        assert_eq!(text, "    1\tfn main() {\n    2\t    println!(\"hello\");\n    3\t}\n");
        let (text, _) = call(READ_FILE, json!({ "path": "notes.txt" }), &dir);
        assert!(text.contains("  400\tline 400\n") && !text.contains("line 401"));
        assert!(text.ends_with("[500 lines in all; read on with offset 401]\n"));
        let (text, _) = call(READ_FILE, json!({ "path": dir.join("notes.txt"), "offset": 499 }), &dir);
        assert_eq!(text, "  499\tline 499\n  500\tline 500\n");
        assert!(call(READ_FILE, json!({ "path": "missing" }), &dir).1);
        assert!(call(READ_FILE, json!({}), &dir).1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn folders_are_listed_and_searched_without_their_clutter() {
        let dir = folder("search");
        assert_eq!(call(LIST_DIRECTORY, json!({}), &dir).0, ".git/\nnotes.txt\nsrc/");
        let (text, failed) = call(SEARCH_FILES, json!({ "pattern": "HELLO", "ignore_case": true }), &dir);
        assert!(!failed);
        assert_eq!(text, "src/main.rs:2:    println!(\"hello\");");
        assert_eq!(call(SEARCH_FILES, json!({ "pattern": "nowhere-to-be-found" }), &dir).0, "No matches.");
        let plan = plan(SEARCH_FILES, &json!({ "pattern": "x", "path": "src" }), &dir).unwrap();
        assert_eq!((plan.title.as_str(), plan.kind, plan.needs_permission), ("Search src for \"x\"", "search", false));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn commands_and_changes_wait_for_the_user_and_then_run() {
        let dir = folder("change");
        let command = plan(RUN_COMMAND, &json!({ "command": "echo out; echo err >&2; exit 3", "reason": "to see" }), &dir).unwrap();
        assert_eq!((command.title.as_str(), command.kind, command.needs_permission), ("echo out; echo err >&2; exit 3", "execute", true));
        assert_eq!(command.reason.as_deref(), Some("To see"));
        let (text, failed) = run(RUN_COMMAND, &Value::Null, &command, &dir);
        assert!(failed);
        assert_eq!(text, "out\nerr\n\n[exit status 3]");
        let pwd = plan(RUN_COMMAND, &json!({ "command": "pwd" }), &dir).unwrap();
        assert_eq!(pwd.title, "pwd");
        assert_eq!(run(RUN_COMMAND, &Value::Null, &pwd, &dir).0.trim(), dir.display().to_string());

        let args = json!({ "path": "src/main.rs", "old_text": "\"hello\"", "new_text": "\"hi\"" });
        let edit = plan(EDIT_FILE, &args, &dir).unwrap();
        assert_eq!((edit.title.as_str(), edit.kind, edit.needs_permission), ("Edit src/main.rs", "edit", true));
        assert!(edit.diff.as_ref().unwrap().1.contains("println!(\"hi\")"));
        // Nothing changes before it runs.
        assert!(std::fs::read_to_string(dir.join("src/main.rs")).unwrap().contains("hello"));
        assert!(!run(EDIT_FILE, &args, &edit, &dir).1);
        assert!(std::fs::read_to_string(dir.join("src/main.rs")).unwrap().contains("println!(\"hi\")"));
        assert!(plan(EDIT_FILE, &json!({ "path": "src/main.rs", "old_text": "nope", "new_text": "" }), &dir).unwrap_err().contains("not in the file"));
        assert!(plan(EDIT_FILE, &json!({ "path": "notes.txt", "old_text": "line 1", "new_text": "" }), &dir).unwrap_err().contains("occurs"));

        let args = json!({ "path": "new/file.txt", "content": "fresh\n" });
        let create = plan(WRITE_FILE, &args, &dir).unwrap();
        assert_eq!((create.title.as_str(), create.diff.clone().unwrap().0), ("Create new/file.txt", None));
        assert!(!run(WRITE_FILE, &args, &create, &dir).1);
        assert_eq!(std::fs::read_to_string(dir.join("new/file.txt")).unwrap(), "fresh\n");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn every_tool_is_described() {
        let names: Vec<String> = specs().iter().map(|s| s["function"]["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names.len(), 6);
        assert!(names.iter().all(|n| is_own(n)));
    }
}
