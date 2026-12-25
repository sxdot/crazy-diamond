//! Pulling values out of an answer: regular expressions, CSS selectors, JSON paths, headers.
//!
//! The `regex` crate runs in linear time, so no rule can hang the app with a pathological
//! pattern; CSS selectors go through `scraper`, JSON paths through the small subset below.

use regex::Regex;
use serde::Deserialize;

use crate::http::Response;

/// One `extract = [{ var = …, … }]` entry of a step.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Extractor {
    /// The variable it sets (in the table form of `extract`, the key).
    #[serde(default)]
    pub var: String,
    /// A regular expression over the body; the value is the group named `value`, else group 1,
    /// else the whole match.
    pub regex: Option<String>,
    /// A CSS selector; the value is `attr` of the matched element, or its text.
    pub css: Option<String>,
    pub attr: Option<String>,
    /// Take the element's text (the default when `attr` is not given).
    #[serde(default)]
    pub text: bool,
    /// A JSON path: `$.a.b`, `$.list[0].x`, `$.list[*].x`, `$['odd key']`.
    pub json: Option<String>,
    /// A response header.
    pub header: Option<String>,
    /// The address the answer finally came from, after redirects.
    #[serde(default)]
    pub final_url: bool,
    /// The HTTP status code.
    #[serde(default)]
    pub status: bool,
    /// Every match (a list variable) instead of the first.
    #[serde(default)]
    pub multiple: bool,
    /// The value when nothing matches; without one, nothing matching fails the rule.
    pub default: Option<String>,
    /// Make the value an absolute address, relative to the page it came from.
    #[serde(default)]
    pub absolute: bool,
}

/// A compiled extractor.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub spec: Extractor,
    regex: Option<Regex>,
    css: Option<String>,
    json: Option<Vec<Seg>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    Key(String),
    Index(usize),
    All,
}

impl Compiled {
    pub fn new(spec: Extractor) -> Result<Self, String> {
        let sources = [spec.regex.is_some(), spec.css.is_some(), spec.json.is_some(), spec.header.is_some(), spec.final_url, spec.status]
            .iter()
            .filter(|b| **b)
            .count();
        if sources != 1 {
            return Err(format!("`{}` needs exactly one of regex, css, json, header, final_url, status", spec.var));
        }
        if spec.var.is_empty() || !spec.var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("variable name `{}` may only use letters, digits and _", spec.var));
        }
        let regex = spec.regex.as_deref().map(|r| Regex::new(r).map_err(|e| format!("`{}`: {e}", spec.var))).transpose()?;
        let css = match spec.css.as_deref() {
            Some(c) => {
                scraper::Selector::parse(c).map_err(|e| format!("`{}`: bad CSS selector: {e}", spec.var))?;
                Some(c.to_string())
            }
            None => None,
        };
        let json = spec.json.as_deref().map(parse_path).transpose().map_err(|e| format!("`{}`: {e}", spec.var))?;
        Ok(Self { spec, regex, css, json })
    }

    /// Every value it finds in `resp` (at most one unless `multiple`), before `default`.
    pub fn find(&self, resp: &Response) -> Vec<String> {
        let mut found: Vec<String> = if let Some(re) = &self.regex {
            let text = resp.text();
            let take = |c: regex::Captures| {
                c.name("value").or_else(|| c.get(1)).or_else(|| c.get(0)).map(|m| m.as_str().to_string())
            };
            if self.spec.multiple {
                re.captures_iter(&text).filter_map(take).collect()
            } else {
                re.captures(&text).and_then(take).into_iter().collect()
            }
        } else if let Some(sel) = &self.css {
            css_values(&resp.text(), sel, self.spec.attr.as_deref(), self.spec.multiple)
        } else if let Some(path) = &self.json {
            match serde_json::from_slice::<serde_json::Value>(&resp.body) {
                Ok(v) => {
                    let mut out = Vec::new();
                    walk(&v, path, &mut out);
                    let vals: Vec<String> = out.into_iter().filter_map(scalar).collect();
                    if self.spec.multiple { vals } else { vals.into_iter().take(1).collect() }
                }
                Err(_) => Vec::new(),
            }
        } else if let Some(h) = &self.spec.header {
            let vals: Vec<String> = resp.headers_named(h).map(str::to_string).collect();
            if self.spec.multiple { vals } else { vals.into_iter().take(1).collect() }
        } else if self.spec.final_url {
            vec![resp.url.clone()]
        } else {
            vec![resp.status.to_string()]
        };
        if self.spec.absolute
            && let Ok(base) = url::Url::parse(&resp.url)
        {
            for v in &mut found {
                if let Ok(abs) = base.join(v.trim()) {
                    *v = abs.to_string();
                }
            }
        }
        found
    }
}

fn css_values(html: &str, sel: &str, attr: Option<&str>, multiple: bool) -> Vec<String> {
    let Ok(selector) = scraper::Selector::parse(sel) else { return Vec::new() };
    let doc = scraper::Html::parse_document(html);
    let values = doc.select(&selector).filter_map(|el| match attr {
        Some(a) => el.value().attr(a).map(str::to_string),
        None => Some(el.text().collect::<String>().trim().to_string()),
    });
    if multiple { values.collect() } else { values.take(1).collect() }
}

/// A form found in a page: where it goes, how, and the fields it would send as the page stands
/// (hidden tokens included). Buttons and unchecked boxes are left out, as a browser leaves them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub action: String,
    pub method: String,
    pub fields: Vec<(String, String)>,
}

pub fn form(html: &str, page_url: &str, sel: &str) -> Option<Form> {
    let selector = scraper::Selector::parse(sel).ok()?;
    let doc = scraper::Html::parse_document(html);
    let f = doc.select(&selector).next()?;
    let base = url::Url::parse(page_url).ok()?;
    let action = f.value().attr("action").filter(|a| !a.trim().is_empty()).and_then(|a| base.join(a.trim()).ok()).unwrap_or(base);
    let method = f.value().attr("method").unwrap_or("get").to_ascii_uppercase();
    let inputs = scraper::Selector::parse("input[name], select[name], textarea[name]").ok()?;
    let option = scraper::Selector::parse("option").ok()?;
    let mut fields = Vec::new();
    for el in f.select(&inputs) {
        let v = el.value();
        let name = v.attr("name").unwrap_or_default().to_string();
        match v.name() {
            "input" => {
                let ty = v.attr("type").unwrap_or("text").to_ascii_lowercase();
                if matches!(ty.as_str(), "submit" | "button" | "image" | "reset" | "file") {
                    continue;
                }
                if matches!(ty.as_str(), "checkbox" | "radio") && v.attr("checked").is_none() {
                    continue;
                }
                fields.push((name, v.attr("value").unwrap_or(if ty == "checkbox" { "on" } else { "" }).to_string()));
            }
            "select" => {
                let opts: Vec<_> = el.select(&option).collect();
                let pick = opts.iter().find(|o| o.value().attr("selected").is_some()).or(opts.first());
                if let Some(o) = pick {
                    let val = o.value().attr("value").map(str::to_string).unwrap_or_else(|| o.text().collect::<String>().trim().to_string());
                    fields.push((name, val));
                }
            }
            _ => fields.push((name, el.text().collect())),
        }
    }
    Some(Form { action: action.to_string(), method, fields })
}

fn parse_path(p: &str) -> Result<Vec<Seg>, String> {
    let p = p.trim();
    let rest = p.strip_prefix('$').unwrap_or(p);
    let b = rest.as_bytes();
    let mut segs = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'.' => {
                i += 1;
                let start = i;
                while i < b.len() && b[i] != b'.' && b[i] != b'[' {
                    i += 1;
                }
                let key = &rest[start..i];
                if key.is_empty() {
                    return Err(format!("empty key in JSON path {p}"));
                }
                segs.push(if key == "*" { Seg::All } else { Seg::Key(key.to_string()) });
            }
            b'[' => {
                let end = rest[i..].find(']').map(|e| e + i).ok_or_else(|| format!("unclosed [ in JSON path {p}"))?;
                let inner = rest[i + 1..end].trim();
                segs.push(if inner == "*" {
                    Seg::All
                } else if let Some(q) = inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')).or_else(|| inner.strip_prefix('"').and_then(|s| s.strip_suffix('"'))) {
                    Seg::Key(q.to_string())
                } else {
                    Seg::Index(inner.parse().map_err(|_| format!("bad index [{inner}] in JSON path {p}"))?)
                });
                i = end + 1;
            }
            _ if segs.is_empty() && i == 0 => {
                // `a.b` without `$.` is accepted too.
                let start = i;
                while i < b.len() && b[i] != b'.' && b[i] != b'[' {
                    i += 1;
                }
                segs.push(Seg::Key(rest[start..i].to_string()));
            }
            _ => return Err(format!("unexpected character in JSON path {p}")),
        }
    }
    Ok(segs)
}

fn walk<'a>(v: &'a serde_json::Value, path: &[Seg], out: &mut Vec<&'a serde_json::Value>) {
    let Some((first, rest)) = path.split_first() else {
        out.push(v);
        return;
    };
    match first {
        Seg::Key(k) => {
            if let Some(n) = v.get(k) {
                walk(n, rest, out);
            }
        }
        Seg::Index(i) => {
            if let Some(n) = v.get(*i) {
                walk(n, rest, out);
            }
        }
        Seg::All => match v {
            serde_json::Value::Array(a) => a.iter().for_each(|n| walk(n, rest, out)),
            serde_json::Value::Object(o) => o.values().for_each(|n| walk(n, rest, out)),
            _ => {}
        },
    }
}

/// A JSON value as a variable: strings as they are, numbers and booleans as written; `null`,
/// arrays and objects are not values.
fn scalar(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(body: &str) -> Response {
        Response { status: 200, url: "https://h.test/dir/page".into(), headers: vec![("Location".into(), "/x".into())], body: body.into() }
    }

    fn ex(f: impl FnOnce(&mut Extractor)) -> Compiled {
        let mut e = Extractor { var: "v".into(), ..Default::default() };
        f(&mut e);
        Compiled::new(e).unwrap()
    }

    #[test]
    fn json_paths() {
        let r = resp(r#"{"data":{"name":"a.zip","size":12},"list":[{"u":"1"},{"u":"2"}],"odd key":true}"#);
        assert_eq!(ex(|e| e.json = Some("$.data.name".into())).find(&r), ["a.zip"]);
        assert_eq!(ex(|e| e.json = Some("data.size".into())).find(&r), ["12"]);
        assert_eq!(ex(|e| e.json = Some("$.list[1].u".into())).find(&r), ["2"]);
        assert_eq!(ex(|e| e.json = Some("$.list[*].u".into())).find(&r), ["1"]);
        assert_eq!(
            ex(|e| {
                e.json = Some("$.list[*].u".into());
                e.multiple = true
            })
            .find(&r),
            ["1", "2"]
        );
        assert_eq!(ex(|e| e.json = Some("$['odd key']".into())).find(&r), ["true"]);
        assert!(ex(|e| e.json = Some("$.nope".into())).find(&r).is_empty());
        assert!(parse_path("$.a[").is_err());
    }

    #[test]
    fn regex_css_header_and_absolute() {
        let html = r#"<html><head><meta name="csrf-token" content="tok"></head><body>
            <h1 class="t"> Folder A </h1><a class="f" href="/f/1">one</a><a class="f" href="f/2">two</a>
            <script>var countdown = 30;</script></body></html>"#;
        let r = resp(html);
        assert_eq!(ex(|e| e.regex = Some(r"var countdown = (\d+);".into())).find(&r), ["30"]);
        assert_eq!(ex(|e| e.regex = Some(r"countdown = (?P<value>\d)".into())).find(&r), ["3"]);
        assert_eq!(
            ex(|e| {
                e.css = Some(r#"meta[name="csrf-token"]"#.into());
                e.attr = Some("content".into())
            })
            .find(&r),
            ["tok"]
        );
        assert_eq!(ex(|e| e.css = Some("h1.t".into())).find(&r), ["Folder A"]);
        assert_eq!(
            ex(|e| {
                e.css = Some("a.f".into());
                e.attr = Some("href".into());
                e.multiple = true;
                e.absolute = true
            })
            .find(&r),
            ["https://h.test/f/1", "https://h.test/dir/f/2"]
        );
        assert_eq!(ex(|e| e.header = Some("location".into())).find(&r), ["/x"]);
        assert_eq!(ex(|e| e.status = true).find(&r), ["200"]);
    }

    #[test]
    fn needs_one_source_and_a_good_name() {
        assert!(Compiled::new(Extractor { var: "v".into(), ..Default::default() }).is_err());
        assert!(Compiled::new(Extractor { var: "a b".into(), status: true, ..Default::default() }).is_err());
        assert!(Compiled::new(Extractor { var: "v".into(), regex: Some("(".into()), ..Default::default() }).is_err());
    }

    #[test]
    fn reads_a_form_with_its_hidden_fields() {
        let html = r#"<form id="dl" method="post" action="/download">
            <input type="hidden" name="op" value="download2"><input type="hidden" name="id" value="abc">
            <input type="checkbox" name="agree"><input type="checkbox" name="fast" checked>
            <select name="mode"><option value="a">A</option><option value="b" selected>B</option></select>
            <input type="submit" name="go" value="Go"></form>"#;
        let f = form(html, "https://h.test/abc", "form#dl").unwrap();
        assert_eq!(f.action, "https://h.test/download");
        assert_eq!(f.method, "POST");
        assert_eq!(
            f.fields,
            vec![("op".into(), "download2".into()), ("id".into(), "abc".into()), ("fast".into(), "on".into()), ("mode".into(), "b".into())]
        );
    }
}
