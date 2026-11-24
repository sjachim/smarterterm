//! Changing one value in the settings file without disturbing the rest.
//!
//! The file belongs to the user: it has comments, an order and a layout of its own. A settings
//! window that rewrote it from parsed data would lose all of that, so a change is made in the
//! text itself: the value at a path is replaced where it stands, or a member is added at the
//! top of its object, and every other byte stays as written.

use serde_json::Value;

use crate::jsonc;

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
    let Some((last, parents)) = path.split_last() else { return Err("no setting was named".into()) };
    // Comments and trailing commas blanked out, every other byte where it was: positions found
    // in this copy are positions in the text.
    let clean = jsonc::to_json(text);
    let bytes = clean.as_bytes();
    let start = skip_space(bytes, 0);
    if start == bytes.len() {
        // No document yet (an empty file, or only comments): start one after what is there.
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

    // Walk down to the object that holds the member.
    let mut open = start;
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
            Ok(format!("{}{}{}", &text[..found.value_start], render(value), &text[found.value_end..]))
        }
        (Some(index), None) => Ok(remove(text, bytes, &members[index])),
        (None, Some(value)) => Ok(insert(text, bytes, open, &members, &member(&[last], value))),
        (None, None) => Ok(text.to_string()),
    }
}

fn render(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

/// `"a": { "b": value }` for the path `a`, `b`.
fn member(path: &[&str], value: &Value) -> String {
    let quote = |key: &str| render(&Value::String(key.to_string()));
    let Some((last, parents)) = path.split_last() else { return render(value) };
    let mut text = format!("{}: {}", quote(last), render(value));
    for key in parents.iter().rev() {
        text = format!("{}: {{ {text} }}", quote(key));
    }
    text
}

/// Add a member at the top of the object that opens at `open`, indented like its neighbours.
fn insert(text: &str, bytes: &[u8], open: usize, members: &[Member], new: &str) -> String {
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
        return format!("{}{}{}", &text[..member.key_start], &text[member.value_end..after], &text[after + 1..]);
    }
    // The last member: the comma before it goes instead, if there is one.
    let before = bytes[..member.key_start].iter().rposition(|b| !b.is_ascii_whitespace());
    match before {
        Some(comma) if bytes[comma] == b',' => {
            format!("{}{}{}", &text[..comma], &text[comma + 1..member.key_start], &text[member.value_end..])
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
}
