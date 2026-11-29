//! The new-tab menu as the settings lay it out (`newTabMenu`, as in Windows Terminal): profiles
//! in an order of the user's choosing, lines between them, folders, and actions.

use serde_json::Value;

use crate::{Action, Profile};

/// One entry of the new-tab menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewTabEntry {
    /// A profile, by its place among the settings' profiles.
    Profile(usize),
    /// A line between what is above and below.
    Separator,
    /// A menu of its own, opened from this one.
    Folder { name: String, entries: Vec<NewTabEntry> },
    /// Something the terminal does (the settings, the command palette), under `name` if one
    /// is given and its usual title otherwise.
    Action { action: Action, name: Option<String> },
}

/// Whether `text` is what `pattern` asks for: a regular expression that has to cover all of
/// it, or, when the pattern is not one, the very text.
fn covers(pattern: &str, text: &str) -> bool {
    match regex::Regex::new(&format!("^(?:{pattern})$")) {
        Ok(pattern) => pattern.is_match(text),
        Err(_) => pattern == text,
    }
}

/// The profiles an entry of type `matchProfiles` asks for: those whose name, source and
/// command line are all what the entry says of them (what it does not mention is not looked at).
fn matched(entry: &Value, profiles: &[Profile]) -> Vec<usize> {
    let wanted = |key: &str| entry.get(key).and_then(Value::as_str);
    let (name, source, commandline) = (wanted("name"), wanted("source"), wanted("commandline"));
    if name.is_none() && source.is_none() && commandline.is_none() {
        return Vec::new();
    }
    let is = |pattern: Option<&str>, text: Option<&str>| pattern.is_none_or(|pattern| text.is_some_and(|text| covers(pattern, text)));
    (0..profiles.len())
        .filter(|&at| {
            let profile = &profiles[at];
            is(name, Some(&profile.name)) && is(source, profile.source.as_deref()) && is(commandline, profile.commandline.as_deref())
        })
        .collect()
}

/// The profile an entry of type `profile` names, by name or guid.
fn named(entry: &Value, profiles: &[Profile]) -> Option<usize> {
    let wanted = entry.get("profile").and_then(Value::as_str)?;
    profiles.iter().position(|profile| profile.name == wanted || profile.guid.as_deref() == Some(wanted))
}

/// Every profile the entries put somewhere by name or by a match, folders included: what
/// `remainingProfiles` leaves out.
fn placed(entries: &[Value], profiles: &[Profile], found: &mut Vec<usize>) {
    for entry in entries {
        match entry.get("type").and_then(Value::as_str) {
            Some("profile") => found.extend(named(entry, profiles)),
            Some("matchProfiles") => found.extend(matched(entry, profiles)),
            Some("folder") => {
                if let Some(inner) = entry.get("entries").and_then(Value::as_array) {
                    placed(inner, profiles, found);
                }
            }
            _ => {}
        }
    }
}

struct Reader<'a> {
    profiles: &'a [Profile],
    /// The profiles `remainingProfiles` stands for; taken by the first such entry.
    remaining: Option<Vec<usize>>,
    warnings: &'a mut Vec<String>,
}

impl Reader<'_> {
    fn read(&mut self, entries: &[Value]) -> Vec<NewTabEntry> {
        let mut menu = Vec::new();
        for entry in entries {
            match entry.get("type").and_then(Value::as_str) {
                Some("profile") => match named(entry, self.profiles) {
                    Some(at) => menu.push(NewTabEntry::Profile(at)),
                    None => self.warnings.push(format!(
                        "\"newTabMenu\": there is no profile {} to show",
                        entry.get("profile").map_or_else(|| "(none named)".to_string(), Value::to_string)
                    )),
                },
                Some("separator") => menu.push(NewTabEntry::Separator),
                Some("remainingProfiles") => match self.remaining.take() {
                    Some(remaining) => menu.extend(remaining.into_iter().map(NewTabEntry::Profile)),
                    None => self.warnings.push("\"newTabMenu\": \"remainingProfiles\" is used once; the second one shows nothing".to_string()),
                },
                Some("matchProfiles") => menu.extend(matched(entry, self.profiles).into_iter().map(NewTabEntry::Profile)),
                Some("folder") => {
                    let inner = entry.get("entries").and_then(Value::as_array).map(|inner| self.read(inner)).unwrap_or_default();
                    let name = entry.get("name").and_then(Value::as_str).filter(|name| !name.trim().is_empty()).unwrap_or("Folder").to_string();
                    let allow_empty = entry.get("allowEmpty").and_then(Value::as_bool).unwrap_or(false);
                    let inline = entry.get("inline").and_then(Value::as_str) == Some("auto");
                    match inner.len() {
                        0 if !allow_empty => {}
                        // A folder that holds one thing can stand aside for it.
                        1 if inline => menu.extend(inner),
                        _ => menu.push(NewTabEntry::Folder { name, entries: inner }),
                    }
                }
                Some("action") => {
                    let id = entry.get("id").and_then(Value::as_str);
                    match id.and_then(Action::from_id) {
                        Some(action) => {
                            let name = entry.get("name").and_then(Value::as_str).filter(|name| !name.trim().is_empty()).map(str::to_string);
                            menu.push(NewTabEntry::Action { action, name });
                        }
                        None => self.warnings.push(format!("\"newTabMenu\": there is no action {} to show", id.map_or_else(|| "(no \"id\")".to_string(), |id| format!("\"{id}\"")))),
                    }
                }
                other => self.warnings.push(format!(
                    "\"newTabMenu\": an entry of type {} is not known; use \"profile\", \"separator\", \"folder\", \"matchProfiles\", \"remainingProfiles\" or \"action\"",
                    other.map_or_else(|| "(none)".to_string(), |other| format!("\"{other}\""))
                )),
            }
        }
        menu
    }
}

/// The menu a `newTabMenu` value lays out over these profiles. Without one (or with something
/// that is no list), every profile in its order, as `[ { "type": "remainingProfiles" } ]` says it.
pub fn resolve(value: Option<&Value>, profiles: &[Profile], warnings: &mut Vec<String>) -> Vec<NewTabEntry> {
    let everything = || (0..profiles.len()).map(NewTabEntry::Profile).collect();
    let entries = match value {
        None => return everything(),
        Some(Value::Array(entries)) => entries,
        Some(other) => {
            warnings.push(format!("\"newTabMenu\": {other} is not a list of entries"));
            return everything();
        }
    };
    let mut found = Vec::new();
    placed(entries, profiles, &mut found);
    let remaining = (0..profiles.len()).filter(|at| !found.contains(at)).collect();
    Reader { profiles, remaining: Some(remaining), warnings }.read(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Machine, Settings};
    use NewTabEntry::{Folder, Profile as P, Separator};

    fn settings(menu: &str) -> Settings {
        let machine = Machine { etc_shells: "/bin/bash\n/bin/zsh\n".into(), ..Default::default() };
        let file = format!(
            r#"{{ "profiles": {{ "list": [
                {{ "name": "Logs", "commandline": "journalctl -f" }},
                {{ "name": "Box one", "guid": "{{1}}", "commandline": "ssh one", "source": "tool" }},
                {{ "name": "Box two", "commandline": "ssh two", "source": "tool" }},
                {{ "name": "Gone", "hidden": true }} ] }} {menu} }}"#
        );
        Settings::parse(&file, &machine)
    }

    #[test]
    fn without_a_layout_every_profile_is_listed() {
        let plain = settings("");
        assert_eq!(plain.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Bash", "Zsh", "Logs", "Box one", "Box two"]);
        assert_eq!(plain.new_tab_menu, [P(0), P(1), P(2), P(3), P(4)]);
        assert_eq!(settings(r#", "newTabMenu": [ { "type": "remainingProfiles" } ]"#).new_tab_menu, plain.new_tab_menu);
        let wrong = settings(r#", "newTabMenu": "all of them""#);
        assert!(wrong.new_tab_menu == plain.new_tab_menu && wrong.warnings.len() == 1);
    }

    #[test]
    fn a_layout_orders_groups_and_adds_to_the_menu() {
        let laid_out = settings(
            r#", "newTabMenu": [
                { "type": "profile", "profile": "Zsh" },
                { "type": "separator" },
                { "type": "folder", "name": "Hosts", "entries": [ { "type": "matchProfiles", "commandline": "ssh .*" } ] },
                { "type": "folder", "name": "One thing", "inline": "auto", "entries": [ { "type": "profile", "profile": "{1}" } ] },
                { "type": "folder", "name": "Nothing", "entries": [ { "type": "matchProfiles", "source": "nobody" } ] },
                { "type": "folder", "name": "Kept empty", "allowEmpty": true, "entries": [] },
                { "type": "remainingProfiles" },
                { "type": "action", "id": "Terminal.OpenSettingsUI", "name": "Preferences" },
                { "type": "action", "id": "Terminal.ToggleCommandPalette" } ]"#,
        );
        assert_eq!(laid_out.warnings, Vec::<String>::new());
        assert_eq!(
            laid_out.new_tab_menu,
            [
                P(1),
                Separator,
                Folder { name: "Hosts".into(), entries: vec![P(3), P(4)] },
                P(3),
                Folder { name: "Kept empty".into(), entries: vec![] },
                // What is placed nowhere else, in the profiles' own order.
                P(0),
                P(2),
                NewTabEntry::Action { action: Action::OpenSettings, name: Some("Preferences".into()) },
                NewTabEntry::Action { action: Action::CommandPalette, name: None },
            ]
        );
    }

    #[test]
    fn matches_are_whole_and_mistakes_are_said() {
        // A pattern has to cover the whole text; all that an entry names has to fit.
        let by = |entry: &str| settings(&format!(r#", "newTabMenu": [ {entry} ]"#)).new_tab_menu;
        assert_eq!(by(r#"{ "type": "matchProfiles", "name": "Box" }"#), []);
        assert_eq!(by(r#"{ "type": "matchProfiles", "name": "Box.*" }"#), [P(3), P(4)]);
        assert_eq!(by(r#"{ "type": "matchProfiles", "source": "tool", "name": ".*two" }"#), [P(4)]);
        assert_eq!(by(r#"{ "type": "matchProfiles", "source": "smarterterm\\.shells" }"#), [P(0), P(1)]);
        assert_eq!(by(r#"{ "type": "matchProfiles" }"#), []);
        // What is not a pattern is compared as it is.
        assert!(covers("C++ (old", "C++ (old") && !covers("C++ (old", "C++ (older"));
        let wrong = settings(
            r#", "newTabMenu": [ { "type": "profile", "profile": "Gone" }, { "type": "remainingProfiles" }, { "type": "remainingProfiles" },
                { "type": "action", "id": "Terminal.NoSuchThing" }, { "type": "submenu" }, { "profile": "Bash" } ]"#,
        );
        assert_eq!(wrong.new_tab_menu, [P(0), P(1), P(2), P(3), P(4)]);
        assert_eq!(wrong.warnings.len(), 5, "{:?}", wrong.warnings);
        assert!(wrong.warnings[0].contains("no profile \"Gone\"") && wrong.warnings[2].contains("\"Terminal.NoSuchThing\"") && wrong.warnings[3].contains("\"submenu\""));
    }
}
