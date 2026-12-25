//! `{{name}}` templates in rule files.
//!
//! - `{{name}}` is a variable: a named group of the rule's `url_pattern`, a value an earlier step
//!   extracted, or one of `original_url`, `host`, `page_url`, `username`, `password`;
//! - `{{name?}}` is empty when the variable is missing instead of failing the rule;
//! - `{{name | filter}}` passes the value through a filter (see [`FILTERS`]); filters chain:
//!   `{{name | trim | urlencode}}`;
//! - single braces are plain text, so JSON bodies need no escaping.

use base64::Engine as _;

/// A variable the template needs that nobody set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing(pub String);

/// The filters [`render`] knows.
pub const FILTERS: &[&str] = &[
    "urlencode",
    "url_decode",
    "base64",
    "base64_decode",
    "html_decode",
    "lower",
    "upper",
    "trim",
];

/// Fill in `template` with `lookup`.
pub fn render(template: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<String, Missing> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str("{{");
            rest = after;
            continue;
        };
        let (name, optional, filters) = parse_expr(&after[..end]);
        rest = &after[end + 2..];
        let value = match lookup(name) {
            Some(v) => v,
            None if optional => String::new(),
            None => return Err(Missing(name.to_string())),
        };
        out.push_str(&filters.iter().fold(value, |v, f| filter(f, v)));
    }
    out.push_str(rest);
    Ok(out)
}

fn parse_expr(expr: &str) -> (&str, bool, Vec<&str>) {
    let mut parts = expr.split('|').map(str::trim);
    let mut name = parts.next().unwrap_or_default();
    let optional = name.ends_with('?');
    if optional {
        name = name[..name.len() - 1].trim_end();
    }
    (name, optional, parts.collect())
}

/// Every `{{…}}` of a template: its variable and its filters, for checking rule files.
pub fn expressions(template: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        let after = &rest[i + 2..];
        let Some(end) = after.find("}}") else { break };
        let (name, _, filters) = parse_expr(&after[..end]);
        out.push((name.to_string(), filters.into_iter().map(String::from).collect()));
        rest = &after[end + 2..];
    }
    out
}

fn filter(name: &str, v: String) -> String {
    match name {
        "urlencode" => percent_encoding::utf8_percent_encode(&v, percent_encoding::NON_ALPHANUMERIC).to_string(),
        "url_decode" => percent_encoding::percent_decode_str(&v.replace('+', " ")).decode_utf8_lossy().into_owned(),
        "base64" => base64::engine::general_purpose::STANDARD.encode(v.as_bytes()),
        "base64_decode" => {
            let t = v.trim();
            let engines = [
                base64::engine::general_purpose::STANDARD,
                base64::engine::general_purpose::STANDARD_NO_PAD,
                base64::engine::general_purpose::URL_SAFE,
                base64::engine::general_purpose::URL_SAFE_NO_PAD,
            ];
            engines
                .iter()
                .find_map(|e| e.decode(t).ok())
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        }
        "html_decode" => html_decode(&v),
        "lower" => v.to_lowercase(),
        "upper" => v.to_uppercase(),
        "trim" => v.trim().to_string(),
        // Unknown filters are refused when the rule loads; never reached.
        _ => v,
    }
}

/// The HTML entities that turn up in attributes a regex reads: `&amp;`, `&lt;`, `&gt;`,
/// `&quot;`, `&#39;` and numeric ones.
pub fn html_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(end) = after.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..end];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(name: &str) -> Option<String> {
        match name {
            "id" => Some("ab c".into()),
            "n" => Some(" X ".into()),
            "b" => Some("aHR0cHM6Ly9leGFtcGxlLm9yZy9h".into()),
            "e" => Some("https%3A%2F%2Fh%2Fa%20b".into()),
            "h" => Some("/f?a=1&amp;b=2".into()),
            _ => None,
        }
    }

    #[test]
    fn fills_in_variables_and_filters() {
        assert_eq!(render("https://h/{{id}}", &vars).unwrap(), "https://h/ab c");
        assert_eq!(render("{{ id | urlencode }}", &vars).unwrap(), "ab%20c");
        assert_eq!(render("{{n|trim|lower}}", &vars).unwrap(), "x");
        assert_eq!(render("{{id|base64}}", &vars).unwrap(), "YWIgYw==");
        assert_eq!(render("{{b | base64_decode}}", &vars).unwrap(), "https://example.org/a");
        assert_eq!(render("{{e|url_decode}}", &vars).unwrap(), "https://h/a b");
        assert_eq!(render("{{h|html_decode}}", &vars).unwrap(), "/f?a=1&b=2");
        assert_eq!(render(r#"{"a": "{{id}}"}"#, &vars).unwrap(), r#"{"a": "ab c"}"#);
        assert_eq!(render("{{nope?}}x", &vars).unwrap(), "x");
        assert_eq!(render("{{nope}}", &vars), Err(Missing("nope".into())));
        assert_eq!(render("no braces {{ unclosed", &vars).unwrap(), "no braces {{ unclosed");
    }

    #[test]
    fn lists_expressions() {
        assert_eq!(
            expressions("{{a}}/{{ b? | urlencode }}/{c}"),
            vec![("a".to_string(), vec![]), ("b".to_string(), vec!["urlencode".to_string()])]
        );
    }

    #[test]
    fn decodes_entities() {
        assert_eq!(html_decode("a &amp; b &#65;&#x42; &bogus; &"), "a & b AB &bogus; &");
    }
}
