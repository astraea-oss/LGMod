//! Mojang's Log4j configuration, changed so that the game leaves credentials
//! out of its own log file. The worker's redaction still checks that file: this
//! only knows tokens by where they stand or by their form, and loaders may bring
//! a configuration of their own.

/// The credentials `lgm_core::credentials` also recognises, in Java's syntax.
/// Log4j counts braces here, so a real one is written as `\x7d`.
const CREDENTIAL: &str = concat!(
    "(?i)",
    r#"(--(?:access|refresh)_?token[\s,=:&quot;'\\]+"#,
    r#"|(?:access_?token|refresh_?token|authorization)[&quot;'\\ ]*[=:][=:,&quot;'\\ ]*(?:bearer )?"#,
    r#"|\btoken:|xbl3\.0 x=)[^\s&quot;'\\,:\]\x7d]+"#,
    r#"|\beyJ[\w-]+\.[\w-]+\.[\w.-]+"#,
);
const LAYOUT: &str = "<PatternLayout pattern=\"";

/// `None` when any log file is described in a way this does not know, and the
/// original has to be used. Tried with Log4j 2.0-beta9 to 2.26.0.
pub fn without_credentials(configuration: &str) -> Option<String> {
    let mut result = String::with_capacity(configuration.len() + 1024);
    let mut rest = configuration;
    while let Some(file) = rest.find("fileName=\"") {
        let start = file + rest[file..].find(LAYOUT)?;
        // Of this appender, not of a later one.
        if rest[file..start].contains("</") {
            return None;
        }
        let value = start + LAYOUT.len();
        let end = value + rest[value..].find('"')?;
        let pattern = &rest[value..end];
        if pattern.contains("%replace") || !pattern.contains("%msg") {
            return None;
        }
        result.push_str(&rest[..start]);
        // Exceptions are inside too: Log4j would add them behind the filter.
        result.push_str(&format!(
            "<PatternLayout alwaysWriteExceptions=\"false\" pattern=\"%replace{{{pattern}%xEx}}{{{CREDENTIAL}}}{{$1[redacted]}}"
        ));
        rest = &rest[end..];
    }
    if result.is_empty() {
        return None;
    }
    result.push_str(rest);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_log_file_is_filtered_and_the_rest_stays_as_mojang_wrote_it() {
        for original in [
            include_str!("../tests/fixtures/minecraft/client-1.7.xml"),
            include_str!("../tests/fixtures/minecraft/client-1.21.2.xml"),
        ] {
            let filtered = without_credentials(original).unwrap();
            let changed: Vec<_> = original
                .lines()
                .zip(filtered.lines())
                .filter(|(before, after)| before != after)
                .collect();
            assert_eq!(original.lines().count(), filtered.lines().count());
            let [(before, after)] = changed[..] else {
                panic!("{changed:?}")
            };
            let pattern = before.split('"').nth(1).unwrap();
            assert!(after.contains(&format!("pattern=\"%replace{{{pattern}%xEx}}{{")));
            assert!(after.contains("alwaysWriteExceptions=\"false\""));
            assert!(after.ends_with("}{$1[redacted]}\" />"));
            // Anything else would end the expression early.
            assert!(!CREDENTIAL.contains(['{', '}', '"', '<', '%']));
        }
    }

    /// Java's and this expression syntax agree on everything the filter uses.
    #[test]
    fn the_filter_removes_credentials_and_leaves_ordinary_lines_alone() {
        let filtered = without_credentials(include_str!(
            "../tests/fixtures/minecraft/client-1.21.2.xml"
        ))
        .unwrap();
        // %replace{pattern}{expression}{replacement}, where Log4j counts braces.
        let start = filtered.find("%xEx}{").unwrap() + "%xEx}{".len();
        let (expression, rest) = filtered[start..].split_once('}').unwrap();
        let replacement = rest.strip_prefix('{').unwrap().split_once('}').unwrap().0;
        let expression = regex::Regex::new(&expression.replace("&quot;", "\"")).unwrap();
        let clean = |line: &str| expression.replace_all(line, replacement).into_owned();
        const SECRET: &str = "Abc-123_def.456";
        for before in [
            "[main/INFO]: Launching with --accessToken ",
            "arguments: [--username, Alex, --accessToken, ",
            "--refresh_token=",
            "{\"accessToken\":\"",
            "{\"access_token\": \"",
            "Authorization: Bearer ",
            "Session ID is token:",
            "java.io.IOException: refused\n\tat a.B(C.java:1) XBL3.0 x=",
        ] {
            assert_eq!(
                clean(&format!("{before}{SECRET} --version 1")),
                format!("{before}[redacted] --version 1")
            );
        }
        assert_eq!(
            clean("got eyJhbGciOi.eyJzdWIi.c2lnbmF0dXJl back"),
            "got [redacted] back"
        );
        for ordinary in [
            "[main/INFO]: Setting user: Alex",
            "Loaded 7 recipes in 12:30:01",
            "Registered tokens for 3 mods",
        ] {
            assert_eq!(clean(ordinary), ordinary);
        }
    }

    #[test]
    fn an_unknown_configuration_is_not_guessed_at() {
        for other in [
            "",
            "<Configuration/>",
            r#"<File fileName="logs/a.log"><JsonLayout/></File><Listener><PatternLayout pattern="%msg" /></Listener>"#,
            r#"<File fileName="logs/a.log"><PatternLayout><Pattern>%msg</Pattern></PatternLayout></File>"#,
        ] {
            assert_eq!(without_credentials(other), None, "{other}");
        }
    }
}
