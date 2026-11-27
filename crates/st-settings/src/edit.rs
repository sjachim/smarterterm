//! Changing one value in the settings file without disturbing the rest.
//!
//! The file belongs to the user: it has comments, an order and a layout of its own. A settings
//! window that rewrote it from parsed data would lose all of that, so a change is made in the
//! text itself: the value at a path is replaced where it stands, or a member is added at the
//! top of its object, and every other byte stays as written.

use serde_json::{Value, json};

use crate::{Action, Color, ColorScheme, KeyBindings, KeyChord, Machine, Settings, jsonc};

/// One member of an object, by where it is in the text.
struct Member {
    key: String,
    key_start: usize,
    value_start: usize,
    value_end: usize,
}

/// Set the member at `path` (keys from the top of the document down) to `value`, or remove it
/// with `None`. Objects on the way that do not exist are made. Everything else in `text`,
/// comments included, is returned unchanged.
///
/// `Err` says why the document cannot take the change: it is not a JSON object, or something on
/// the path is there but is not an object.
pub fn set(text: &str, path: &[&str], value: Option<&Value>) -> Result<String, String> {
    set_text(text, path, value.map(render).as_deref())
}

/// [`set`] with the value already written out as JSON text (`None` removes the member).
fn set_text(text: &str, path: &[&str], value: Option<&str>) -> Result<String, String> {
    if path.is_empty() {
        return Err("no setting was named".into());
    }
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let start = skip_space(bytes, 0);
    if start == bytes.len() {
        let Some(value) = value else { return Ok(text.to_string()) };
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("{{\n    {}\n}}\n", member(path, value)));
        return Ok(out);
    }
    if bytes[start] != b'{' {
        return Err("the settings file is not a JSON object".into());
    }
    set_in(text, bytes, start, path, value)
}

/// [`set`] inside the object that opens at `open`, wherever in the document that is.
fn set_in(text: &str, bytes: &[u8], mut open: usize, path: &[&str], value: Option<&str>) -> Result<String, String> {
    let Some((last, parents)) = path.split_last() else { return Err("no setting was named".into()) };
    // Walk down to the object that holds the member.
    for (depth, key) in parents.iter().enumerate() {
        let (members, _) = members(bytes, open)?;
        match members.iter().find(|m| m.key == *key) {
            Some(found) if bytes[found.value_start] == b'{' => open = found.value_start,
            Some(_) => return Err(format!("\"{key}\" is not an object in the settings file")),
            None => {
                // The rest of the path does not exist: add it whole, here.
                let Some(value) = value else { return Ok(text.to_string()) };
                return Ok(insert(text, bytes, open, &members, &member(&path[depth..], value)));
            }
        }
    }
    let (members, _) = members(bytes, open)?;
    match (members.iter().position(|m| m.key == *last), value) {
        (Some(index), Some(value)) => {
            let found = &members[index];
            Ok(format!("{}{}{}", &text[..found.value_start], value, &text[found.value_end..]))
        }
        (Some(index), None) => Ok(remove(text, bytes, &members[index])),
        (None, Some(value)) => Ok(insert(text, bytes, open, &members, &member(&[last], value))),
        (None, None) => Ok(text.to_string()),
    }
}

/// Set a member of the profile called `name` (`path` leads to it from the profile, as in
/// [`set`]), or remove it with `None`. The profile is looked for in `profiles.list`, or in
/// `profiles` where that is written as a plain list. A profile that is not in the file, which
/// is how the profiles smarterterm finds by itself start out, gets an entry of its own at the
/// end of the list: `{ "name": name, ... }`, which is how the file changes such a profile.
pub fn set_in_profile(text: &str, name: &str, path: &[&str], value: Option<&Value>) -> Result<String, String> {
    if path.is_empty() {
        return Err("no setting was named".into());
    }
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let value = value.map(render);
    let value = value.as_deref();
    let entry = |value: &str| format!("{{ {}, {} }}", member(&["name"], &render(&Value::String(name.to_string()))), member(path, value));
    // Without a list to look in, the list is made with the profile's entry in it.
    let fresh = |list_path: &[&str]| match value {
        Some(value) => set_text(text, list_path, Some(&format!("[ {} ]", entry(value)))),
        None => Ok(text.to_string()),
    };
    let Some(list) = profile_list(bytes)? else { return fresh(&["profiles", "list"]) };

    // The profile is the object in the list whose "name" is the one asked for.
    if let Some((_, (start, _))) = named(bytes, list)?.into_iter().find(|(named, _)| named.as_deref() == Some(name)) {
        return set_in(text, bytes, start, path, value);
    }
    let Some(value) = value else { return Ok(text.to_string()) };
    append(text, bytes, list, &entry(value))
}

/// Where the list of profiles opens: `profiles.list`, or `profiles` where that is written as a
/// plain list. `None` if the file has neither (an empty file included).
fn profile_list(bytes: &[u8]) -> Result<Option<usize>, String> {
    let start = skip_space(bytes, 0);
    if bytes.get(start) != Some(&b'{') {
        return if start == bytes.len() { Ok(None) } else { Err("the settings file is not a JSON object".into()) };
    }
    let (top, _) = members(bytes, start)?;
    match top.iter().find(|m| m.key == "profiles") {
        None => Ok(None),
        Some(profiles) if bytes[profiles.value_start] == b'[' => Ok(Some(profiles.value_start)),
        Some(profiles) if bytes[profiles.value_start] == b'{' => {
            let (inside, _) = members(bytes, profiles.value_start)?;
            match inside.iter().find(|m| m.key == "list") {
                None => Ok(None),
                Some(list) if bytes[list.value_start] == b'[' => Ok(Some(list.value_start)),
                Some(_) => Err("\"list\" under \"profiles\" is not a list in the settings file".into()),
            }
        }
        Some(_) => Err("\"profiles\" is neither an object nor a list in the settings file".into()),
    }
}

/// Where the entry of the profile called `name` is in the list of profiles, if it has one.
fn profile_at(bytes: &[u8], name: &str) -> Result<Option<(usize, usize)>, String> {
    let Some(list) = profile_list(bytes)? else { return Ok(None) };
    Ok(named(bytes, list)?.into_iter().find(|(named, _)| named.as_deref() == Some(name)).map(|(_, at)| at))
}

/// What the file says about the profile called `name`: its entry in the list of profiles, or
/// `None` where it has none (a profile smarterterm found and the file never changed).
pub fn profile_entry(text: &str, name: &str) -> Result<Option<serde_json::Map<String, Value>>, String> {
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let Some((start, end)) = profile_at(bytes, name)? else { return Ok(None) };
    match serde_json::from_slice(&bytes[start..end]) {
        Ok(Value::Object(entry)) => Ok(Some(entry)),
        _ => Err(format!("the entry of \"{name}\" in the settings file cannot be read")),
    }
}

/// Add a profile, `entry` being all the file is to say about it (a "name" among it), at the end
/// of the list of profiles. A profile of that name already in the file is an error.
pub fn add_profile(text: &str, entry: &serde_json::Map<String, Value>) -> Result<String, String> {
    let Some(Value::String(name)) = entry.get("name") else { return Err("a profile needs a name".into()) };
    if name.trim().is_empty() {
        return Err("a profile needs a name".into());
    }
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    if profile_at(bytes, name)?.is_some() {
        return Err(format!("there is already a profile called \"{name}\""));
    }
    // "name" and "guid" first, as Windows Terminal writes them; the rest in their order.
    let first = ["name", "guid"];
    let ordered = first.iter().filter_map(|key| entry.get_key_value(*key)).chain(entry.iter().filter(|(key, _)| !first.contains(&key.as_str())));
    let inside: Vec<String> = ordered.map(|(key, value)| format!("{}: {}", render(&json!(key)), render(value))).collect();
    let entry = format!("{{ {} }}", inside.join(", "));
    match profile_list(bytes)? {
        Some(list) => append(text, bytes, list, &entry),
        None => set_text(text, &["profiles", "list"], Some(&format!("[ {entry} ]"))),
    }
}

/// Add a copy of `from` called `name`, with the identity `guid`: what the file says about
/// `from`, and its command line where that came from elsewhere (a profile smarterterm found),
/// since the copy is not found again.
pub fn duplicate_profile(text: &str, from: &crate::Profile, name: &str, guid: &str) -> Result<String, String> {
    let mut entry = profile_entry(text, &from.name)?.unwrap_or_default();
    for key in ["name", "guid", "source", "hidden"] {
        entry.remove(key);
    }
    entry.insert("name".into(), json!(name));
    entry.insert("guid".into(), json!(guid));
    if !entry.contains_key("commandline")
        && let Some(commandline) = &from.commandline
    {
        entry.insert("commandline".into(), json!(commandline));
    }
    add_profile(text, &entry)
}

/// Take the entry of the profile called `name` out of the list of profiles. A profile
/// smarterterm finds by itself comes back without one: that is hidden instead.
pub fn remove_profile(text: &str, name: &str) -> Result<String, String> {
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    Ok(match profile_at(bytes, name)? {
        Some((start, end)) => remove_element(text, bytes, start, end),
        None => text.to_string(),
    })
}

/// Put the hidden profile `profile` back in the new-tab menu. A profile smarterterm found, whose
/// entry then says nothing more, needs no entry at all.
pub fn show_profile(text: &str, profile: &crate::Profile) -> Result<String, String> {
    let shown = set_in_profile(text, &profile.name, &["hidden"], None)?;
    let bare = profile_entry(&shown, &profile.name)?.is_some_and(|entry| entry.len() == 1);
    if profile.source.is_some() && bare { remove_profile(&shown, &profile.name) } else { Ok(shown) }
}

/// Call the profile `old` `new` instead, in its entry and in "defaultProfile" where that names
/// it. Only a profile with an entry in the file can be renamed.
pub fn rename_profile(text: &str, old: &str, new: &str) -> Result<String, String> {
    if new.trim().is_empty() {
        return Err("a profile needs a name".into());
    }
    if old == new {
        return Ok(text.to_string());
    }
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    if profile_at(bytes, new)?.is_some() {
        return Err(format!("there is already a profile called \"{new}\""));
    }
    let Some((start, _)) = profile_at(bytes, old)? else {
        return Err(format!("\"{old}\" is not a profile of the settings file"));
    };
    let renamed = set_in(text, bytes, start, &["name"], Some(&render(&json!(new))))?;
    let named_default = serde_json::from_str::<Value>(&jsonc::to_json(&renamed))
        .ok()
        .and_then(|doc| doc.get("defaultProfile").and_then(Value::as_str).map(|wanted| wanted == old))
        .unwrap_or(false);
    if named_default { set(&renamed, &["defaultProfile"], Some(&json!(new))) } else { Ok(renamed) }
}

/// Make `chord` do `action`, or nothing with `None`. What the file said about the key before,
/// in `keybindings` or as the `keys` of an entry in `actions`, is taken out; an entry
/// `{ "id": ..., "keys": ... }` is added at the end of `keybindings` only where the defaults do
/// not already do what is asked. So putting a key back as it was leaves no trace in the file.
pub fn bind_key(text: &str, chord: &KeyChord, action: Option<Action>) -> Result<String, String> {
    let mut text = text.to_string();
    while let Some(edited) = without_key_entry(&text, chord)? {
        text = edited;
    }
    if bound(&text).action_for(chord) != action {
        let entry = json!({ "id": action.map(|action| action.id()), "keys": chord.notation() });
        text = push(&text, "keybindings", &render(&entry))?;
    }
    // A key the file's notation cannot say would be written and then not be found.
    if bound(&text).action_for(chord) != action {
        return Err(format!("{} cannot be written in the settings file", chord.label()));
    }
    Ok(text)
}

/// Add `entry` (JSON text) at the end of the list `key` at the top of the document. Without
/// that list, one is made: one entry per line, indented like the members beside it.
fn push(text: &str, key: &str, entry: &str) -> Result<String, String> {
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let start = skip_space(bytes, 0);
    let top = match bytes.get(start) {
        Some(b'{') => members(bytes, start)?.0,
        _ => Vec::new(),
    };
    match top.iter().find(|m| m.key == key) {
        Some(list) if bytes[list.value_start] == b'[' => append(text, bytes, list.value_start, entry),
        Some(_) => Err(format!("\"{key}\" is not a list in the settings file")),
        None => {
            let indent = top
                .first()
                .and_then(|first| {
                    let line_start = text[..first.key_start].rfind('\n').map_or(0, |n| n + 1);
                    let lead = &text[line_start..first.key_start];
                    lead.trim().is_empty().then(|| lead.to_string())
                })
                .unwrap_or_else(|| "    ".into());
            set_text(text, &[key], Some(&format!("[\n{indent}{indent}{entry}\n{indent}]")))
        }
    }
}

/// Where the object called `name` is in the list `key` at the top of the document (`schemes`),
/// as the byte range of the object. `None` if the file has no such list or no such object.
fn named_in_top_list(bytes: &[u8], key: &str, name: &str) -> Result<Option<(usize, usize)>, String> {
    let start = skip_space(bytes, 0);
    if bytes.get(start) != Some(&b'{') {
        return if start == bytes.len() { Ok(None) } else { Err("the settings file is not a JSON object".into()) };
    }
    let (top, _) = members(bytes, start)?;
    let list = match top.iter().find(|m| m.key == key) {
        None => return Ok(None),
        Some(list) if bytes[list.value_start] == b'[' => list.value_start,
        Some(_) => return Err(format!("\"{key}\" is not a list in the settings file")),
    };
    named(bytes, list)?.into_iter().find(|(named, _)| named.as_deref() == Some(name)).map(|(_, at)| Ok(at)).transpose()
}

/// An object of a list: its "name", if it has one, and where it is in the text.
type Named = (Option<String>, (usize, usize));

/// The objects of the list at `open`, each with its "name" if it has one.
fn named(bytes: &[u8], open: usize) -> Result<Vec<Named>, String> {
    let mut found = Vec::new();
    for (start, end) in elements(bytes, open)?.0 {
        if bytes[start] == b'{' {
            let (inside, _) = members(bytes, start)?;
            let name = inside.iter().find(|m| m.key == "name").and_then(|m| serde_json::from_slice::<String>(&bytes[m.value_start..m.value_end]).ok());
            found.push((name, (start, end)));
        }
    }
    Ok(found)
}

/// Add a colour scheme to `schemes`, written out in full. A scheme of that name already in the
/// file is an error; one of the built-in names replaces the built-in scheme.
pub fn add_scheme(text: &str, scheme: &ColorScheme) -> Result<String, String> {
    let clean = jsonc::to_json(text);
    if named_in_top_list(clean.as_bytes(), "schemes", &scheme.name)?.is_some() {
        return Err(format!("there is already a scheme called \"{}\"", scheme.name));
    }
    let mut entry = format!("{{ \"name\": {}", render(&json!(scheme.name)));
    for (key, _) in ColorScheme::SLOTS {
        let color = scheme.get(key).expect("every slot has a colour");
        entry.push_str(&format!(", \"{key}\": \"{}\"", color.hex()));
    }
    entry.push_str(" }");
    push(text, "schemes", &entry)
}

/// Set one colour (`key` as the file names it, such as `"brightRed"`) of the scheme called
/// `name` in `schemes`. Only a scheme written in the file can be changed: a built-in one is
/// first copied under a name of its own with [`add_scheme`].
pub fn set_scheme_color(text: &str, name: &str, key: &str, color: Color) -> Result<String, String> {
    if !ColorScheme::SLOTS.iter().any(|(slot, _)| *slot == key) {
        return Err(format!("\"{key}\" is not a colour of a scheme"));
    }
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let Some((start, _)) = named_in_top_list(bytes, "schemes", name)? else {
        return Err(format!("\"{name}\" is not a scheme of the settings file; duplicate it to change it"));
    };
    set_in(text, bytes, start, &[key], Some(&render(&json!(color.hex()))))
}

/// Take the scheme called `name` out of `schemes`. Nothing happens if it is not there.
pub fn remove_scheme(text: &str, name: &str) -> Result<String, String> {
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    Ok(match named_in_top_list(bytes, "schemes", name)? {
        Some((start, end)) => remove_element(text, bytes, start, end),
        None => text.to_string(),
    })
}

/// Call the scheme `old` in `schemes` `new` instead, and every `colorScheme` that names it (in
/// `profiles.defaults` and in each profile's entry, either form: a name, or `{ "dark": ...,
/// "light": ... }`) follows it. Only a scheme written in the file can be renamed; a name another
/// scheme of the file has is refused (the caller also keeps the built-in names out).
pub fn rename_scheme(text: &str, old: &str, new: &str) -> Result<String, String> {
    if new.trim().is_empty() {
        return Err("a scheme needs a name".into());
    }
    if old == new {
        return Ok(text.to_string());
    }
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    if named_in_top_list(bytes, "schemes", new)?.is_some() {
        return Err(format!("there is already a scheme called \"{new}\""));
    }
    let Some((start, _)) = named_in_top_list(bytes, "schemes", old)? else {
        return Err(format!("\"{old}\" is not a scheme of the settings file"));
    };
    let mut out = set_in(text, bytes, start, &["name"], Some(&render(&json!(new))))?;
    // The references, found again in the renamed text and replaced from the last one back, so
    // that the places of the others stay where they were found.
    let clean = jsonc::to_json(&out);
    let mut spans = scheme_references(clean.as_bytes(), old)?;
    spans.sort_unstable();
    for (from, to) in spans.into_iter().rev() {
        out.replace_range(from..to, &render(&json!(new)));
    }
    Ok(out)
}

/// Where the file names the scheme `name` as a profile's `colorScheme`: the spans of those
/// string values, in the defaults and in the entries of the list of profiles.
fn scheme_references(bytes: &[u8], name: &str) -> Result<Vec<(usize, usize)>, String> {
    let mut objects = Vec::new();
    let start = skip_space(bytes, 0);
    if bytes.get(start) == Some(&b'{') {
        let (top, _) = members(bytes, start)?;
        if let Some(profiles) = top.iter().find(|m| m.key == "profiles")
            && bytes[profiles.value_start] == b'{'
            && let Some(defaults) = members(bytes, profiles.value_start)?.0.into_iter().find(|m| m.key == "defaults")
            && bytes[defaults.value_start] == b'{'
        {
            objects.push(defaults.value_start);
        }
    }
    if let Some(list) = profile_list(bytes)? {
        objects.extend(elements(bytes, list)?.0.into_iter().filter(|(at, _)| bytes[*at] == b'{').map(|(at, _)| at));
    }
    let names = |m: &Member| serde_json::from_slice::<String>(&bytes[m.value_start..m.value_end]).is_ok_and(|n| n == name);
    let mut found = Vec::new();
    for open in objects {
        let Some(scheme) = members(bytes, open)?.0.into_iter().find(|m| m.key == "colorScheme") else { continue };
        match bytes[scheme.value_start] {
            b'"' if names(&scheme) => found.push((scheme.value_start, scheme.value_end)),
            b'{' => {
                let (sides, _) = members(bytes, scheme.value_start)?;
                found.extend(sides.iter().filter(|m| (m.key == "dark" || m.key == "light") && names(m)).map(|m| (m.value_start, m.value_end)));
            }
            _ => {}
        }
    }
    Ok(found)
}

/// Give `action` the keys `chords`, as well as or instead of the ones it has (`keep_others`).
/// A key that did something else does this instead.
pub fn set_keys(text: &str, action: Action, chords: &[KeyChord], keep_others: bool) -> Result<String, String> {
    let before = bound(text);
    let now = before.chords_for(&action);
    let mut text = text.to_string();
    if !keep_others {
        for chord in now.iter().filter(|chord| !chords.contains(chord)) {
            text = bind_key(&text, chord, None)?;
        }
    }
    for chord in chords.iter().filter(|chord| !now.contains(chord)) {
        text = bind_key(&text, chord, Some(action))?;
    }
    Ok(text)
}

/// Give `action` back its default keys. A key it has besides them goes back to its own
/// default, if it has one.
pub fn reset_keys(text: &str, action: Action) -> Result<String, String> {
    let defaults = KeyBindings::default();
    let now = bound(text);
    let mut chords: Vec<&KeyChord> = defaults.chords_for(&action);
    chords.extend(now.chords_for(&action).into_iter().filter(|chord| !defaults.chords_for(&action).contains(chord)));
    let mut text = text.to_string();
    for chord in chords {
        text = bind_key(&text, chord, defaults.action_for(chord))?;
    }
    Ok(text)
}

/// The keys as `text` binds them.
fn bound(text: &str) -> KeyBindings {
    Settings::parse(text, &Machine::default()).key_bindings
}

/// `text` with one thing it says about `chord` taken out, or `None` if it says nothing more.
fn without_key_entry(text: &str, chord: &KeyChord) -> Result<Option<String>, String> {
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let start = skip_space(bytes, 0);
    if bytes.get(start) != Some(&b'{') {
        return Ok(None);
    }
    let is_chord = |value: &[u8]| match serde_json::from_slice::<Value>(value) {
        Ok(Value::String(keys)) => KeyChord::parse(&keys).as_ref() == Some(chord),
        Ok(Value::Array(list)) => list.first().and_then(Value::as_str).and_then(KeyChord::parse).as_ref() == Some(chord),
        _ => false,
    };
    for section in members(bytes, start)?.0.iter().filter(|m| m.key == "keybindings" || m.key == "actions") {
        if bytes[section.value_start] != b'[' {
            continue;
        }
        for (first, end) in elements(bytes, section.value_start)?.0 {
            if bytes[first] != b'{' {
                continue;
            }
            let (inside, _) = members(bytes, first)?;
            let Some(keys) = inside.iter().find(|m| m.key == "keys") else { continue };
            if !is_chord(&bytes[keys.value_start..keys.value_end]) {
                continue;
            }
            // An entry in "actions" names a command for the palette too: only its key goes,
            // unless binding the key is all it does.
            let says = |key: &str| inside.iter().find(|m| m.key == key).map(|m| &bytes[m.value_start..m.value_end]);
            let only_a_key = match (says("command"), says("id")) {
                (Some(b"null") | Some(b"\"unbound\""), _) | (_, Some(b"null")) | (None, None) => true,
                _ => section.key == "keybindings",
            };
            return Ok(Some(if only_a_key { remove_element(text, bytes, first, end) } else { set_in(text, bytes, first, &["keys"], None)? }));
        }
    }
    Ok(None)
}

/// The elements of the list that opens at `open`, as (first byte, end), and where it closes.
fn elements(bytes: &[u8], open: usize) -> Result<(Vec<(usize, usize)>, usize), String> {
    let mut found = Vec::new();
    let mut i = skip_space(bytes, open + 1);
    while bytes.get(i) != Some(&b']') {
        if i >= bytes.len() {
            return Err("the settings file ends inside a list".into());
        }
        let end = value_end(bytes, i)?;
        found.push((i, end));
        i = skip_space(bytes, end);
        if bytes.get(i) == Some(&b',') {
            i = skip_space(bytes, i + 1);
        }
    }
    Ok((found, i))
}

/// Add `new`, JSON text, at the end of the list that opens at `open`: on a line of its own if
/// the last element has one. A comma the user left after the last element now follows it.
fn append(text: &str, bytes: &[u8], open: usize, new: &str) -> Result<String, String> {
    let (elements, close) = elements(bytes, open)?;
    Ok(match elements.last() {
        Some(&(first_byte, end)) => {
            let line_start = text[..first_byte].rfind('\n').map_or(0, |n| n + 1);
            let lead = &text[line_start..first_byte];
            let separator = if lead.trim().is_empty() { format!(",\n{lead}") } else { ", ".to_string() };
            format!("{}{separator}{new}{}", &text[..end], &text[end..])
        }
        None => format!("{} {new} {}", &text[..open + 1], &text[close..]),
    })
}

/// Take out the list element at `start..end`, with one of the commas beside it, and its line
/// if it had one to itself. Comments beside it are the user's and stay.
fn remove_element(text: &str, bytes: &[u8], start: usize, end: usize) -> String {
    let after = skip_space(bytes, end);
    let (from, to) = if bytes.get(after) == Some(&b',') {
        if !text[end..after].trim().is_empty() {
            return format!("{}{}{}", &text[..start], &text[end..after], &text[after + 1..]);
        }
        let mut to = after + 1;
        while text.as_bytes().get(to) == Some(&b' ') {
            to += 1;
        }
        (start, to)
    } else {
        match bytes[..start].iter().rposition(|b| !b.is_ascii_whitespace()) {
            // The last element: the comma before it goes instead.
            Some(comma) if bytes[comma] == b',' => {
                let mut between = &text[comma + 1..start];
                // The indentation of its line goes, where nothing else is left on that line.
                let rest_of_line = text[end..].find('\n').map_or(&text[end..], |n| &text[end..end + n]);
                if let Some(newline) = between.rfind('\n')
                    && between[newline..].trim().is_empty()
                    && rest_of_line.trim().is_empty()
                {
                    between = &between[..newline];
                }
                let between = if between.trim().is_empty() { "" } else { between };
                return format!("{}{between}{}", &text[..comma], &text[end..]);
            }
            _ => (start, end),
        }
    };
    // Its own line goes with it.
    let line_start = text[..from].rfind('\n').map_or(0, |n| n + 1);
    let line_end = text[to..].find('\n').map_or(text.len(), |n| to + n + 1);
    if text[line_start..from].trim().is_empty() && text[to..line_end].trim().is_empty() {
        format!("{}{}", &text[..line_start], &text[line_end..])
    } else {
        format!("{}{}", &text[..from], &text[to..])
    }
}

/// A value as it is written into the file: on one line, with room inside brackets.
fn render(value: &Value) -> String {
    match value {
        Value::Object(members) if !members.is_empty() => {
            let inside: Vec<String> = members.iter().map(|(key, value)| format!("{}: {}", render(&Value::String(key.clone())), render(value))).collect();
            format!("{{ {} }}", inside.join(", "))
        }
        Value::Array(items) if !items.is_empty() => format!("[ {} ]", items.iter().map(render).collect::<Vec<_>>().join(", ")),
        _ => serde_json::to_string(value).unwrap_or_else(|_| "null".into()),
    }
}

/// `"a": { "b": value }` for the path `a`, `b`; `value` is JSON text.
fn member(path: &[&str], value: &str) -> String {
    let quote = |key: &str| render(&Value::String(key.to_string()));
    let Some((last, parents)) = path.split_last() else { return value.to_string() };
    let mut text = format!("{}: {}", quote(last), value);
    for key in parents.iter().rev() {
        text = format!("{}: {{ {text} }}", quote(key));
    }
    text
}

/// Add a member to the object that opens at `open`: at the top, indented like its neighbours,
/// or, in an object written on one line, at its end on that line.
fn insert(text: &str, bytes: &[u8], open: usize, members: &[Member], new: &str) -> String {
    if let (Some(first), Some(last)) = (members.first(), members.last())
        && !text[open..first.key_start].contains('\n')
    {
        // A comma the user left after the last member now follows the new one.
        return format!("{}, {new}{}", &text[..last.value_end], &text[last.value_end..]);
    }
    let line_indent = |at: usize| {
        let line_start = text[..at].rfind('\n').map_or(0, |n| n + 1);
        let lead: String = text[line_start..at].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        (lead, text[line_start..at].trim().is_empty())
    };
    let (parent_indent, _) = line_indent(open);
    let indent = match members.first().map(|first| line_indent(first.key_start)) {
        // The first member starts its own line: use its indentation.
        Some((lead, true)) => lead,
        _ => format!("{parent_indent}    "),
    };
    let after_brace = open + 1;
    let addition = if members.is_empty() {
        // `{}` or `{ }`: the closing brace gets a line of its own.
        let close = skip_space(bytes, after_brace);
        return format!("{}\n{indent}{new}\n{parent_indent}{}", &text[..after_brace], &text[close..]);
    } else {
        format!("\n{indent}{new},")
    };
    format!("{}{addition}{}", &text[..after_brace], &text[after_brace..])
}

/// Take a member out, with one of the commas beside it.
fn remove(text: &str, bytes: &[u8], member: &Member) -> String {
    let after = skip_space(bytes, member.value_end);
    if bytes.get(after) == Some(&b',') {
        // The comma after it goes too; a comment between the two is the user's and stays.
        if !text[member.value_end..after].trim().is_empty() {
            return format!("{}{}{}", &text[..member.key_start], &text[member.value_end..after], &text[after + 1..]);
        }
        // So does the space after the comma, and the member's line where it had one to itself.
        // (Read in `text`: in `bytes` a comment is blanked out, and it is not space to take.)
        let mut to = after + 1;
        while matches!(text.as_bytes().get(to), Some(b' ' | b'\t')) {
            to += 1;
        }
        let line_start = text[..member.key_start].rfind('\n').map_or(0, |n| n + 1);
        if line_start > 0 && text[line_start..member.key_start].trim().is_empty() && text.as_bytes().get(to) == Some(&b'\n') {
            return format!("{}{}", &text[..line_start], &text[to + 1..]);
        }
        return format!("{}{}", &text[..member.key_start], &text[to..]);
    }
    // The last member: the comma before it goes instead, if there is one.
    let before = bytes[..member.key_start].iter().rposition(|b| !b.is_ascii_whitespace());
    match before {
        Some(comma) if bytes[comma] == b',' => {
            // Only a comment between the two is kept: the space before the member goes with it.
            let between = &text[comma + 1..member.key_start];
            let between = if between.trim().is_empty() { "" } else { between };
            format!("{}{between}{}", &text[..comma], &text[member.value_end..])
        }
        _ => format!("{}{}", &text[..member.key_start], &text[member.value_end..]),
    }
}

fn skip_space(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

/// The end of the string that starts at `at` (the position after its closing quote).
fn string_end(bytes: &[u8], at: usize) -> Result<usize, String> {
    let mut i = at + 1;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'"' => return Ok(i + 1),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    Err("the settings file ends inside a string".into())
}

/// The end of the value that starts at `at`.
fn value_end(bytes: &[u8], at: usize) -> Result<usize, String> {
    match bytes.get(at) {
        Some(b'{') => Ok(members(bytes, at)?.1 + 1),
        Some(b'[') => {
            let mut i = skip_space(bytes, at + 1);
            while bytes.get(i) != Some(&b']') {
                i = skip_space(bytes, value_end(bytes, i)?);
                if bytes.get(i) == Some(&b',') {
                    i = skip_space(bytes, i + 1);
                }
                if i >= bytes.len() {
                    return Err("the settings file ends inside a list".into());
                }
            }
            Ok(i + 1)
        }
        Some(b'"') => string_end(bytes, at),
        Some(_) => {
            // A number, true, false or null: up to whatever ends it.
            let end = bytes[at..].iter().position(|b| b.is_ascii_whitespace() || matches!(b, b',' | b'}' | b']'));
            match end {
                Some(0) => Err("the settings file has a value missing".into()),
                Some(length) => Ok(at + length),
                None => Ok(bytes.len()),
            }
        }
        None => Err("the settings file ends where a value should be".into()),
    }
}

/// The members of the object that opens at `open`, and the position of its closing brace.
fn members(bytes: &[u8], open: usize) -> Result<(Vec<Member>, usize), String> {
    let mut found = Vec::new();
    let mut i = skip_space(bytes, open + 1);
    loop {
        match bytes.get(i) {
            Some(b'}') => return Ok((found, i)),
            Some(b'"') => {
                let key_end = string_end(bytes, i)?;
                let key = serde_json::from_slice::<String>(&bytes[i..key_end]).map_err(|_| "a key in the settings file cannot be read".to_string())?;
                let colon = skip_space(bytes, key_end);
                if bytes.get(colon) != Some(&b':') {
                    return Err(format!("\"{key}\" has no value in the settings file"));
                }
                let value_start = skip_space(bytes, colon + 1);
                let end = value_end(bytes, value_start)?;
                found.push(Member { key, key_start: i, value_start, value_end: end });
                i = skip_space(bytes, end);
                if bytes.get(i) == Some(&b',') {
                    i = skip_space(bytes, i + 1);
                }
            }
            _ => return Err("the settings file is not well formed".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What the document means after an edit: it must still be JSON once comments are gone.
    fn parsed(text: &str) -> Value {
        serde_json::from_str(&jsonc::to_json(text)).unwrap_or_else(|err| panic!("not JSON after the edit ({err}):\n{text}"))
    }

    const FILE: &str = r#"// My settings.
{
    // The profile new tabs use.
    "defaultProfile": "Bash", // changed last week
    "profiles": {
        "defaults": { "colorScheme": "Campbell", "font": { "face": "Mono", "size": 11 } },
        "list": [ { "name": "Bash", "hidden": false }, ]
    },
    /* "acpAgent": "claude", */
    "note": "a } brace, a \" quote and // no comment",
    "autoFixEnabled": false
}
"#;

    #[test]
    fn a_scheme_is_renamed_with_the_profiles_that_use_it() {
        let text = r##"{
    // mine
    "schemes": [ { "name": "Mine", "background": "#101010" }, { "name": "Other" } ],
    "profiles": {
        "defaults": { "colorScheme": "Mine" },
        "list": [
            { "name": "Bash", "colorScheme": "Other" },
            { "name": "Zsh", "colorScheme": { "dark": "Mine", "light": "One Half Light" } }, // both
            { "name": "Fish", "colorScheme": "Mine" }
        ]
    }
}"##;
        let renamed = rename_scheme(text, "Mine", "Night").unwrap();
        assert_eq!(renamed, text.replace("\"Mine\"", "\"Night\""));
        assert!(rename_scheme(text, "Mine", "Other").unwrap_err().contains("already"));
        assert!(rename_scheme(text, "Campbell", "Mine 2").unwrap_err().contains("not a scheme of the settings file"));
        assert!(rename_scheme(text, "Mine", "  ").is_err());
        assert_eq!(rename_scheme(text, "Mine", "Mine").unwrap(), text);
        // A plain list of profiles, and no defaults.
        let plain = r#"{ "schemes": [ { "name": "A" } ], "profiles": [ { "name": "P", "colorScheme": "A" } ] }"#;
        assert_eq!(rename_scheme(plain, "A", "B").unwrap(), plain.replace("\"A\"", "\"B\""));
    }

    #[test]
    fn a_value_is_replaced_where_it_stands_and_nothing_else_moves() {
        let edited = set(FILE, &["defaultProfile"], Some(&json!("Zsh"))).unwrap();
        assert_eq!(edited, FILE.replace(r#""defaultProfile": "Bash""#, r#""defaultProfile": "Zsh""#));

        let edited = set(FILE, &["profiles", "defaults", "font", "size"], Some(&json!(14))).unwrap();
        assert_eq!(edited, FILE.replace(r#""size": 11"#, r#""size": 14"#));

        let edited = set(FILE, &["autoFixEnabled"], Some(&json!(true))).unwrap();
        assert_eq!(edited, FILE.replace(r#""autoFixEnabled": false"#, r#""autoFixEnabled": true"#));
    }

    #[test]
    fn a_new_member_goes_to_the_top_of_its_object() {
        // A key that only appears in a comment is not there.
        let edited = set(FILE, &["acpAgent"], Some(&json!("gemini"))).unwrap();
        assert!(edited.contains("{\n    \"acpAgent\": \"gemini\",\n    // The profile new tabs use."), "{edited}");
        assert!(edited.contains(r#"/* "acpAgent": "claude", */"#), "the comment is untouched");
        assert_eq!(parsed(&edited)["acpAgent"], "gemini");
        assert_eq!(parsed(&edited)["defaultProfile"], "Bash");

        // In an object written on one line.
        let edited = set(FILE, &["profiles", "defaults", "cursorShape"], Some(&json!("bar"))).unwrap();
        assert_eq!(parsed(&edited)["profiles"]["defaults"]["cursorShape"], "bar");
        assert_eq!(parsed(&edited)["profiles"]["defaults"]["colorScheme"], "Campbell");
    }

    #[test]
    fn objects_missing_on_the_way_are_made() {
        let edited = set(r#"{ "defaultProfile": "Bash" }"#, &["profiles", "defaults", "font", "size"], Some(&json!(12.5))).unwrap();
        assert_eq!(parsed(&edited)["profiles"]["defaults"]["font"]["size"], 12.5);
        assert_eq!(parsed(&edited)["defaultProfile"], "Bash");

        for empty in ["", "  \n", "// nothing yet\n", "{}", "{ }\n", "{\n}\n"] {
            let edited = set(empty, &["profiles", "defaults", "colorScheme"], Some(&json!("One Half Dark"))).unwrap();
            assert_eq!(parsed(&edited)["profiles"]["defaults"]["colorScheme"], "One Half Dark", "from {empty:?}: {edited}");
        }
        assert!(set("// nothing yet\n", &["a"], Some(&json!(1))).unwrap().starts_with("// nothing yet\n{"));
    }

    #[test]
    fn a_member_is_removed_with_one_comma() {
        let edited = set(FILE, &["defaultProfile"], None).unwrap();
        assert!(!edited.contains("\"defaultProfile\""));
        assert!(edited.contains("// changed last week"), "its comment is the user's to remove");
        assert_eq!(parsed(&edited)["note"], "a } brace, a \" quote and // no comment");

        // The last member takes the comma before it.
        let edited = set(FILE, &["autoFixEnabled"], None).unwrap();
        assert!(!edited.contains("autoFixEnabled"));
        assert!(parsed(&edited).get("autoFixEnabled").is_none());
        assert_eq!(parsed(&edited)["defaultProfile"], "Bash");

        // The only member.
        assert_eq!(parsed(&set(r#"{ "a": 1 }"#, &["a"], None).unwrap()), json!({}));
        // Its line goes with it, and on a shared line its space does.
        assert_eq!(set("{\n    \"a\": 1,\n    \"b\": 2,\n    \"c\": 3\n}", &["b"], None).unwrap(), "{\n    \"a\": 1,\n    \"c\": 3\n}");
        assert_eq!(set("{\n    \"a\": 1,\n    \"c\": 3\n}", &["c"], None).unwrap(), "{\n    \"a\": 1\n}");
        assert_eq!(set(r#"{ "a": 1, "b": 2, "c": 3 }"#, &["b"], None).unwrap(), r#"{ "a": 1, "c": 3 }"#);
        // Removing what is not there changes nothing.
        assert_eq!(set(FILE, &["acpAgent"], None).unwrap(), FILE);
        assert_eq!(set(FILE, &["profiles", "defaults", "padding"], None).unwrap(), FILE);
    }

    #[test]
    fn a_document_that_cannot_take_the_change_says_why() {
        assert!(set("[1, 2]", &["a"], Some(&json!(1))).unwrap_err().contains("not a JSON object"));
        assert!(set(FILE, &["defaultProfile", "name"], Some(&json!(1))).unwrap_err().contains("is not an object"));
        assert!(set(r#"{ "a": "unfinished"#, &["b"], Some(&json!(1))).is_err());
        assert!(set(FILE, &[], Some(&json!(1))).is_err());
    }

    #[test]
    fn a_profile_in_the_file_is_changed_where_it_stands() {
        let edited = set_in_profile(FILE, "Bash", &["hidden"], Some(&json!(true))).unwrap();
        assert_eq!(edited, FILE.replace(r#""hidden": false"#, r#""hidden": true"#));
        // A setting it does not have yet is added to its entry, also a nested one.
        let edited = set_in_profile(FILE, "Bash", &["font", "size"], Some(&json!(13))).unwrap();
        assert_eq!(parsed(&edited)["profiles"]["list"][0], json!({ "name": "Bash", "hidden": false, "font": { "size": 13 } }));
        // And taken out again.
        let edited = set_in_profile(FILE, "Bash", &["hidden"], None).unwrap();
        assert_eq!(parsed(&edited)["profiles"]["list"], json!([{ "name": "Bash" }]));
        assert!(edited.contains(r#"[ { "name": "Bash" }, ]"#), "no space is left behind: {edited}");
        assert_eq!(parsed(&edited)["defaultProfile"], "Bash");
    }

    #[test]
    fn a_profile_that_is_not_in_the_file_gets_an_entry_at_the_end() {
        // After the last entry, before the comma the user left there.
        let edited = set_in_profile(FILE, "Zsh", &["colorScheme"], Some(&json!("Solarized Dark"))).unwrap();
        assert!(edited.contains(r#"[ { "name": "Bash", "hidden": false }, { "name": "Zsh", "colorScheme": "Solarized Dark" }, ]"#), "{edited}");
        assert_eq!(parsed(&edited)["profiles"]["list"][1], json!({ "name": "Zsh", "colorScheme": "Solarized Dark" }));

        // Entries on lines of their own: the new one gets a line too.
        let lines = "{\n  \"profiles\": [\n    { \"name\": \"A\" },\n    // the second\n    { \"name\": \"B\" }\n  ]\n}\n";
        let edited = set_in_profile(lines, "C", &["commandline"], Some(&json!("fish -l"))).unwrap();
        assert!(edited.contains("    { \"name\": \"B\" },\n    { \"name\": \"C\", \"commandline\": \"fish -l\" }\n  ]"), "{edited}");
        assert!(edited.contains("// the second"));

        // No list yet, an empty one, or no file at all.
        for start in ["", "{}", r#"{ "profiles": {} }"#, r#"{ "profiles": { "list": [] } }"#, r#"{ "profiles": [ ] }"#, r#"{ "profiles": { "defaults": { "padding": 4 } } }"#] {
            let edited = set_in_profile(start, "Bash", &["closeOnExit"], Some(&json!("never"))).unwrap();
            let value = parsed(&edited);
            let list = if value["profiles"].is_array() { &value["profiles"] } else { &value["profiles"]["list"] };
            assert_eq!(list, &json!([{ "name": "Bash", "closeOnExit": "never" }]), "from {start:?}: {edited}");
        }
        // Nothing to remove from a profile that is not there.
        assert_eq!(set_in_profile(FILE, "Zsh", &["hidden"], None).unwrap(), FILE);
        assert_eq!(set_in_profile("", "Zsh", &["hidden"], None).unwrap(), "");
    }

    #[test]
    fn new_entries_are_written_on_one_line_with_the_name_first() {
        let start = "{\n    \"defaultProfile\": \"Bash\"\n}\n";
        let edited = set_in_profile(start, "Bash", &["shellIntegration"], Some(&json!(false))).unwrap();
        assert_eq!(edited, "{\n    \"profiles\": { \"list\": [ { \"name\": \"Bash\", \"shellIntegration\": false } ] },\n    \"defaultProfile\": \"Bash\"\n}\n");
        // A second setting joins the entry at its end, on the same line.
        let again = set_in_profile(&edited, "Bash", &["startingDirectory"], Some(&json!("/tmp"))).unwrap();
        assert!(again.contains(r#"[ { "name": "Bash", "shellIntegration": false, "startingDirectory": "/tmp" } ]"#), "{again}");
        // So does a member added to any object written on one line, before a comma left at its end.
        let inline = set(r#"{ "a": { "b": 1, } }"#, &["a", "c"], Some(&json!([1, { "d": null }]))).unwrap();
        assert_eq!(inline, r#"{ "a": { "b": 1, "c": [ 1, { "d": null } ], } }"#);
    }

    fn chord(keys: &str) -> KeyChord {
        KeyChord::parse(keys).unwrap()
    }

    fn keys_of(text: &str, action: Action) -> Vec<String> {
        bound(text).chords_for(&action).iter().map(|chord| chord.notation()).collect()
    }

    const KEYS: &str = r#"{
    // Mine.
    "keybindings": [
        { "keys": "ctrl+shift+e", "id": "Terminal.DuplicatePaneRight" }, // splits
        { "keys": "ctrl+shift+t", "id": null }
    ],
    "actions": [
        { "command": { "action": "splitPane", "split": "down" }, "keys": "ctrl+shift+o" },
        { "command": "unbound", "keys": "alt+left" },
        { "command": "newTab" }
    ]
}
"#;

    #[test]
    fn a_new_key_goes_at_the_end_of_keybindings() {
        let edited = bind_key(KEYS, &chord("ctrl+shift+y"), Some(Action::NewTab(None))).unwrap();
        assert!(
            edited.contains("        { \"keys\": \"ctrl+shift+t\", \"id\": null },\n        { \"id\": \"Terminal.OpenNewTab\", \"keys\": \"ctrl+shift+y\" }\n    ],"),
            "{edited}"
        );
        assert_eq!(bound(&edited).action_for(&chord("ctrl+shift+y")), Some(Action::NewTab(None)));
        assert!(edited.contains("// Mine.") && edited.contains("// splits"));

        // A key that did something else does this instead; there is one entry for it.
        let edited = bind_key(KEYS, &chord("ctrl+shift+e"), Some(Action::Find)).unwrap();
        assert_eq!(edited.matches("ctrl+shift+e").count(), 1, "{edited}");
        assert_eq!(bound(&edited).action_for(&chord("ctrl+shift+e")), Some(Action::Find));
        assert!(edited.contains("// splits"), "the comment beside the old entry stays");
    }

    #[test]
    fn a_key_put_back_as_it_was_leaves_no_trace() {
        // Ctrl+Shift+T is a default the file freed; giving it its default back removes the entry.
        let edited = bind_key(KEYS, &chord("ctrl+shift+t"), Some(Action::NewTab(None))).unwrap();
        assert!(!edited.contains("ctrl+shift+t"), "{edited}");
        assert!(edited.contains("\"Terminal.DuplicatePaneRight\" } // splits\n    ],"), "{edited}");
        assert_eq!(parsed(&edited)["keybindings"].as_array().unwrap().len(), 1);

        // Alt+Left was freed in "actions": that entry only bound a key, so it goes whole.
        let edited = bind_key(KEYS, &chord("alt+left"), Some(Action::MoveFocus(crate::Side::Left))).unwrap();
        assert!(!edited.contains("alt+left") && !edited.contains("unbound"), "{edited}");
        assert_eq!(parsed(&edited)["actions"].as_array().unwrap().len(), 2);

        // A command in "actions" keeps its place in the palette, without its key.
        let edited = bind_key(KEYS, &chord("ctrl+shift+o"), None).unwrap();
        assert_eq!(parsed(&edited)["actions"][0], json!({ "command": { "action": "splitPane", "split": "down" } }));
        // Ctrl+Shift+O has a default of its own, so freeing it needs an entry.
        assert_eq!(bound(&edited).action_for(&chord("ctrl+shift+o")), None);
    }

    #[test]
    fn keys_are_set_and_reset_for_an_action() {
        // Copy has two keys by default; replacing them leaves one.
        let edited = set_keys(KEYS, Action::Copy, &[chord("ctrl+alt+c")], false).unwrap();
        assert_eq!(keys_of(&edited, Action::Copy), ["ctrl+alt+c"]);
        assert_eq!(bound(&edited).action_for(&chord("ctrl+insert")), None);
        // Or keeps them.
        let kept = set_keys(KEYS, Action::Copy, &[chord("ctrl+alt+c")], true).unwrap();
        assert_eq!(keys_of(&kept, Action::Copy), ["ctrl+shift+c", "ctrl+insert", "ctrl+alt+c"]);
        // Setting what is already there changes nothing.
        assert_eq!(set_keys(KEYS, Action::Copy, &[chord("ctrl+insert")], true).unwrap(), KEYS);

        // Reset: the defaults back, and the file as it was apart from what it said about them.
        let reset = reset_keys(&edited, Action::Copy).unwrap();
        assert_eq!(keys_of(&reset, Action::Copy), ["ctrl+shift+c", "ctrl+insert"]);
        assert_eq!(reset, KEYS);

        // A key taken from another action goes back to it when this one is reset.
        let taken = set_keys(KEYS, Action::Find, &[chord("ctrl+shift+n")], false).unwrap();
        assert_eq!(bound(&taken).action_for(&chord("ctrl+shift+n")), Some(Action::Find));
        let reset = reset_keys(&taken, Action::Find).unwrap();
        assert_eq!(bound(&reset).action_for(&chord("ctrl+shift+n")), Some(Action::NewWindow));
        assert_eq!(reset, KEYS);
    }

    #[test]
    fn a_file_without_keybindings_gets_a_list_one_entry_per_line() {
        for (start, list) in [
            ("", "{\n    \"keybindings\": [\n        { \"id\": \"Terminal.FindText\", \"keys\": \"f3\" }\n    ]\n}\n"),
            ("{\n  \"defaultProfile\": \"Bash\"\n}\n", "{\n  \"keybindings\": [\n    { \"id\": \"Terminal.FindText\", \"keys\": \"f3\" }\n  ],\n  \"defaultProfile\": \"Bash\"\n}\n"),
        ] {
            let edited = bind_key(start, &chord("f3"), Some(Action::Find)).unwrap();
            assert_eq!(edited, list);
            // The next one joins it on a line of its own.
            let again = bind_key(&edited, &chord("f4"), Some(Action::FindNext)).unwrap();
            assert!(again.contains("\"keys\": \"f3\" },\n"), "{again}");
            assert_eq!(bound(&again).action_for(&chord("f3")), Some(Action::Find));
        }
        assert!(bind_key(r#"{ "keybindings": {} }"#, &chord("f3"), Some(Action::Find)).unwrap_err().contains("not a list"));
    }

    #[test]
    fn a_profile_is_added_duplicated_renamed_and_removed() {
        let machine = Machine { etc_shells: "/bin/bash\n".into(), ..Default::default() };
        let start = "// mine\n{\n    \"defaultProfile\": \"Bash\" // the shell\n}\n";
        let mut entry = serde_json::Map::new();
        entry.insert("commandline".into(), json!("htop"));
        entry.insert("name".into(), json!("Top"));
        entry.insert("guid".into(), json!("{00000000-0000-4000-8000-000000000001}"));

        let added = add_profile(start, &entry).unwrap();
        assert!(added.contains(r#"[ { "name": "Top", "guid": "{00000000-0000-4000-8000-000000000001}", "commandline": "htop" } ]"#), "{added}");
        assert!(added.contains("// the shell") && added.starts_with("// mine\n"));
        let read = Settings::parse(&added, &machine);
        assert_eq!(read.warnings, Vec::<String>::new());
        assert_eq!(read.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Bash", "Top"]);
        assert!(add_profile(&added, &entry).unwrap_err().contains("already"));
        assert!(add_profile(&added, &serde_json::Map::new()).unwrap_err().contains("name"));

        // A copy of a found profile carries its command line, which is not found again for it.
        let bash = read.profiles[0].clone();
        let copied = duplicate_profile(&added, &bash, "Bash (copy)", "{g}").unwrap();
        assert_eq!(profile_entry(&copied, "Bash (copy)").unwrap().unwrap(), serde_json::from_value::<serde_json::Map<String, Value>>(json!({ "name": "Bash (copy)", "guid": "{g}", "commandline": "/bin/bash" })).unwrap());
        // A copy of one in the file has what the file says about it.
        let with_size = set_in_profile(&copied, "Top", &["font", "size"], Some(&json!(15))).unwrap();
        let top = Settings::parse(&with_size, &machine).profiles.into_iter().find(|p| p.name == "Top").unwrap();
        let copied = duplicate_profile(&with_size, &top, "Top 2", "{h}").unwrap();
        let read = Settings::parse(&copied, &machine);
        let copy = read.profiles.iter().find(|p| p.name == "Top 2").unwrap();
        assert_eq!((copy.commandline.as_deref(), copy.font.size, copy.guid.as_deref()), (Some("htop"), 15.0, Some("{h}")));

        // Renaming follows into "defaultProfile" where that names the profile.
        let default_top = set(&copied, &["defaultProfile"], Some(&json!("Top"))).unwrap();
        let renamed = rename_profile(&default_top, "Top", "Monitor").unwrap();
        let read = Settings::parse(&renamed, &machine);
        assert_eq!(read.default_profile().name, "Monitor");
        assert_eq!(read.warnings, Vec::<String>::new());
        assert!(rename_profile(&renamed, "Monitor", "Top 2").unwrap_err().contains("already"));
        assert!(rename_profile(&renamed, "Bash", "Shell").unwrap_err().contains("not a profile of the settings file"));
        assert!(rename_profile(&renamed, "Monitor", " ").is_err());
        assert_eq!(rename_profile(&copied, "Top", "Monitor").unwrap(), copied.replace("\"Top\"", "\"Monitor\""), "another default stays");

        let removed = remove_profile(&renamed, "Monitor").unwrap();
        let removed = remove_profile(&removed, "Top 2").unwrap();
        let removed = remove_profile(&removed, "Bash (copy)").unwrap();
        assert_eq!(parsed(&removed)["profiles"]["list"], json!([]));
        assert_eq!(remove_profile(&removed, "Nothing").unwrap(), removed);
        assert!(removed.contains("// the shell"));
    }

    #[test]
    fn hidden_profiles_are_listed_apart() {
        let machine = Machine { etc_shells: "/bin/bash\n/bin/sh\n".into(), ..Default::default() };
        let text = r#"{ "profiles": { "list": [ { "name": "Bash", "hidden": true }, { "name": "Mine" } ] } }"#;
        let read = Settings::parse(text, &machine);
        assert_eq!(read.hidden_profiles.iter().map(|p| (p.name.as_str(), p.source.as_deref())).collect::<Vec<_>>(), [("Bash", Some("smarterterm.shells"))]);
        assert!(read.profiles.iter().all(|p| p.name != "Bash"));

        // Shown again, a found profile with nothing else said about it leaves no entry behind.
        let shown = show_profile(text, &read.hidden_profiles[0]).unwrap();
        assert_eq!(shown, r#"{ "profiles": { "list": [ { "name": "Mine" } ] } }"#);
        // One of the user's own keeps its entry, which is all there is of it.
        let mine = r#"{ "profiles": { "list": [ { "name": "Mine", "hidden": true } ] } }"#;
        let read = Settings::parse(mine, &machine);
        assert_eq!(show_profile(mine, &read.hidden_profiles[0]).unwrap(), r#"{ "profiles": { "list": [ { "name": "Mine" } ] } }"#);
        // So does a found one with more to say.
        let more = r#"{ "profiles": { "list": [ { "name": "Bash", "hidden": true, "cursorShape": "bar" } ] } }"#;
        let read = Settings::parse(more, &machine);
        assert_eq!(show_profile(more, &read.hidden_profiles[0]).unwrap(), r#"{ "profiles": { "list": [ { "name": "Bash", "cursorShape": "bar" } ] } }"#);
    }

    #[test]
    fn a_new_guid_is_a_version_4_uuid() {
        let (a, b) = (crate::new_guid(), crate::new_guid());
        assert_ne!(a, b);
        assert_eq!(a.len(), 38);
        assert!(a.starts_with('{') && a.ends_with('}') && a.as_bytes()[15] == b'4', "{a}");
        assert!(matches!(a.as_bytes()[20], b'8' | b'9' | b'a' | b'b'), "{a}");
    }

    #[test]
    fn a_scheme_is_copied_changed_and_removed() {
        let start = "// mine\n{\n    \"copyOnSelect\": true // the shell\n}\n";
        let campbell = Settings::parse("", &Machine::default()).scheme("Campbell").clone();
        let copy = ColorScheme { name: "Campbell (mine)".into(), ..campbell.clone() };

        let added = add_scheme(start, &copy).unwrap();
        assert!(added.starts_with("// mine\n{\n    \"schemes\": [\n        { \"name\": \"Campbell (mine)\", \"foreground\": \"#cccccc\""), "{added}");
        assert!(added.contains("// the shell"));
        let read = Settings::parse(&added, &Machine::default());
        assert_eq!(read.warnings, Vec::<String>::new());
        let mine = read.scheme("Campbell (mine)");
        assert!(mine.in_file);
        assert_eq!(ColorScheme { in_file: false, name: "Campbell".into(), ..mine.clone() }, campbell, "a full copy");
        assert!(add_scheme(&added, &copy).unwrap_err().contains("already"));

        let changed = set_scheme_color(&added, "Campbell (mine)", "brightRed", Color(1, 2, 3)).unwrap();
        let changed = set_scheme_color(&changed, "Campbell (mine)", "cursorColor", Color(4, 5, 6)).unwrap();
        let read = Settings::parse(&changed, &Machine::default());
        let mine = read.scheme("Campbell (mine)");
        assert_eq!((mine.ansi[9], mine.cursor), (Color(1, 2, 3), Color(4, 5, 6)));
        assert_eq!(read.scheme("Campbell"), &campbell, "the built-in one is untouched");

        assert!(set_scheme_color(&changed, "Campbell", "red", Color(0, 0, 0)).unwrap_err().contains("duplicate it"));
        assert!(set_scheme_color(&changed, "Campbell (mine)", "pink", Color(0, 0, 0)).is_err());

        // A second scheme joins the list on a line of its own; taking both out leaves the rest.
        let two = add_scheme(&changed, &ColorScheme { name: "Other".into(), ..campbell.clone() }).unwrap();
        assert!(two.contains("},\n        { \"name\": \"Other\""), "{two}");
        let one = remove_scheme(&two, "Campbell (mine)").unwrap();
        assert!(!one.contains("Campbell (mine)") && one.contains("\"Other\""));
        let none = remove_scheme(&one, "Other").unwrap();
        assert_eq!(Settings::parse(&none, &Machine::default()).schemes.len(), Settings::parse("", &Machine::default()).schemes.len());
        assert!(none.contains("// the shell"));
        assert_eq!(remove_scheme(&none, "Other").unwrap(), none, "not there: nothing changes");
    }

    #[test]
    fn every_colour_of_a_scheme_has_a_slot() {
        let campbell = Settings::parse("", &Machine::default()).scheme("Campbell").clone();
        let colours: Vec<Color> = ColorScheme::SLOTS.iter().map(|(key, _)| campbell.get(key).unwrap()).collect();
        assert_eq!(&colours[4..], &campbell.ansi[..]);
        assert_eq!(colours[..4], [campbell.foreground, campbell.background, campbell.cursor, campbell.selection_background]);
        assert_eq!(campbell.get("nothing"), None);
        assert_eq!(Color(0x0c, 0xab, 0xff).hex(), "#0cabff");
    }

    #[test]
    fn list_elements_come_out_with_one_comma() {
        let take = |text: &str, n: usize| {
            let clean = jsonc::to_json(text);
            let bytes = clean.as_bytes();
            let open = bytes.iter().position(|b| *b == b'[').unwrap();
            let (start, end) = elements(bytes, open).unwrap().0[n];
            remove_element(text, bytes, start, end)
        };
        assert_eq!(take("[ 1, 2, 3 ]", 0), "[ 2, 3 ]");
        assert_eq!(take("[ 1, 2, 3 ]", 1), "[ 1, 3 ]");
        assert_eq!(take("[ 1, 2, 3 ]", 2), "[ 1, 2 ]");
        assert_eq!(take("[ 1 ]", 0), "[  ]");
        assert_eq!(take("[\n  1,\n  2\n]", 0), "[\n  2\n]");
        assert_eq!(take("[\n  1,\n  2\n]", 1), "[\n  1\n]");
        assert_eq!(take("[\n  1,\n  // two\n  2\n]", 1), "[\n  1\n  // two\n]");
        assert_eq!(take("[\n  1, // one\n  2 ]", 1), "[\n  1 // one\n   ]");
        assert_eq!(take("[\n  1, // one\n  2\n]", 0), "[\n  // one\n  2\n]");
        assert_eq!(take("[\n  1 /* one */,\n  2\n]", 0), "[\n   /* one */\n  2\n]");
    }

    #[test]
    fn a_profile_list_that_is_something_else_is_left_alone() {
        assert!(set_in_profile(r#"{ "profiles": "none" }"#, "A", &["x"], Some(&json!(1))).unwrap_err().contains("neither an object nor a list"));
        assert!(set_in_profile(r#"{ "profiles": { "list": {} } }"#, "A", &["x"], Some(&json!(1))).unwrap_err().contains("not a list"));
        assert!(set_in_profile(FILE, "Bash", &[], Some(&json!(1))).is_err());
    }
}
