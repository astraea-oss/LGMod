//! Account tokens that cannot be printed or serialized by accident, and the
//! redaction applied to any text a token could have reached.
use std::{
    fmt,
    sync::{Arc, RwLock},
};

pub const REDACTED: &str = "[redacted]";

/// Shorter values are placeholders, such as the `0` used for offline play.
/// Replacing them would corrupt unrelated text.
const SHORTEST_SECRET: usize = 12;

/// A token. It prints as `[redacted]` and has no serde implementation, so it
/// cannot become part of a plan, a session document or a database record:
///
/// ```compile_fail
/// serde_json::to_string(&lgm_core::credentials::Secret::new("token")).unwrap();
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The real value. Pass it straight to its one consumer; never format it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

/// Removes registered tokens wherever they appear, plus anything in a
/// recognised credential position. Clones share one set of tokens.
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Arc<RwLock<Vec<Secret>>>,
}

impl Redactor {
    pub fn register(&self, secret: &Secret) {
        if secret.0.len() < SHORTEST_SECRET {
            return;
        }
        let mut secrets = self
            .secrets
            .write()
            .unwrap_or_else(|lock| lock.into_inner());
        if !secrets.contains(secret) {
            secrets.push(secret.clone());
            // Longest first, so a token that contains another leaves no tail.
            secrets.sort_by_key(|secret| std::cmp::Reverse(secret.0.len()));
        }
    }

    /// Redact whole lines at a time: a token split between two calls is missed.
    pub fn redact(&self, text: &str) -> String {
        let secrets = self.secrets.read().unwrap_or_else(|lock| lock.into_inner());
        let mut text = text.to_owned();
        for secret in secrets.iter() {
            if text.contains(&secret.0) {
                text = text.replace(&secret.0, REDACTED);
            }
        }
        redact_credentials(&text)
    }
}

/// Redacts by position alone, for text whose tokens are no longer known.
pub fn redact_credentials(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut output = String::with_capacity(text.len());
    let mut copied = 0;
    let mut position = 0;
    while position < text.len() {
        let found = text
            .is_char_boundary(position)
            .then(|| credential_at(text, &lower, position))
            .flatten();
        let Some((start, end)) = found else {
            position += 1;
            continue;
        };
        output.push_str(&text[copied..start]);
        output.push_str(REDACTED);
        copied = end;
        position = end;
    }
    output.push_str(&text[copied..]);
    output
}

/// The credential introduced by whatever starts at `position`, if any.
fn credential_at(text: &str, lower: &str, position: usize) -> Option<(usize, usize)> {
    let rest = &lower[position..];
    let after_word = text[..position]
        .chars()
        .next_back()
        .is_some_and(|previous| previous.is_ascii_alphanumeric());
    let start = match rest.as_bytes()[0] {
        b'a' | b'r' => {
            let name = [
                "accesstoken",
                "access_token",
                "refreshtoken",
                "refresh_token",
                "authorization",
            ]
            .into_iter()
            .find(|name| rest.starts_with(name))?;
            let argument = text[..position].ends_with("--");
            let value = &rest[name.len()..];
            let separators = value.len()
                - value
                    .trim_start_matches(|c: char| {
                        matches!(c, '"' | '\'' | '\\' | '=' | ':' | ',' | ' ')
                            || argument && c.is_whitespace()
                    })
                    .len();
            // Prose such as "access_token was refused" assigns nothing.
            if !argument && !value[..separators].contains(['=', ':']) || separators == 0 {
                return None;
            }
            let scheme = if value[separators..].starts_with("bearer ") {
                "bearer ".len()
            } else {
                0
            };
            position + name.len() + separators + scheme
        }
        b't' if !after_word && rest.starts_with("token:") => position + "token:".len(),
        b'x' if rest.starts_with("xbl3.0 x=") => position + "xbl3.0 x=".len(),
        b'e' if !after_word && text[position..].starts_with("eyJ") => {
            let end =
                position + run_length(&text[position..], |c| is_token_character(c) || c == '.');
            let segments = text[position..end].split('.');
            return (segments.clone().count() >= 3
                && segments.clone().take(3).all(|s| !s.is_empty()))
            .then_some((position, end));
        }
        _ => return None,
    };
    let value = &text[start..];
    if value.starts_with(REDACTED) {
        return None;
    }
    let legacy_session = rest.starts_with("token:");
    let length = run_length(value, |c| {
        !c.is_whitespace()
            && !matches!(c, '"' | '\'' | '\\' | ',' | ']' | '}')
            && !(legacy_session && c == ':')
    });
    (length > 0).then_some((start, start + length))
}

fn is_token_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
}

fn run_length(text: &str, accepted: impl Fn(char) -> bool) -> usize {
    text.find(|character| !accepted(character))
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "EwAoA8l6BAAU7p9QDpi/D7xJLwsTgCg3TskyTaQAAXu71AU9f4==";

    #[test]
    fn secrets_print_as_redacted_and_only_expose_returns_the_value() {
        let secret = Secret::new(TOKEN);
        assert_eq!(format!("{secret} {secret:?}"), "[redacted] [redacted]");
        assert_eq!(secret.expose(), TOKEN);
    }

    #[test]
    fn registered_tokens_are_removed_anywhere_and_clones_share_them() {
        let redactor = Redactor::default();
        redactor.clone().register(&Secret::new(TOKEN));
        assert_eq!(
            redactor.redact(&format!("sent <{TOKEN}> twice: {TOKEN}!\n")),
            "sent <[redacted]> twice: [redacted]!\n"
        );
    }

    #[test]
    fn a_token_containing_another_registered_token_is_removed_completely() {
        let redactor = Redactor::default();
        redactor.register(&Secret::new("abcdefghijkl"));
        redactor.register(&Secret::new("abcdefghijkl-second-half"));
        assert_eq!(
            redactor.redact("x abcdefghijkl-second-half"),
            "x [redacted]"
        );
    }

    #[test]
    fn offline_placeholders_do_not_corrupt_other_text() {
        let redactor = Redactor::default();
        redactor.register(&Secret::new("0"));
        redactor.register(&Secret::new(""));
        assert_eq!(redactor.redact("port 25500"), "port 25500");
    }

    #[test]
    fn unknown_tokens_are_removed_from_launch_arguments_and_json() {
        for (text, expected) in [
            (
                "java Main --accessToken abc123 --version 1.21",
                "java Main --accessToken [redacted] --version 1.21",
            ),
            (
                "[--username, Steve, --accessToken, abc123, --width, 854]",
                "[--username, Steve, --accessToken, [redacted], --width, 854]",
            ),
            (
                "--accessToken\nabc123\n--version\n1.21",
                "--accessToken\n[redacted]\n--version\n1.21",
            ),
            ("--accessToken=abc123 end", "--accessToken=[redacted] end"),
            (
                r#"{"access_token":"abc123","expires_in":3600}"#,
                r#"{"access_token":"[redacted]","expires_in":3600}"#,
            ),
            (
                r#"{"refresh_token": "abc123", "accessToken": "xyz"}"#,
                r#"{"refresh_token": "[redacted]", "accessToken": "[redacted]"}"#,
            ),
            (
                r#"{"text":"{\\\"accessToken\\\":\\\"abc123\\\"}"}"#,
                r#"{"text":"{\\\"accessToken\\\":\\\"[redacted]\\\"}"}"#,
            ),
            (
                "--session token:abc123:986dec87b7ec47ff89ff033fdb95c4b5",
                "--session token:[redacted]:986dec87b7ec47ff89ff033fdb95c4b5",
            ),
            (
                "Authorization: Bearer abc123",
                "Authorization: Bearer [redacted]",
            ),
            ("XBL3.0 x=123456;abc123 end", "XBL3.0 x=[redacted] end"),
            (
                "failed with eyJhbGci.eyJzdWIi.c2lnbg-_ here",
                "failed with [redacted] here",
            ),
        ] {
            assert_eq!(redact_credentials(text), expected);
            assert_eq!(Redactor::default().redact(text), expected);
        }
    }

    #[test]
    fn ordinary_game_output_is_unchanged() {
        for text in [
            "",
            "[Render thread/INFO]: Setting user: Steve\n",
            "Loading token:\nInvalid access token\r\n",
            "Üñïçødé eyJ is not a token — wörld saved",
            "--accessToken",
        ] {
            assert_eq!(redact_credentials(text), text);
        }
    }
}
