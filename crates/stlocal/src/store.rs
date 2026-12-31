//! Conversations kept on disk, so the agent pane's session list can show them and resume one:
//! one JSON file per session under `$XDG_STATE_HOME/smarterterm/stlocal/sessions/` (by default
//! `~/.local/state/...`), written after each turn.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Where the sessions are kept: `STLOCAL_SESSIONS` if set (tests), else under the state home.
pub fn default_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("STLOCAL_SESSIONS").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("smarterterm/stlocal/sessions"))
}

/// A session as kept: what was said (without the system prompt), and what the list shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub id: String,
    pub cwd: PathBuf,
    pub title: String,
    pub updated_at: String,
    pub model: String,
    pub messages: Vec<Value>,
}

impl Saved {
    fn to_json(&self) -> Value {
        json!({
            "sessionId": self.id,
            "cwd": self.cwd,
            "title": self.title,
            "updatedAt": self.updated_at,
            "model": self.model,
            "messages": self.messages,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Saved {
            id: value["sessionId"].as_str()?.to_string(),
            cwd: PathBuf::from(value["cwd"].as_str()?),
            title: value["title"].as_str().unwrap_or_default().to_string(),
            updated_at: value["updatedAt"].as_str().unwrap_or_default().to_string(),
            model: value["model"].as_str().unwrap_or_default().to_string(),
            messages: value["messages"].as_array().cloned().unwrap_or_default(),
        })
    }
}

/// Only ids stlocal makes can name a file: no path separators, nothing hidden.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('.') && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn save(dir: &Path, session: &Saved) -> Result<(), String> {
    if !valid_id(&session.id) {
        return Err(format!("{:?} is not a session id stlocal makes", session.id));
    }
    std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let path = dir.join(format!("{}.json", session.id));
    let temporary = dir.join(format!(".{}.json.tmp", session.id));
    std::fs::write(&temporary, session.to_json().to_string()).map_err(|err| format!("{}: {err}", temporary.display()))?;
    std::fs::rename(&temporary, &path).map_err(|err| format!("{}: {err}", path.display()))
}

pub fn load(dir: &Path, id: &str) -> Result<Saved, String> {
    if !valid_id(id) {
        return Err(format!("there is no session {id:?}"));
    }
    let text = std::fs::read_to_string(dir.join(format!("{id}.json"))).map_err(|_| format!("there is no session {id:?}"))?;
    serde_json::from_str::<Value>(&text).ok().and_then(|v| Saved::from_json(&v)).ok_or_else(|| format!("session {id:?} could not be read"))
}

/// The sessions kept, newest first; only those of `cwd` when it is given.
pub fn list(dir: &Path, cwd: Option<&Path>) -> Vec<Saved> {
    let mut sessions: Vec<Saved> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json") && !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str::<Value>(&text).ok())
        .filter_map(|value| Saved::from_json(&value))
        .filter(|saved| cwd.is_none_or(|cwd| saved.cwd == cwd))
        .collect();
    sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
    sessions
}

/// A new session id, shaped like a UUID as other agents' are (the session list shows the first
/// eight characters to tell sessions apart): mixed from the time, the process and a counter.
pub fn new_id(counter: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
    let mix = |mut z: u64| {
        // splitmix64
        z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let a = mix(now ^ (u64::from(std::process::id()) << 32));
    let b = mix(a ^ counter.wrapping_mul(0xD6E8_FEB8_6659_FD93) ^ now.rotate_left(17));
    // Version 4 and variant bits, as a random UUID has.
    let b = (b & 0x3FFF_FFFF_FFFF_FFFF) | 0x8000_0000_0000_0000;
    let a = (a & 0xFFFF_FFFF_FFFF_0FFF) | 0x0000_0000_0000_4000;
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xFFFF, a & 0xFFFF, b >> 48, b & 0xFFFF_FFFF_FFFF)
}

/// The title of a session: the first line of what the user said first. The agent helper puts its
/// own instructions after the user's words, behind a `---` line; they are left out.
pub fn title_of(first_prompt: &str) -> String {
    let words = user_words(first_prompt);
    let line = words.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut title: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        title.push('…');
    }
    title
}

/// What the user typed, without the instructions the helper adds to a session's first message.
pub fn user_words(prompt: &str) -> &str {
    match prompt.find("\n\n---\n\n") {
        Some(at) => &prompt[..at],
        None => prompt,
    }
}

/// Now, as RFC 3339 in UTC (what ACP's `updatedAt` is).
pub fn now_rfc3339() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    rfc3339(secs)
}

pub(crate) fn rfc3339(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_written_as_rfc3339() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_795_778_645), "2026-11-27T11:24:05Z");
    }

    #[test]
    fn ids_look_like_uuids_and_differ() {
        let (a, b) = (new_id(1), new_id(2));
        assert_ne!(a, b);
        let groups: Vec<usize> = a.split('-').map(str::len).collect();
        assert_eq!(groups, [8, 4, 4, 4, 12]);
        assert!(valid_id(&a) && a.chars().nth(14) == Some('4'));
    }

    #[test]
    fn a_title_is_the_users_first_words() {
        assert_eq!(title_of("Why does make fail?\n\n---\n\n# Working in smarterterm\n..."), "Why does make fail?");
        assert_eq!(title_of("\n  first line\nsecond"), "first line");
        assert_eq!(title_of(&"x".repeat(100)).chars().count(), 81);
    }

    #[test]
    fn sessions_are_kept_listed_newest_first_and_read_back() {
        let dir = std::env::temp_dir().join(format!("stlocal-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let session = |id: &str, cwd: &str, at: &str| Saved {
            id: id.into(),
            cwd: cwd.into(),
            title: format!("about {id}"),
            updated_at: at.into(),
            model: "m".into(),
            messages: vec![json!({ "role": "user", "content": "hi" })],
        };
        save(&dir, &session("a", "/one", "2026-11-27T10:00:00Z")).unwrap();
        save(&dir, &session("b", "/two", "2026-11-27T11:00:00Z")).unwrap();
        save(&dir, &session("c", "/one", "2026-11-27T12:00:00Z")).unwrap();
        let ids = |list: Vec<Saved>| list.into_iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(ids(list(&dir, None)), ["c", "b", "a"]);
        assert_eq!(ids(list(&dir, Some(Path::new("/one")))), ["c", "a"]);
        assert_eq!(load(&dir, "b").unwrap(), session("b", "/two", "2026-11-27T11:00:00Z"));
        assert!(load(&dir, "../b").is_err());
        assert!(save(&dir, &session("../x", "/", "")).is_err());
        assert!(load(&dir, "missing").is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
