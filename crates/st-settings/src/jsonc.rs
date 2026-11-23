//! Windows Terminal's settings file is JSON with `//` and `/* */` comments and trailing commas.
//! This turns such text into plain JSON without moving anything, so that error positions
//! reported by the JSON parser still point at the right place in the user's file.

/// Replace comments and trailing commas with spaces (newlines are kept).
pub fn to_json(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let blank = |out: &mut [u8], range: std::ops::Range<usize>| {
        for b in &mut out[range] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    };

    let mut i = 0;
    // Position of a comma that is followed, so far, only by whitespace and comments.
    let mut pending_comma: Option<usize> = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                pending_comma = None;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = bytes[i..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |n| i + n);
                blank(&mut out, i..end);
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = text[i + 2..].find("*/").map_or(bytes.len(), |n| i + 2 + n + 2);
                blank(&mut out, i..end);
                i = end;
            }
            b',' => {
                pending_comma = Some(i);
                i += 1;
            }
            b'}' | b']' => {
                if let Some(comma) = pending_comma.take() {
                    out[comma] = b' ';
                }
                i += 1;
            }
            b if b.is_ascii_whitespace() => i += 1,
            _ => {
                pending_comma = None;
                i += 1;
            }
        }
    }
    // Only ASCII bytes were replaced, each by an ASCII space, so the text is still valid UTF-8.
    String::from_utf8(out).expect("replacing ASCII with ASCII keeps UTF-8 valid")
}

#[cfg(test)]
mod tests {
    use super::to_json;

    #[test]
    fn removes_comments_and_trailing_commas() {
        let text = r#"{
            // a line comment
            "a": 1, /* a block
                       comment */
            "b": [1, 2, ], // trailing comma in an array
            "c": "not // a comment, nor /* this */",
        }"#;
        let value: serde_json::Value = serde_json::from_str(&to_json(text)).unwrap();
        assert_eq!(value["a"], 1);
        assert_eq!(value["b"], serde_json::json!([1, 2]));
        assert_eq!(value["c"], "not // a comment, nor /* this */");
    }

    #[test]
    fn keeps_positions_and_non_ascii_text() {
        let text = "{ \"k\": \"zażółć \\\" 日本\", // é\n \"n\": 1 }";
        let json = to_json(text);
        assert_eq!(json.len(), text.len());
        assert_eq!(json.lines().count(), text.lines().count());
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["k"], "zażółć \" 日本");
    }
}
