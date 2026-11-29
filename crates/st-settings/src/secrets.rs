//! Hiding what looks like a secret in terminal text before it is handed to an agent.
//!
//! This is a net for the obvious, not a guarantee: values given to names such as `PASSWORD`,
//! `TOKEN` or `API_KEY`, an `Authorization` header, the keys of well-known services by their
//! shape, the password in a URL and the body of a private key. What it misses is still sent,
//! so the settings say what goes to the agent and let it be turned off.

/// What stands in for a hidden value.
pub const HIDDEN: &str = "[hidden]";

/// `text` with the values that look like secrets replaced by [`HIDDEN`].
pub fn hide_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_key = false;
    for piece in text.split_inclusive('\n') {
        let (line, end) = match piece.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (piece, ""),
        };
        if in_key {
            if line.contains("-----END ") {
                in_key = false;
                out.push_str(line);
                out.push_str(end);
            }
            continue;
        }
        if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----") {
            in_key = true;
            out.push_str(line);
            out.push_str(end);
            out.push_str(HIDDEN);
            out.push('\n');
            continue;
        }
        out.push_str(&hide_shapes(&hide_url_passwords(&hide_assignments(line))));
        out.push_str(end);
    }
    out
}

/// Names whose value is a secret, wherever they occur in a longer name (`DB_PASSWORD`).
const SECRET_NAMES: [&str; 16] = [
    "password", "passwd", "passphrase", "secret", "token", "apikey", "api_key", "api-key", "accesskey", "access_key", "access-key",
    "privatekey", "private_key", "private-key", "credential", "authorization",
];

fn names_a_secret(name: &str) -> bool {
    // Counts of language-model tokens are not secrets.
    !name.contains("tokens") && !name.contains("tokeniz") && SECRET_NAMES.iter().any(|secret| name.contains(secret))
}

fn worth_hiding(value: &str) -> bool {
    let value = value.trim();
    let plain_word = ["null", "none", "nil", "true", "false", "yes", "no", "undefined"].iter().any(|word| value.eq_ignore_ascii_case(word));
    let small_number = value.len() < 8 && value.chars().all(|c| c.is_ascii_digit());
    // A reference to a variable or a placeholder gives nothing away.
    !(value.is_empty() || plain_word || small_number || value.starts_with('$') || value.starts_with('<') || value.starts_with(HIDDEN) || value.starts_with('*'))
}

/// `NAME=value`, `name: value` and `"name": "value"` where the name says the value is a secret.
fn hide_assignments(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut at) = (0, 0);
    while at < bytes.len() {
        let separator = bytes[at];
        at += 1;
        if separator != b'=' && separator != b':' {
            continue;
        }
        let mut name_end = at - 1;
        while name_end > copied && matches!(bytes[name_end - 1], b' ' | b'"' | b'\'') {
            name_end -= 1;
        }
        let mut name_start = name_end;
        while name_start > copied && (bytes[name_start - 1].is_ascii_alphanumeric() || matches!(bytes[name_start - 1], b'_' | b'-' | b'.')) {
            name_start -= 1;
        }
        let name = line[name_start..name_end].to_ascii_lowercase();
        if !names_a_secret(&name) {
            continue;
        }
        // A colon separates a name from its value only with a space or a quote after it.
        if separator == b':' && !bytes.get(at).is_some_and(|next| matches!(next, b' ' | b'"' | b'\'')) {
            continue;
        }
        let mut start = at;
        while bytes.get(start) == Some(&b' ') {
            start += 1;
        }
        let (start, end) = match bytes.get(start) {
            Some(&quote) if quote == b'"' || quote == b'\'' => {
                let end = bytes[start + 1..].iter().position(|b| *b == quote).map_or(bytes.len(), |found| start + 1 + found);
                (start + 1, end)
            }
            // A header's value has spaces in it: "Bearer …".
            _ if name == "authorization" => (start, bytes[start..].iter().position(|b| matches!(b, b'"' | b'\'')).map_or(bytes.len(), |found| start + found)),
            _ => (start, bytes[start..].iter().position(|b| matches!(b, b' ' | b'\t' | b',' | b';' | b'&')).map_or(bytes.len(), |found| start + found)),
        };
        if worth_hiding(&line[start..end]) {
            out.push_str(&line[copied..start]);
            out.push_str(HIDDEN);
            copied = end;
            at = end;
        }
    }
    out.push_str(&line[copied..]);
    out
}

/// The password of `scheme://user:password@host`.
fn hide_url_passwords(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(found) = rest.find("://") {
        let (before, after) = rest.split_at(found + 3);
        out.push_str(before);
        let authority_end = after.find(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'').unwrap_or(after.len());
        let authority = &after[..authority_end];
        match authority.rfind('@').and_then(|at| Some((authority[..at].find(':')?, at))) {
            Some((colon, at)) if worth_hiding(&authority[colon + 1..at]) => {
                out.push_str(&authority[..=colon]);
                out.push_str(HIDDEN);
                out.push_str(&authority[at..]);
            }
            _ => out.push_str(authority),
        }
        rest = &after[authority_end..];
    }
    out.push_str(rest);
    out
}

/// Whether a word has the shape of a key of a well-known service.
fn is_known_key(word: &str) -> bool {
    let long = |prefix: &str, least: usize| word.starts_with(prefix) && word.len() >= least;
    let aws = word.len() == 20 && (word.starts_with("AKIA") || word.starts_with("ASIA")) && word.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    let jwt = long("eyJ", 40) && word.matches('.').count() == 2;
    aws || jwt
        || long("sk-", 20)
        || ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"].iter().any(|prefix| long(prefix, 30))
        || long("github_pat_", 30)
        || long("glpat-", 20)
        || ["xoxb-", "xoxp-", "xoxa-", "xoxs-"].iter().any(|prefix| long(prefix, 20))
        || long("AIza", 35)
        || long("npm_", 36)
        || long("hf_", 30)
}

/// Keys recognised by their shape, wherever they stand.
fn hide_shapes(line: &str) -> String {
    let part_of_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut out = String::with_capacity(line.len());
    let mut word_start = None;
    for (at, c) in line.char_indices().chain(std::iter::once((line.len(), ' '))) {
        match (word_start, part_of_word(c)) {
            (None, true) => word_start = Some(at),
            (Some(start), false) => {
                let word = &line[start..at];
                out.push_str(if is_known_key(word) { HIDDEN } else { word });
                word_start = None;
            }
            _ => {}
        }
        if !part_of_word(c) && at < line.len() {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_of_names_that_say_secret_are_hidden() {
        assert_eq!(hide_secrets("export DB_PASSWORD=hunter2 PORT=5432"), "export DB_PASSWORD=[hidden] PORT=5432");
        assert_eq!(hide_secrets("API_KEY='abc def' next"), "API_KEY='[hidden]' next");
        assert_eq!(hide_secrets(r#"  "client_secret": "s3cr3t-value","#), r#"  "client_secret": "[hidden]","#);
        assert_eq!(hide_secrets("password: correct horse"), "password: [hidden] horse");
        assert_eq!(hide_secrets("curl --token=abc123 -H 'Authorization: Bearer xyz.123'"), "curl --token=[hidden] -H 'Authorization: [hidden]'");
        assert_eq!(hide_secrets("Authorization: Basic dXNlcjpwYXNz"), "Authorization: [hidden]");
        assert_eq!(hide_secrets("mysql -u root --password=p&ss"), "mysql -u root --password=[hidden]&ss");
    }

    #[test]
    fn what_gives_nothing_away_is_left() {
        for line in [
            "PWD=/home/u/project",
            "TOKEN=$GITHUB_TOKEN",
            "password: ",
            "Enter password:",
            "max_tokens: 4096",
            "total_tokens=1234567890",
            "secret = null",
            "the token:value form is not a setting",
            "API_KEY=<your key here>",
            "error: could not compile `st-app` (bin \"smarterterm\")",
            "author: Someone <someone@example.org>",
            "żółć = 1; Secret=ć",
        ] {
            let expected = if line.starts_with("żółć") { "żółć = 1; Secret=[hidden]" } else { line };
            assert_eq!(hide_secrets(line), expected);
        }
    }

    #[test]
    fn keys_of_known_shapes_are_hidden_wherever_they_stand() {
        assert_eq!(hide_secrets("using sk-ant-REDACTED0123456789abcdefgh now"), "using [hidden] now");
        assert_eq!(hide_secrets("git clone https://ghp_0123456789abcdefghijklmnopqrstuvwxyz@github.com/x/y"), "git clone https://[hidden]@github.com/x/y");
        assert_eq!(hide_secrets("aws AKIAIOSFODNN7EXAMPLE ok"), "aws [hidden] ok");
        assert_eq!(hide_secrets("jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk end"), "jwt [hidden] end");
        // Ordinary words that only start alike stay.
        assert_eq!(hide_secrets("sk-short and AKIA and eyJ.a.b"), "sk-short and AKIA and eyJ.a.b");
    }

    #[test]
    fn passwords_in_urls_and_private_keys_are_hidden() {
        assert_eq!(hide_secrets("postgres://app:s3cret@db.example:5432/main and http://plain.example/x"), "postgres://app:[hidden]@db.example:5432/main and http://plain.example/x");
        assert_eq!(hide_secrets("ssh://me@host:22/path"), "ssh://me@host:22/path");
        let key = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\nAAAAB3NzaC1\n-----END OPENSSH PRIVATE KEY-----\nafter\n";
        assert_eq!(hide_secrets(key), "before\n-----BEGIN OPENSSH PRIVATE KEY-----\n[hidden]\n-----END OPENSSH PRIVATE KEY-----\nafter\n");
        // Line ends are kept as they were.
        assert_eq!(hide_secrets("a\n\nb"), "a\n\nb");
    }
}
