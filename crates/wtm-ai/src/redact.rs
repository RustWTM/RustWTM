//! Removes secrets from text before it leaves the machine. Command lines
//! carry passwords, tokens and keys more often than they should
//! (`--password=…`, `https://user:pass@host`, `Authorization: Bearer …`),
//! and paths carry the Windows account name.
//!
//! Best effort, by shape: it cannot know every secret, so the consent text
//! says command lines are sent and offers to leave them out entirely.

const MASK: &str = "[redacted]";

/// Key names whose value is a secret, compared without `-`, `_`, `.` and
/// case, when the name contains one of these…
const SECRET_PARTS: [&str; 13] = [
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
    "auth",
    "cookie",
    "session",
    "connectionstring",
];
/// …or is exactly one of these.
const SECRET_NAMES: [&str; 6] = ["pass", "pw", "key", "sig", "sas", "p"];

/// Prefixes of well-known API keys and tokens.
const TOKEN_PREFIXES: [&str; 16] = [
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xapp-",
    "npm_",
    "hf_",
];

fn is_secret_name(name: &str) -> bool {
    let key: String = name
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    !key.is_empty()
        && (SECRET_NAMES.contains(&key.as_str()) || SECRET_PARTS.iter().any(|p| key.contains(p)))
}

/// Characters of a `name` before `=`.
fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Where an unquoted value after `=` ends inside one token.
fn value_end(c: char) -> bool {
    matches!(c, '&' | ';' | ',')
}

/// Whether the quote `q` at byte `at` is escaped (`\"`), as Windows programs
/// read their arguments.
fn escaped(text: &str, at: usize, q: char) -> bool {
    q == '"' && text[..at].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
}

/// Where `text` closes the quote `q`.
fn closing_quote(text: &str, q: char) -> Option<usize> {
    text.match_indices(q)
        .map(|(at, _)| at)
        .find(|&at| !escaped(text, at, q))
}

/// The quote open after `text`, when `open` was open before it. An apostrophe
/// opens one only where a value starts, not inside a word (`O'Brien`).
fn quote_after(open: Option<char>, text: &str) -> Option<char> {
    let mut before = None;
    text.char_indices().fold(open, |open, (at, c)| {
        let starts = c == '"' || matches!(before, None | Some('=' | ':' | ';' | ','));
        before = Some(c);
        match open {
            None if matches!(c, '"' | '\'') && starts && !escaped(text, at, c) => Some(c),
            Some(q) if q == c && !escaped(text, at, c) => None,
            _ => open,
        }
    })
}

/// What [`redact`] does, with the account name to hide given explicitly.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    /// Replaced by `<user>` wherever it appears (3 characters or more).
    pub user_name: Option<String>,
}

impl Redactor {
    /// Hides the current Windows account (`%USERNAME%`) too.
    pub fn for_current_user() -> Self {
        Self {
            user_name: std::env::var("USERNAME").ok(),
        }
    }

    pub fn redact(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut secret_next = false;
        // The quote a masked value runs to, and the one around the current word.
        let mut open_quote: Option<char> = None;
        let mut outer: Option<char> = None;
        let mut rest = text;
        while !rest.is_empty() {
            let space = rest.len() - rest.trim_start().len();
            if rest[..space].contains(['\r', '\n']) {
                outer = None;
            }
            // A quote left open (a clipped command line) ends with its line:
            // it must not hide everything after it.
            if open_quote.is_some()
                && let Some(line_end) = rest[..space].find(['\r', '\n'])
            {
                open_quote = None;
                out.push_str(&rest[line_end..space]);
            } else if open_quote.is_none() {
                out.push_str(&rest[..space]);
            }
            rest = &rest[space..];
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let token = &rest[..end];
            rest = &rest[end..];
            if token.is_empty() {
                continue;
            }
            if let Some(q) = open_quote {
                let Some(close) = closing_quote(token, q) else {
                    outer = quote_after(outer, token);
                    continue;
                };
                // What follows the quote may hold another secret.
                let after = close + q.len_utf8();
                out.push(q);
                outer = quote_after(outer, &token[..after]);
                open_quote = None;
                rest = &text[text.len() - rest.len() - (token.len() - after)..];
                continue;
            }
            let around = outer;
            outer = quote_after(outer, token);
            if secret_next && !token.starts_with('-') {
                // `--password "my secret"`: up to the closing quote.
                open_quote = token.chars().next().filter(|q| {
                    matches!(q, '"' | '\'') && closing_quote(&token[1..], *q).is_none()
                });
                out.extend(open_quote);
                out.push_str(MASK);
                secret_next = false;
                continue;
            }
            let (masked, flag, quote) = token_redacted(token, around);
            secret_next = flag;
            open_quote = quote;
            out.push_str(&masked);
        }
        self.hide_user(&out)
    }

    fn hide_user(&self, text: &str) -> String {
        let mut text = user_profile_paths(text);
        if let Some(name) = self.user_name.as_deref().filter(|n| n.chars().count() >= 3) {
            text = replace_ignore_case(&text, name, "<user>");
        }
        text
    }
}

/// `redact` with the current account hidden.
pub fn redact(text: &str) -> String {
    Redactor::for_current_user().redact(text)
}

/// One whitespace-free token, masked; whether the next token is the
/// value of a secret flag (`--password hunter2`, `Bearer abc`); and any
/// quote a masked value leaves open (`--password="my secret"`). `outer` is the
/// quote around the token, opened by an earlier one.
fn token_redacted(token: &str, outer: Option<char>) -> (String, bool, Option<char>) {
    let bare = token.trim_matches(|c| c == '"' || c == '\'');
    // A flag naming a secret, its value in the next token.
    let flag = bare.trim_start_matches(['-', '/']);
    if bare.len() != flag.len() && !flag.contains(['=', ':']) && is_secret_name(flag) {
        return (token.to_owned(), true, None);
    }
    if bare.eq_ignore_ascii_case("bearer") || bare.eq_ignore_ascii_case("basic") {
        return (token.to_owned(), true, None);
    }
    if looks_like_token(bare) {
        return (token.replacen(bare, MASK, 1), false, None);
    }
    let after = quote_after(outer, token);
    let token = url_credentials(token);
    let (token, open_quote) = assignments(&token, outer, after);
    let (token, colon_quote) = colon_flag(&token, outer, after);
    (token, false, open_quote.or(colon_quote))
}

/// `scheme://user:pass@host` without the user and password.
fn url_credentials(token: &str) -> String {
    let mut out = String::new();
    let mut rest = token;
    while let Some(at) = rest.find("://") {
        let start = at + 3;
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        if let Some(user_end) = rest[..authority_end].rfind('@') {
            out.push_str(MASK);
            rest = &rest[user_end..];
        }
    }
    out.push_str(rest);
    out
}

/// `name=value` pairs (also inside query strings) with secret names masked,
/// returning the quote a secret value leaves open. `outer` and `after` are the
/// quotes open before and after the token.
fn assignments(token: &str, outer: Option<char>, after: Option<char>) -> (String, Option<char>) {
    let mut out = String::with_capacity(token.len());
    let chars: Vec<(usize, char)> = token.char_indices().collect();
    let mut i = 0;
    let mut copied = 0;
    let mut open_quote = None;
    while i < chars.len() {
        let (pos, c) = chars[i];
        if c == '=' {
            let mut j = i;
            while j > 0 && name_char(chars[j - 1].1) {
                j -= 1;
            }
            let name = &token[chars[j].0.min(pos)..pos];
            if is_secret_name(name.trim_start_matches(['-', '/'])) {
                let around = quote_after(outer, &token[..pos]);
                // A quoted value (`name="v"`) runs to its closing quote, and
                // so does a flag in quotes of its own (`"--name=v"`).
                let quote = chars
                    .get(i + 1)
                    .map(|c| c.1)
                    .filter(|c| matches!(c, '"' | '\'') && around != Some(*c));
                let lead = token[..chars[j].0].trim_end_matches('/');
                let flag = name.starts_with('-') || lead.len() < chars[j].0;
                let whole = around.filter(|q| flag && lead.ends_with(*q));
                let start = i + 1 + usize::from(quote.is_some());
                let ends = |(at, c): (usize, char)| match quote.or(whole) {
                    Some(q) => c == q && !escaped(token, at, q),
                    None => value_end(c) || (around == Some(c) && !escaped(token, at, c)),
                };
                let mut k = start;
                while k < chars.len() && !ends(chars[k]) {
                    k += 1;
                }
                if k == chars.len() {
                    // A flag of a command inside quotes (`cmd /c "a --key=v"`)
                    // ends with its word, a connection string with its quote.
                    open_quote = quote.or(after.filter(|_| !flag || outer.is_none()));
                }
                if k > start {
                    let value_at = chars.get(start).map_or(token.len(), |c| c.0);
                    out.push_str(&token[copied..value_at]);
                    out.push_str(MASK);
                    copied = chars.get(k).map_or(token.len(), |c| c.0);
                    i = k;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push_str(&token[copied..]);
    (out, open_quote)
}

/// `/password:hunter2`, `--password:hunter2`, `-pwd:s3cret`, and quoted
/// variants, with the quote the value leaves open. `outer` and `after` are the
/// quotes open before and after the token.
fn colon_flag(token: &str, outer: Option<char>, after: Option<char>) -> (String, Option<char>) {
    let lead_len = token
        .bytes()
        .take_while(|b| matches!(b, b'"' | b'\''))
        .count();
    let lead = &token[..lead_len];
    let inner = &token[lead_len..];
    let prefix_len = inner
        .bytes()
        .take_while(|b| matches!(b, b'/' | b'-'))
        .count();
    if prefix_len == 0 {
        return (token.to_owned(), None);
    }
    let prefix = &inner[..prefix_len];
    let rest = &inner[prefix_len..];
    match rest.split_once(':') {
        Some((name, value)) if !value.is_empty() && is_secret_name(name) => {
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (opening, value) = value.split_at(usize::from(quote.is_some()));
            let open = match quote {
                Some(q) => quote.filter(|_| closing_quote(value, q).is_none()),
                None => after.filter(|_| outer.is_none()),
            };
            // Quotes at the end stay, unless the value goes on.
            let trail_len = value
                .bytes()
                .rev()
                .take_while(|b| open.is_none() && matches!(b, b'"' | b'\''))
                .count();
            let trail = &value[value.len() - trail_len..];
            (format!("{lead}{prefix}{name}:{opening}{MASK}{trail}"), open)
        }
        _ => (token.to_owned(), None),
    }
}

/// A well-known key or token, a JWT, or a long opaque string.
fn looks_like_token(s: &str) -> bool {
    let s = s.trim_end_matches([',', ';', ')']);
    if TOKEN_PREFIXES
        .iter()
        .any(|p| s.starts_with(p) && s.len() >= p.len() + 12)
    {
        return true;
    }
    let upper_alnum = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    if (s.starts_with("AKIA") || s.starts_with("ASIA")) && s.len() == 20 && upper_alnum(s) {
        return true;
    }
    if s.starts_with("AIza") && s.len() >= 35 {
        return true;
    }
    if s.starts_with("eyJ") && s.matches('.').count() == 2 && s.len() >= 30 {
        return true;
    }
    // Long opaque blobs: letters and digits mixed, no path or name shape.
    s.len() >= 40
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'))
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().any(|b| b.is_ascii_alphabetic())
        && !s.starts_with('-')
        && !s.starts_with('/')
        && !is_guid(s)
}

fn is_guid(s: &str) -> bool {
    let parts: Vec<&str> = s.trim_matches(['{', '}']).split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `…\Users\<name>\…` (or `/Users/<name>/…`) with the account folder hidden
/// (not Public / Default).
fn user_profile_paths(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let norm = lower.replace('/', "\\");
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = norm[from..].find("\\users\\") {
        let start = from + found + "\\users\\".len();
        let next_sep = norm[start..].find('\\').map(|e| start + e);
        let next_delim = norm[start..]
            .find(['"', '\'', '\n', '\r', ':', '|', '<', '>', '*', '?'])
            .map(|e| start + e);
        let end = match (next_sep, next_delim) {
            (Some(s), Some(d)) => s.min(d),
            (Some(s), None) => s,
            (None, Some(d)) => d,
            (None, None) => norm.len(),
        };
        let raw_name = &norm[start..end];
        // `C:\Users\joe /quiet`: the separator belongs to the next word.
        let whole = next_sep == Some(end) && !raw_name.ends_with(char::is_whitespace);
        let name = if whole {
            raw_name
        } else {
            raw_name.split_whitespace().next().unwrap_or("")
        };
        let keep = name.is_empty()
            || matches!(
                name,
                "public" | "default" | "all users" | "default user" | "<user>"
            );
        if !keep {
            let replace_end = if whole { end } else { start + name.len() };
            out.push_str(&text[copied..start]);
            out.push_str("<user>");
            copied = replace_end;
            from = replace_end.max(start);
        } else {
            from = end.max(start);
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn replace_ignore_case(text: &str, needle: &str, with: &str) -> String {
    let needle_lower = needle.to_lowercase();
    if needle_lower.is_empty() {
        return text.to_owned();
    }
    let mut lower = String::with_capacity(text.len());
    let mut map: Vec<(usize, usize)> = Vec::with_capacity(text.len() + 1);
    for (orig_pos, ch) in text.char_indices() {
        map.push((lower.len(), orig_pos));
        for lc in ch.to_lowercase() {
            lower.push(lc);
        }
    }
    map.push((lower.len(), text.len()));

    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (l_start, _) in lower.match_indices(&needle_lower) {
        let l_end = l_start + needle_lower.len();
        let (Ok(i_start), Ok(i_end)) = (
            map.binary_search_by_key(&l_start, |&(l, _)| l),
            map.binary_search_by_key(&l_end, |&(l, _)| l),
        ) else {
            continue;
        };
        let orig_start = map[i_start].1;
        let orig_end = map[i_end].1;
        if orig_start < copied {
            continue;
        }
        out.push_str(&text[copied..orig_start]);
        out.push_str(with);
        copied = orig_end;
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(text: &str) -> String {
        Redactor {
            user_name: Some("ersin".into()),
        }
        .redact(text)
    }

    #[test]
    fn masks_secret_assignments_and_flags() {
        assert_eq!(
            r("app.exe --password=hunter2 --port=80"),
            "app.exe --password=[redacted] --port=80"
        );
        assert_eq!(
            r("app.exe --api-key abc123 -v"),
            "app.exe --api-key [redacted] -v"
        );
        assert_eq!(r("tool /pwd:s3cret /quiet"), "tool /pwd:[redacted] /quiet");
        assert_eq!(r("x \"--token=abc def\" -v"), "x \"--token=[redacted]\" -v");
        assert_eq!(
            r("curl -H Authorization: Bearer abc.def.ghi"),
            "curl -H Authorization: Bearer [redacted]"
        );
        // A flag followed by another flag has no value to hide.
        assert_eq!(r("svc --password --verbose"), "svc --password --verbose");
    }

    #[test]
    fn masks_quoted_assignment_values() {
        assert_eq!(
            r("app.exe --password=\"hunter2\" --port=80"),
            "app.exe --password=\"[redacted]\" --port=80"
        );
        assert_eq!(
            r("db Server=x;Password='p;4ss';Database=d"),
            "db Server=x;Password='[redacted]';Database=d"
        );
        assert_eq!(r("app --token=\"\" -v"), "app --token=\"\" -v");
    }

    #[test]
    fn masks_url_credentials_and_query_secrets() {
        assert_eq!(
            r("git fetch https://bob:pa55@example.com/repo.git"),
            "git fetch https://[redacted]@example.com/repo.git"
        );
        assert_eq!(
            r("open https://h.example/cb?code=1&access_token=xyz&state=2"),
            "open https://h.example/cb?code=1&access_token=[redacted]&state=2"
        );
        assert_eq!(
            r("db Server=x;User Id=sa;Password=p4ss;Database=d"),
            "db Server=x;User Id=sa;Password=[redacted];Database=d"
        );
    }

    #[test]
    fn masks_well_known_tokens_and_long_blobs() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz";
        assert_eq!(r(&format!("run {key}")), "run [redacted]");
        assert_eq!(r("AKIAIOSFODNN7EXAMPLE"), "[redacted]");
        assert_eq!(r("ghp_abcdefghijklmnopqrstuvwxyz0123456789"), "[redacted]");
        let blob = "Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MGFiY2RlZmdoaWprbG1ub3A=";
        assert_eq!(r(&format!("x {blob}")), "x [redacted]");
        // GUIDs, paths and ordinary flags stay readable.
        let guid = "{8A7B1C2D-1111-2222-3333-444455556666}";
        assert_eq!(r(guid), guid);
        let chrome = r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --type=renderer --field-trial-handle=1234,i,5678"#;
        assert_eq!(r(chrome), chrome);
        assert_eq!(
            r("svchost.exe -k netsvcs -p -s Schedule"),
            "svchost.exe -k netsvcs -p -s Schedule"
        );
    }

    #[test]
    fn hides_the_account_name() {
        assert_eq!(
            r(r"C:\Users\Ersin\AppData\Local\app.exe"),
            r"C:\Users\<user>\AppData\Local\app.exe"
        );
        assert_eq!(
            r(r"C:\Users\someone\x.exe and C:\Users\Public\y.exe"),
            r"C:\Users\<user>\x.exe and C:\Users\Public\y.exe"
        );
        assert_eq!(r(r"user: DESKTOP\ERSIN"), r"user: DESKTOP\<user>");
        // Short names are not replaced everywhere (too many false hits).
        let short = Redactor {
            user_name: Some("al".into()),
        };
        assert_eq!(short.redact("alpha"), "alpha");
    }

    #[test]
    fn keeps_whitespace_and_lines() {
        let text = "line one\n  indented --secret=x\n\nend";
        assert_eq!(r(text), "line one\n  indented --secret=[redacted]\n\nend");
    }

    #[test]
    fn hides_the_account_name_when_unicode_changes_byte_length() {
        assert_eq!(
            r(r"user: DESKTOP\ERSIN running İstanbul"),
            r"user: DESKTOP\<user> running İstanbul"
        );
        assert_eq!(r("K ERSIN ẞ ersin"), "K <user> ẞ <user>");
    }

    #[test]
    fn hides_quoted_secrets_with_spaces_colon_flags_and_profile_paths() {
        assert_eq!(
            r("app.exe --password=\"my secret\" --port=80"),
            "app.exe --password=\"[redacted]\" --port=80"
        );
        assert_eq!(
            r("tool \"/password:hunter2\""),
            "tool \"/password:[redacted]\""
        );
        assert_eq!(
            r("tool --password:hunter2 --quiet"),
            "tool --password:[redacted] --quiet"
        );
        assert_eq!(r("tool -pwd:s3cret"), "tool -pwd:[redacted]");
        assert_eq!(
            r(r"C:\Users\John Doe\AppData\app.exe"),
            r"C:\Users\<user>\AppData\app.exe"
        );
        assert_eq!(r("C:/Users/someone/app.exe"), "C:/Users/<user>/app.exe");
        assert_eq!(r(r"dir C:\Users\someone"), r"dir C:\Users\<user>");
        assert_eq!(
            r("tool --password \"my secret\" --quiet"),
            "tool --password \"[redacted]\" --quiet"
        );
        // An unclosed quote hides the rest of its line only.
        assert_eq!(
            r("a.exe --password=\"my sec\nb.exe --port=80"),
            "a.exe --password=\"[redacted]\nb.exe --port=80"
        );
        assert_eq!(
            r(r"copy C:\Users\someone D:\backup"),
            r"copy C:\Users\<user> D:\backup"
        );
        assert_eq!(
            r(r"run C:\Users\someone /quiet"),
            r"run C:\Users\<user> /quiet"
        );
    }

    #[test]
    fn masks_every_word_of_a_quoted_value() {
        for (text, masked) in [
            (
                r#"t /password:"my long secret" /quiet"#,
                r#"t /password:"[redacted]" /quiet"#,
            ),
            (
                r#"t "/password:my long secret" /quiet"#,
                r#"t "/password:[redacted]" /quiet"#,
            ),
            (
                r#"t -c="Server=x;Password=my secret" -v"#,
                r#"t -c="Server=x;Password=[redacted]" -v"#,
            ),
            (r#"t /pwd:"one" /quiet"#, r#"t /pwd:"[redacted]" /quiet"#),
            (r#"t "/pwd:one" /quiet"#, r#"t "/pwd:[redacted]" /quiet"#),
            (r#"t "--token=one" -v"#, r#"t "--token=[redacted]" -v"#),
            // Left open: up to the end of the line.
            ("t /pwd:\"one two\nnext", "t /pwd:\"[redacted]\nnext"),
        ] {
            assert_eq!(r(text), masked);
        }
    }

    #[test]
    fn follows_quotes_across_words() {
        for (text, masked) in [
            // The quote was opened words before the secret.
            (
                r#"t "Server=x;User Id=sa;Password=my secret" -v"#,
                r#"t "Server=x;User Id=sa;Password=[redacted]" -v"#,
            ),
            // Only the enclosing quote ends a quoted flag.
            (r#"t "--token=a;b'c d" -v"#, r#"t "--token=[redacted]" -v"#),
            (
                r#"t "Password=it's my;Database=d" -v"#,
                r#"t "Password=[redacted]" -v"#,
            ),
            // Escaped quotes, and quotes opened inside the value.
            (
                r#"t /password:"ab\"cd ef" -v"#,
                r#"t /password:"[redacted]" -v"#,
            ),
            (
                r#"t --password="ab\"cd ef" -v"#,
                r#"t --password="[redacted]" -v"#,
            ),
            (
                r#"t --password "ab\"cd ef" -v"#,
                r#"t --password "[redacted]" -v"#,
            ),
            (
                r#"t /password:my" secret" -v"#,
                r#"t /password:[redacted]" -v"#,
            ),
            (
                r#"t --password=my" secret" -v"#,
                r#"t --password=[redacted]" -v"#,
            ),
            // A second secret right after the closing quote.
            (
                "t Password='my one';Token=two -v",
                "t Password='[redacted]';Token=[redacted] -v",
            ),
            // A command inside quotes keeps its other arguments.
            (
                r#"cmd /c "t --password=abc /pwd:abc --port=80" -v"#,
                r#"cmd /c "t --password=[redacted] /pwd:[redacted] --port=80" -v"#,
            ),
            // An apostrophe in a word opens nothing, and lines are separate.
            (
                "O'Brien Password=abc --port=80",
                "O'Brien Password=[redacted] --port=80",
            ),
            ("a \"b\nPassword=x y", "a \"b\nPassword=[redacted] y"),
        ] {
            assert_eq!(r(text), masked, "{text}");
        }
    }
}
