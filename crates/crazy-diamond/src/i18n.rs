//! Rust i18n runtime: catalog loading, translation, plural rules, and language resolution.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock, RwLock};

use serde_json::Value;

pub use crate::languages::LANGUAGES;

// The generated catalog map: `(code, JSON source)` for every file in `translations/`.
include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));

/// Parsed catalogs, keyed by language code.
static PARSED_CATALOGS: OnceLock<HashMap<&'static str, HashMap<String, Value>>> = OnceLock::new();

/// Keys already reported as missing, so a gap is logged once per language and key instead of on
/// every paint of a window.
static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

// Global current language (ISO code: "en" or "ru").
static CURRENT_LANG: RwLock<&'static str> = RwLock::new("en");

// Mutex for serializing language-switch tests.
#[cfg(test)]
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Every catalog the build script generated, parsed once.
fn catalogs() -> &'static HashMap<&'static str, HashMap<String, Value>> {
    PARSED_CATALOGS.get_or_init(|| {
        CATALOGS
            .iter()
            .map(|(code, source)| {
                let entries = serde_json::from_str(source)
                    .unwrap_or_else(|e| panic!("parse {code}.json: {e}"));
                (*code, entries)
            })
            .collect()
    })
}

/// Get the English catalog (plural records only).
#[cfg(test)]
fn en_catalog() -> &'static HashMap<String, Value> {
    catalog_for("en")
}

/// Get the Russian catalog (strings + plural records).
#[cfg(test)]
fn ru_catalog() -> &'static HashMap<String, Value> {
    catalog_for("ru")
}

/// Get catalog for a language code. An unknown code (or a catalog that was not generated) falls
/// back to the source language.
fn catalog_for(lang: &str) -> &'static HashMap<String, Value> {
    let all = catalogs();
    all.get(lang)
        .or_else(|| all.get("en"))
        .expect("the English catalog is always generated")
}

/// Report a missing translation once per `(language, key)`.
fn warn_missing(lang: &str, key: &str) {
    let mut warned = WARNED.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    if warned.insert(format!("{lang}\u{0}{key}")) {
        tracing::warn!("Missing translation for key '{}' in language '{}'", key, lang);
    }
}

/// Resolve a locale string to a supported language code.
pub fn resolve_locale(locale: &str) -> &'static str {
    let base = locale
        .split(['_', '-', '@'])
        .next()
        .unwrap_or(locale)
        .to_lowercase();

    // Check if the base language is supported
    for (code, _) in LANGUAGES {
        if *code == base && !code.is_empty() {
            return code;
        }
    }
    "en"
}

/// Resolve a language setting to a supported language code.
pub fn resolve(setting: &str) -> &'static str {
    let setting = setting.trim();
    if setting.is_empty() {
        // System default
        if let Some(sys_locale) = sys_locale::get_locale() {
            resolve_locale(&sys_locale)
        } else {
            "en"
        }
    } else {
        resolve_locale(setting)
    }
}

/// Get the current process language.
pub fn current() -> &'static str {
    &*CURRENT_LANG.read().unwrap()
}

/// Apply a language setting: resolve it, update process language, and select Slint bundled translation.
/// Logs (does not panic) if the Slint call is unavailable or fails.
pub fn apply(setting: &str) -> &'static str {
    let lang = resolve(setting);

    // Update global current language
    {
        let mut guard = CURRENT_LANG.write().unwrap();
        *guard = lang;
    }

    // Select Slint bundled translation
    if let Err(e) = slint::select_bundled_translation(lang) {
        tracing::warn!("Failed to select Slint bundled translation for '{}': {}", lang, e);
    }

    lang
}

/// Get a translated string for a key in a specific language.
/// Falls back to English key with placeholders substituted if translation missing.
fn translate(lang: &str, key: &str, args: &[(&str, String)], count: Option<i64>) -> String {
    let catalog = catalog_for(lang);

    // Try to find translation in the catalog
    if let Some(value) = catalog.get(key) {
        let translation = match value {
            Value::String(s) => s.as_str(),
            Value::Object(obj) => {
                // Plural form - select appropriate form
                if let Some(n) = count {
                    let category = plural_category(lang, n);
                    if let Some(form) = obj.get(category).and_then(|v| v.as_str()) {
                        form
                    } else if let Some(form) = obj.get("other").and_then(|v| v.as_str()) {
                        form
                    } else if let Some(form) = obj.get("many").and_then(|v| v.as_str()) {
                        form
                    } else {
                        key // fallback to key
                    }
                } else {
                    // No count provided for plural key, use "other" or first available
                    if let Some(form) = obj.get("other").and_then(|v| v.as_str()) {
                        form
                    } else if let Some(form) = obj.values().next().and_then(|v| v.as_str()) {
                        form
                    } else {
                        key
                    }
                }
            }
            _ => key,
        };

        // Substitute placeholders
        return substitute_placeholders(translation, args, count);
    }

    // Missing translation: the source language's key is its own translation, so a missing English
    // key is expected, not a gap; `en.json` still holds the plural records and is looked up above.
    if lang != "en" {
        warn_missing(lang, key);
    }
    substitute_placeholders(key, args, count)
}

/// Substitute {name} placeholders and {count} if provided.
fn substitute_placeholders(template: &str, args: &[(&str, String)], count: Option<i64>) -> String {
    let mut result = template.to_string();

    // Substitute named placeholders {name}
    for (name, value) in args {
        let placeholder = format!("{{{}}}", name);
        result = result.replace(&placeholder, value);
    }

    // Substitute {count} if provided
    if let Some(n) = count {
        result = result.replace("{count}", &n.to_string());
    }

    result
}

/// Determine plural category for a language and count.
/// Russian: one (1, 21, 31...), few (2-4, 22-24...), many (0, 5-20, 25-30...), other (fractions)
/// English: one (1), other (everything else)
pub fn plural_category(lang: &str, n: i64) -> &'static str {
    match lang {
        "ru" => {
            let n_abs = n.abs();
            let n_mod10 = n_abs % 10;
            let n_mod100 = n_abs % 100;

            if n_mod10 == 1 && n_mod100 != 11 {
                "one"
            } else if n_mod10 >= 2 && n_mod10 <= 4 && (n_mod100 < 10 || n_mod100 >= 20) {
                "few"
            } else {
                "many"
            }
        }
        "en" => {
            if n == 1 {
                "one"
            } else {
                "other"
            }
        }
        _ => "other",
    }
}

/// Lock for serializing language-switch tests. A test that panics while holding the lock does not
/// poison the rest of the suite: the lock guards no state of its own.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a missing translation was already reported for this language and key.
#[cfg(test)]
fn warned(lang: &str, key: &str) -> bool {
    WARNED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap()
        .contains(&format!("{lang}\u{0}{key}"))
}

/// Translate a key using the current language.
pub fn t(key: &str) -> String {
    translate(current(), key, &[], None)
}

/// Translate a key with named placeholder arguments.
pub fn t_with(key: &str, args: &[(&str, String)]) -> String {
    translate(current(), key, args, None)
}

/// Translate a plural key with count and optional named placeholders.
pub fn tn(key: &str, count: i64, args: &[(&str, String)]) -> String {
    let mut all_args = args.to_vec();
    all_args.push(("count", count.to_string()));
    translate(current(), key, &all_args, Some(count))
}

// ---------------------------------------------------------------------------
// Catalog gate (test-only): scans key literals out of the sources and checks
// them against the JSON catalogs.
//
// The scanning and the checks are separate pure helpers so that each can be
// unit-tested with synthetic sources and catalogs.
// ---------------------------------------------------------------------------

#[cfg(test)]
use std::collections::BTreeSet;
#[cfg(test)]
use std::path::{Path, PathBuf};

/// Real files inside `dir` and its real subdirectories whose extension is `ext`, sorted for
/// determinism. Symlinks are not followed. A missing or unreadable directory is a broken test
/// setup: fail loudly.
#[cfg(test)]
fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    fn collect(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let entries = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
        for entry in entries {
            let entry = entry.unwrap_or_else(|e| panic!("read {}: {e}", dir.display()));
            let path = entry.path();
            let kind = entry
                .file_type()
                .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
            if kind.is_dir() {
                collect(&path, ext, out);
            } else if kind.is_file() && path.extension().is_some_and(|e| e == ext) {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    collect(dir, ext, &mut paths);
    paths.sort();
    paths
}

/// Blank out `//` line comments and `/* ... */` block comments (Rust allows
/// nesting), leaving string literals untouched.
#[cfg(test)]
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let ch = src[i..].chars().next().unwrap();
        if ch == '"' {
            match parse_string_literal(src, i) {
                Some((_, end)) => {
                    out.push_str(&src[i..end]);
                    i = end;
                }
                None => {
                    out.push_str(&src[i..]);
                    break;
                }
            }
            continue;
        }
        if src[i..].starts_with("//") {
            while i < src.len() {
                let c = src[i..].chars().next().unwrap();
                if c == '\n' {
                    break;
                }
                out.push(' ');
                i += c.len_utf8();
            }
            continue;
        }
        if ch == '\'' {
            // A char literal may contain a quote (`b'"'`); copy it verbatim so it
            // never opens a string literal.
            let len = char_literal_len(src, i);
            out.push_str(&src[i..i + len]);
            i += len;
            continue;
        }
        if src[i..].starts_with("/*") {
            let mut depth = 0usize;
            while i < src.len() {
                if src[i..].starts_with("/*") {
                    depth += 1;
                    out.push_str("  ");
                    i += 2;
                } else if src[i..].starts_with("*/") {
                    depth -= 1;
                    out.push_str("  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    let c = src[i..].chars().next().unwrap();
                    out.push(if c == '\n' { '\n' } else { ' ' });
                    i += c.len_utf8();
                }
            }
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Cut a source file at its `#[cfg(test)] mod tests` block, so test helpers and
/// the scanning tests themselves never feed keys back into the scan.
#[cfg(test)]
fn strip_test_modules(src: &str) -> &str {
    let mut offset = 0;
    let mut cfg_test_start: Option<usize> = None;
    for line in src.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "#[cfg(test)]" {
            cfg_test_start = Some(offset);
        } else if trimmed.starts_with("mod tests") {
            if let Some(start) = cfg_test_start {
                return &src[..start];
            }
        } else if !trimmed.is_empty() {
            cfg_test_start = None;
        }
        offset += line.len();
    }
    src
}

/// Parse the double-quoted literal that starts at `src.as_bytes()[quote] == b'"'`.
/// Returns the unescaped contents and the index just past the closing quote.
/// Handles the Rust and Slint escape sets plus `\u{...}`.
#[cfg(test)]
fn parse_string_literal(src: &str, quote: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    if bytes.get(quote) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = quote + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((out, i + 1)),
            b'\\' => {
                let escape = *bytes.get(i + 1)?;
                match escape {
                    b'n' => {
                        out.push('\n');
                        i += 2;
                    }
                    b'r' => {
                        out.push('\r');
                        i += 2;
                    }
                    b't' => {
                        out.push('\t');
                        i += 2;
                    }
                    b'0' => {
                        out.push('\0');
                        i += 2;
                    }
                    b'"' | b'\'' | b'\\' | b'{' | b'}' => {
                        out.push(escape as char);
                        i += 2;
                    }
                    b'u' => {
                        let open = i + 2;
                        if bytes.get(open) != Some(&b'{') {
                            out.push('u');
                            i += 2;
                            continue;
                        }
                        let close = src[open..].find('}').map(|rel| open + rel)?;
                        let hex = &src[open + 1..close];
                        if let Some(ch) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                            out.push(ch);
                        }
                        i = close + 1;
                    }
                    other => {
                        out.push(other as char);
                        i += 2;
                    }
                }
            }
            _ => {
                let ch = src[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

/// Index of the first non-whitespace byte at or after `i`.
#[cfg(test)]
fn skip_whitespace(bytes: &[u8], mut i: usize) -> usize {
    while let Some(byte) = bytes.get(i) {
        if byte.is_ascii_whitespace() {
            i += 1;
        } else {
            break;
        }
    }
    i
}

/// Byte length of the char literal that starts at `i` (`src[i] == '\''`), or 1
/// for a lifetime apostrophe. Keeps quotes inside `b'"'` from opening a string.
#[cfg(test)]
fn char_literal_len(src: &str, i: usize) -> usize {
    let bytes = src.as_bytes();
    if bytes.get(i) != Some(&b'\'') {
        return 0;
    }
    if bytes.get(i + 1) == Some(&b'\\') {
        // '\n', '\'', '\\', '\u{1F600}'.
        let mut j = i + 2;
        while j < bytes.len() && bytes[j] != b'\'' {
            j += 1;
        }
        if j < bytes.len() {
            j + 1 - i
        } else {
            1
        }
    } else if bytes.get(i + 2) == Some(&b'\'') {
        3
    } else {
        1
    }
}

/// True when a call token at `src[i..]` is a free function, not a method call
/// (`other.t(`) and not the tail of a longer identifier (`translate(`).
#[cfg(test)]
fn at_call_position(src: &str, i: usize) -> bool {
    match src[..i].trim_end().chars().next_back() {
        None => true,
        Some(ch) => !(ch.is_alphanumeric() || ch == '_' || ch == '.'),
    }
}

/// Every `@tr("...")` key in a Slint source, with `true` when the call passes
/// arguments after the string literal.
///
/// `@tr("context" => "message", args)` takes `"message"` as the key (Slint's context form);
/// a call whose argument is not a string literal (`@tr(count)`, a plural or computed form) is
/// skipped on purpose.
#[cfg(test)]
fn slint_keys_in_source(raw: &str) -> Vec<(String, bool)> {
    let src = strip_comments(raw);
    let bytes = src.as_bytes();
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if src[i..].starts_with("@tr(") && at_call_position(&src, i) {
            let arg = skip_whitespace(bytes, i + "@tr(".len());
            if let Some((first, end)) = parse_string_literal(&src, arg) {
                let after_first = skip_whitespace(bytes, end);
                let (key, positional, resume) = if src[after_first..].starts_with("=>") {
                    let msg_start = skip_whitespace(bytes, after_first + 2);
                    match parse_string_literal(&src, msg_start) {
                        Some((message, msg_end)) => {
                            let after = skip_whitespace(bytes, msg_end);
                            (Some(message), bytes.get(after) == Some(&b','), msg_end)
                        }
                        None => (None, false, msg_start),
                    }
                } else {
                    (Some(first), bytes.get(after_first) == Some(&b','), end)
                };
                if let Some(key) = key {
                    keys.push((key, positional));
                }
                i = resume;
                continue;
            }
            i = arg;
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        if ch == '"' {
            match parse_string_literal(&src, i) {
                Some((_, end)) => {
                    i = end;
                    continue;
                }
                None => break,
            }
        }
        i += ch.len_utf8();
    }
    keys
}

/// Every `@tr("...")` key in the `*.slint` files of `dir`.
#[cfg(test)]
fn scan_slint_keys(dir: &Path) -> Vec<(String, bool)> {
    let mut keys = Vec::new();
    for path in files_with_ext(dir, "slint") {
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        keys.extend(slint_keys_in_source(&raw));
    }
    keys.sort();
    keys
}

/// A call found by the scanner: which helper it is, its literal key, and the names passed in
/// its `&[("name", value), …]` argument list.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct RustCall {
    key: String,
    kind: CallKind,
    args: BTreeSet<String>,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallKind {
    Plain,
    WithArgs,
    Plural,
}

/// Scanning a call's arguments, starting just after its key literal, to the closing `)`.
/// Collects the first string of every tuple literal `("name", …)` that starts a slice element
/// (after `[` or `,`), which is how `t_with`/`tn` name their placeholders. Returns the names
/// and the index just past the closing `)`.
#[cfg(test)]
fn parse_call_args(src: &str, from: usize) -> (BTreeSet<String>, usize) {
    let bytes = src.as_bytes();
    let mut args = BTreeSet::new();
    let mut depth = 0usize;
    let mut i = from;
    while i < bytes.len() {
        let ch = src[i..].chars().next().unwrap();
        match ch {
            '"' => {
                let Some((name, end)) = parse_string_literal(src, i) else { break };
                let after_lit = skip_whitespace(bytes, end);
                if bytes.get(after_lit) == Some(&b',') {
                    let prefix = src[..i].trim_end();
                    if let Some(before_paren) = prefix.strip_suffix('(') {
                        if matches!(before_paren.trim_end().chars().next_back(), Some('[') | Some(',')) {
                            args.insert(name);
                        }
                    }
                }
                i = end;
            }
            '\'' => i += char_literal_len(src, i),
            '(' | '[' | '{' => {
                depth += 1;
                i += 1;
            }
            ')' | ']' | '}' => {
                if depth == 0 && ch == ')' {
                    return (args, i + 1);
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            _ => i += ch.len_utf8(),
        }
    }
    (args, i)
}

/// Collect the literal keys and argument names of every `needle("...")` call in `src`.
#[cfg(test)]
fn collect_calls(src: &str, needle: &str, kind: CallKind, out: &mut Vec<RustCall>) {
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if src[i..].starts_with(needle) && at_call_position(src, i) {
            let arg = skip_whitespace(bytes, i + needle.len());
            if let Some((key, end)) = parse_string_literal(src, arg) {
                let (args, close) = parse_call_args(src, end);
                out.push(RustCall { key, kind, args });
                i = close;
                continue;
            }
        }
        let ch = src[i..].chars().next().unwrap();
        if ch == '"' {
            match parse_string_literal(src, i) {
                Some((_, end)) => {
                    i = end;
                    continue;
                }
                None => break,
            }
        }
        if ch == '\'' {
            i += char_literal_len(src, i);
            continue;
        }
        i += ch.len_utf8();
    }
}

/// Literal keys and arguments of `t`/`t_with` calls and of `tn` calls in a Rust source, with
/// comments and the `#[cfg(test)] mod tests` block removed.
#[cfg(test)]
fn rust_calls_in_source(raw: &str) -> (Vec<RustCall>, Vec<RustCall>) {
    let without_comments = strip_comments(raw);
    let src = strip_test_modules(&without_comments);
    let mut plain = Vec::new();
    let mut plural = Vec::new();
    collect_calls(src, "t_with(", CallKind::WithArgs, &mut plain);
    collect_calls(src, "t(", CallKind::Plain, &mut plain);
    collect_calls(src, "tn(", CallKind::Plural, &mut plural);
    plain.sort_by(|a, b| a.key.cmp(&b.key));
    plural.sort_by(|a, b| a.key.cmp(&b.key));
    (plain, plural)
}

/// Literal keys and arguments of `t`/`t_with` calls and of `tn` calls found in `dir`'s `*.rs`
/// files.
#[cfg(test)]
fn scan_rust_calls(dir: &Path) -> (Vec<RustCall>, Vec<RustCall>) {
    let mut plain = Vec::new();
    let mut plural = Vec::new();
    for path in files_with_ext(dir, "rs") {
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let (mut file_plain, mut file_plural) = rust_calls_in_source(&raw);
        plain.append(&mut file_plain);
        plural.append(&mut file_plural);
    }
    plain.sort_by(|a, b| a.key.cmp(&b.key));
    plural.sort_by(|a, b| a.key.cmp(&b.key));
    (plain, plural)
}

/// All `{ident}` placeholders in `s`; `{}` and `{0}` are skipped (positional).
#[cfg(test)]
fn placeholders(s: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let Some(close) = s[i + 1..].find('}').map(|rel| i + 1 + rel) else {
            break;
        };
        let name = &s[i + 1..close];
        let mut chars = name.chars();
        let valid = match chars.next() {
            Some(first) if first.is_alphabetic() || first == '_' => {
                chars.all(|c| c.is_alphanumeric() || c == '_')
            }
            _ => false,
        };
        if valid {
            found.insert(name.to_string());
        }
        i = close + 1;
    }
    found
}

/// Named placeholders, including `{count}`: `tn` substitutes the number into
/// that slot, so a form that leaves `{count}` out silently drops the count.
#[cfg(test)]
fn named_placeholders(s: &str) -> BTreeSet<String> {
    placeholders(s)
}

/// Positional placeholders of `s`: `{}` is numbered in order, `{N}` keeps `N`.
#[cfg(test)]
fn positional_placeholders(s: &str) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut next_implicit = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let Some(close) = s[i + 1..].find('}').map(|rel| i + 1 + rel) else {
            break;
        };
        let inner = &s[i + 1..close];
        if inner.is_empty() {
            found.insert(next_implicit);
            next_implicit += 1;
        } else if inner.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(index) = inner.parse::<usize>() {
                found.insert(index);
                next_implicit = next_implicit.max(index + 1);
            }
        }
        i = close + 1;
    }
    found
}

/// Every string leaf of a catalog entry (a static string, or all plural forms).
#[cfg(test)]
fn translation_strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text.as_str()],
        Value::Object(forms) => {
            let mut keys: Vec<&String> = forms.keys().collect();
            keys.sort();
            keys.into_iter()
                .filter_map(|key| forms.get(key).and_then(Value::as_str))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// True when `s` contains a Private Use Area code point (U+E000..=U+F8FF).
#[cfg(test)]
fn contains_pua(s: &str) -> bool {
    s.chars().any(|c| ('\u{E000}'..='\u{F8FF}').contains(&c))
}

/// The plural forms a language must carry in every plural record. A language with another plural
/// rule extends this table and `plural_category` together.
#[cfg(test)]
fn required_plural_forms(lang: &str) -> &'static [&'static str] {
    match lang {
        "en" => &["one", "other"],
        "ru" => &["one", "few", "many", "other"],
        _ => &["other"],
    }
}

/// Problems with one `@tr` key: it must be a non-empty static string in every non-English
/// catalog, and positional placeholders must survive when the call has arguments (Slint allows
/// reordering, so the set matters, not the order).
#[cfg(test)]
fn check_slint_key(
    key: &str,
    positional: bool,
    catalogs: &[(&str, &HashMap<String, Value>)],
) -> Vec<String> {
    let mut problems = Vec::new();
    if key.is_empty() {
        problems.push("empty @tr key in ui/*.slint".to_string());
    }
    for (lang, catalog) in catalogs {
        if *lang == "en" {
            continue;
        }
        match catalog.get(key) {
            Some(Value::String(text)) if !text.is_empty() => {
                if positional && positional_placeholders(key) != positional_placeholders(text) {
                    problems.push(format!(
                        "@tr key {key:?}: positional placeholders {:?} do not match {lang}.json {:?}",
                        positional_placeholders(key),
                        positional_placeholders(text)
                    ));
                }
            }
            Some(Value::String(_)) => {
                problems.push(format!("@tr key {key:?} has an empty {lang}.json value"));
            }
            Some(Value::Object(_)) => {
                problems.push(format!("@tr key {key:?} must be a static string in {lang}.json"));
            }
            _ => problems.push(format!("@tr key {key:?} is missing from {lang}.json")),
        }
    }
    problems
}

/// Problems with one `t`/`t_with` key: a non-empty static string with the same named
/// placeholders as the key, in every non-English catalog.
#[cfg(test)]
fn check_plain_key(
    key: &str,
    catalogs: &[(&str, &HashMap<String, Value>)],
) -> Vec<String> {
    let mut problems = Vec::new();
    for (lang, catalog) in catalogs {
        if *lang == "en" {
            continue;
        }
        match catalog.get(key) {
            Some(Value::String(text)) if !text.is_empty() => {
                if named_placeholders(key) != named_placeholders(text) {
                    problems.push(format!(
                        "t/t_with key {key:?}: placeholders {:?} do not match {lang}.json {:?}",
                        named_placeholders(key),
                        named_placeholders(text)
                    ));
                }
            }
            Some(Value::String(_)) => {
                problems.push(format!("t/t_with key {key:?} has an empty {lang}.json value"));
            }
            Some(_) => {
                problems.push(format!("t/t_with key {key:?} must be a static string in {lang}.json"));
            }
            None => problems.push(format!("t/t_with key {key:?} is missing from {lang}.json")),
        }
    }
    problems
}

/// Problems with one Rust call site: every placeholder of its key must be passed in (or be
/// `{count}`, which `tn` adds itself), and a plain `t` passes no arguments at all.
#[cfg(test)]
fn check_call_arguments(call: &RustCall) -> Vec<String> {
    let needed = named_placeholders(&call.key);
    let mut allowed = call.args.clone();
    if call.kind == CallKind::Plural {
        allowed.insert("count".to_string());
    }
    let missing: Vec<&String> = needed.iter().filter(|name| !allowed.contains(*name)).collect();
    if missing.is_empty() {
        return Vec::new();
    }
    let call_name = match call.kind {
        CallKind::Plain => "t",
        CallKind::WithArgs => "t_with",
        CallKind::Plural => "tn",
    };
    vec![format!(
        "{call_name} key {:?} needs placeholders {:?} that the call does not pass (has {:?})",
        call.key, missing, allowed
    )]
}

/// Problems with one `tn` key: every catalog, `en.json` included, needs the language's required
/// plural forms, and every form must keep the key's named placeholders.
#[cfg(test)]
fn check_plural_key(
    key: &str,
    catalogs: &[(&str, &HashMap<String, Value>)],
) -> Vec<String> {
    let mut problems = Vec::new();
    for (lang, catalog) in catalogs {
        let forms = required_plural_forms(lang);
        match catalog.get(key) {
            Some(Value::Object(record)) => {
                for form in forms {
                    match record.get(*form).and_then(Value::as_str) {
                        Some(text) if !text.is_empty() => {
                            if named_placeholders(key) != named_placeholders(text) {
                                problems.push(format!(
                                    "tn key {key:?} form {form:?} ({lang}.json): placeholders {:?} do not match {:?}",
                                    named_placeholders(text),
                                    named_placeholders(key)
                                ));
                            }
                        }
                        _ => problems.push(format!(
                            "tn key {key:?} is missing the {form:?} form in {lang}.json"
                        )),
                    }
                }
            }
            Some(_) => problems.push(format!(
                "tn key {key:?} must be a plural object in {lang}.json"
            )),
            None => problems.push(format!("tn key {key:?} is missing from {lang}.json")),
        }
    }
    problems
}

/// Every non-empty code in `languages` must resolve to a non-empty catalog.
#[cfg(test)]
fn missing_catalog_problems(
    languages: &[(&str, &str)],
    catalogs: &[(&str, &HashMap<String, Value>)],
) -> Vec<String> {
    let mut problems = Vec::new();
    for (code, name) in languages {
        if code.is_empty() {
            continue;
        }
        match catalogs.iter().find(|(candidate, _)| candidate == code) {
            Some((_, entries)) if !entries.is_empty() => {}
            Some(_) => problems.push(format!(
                "language code '{code}' ({name}) resolves to an empty catalog"
            )),
            None => problems.push(format!("language code '{code}' ({name}) has no catalog")),
        }
    }
    problems
}

/// Private-use glyphs in any key or value of a catalog.
#[cfg(test)]
fn pua_problems(catalog: &HashMap<String, Value>, lang: &str) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, value) in catalog {
        if contains_pua(key) {
            problems.push(format!("PUA glyph in the {lang}.json key {key:?}"));
        }
        for text in translation_strings(value) {
            if contains_pua(text) {
                problems.push(format!("PUA glyph in the {lang}.json value of key {key:?}"));
            }
        }
    }
    problems
}

/// `en.json` is the source language's plural records only: every entry is a plural object with
/// the English forms, non-empty, and each form carries the same placeholders as its key.
#[cfg(test)]
fn en_plural_policy_problems(en: &HashMap<String, Value>) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, value) in en {
        let Value::Object(record) = value else {
            problems.push(format!("en.json key {key:?} must be a plural object"));
            continue;
        };
        for form in required_plural_forms("en") {
            match record.get(*form).and_then(Value::as_str) {
                Some(text) if !text.is_empty() => {
                    if named_placeholders(key) != named_placeholders(text) {
                        problems.push(format!(
                            "en.json key {key:?} form {form:?}: placeholders {:?} do not match {:?}",
                            named_placeholders(text),
                            named_placeholders(key)
                        ));
                    }
                }
                _ => problems.push(format!(
                    "en.json key {key:?} is missing the {form:?} form"
                )),
            }
        }
    }
    problems
}

/// Every plural key of `en.json` must exist in every non-English catalog.
#[cfg(test)]
fn en_subset_problems(catalogs: &[(&str, &HashMap<String, Value>)]) -> Vec<String> {
    let mut problems = Vec::new();
    let Some((_, en)) = catalogs.iter().find(|(lang, _)| *lang == "en") else {
        return vec!["no en.json catalog".to_string()];
    };
    for (lang, catalog) in catalogs {
        if *lang == "en" {
            continue;
        }
        for key in en.keys() {
            if !catalog.contains_key(key) {
                problems.push(format!("en.json key {key:?} is missing from {lang}.json"));
            }
        }
    }
    problems
}

/// Catalog-level checks over a language table and its catalogs: presence, PUA glyphs, the
/// `en.json` policy and the en-to-every-language key subset.
#[cfg(test)]
fn catalog_problems(
    languages: &[(&str, &str)],
    catalogs: &[(&str, &HashMap<String, Value>)],
) -> Vec<String> {
    let mut problems = missing_catalog_problems(languages, catalogs);
    for (lang, catalog) in catalogs {
        problems.extend(pua_problems(catalog, lang));
        if *lang == "en" {
            problems.extend(en_plural_policy_problems(catalog));
        }
    }
    problems.extend(en_subset_problems(catalogs));
    problems
}

/// Key-level checks over scanned call sites against every catalog.
#[cfg(test)]
fn key_problems(
    slint_keys: &[(String, bool)],
    plain_calls: &[RustCall],
    plural_calls: &[RustCall],
    catalogs: &[(&str, &HashMap<String, Value>)],
) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, positional) in slint_keys {
        problems.extend(check_slint_key(key, *positional, catalogs));
    }
    for call in plain_calls {
        problems.extend(check_call_arguments(call));
        problems.extend(check_plain_key(&call.key, catalogs));
    }
    for call in plural_calls {
        problems.extend(check_call_arguments(call));
        problems.extend(check_plural_key(&call.key, catalogs));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_regions_and_unknown_locales() {
        assert_eq!(resolve_locale("ru_RU.UTF-8"), "ru");
        assert_eq!(resolve_locale("ru-RU"), "ru");
        assert_eq!(resolve_locale("ru@euro"), "ru");
        assert_eq!(resolve_locale("en_US"), "en");
        assert_eq!(resolve_locale("de_DE"), "en");
        assert_eq!(resolve_locale("C"), "en");
        assert_eq!(resolve("ru"), "ru");
        assert_eq!(resolve("en"), "en");
        assert_eq!(resolve("de"), "en");
    }

    #[test]
    fn nested_slint_files_are_scanned() {
        let root = std::env::temp_dir().join(format!("cd-i18n-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let nested = root.join("ui").join("components");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            nested.join("nested.slint"),
            "export component Nested { Text { text: @tr(\"Nested key\"); } }\n",
        )
        .unwrap();

        let files = files_with_ext(&root.join("ui"), "slint");
        let keys = scan_slint_keys(&root.join("ui"));
        let _ = std::fs::remove_dir_all(&root);

        let want = Path::new("components").join("nested.slint");
        assert!(files.iter().any(|p| p.ends_with(&want)), "files: {files:?}");
        assert!(
            keys.iter().any(|(key, _)| key == "Nested key"),
            "nested @tr key was not scanned: {keys:?}"
        );
    }

    #[test]
    fn translates_and_falls_back_with_placeholders() {
        let _lock = test_lock();
        apply("ru");
        assert_eq!(translate("ru", "All downloads", &[], None), "Все скачивания");
        assert_eq!(
            translate("ru", "missing {name}", &[("name", "x".into())], None),
            "missing x"
        );
        apply("en");
        assert_eq!(translate("en", "All downloads", &[], None), "All downloads");
    }

    /// English is the source language: a key missing from `en.json` is looked up as its own
    /// translation without a warning, while the plural records `en.json` does hold are still used.
    #[test]
    fn english_fallback_is_silent_and_plural_records_still_apply() {
        let _lock = test_lock();
        apply("en");
        assert_eq!(
            translate("en", "missing {name}", &[("name", "x".into())], None),
            "missing x"
        );
        assert!(
            !warned("en", "missing {name}"),
            "a missing English key is the source text, not a gap"
        );
        // English plural records keep their agreement.
        assert_eq!(translate("en", "{count} files", &[], Some(1)), "1 file");
        assert_eq!(translate("en", "{count} files", &[], Some(2)), "2 files");
        // A gap in a translated language is reported once.
        assert_eq!(
            translate("ru", "missing {name}", &[("name", "x".into())], None),
            "missing x"
        );
        assert!(warned("ru", "missing {name}"));
    }

    /// Every English plural record is what the runtime renders: the catalog is the source of
    /// English output, so a `tn` call in English is byte-identical to its `one`/`other` form.
    #[test]
    fn english_plural_output_matches_the_en_catalog() {
        let _lock = test_lock();
        apply("en");
        let mut checked = 0;
        for (key, value) in en_catalog() {
            let Value::Object(forms) = value else {
                panic!("en.json key {key:?} is not a plural object");
            };
            let one = forms["one"].as_str().expect("one form");
            let other = forms["other"].as_str().expect("other form");
            assert_eq!(
                translate("en", key, &[], Some(1)),
                substitute_placeholders(one, &[], Some(1)),
                "one form of {key:?}"
            );
            assert_eq!(
                translate("en", key, &[], Some(2)),
                substitute_placeholders(other, &[], Some(2)),
                "other form of {key:?}"
            );
            checked += 1;
        }
        assert!(checked > 0, "en.json has no plural records");
    }

    #[test]
    fn russian_and_english_plural_rules() {
        for (n, form) in [
            (1, "one"),
            (2, "few"),
            (5, "many"),
            (11, "many"),
            (21, "one"),
            (101, "one"),
            (111, "many"),
        ] {
            assert_eq!(plural_category("ru", n), form);
        }
        assert_eq!(plural_category("en", 1), "one");
        assert_eq!(plural_category("en", 2), "other");
    }

    #[test]
    fn catalogs_exist_for_all_languages() {
        for (code, _) in LANGUAGES {
            if !code.is_empty() {
                assert!(catalog_for(code).len() > 0);
            }
        }
    }

    #[test]
    fn en_is_subset_of_ru() {
        for key in en_catalog().keys() {
            assert!(ru_catalog().contains_key(key), "en key missing from ru: {key}");
        }
    }

    #[test]
    fn no_pua_in_catalogs() {
        fn check_value(v: &Value) -> bool {
            match v {
                Value::String(s) => s.chars().any(|c| (c as u32) >= 0xE000 && (c as u32) <= 0xF8FF),
                Value::Object(obj) => obj.values().any(check_value),
                _ => false,
            }
        }
        for (key, val) in en_catalog() {
            assert!(!check_value(val), "PUA in en.json value for key: {key}");
        }
        for (key, val) in ru_catalog() {
            assert!(!check_value(val), "PUA in ru.json value for key: {key}");
        }
    }

    #[test]
    fn ru_plural_forms_complete() {
        for (key, val) in ru_catalog() {
            if let Value::Object(plurals) = val {
                for form in ["one", "few", "many", "other"] {
                    assert!(plurals.get(form).is_some(), "ru key {key} missing form {form}");
                }
            }
        }
    }

    #[test]
    fn en_plural_forms_complete() {
        for (key, val) in en_catalog() {
            if let Value::Object(plurals) = val {
                assert!(plurals.get("one").is_some(), "en key {key} missing form 'one'");
                assert!(plurals.get("other").is_some(), "en key {key} missing form 'other'");
            }
        }
    }

    #[test]
    fn slint_and_rust_keys_exist_with_valid_shapes_and_placeholders() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ui_dir = root.join("ui");
        let src_dir = root.join("src");
        let catalog_map = catalogs();
        let catalog_list: Vec<(&str, &HashMap<String, Value>)> =
            catalog_map.iter().map(|(code, entries)| (*code, entries)).collect();
        let en = en_catalog();
        let ru = ru_catalog();

        // The gate must fail loudly rather than pass because it scanned nothing.
        assert!(!en.is_empty(), "en.json catalog is empty");
        assert!(!ru.is_empty(), "ru.json catalog is empty");
        assert!(
            !files_with_ext(&ui_dir, "slint").is_empty(),
            "no *.slint files found in {}",
            ui_dir.display()
        );
        assert!(
            !files_with_ext(&src_dir, "rs").is_empty(),
            "no *.rs files found in {}",
            src_dir.display()
        );

        let mut problems = catalog_problems(LANGUAGES, &catalog_list);

        let slint_keys = scan_slint_keys(&ui_dir);
        assert!(
            !slint_keys.is_empty(),
            "no @tr keys found in {}",
            ui_dir.display()
        );
        let (plain_calls, plural_calls) = scan_rust_calls(&src_dir);
        // Rust call sites exist from the settings page on: an empty scan means the scanner broke.
        assert!(
            !plain_calls.is_empty(),
            "no t(...) keys found in {}",
            src_dir.display()
        );
        assert!(
            !plural_calls.is_empty(),
            "no tn(...) keys found in {}",
            src_dir.display()
        );
        problems.extend(key_problems(&slint_keys, &plain_calls, &plural_calls, &catalog_list));

        // Every language in the table has its catalog file on disk, matching the generated map.
        for (code, name) in LANGUAGES {
            if code.is_empty() {
                continue;
            }
            let path = root.join("translations").join(format!("{code}.json"));
            if !path.is_file() {
                problems.push(format!(
                    "LANGUAGES code '{code}' ({name}) has no catalog at {}",
                    path.display()
                ));
            }
            if !catalog_map.contains_key(code) {
                problems.push(format!(
                    "LANGUAGES code '{code}' ({name}) was not generated into the catalog map"
                ));
            }
        }
        assert!(problems.is_empty(), "i18n catalog problems:\n{}", problems.join("\n"));
    }

    /// The real `en.json` follows its policy: plural records only, both forms non-empty, the same
    /// placeholders as the key.
    #[test]
    fn en_catalog_follows_the_plural_only_policy() {
        let en = en_catalog();
        let problems = en_plural_policy_problems(en);
        assert!(problems.is_empty(), "en.json problems:\n{}", problems.join("\n"));
        for value in en.values() {
            assert!(value.is_object(), "en.json holds a non-plural value: {value}");
        }
    }

    /// A third language is checked by the same rules as `ru`: one valid `de` catalog passes, and
    /// each kind of damage is caught — a missing key, a placeholder mismatch, a missing plural
    /// form, a private-use glyph, an `en.json` key absent from `de`, and a broken `en.json`.
    #[test]
    fn validator_rules_generalize_to_a_third_language() {
        let languages = [("", "System default"), ("en", "English"), ("de", "Deutsch")];
        let slint = vec![
            ("Hello".to_string(), false),
            ("Hi {}".to_string(), true),
            ("{} of {}".to_string(), true),
        ];
        let plain = vec![
            RustCall { key: "Saved".into(), kind: CallKind::Plain, args: BTreeSet::new() },
            RustCall {
                key: "Failed: {e}".into(),
                kind: CallKind::WithArgs,
                args: BTreeSet::from(["e".to_string()]),
            },
        ];
        let plural = vec![
            RustCall {
                key: "{count} files".into(),
                kind: CallKind::Plural,
                args: BTreeSet::new(),
            },
            RustCall {
                key: "{n} of {count} files".into(),
                kind: CallKind::Plural,
                args: BTreeSet::from(["n".to_string()]),
            },
        ];
        let en = catalog(json!({
            "{count} files": { "one": "{count} file", "other": "{count} files" },
            "{n} of {count} files": {
                "one": "{n} of {count} files",
                "other": "{n} of {count} files"
            }
        }));
        let de_good = catalog(json!({
            "Hello": "Hallo",
            "Hi {}": "Hallo {}",
            "{} of {}": "{} von {}",
            "Saved": "Gespeichert",
            "Failed: {e}": "Fehler: {e}",
            "{count} files": { "other": "{count} Dateien" },
            "{n} of {count} files": { "other": "{n} von {count} Dateien" }
        }));

        let check = |en: &HashMap<String, Value>, de: &HashMap<String, Value>| {
            let catalogs = [("en", en), ("de", de)];
            let mut problems = catalog_problems(&languages, &catalogs);
            problems.extend(key_problems(&slint, &plain, &plural, &catalogs));
            problems
        };

        let problems = check(&en, &de_good);
        assert!(problems.is_empty(), "valid de catalog: {problems:?}");

        // A missing static key.
        let mut missing_key = de_good.clone();
        missing_key.remove("Saved");
        assert!(
            check(&en, &missing_key)
                .iter()
                .any(|p| p.contains("Saved") && p.contains("de.json")),
            "missing key must be caught"
        );

        // A missing `@tr` key and a missing plural record.
        let mut missing_slint = de_good.clone();
        missing_slint.remove("Hello");
        assert!(check(&en, &missing_slint).iter().any(|p| p.contains("Hello")));
        let mut missing_plural = de_good.clone();
        missing_plural.remove("{count} files");
        assert!(
            check(&en, &missing_plural)
                .iter()
                .any(|p| p.contains("{count} files") && p.contains("de.json"))
        );

        // A placeholder mismatch in a static string and in a positional `@tr` value.
        let mut wrong_placeholder = de_good.clone();
        wrong_placeholder.insert("Failed: {e}".into(), "Fehler: {cause}".into());
        assert!(
            check(&en, &wrong_placeholder)
                .iter()
                .any(|p| p.contains("Failed: {e}") && p.contains("placeholders"))
        );
        let mut wrong_positional = de_good.clone();
        wrong_positional.insert("{} of {}".into(), "{1} von {2}".into());
        assert!(
            check(&en, &wrong_positional)
                .iter()
                .any(|p| p.contains("{} of {}") && p.contains("positional"))
        );

        // A missing plural form: `de` must carry `other`.
        let mut wrong_plural = de_good.clone();
        wrong_plural.insert(
            "{count} files".into(),
            json!({ "one": "{count} Datei" }),
        );
        assert!(
            check(&en, &wrong_plural)
                .iter()
                .any(|p| p.contains("{count} files") && p.contains("other")),
            "a missing required plural form must be caught"
        );

        // A private-use glyph in a value and in a key.
        let mut pua = de_good.clone();
        pua.insert("Saved".into(), "Gespeichert \u{E000}".into());
        assert!(
            check(&en, &pua)
                .iter()
                .any(|p| p.contains("PUA") && p.contains("de.json")),
            "PUA glyph must be caught"
        );

        // A key in `en.json` that `de.json` does not have.
        let mut en_extra = en.clone();
        en_extra.insert(
            "{count} extra".into(),
            json!({ "one": "{count} extra", "other": "{count} extras" }),
        );
        assert!(
            check(&en_extra, &de_good)
                .iter()
                .any(|p| p.contains("{count} extra") && p.contains("de.json")),
            "an en.json key missing from de.json must be caught"
        );

        // A broken `en.json`: a static string and a plural record missing its `one` form.
        let mut en_static = en.clone();
        en_static.insert("Static".into(), json!("Static"));
        assert!(
            check(&en_static, &de_good)
                .iter()
                .any(|p| p.contains("en.json") && p.contains("plural object")),
            "a static en.json value must be caught"
        );
        let mut en_missing_form = en.clone();
        en_missing_form.insert(
            "{count} files".into(),
            json!({ "other": "{count} files" }),
        );
        assert!(
            check(&en_missing_form, &de_good)
                .iter()
                .any(|p| p.contains("en.json") && p.contains("one")),
            "an en.json record missing `one` must be caught"
        );
    }

    // ----- helper unit tests -------------------------------------------------
    // These prove the gate above is not vacuous: each check catches the class of
    // damage it exists for.

    fn catalog(value: serde_json::Value) -> HashMap<String, Value> {
        serde_json::from_value(value).expect("catalog fixture")
    }

    #[test]
    fn scanner_reads_slint_keys_and_ignores_comments_and_strings() {
        let src = r#"
            // @tr("line comment")
            /* @tr("block comment") */
            Text { text: @tr("Hello"); }
            Text { text: @tr("Hi {}", name); }
            Text { text: @tr("Line\nbreak"); }
            Text { text: @tr("ctx" => "Contextual"); }
            Text { text: @tr("ctx" => "With {}", x); }
            property <bool> b: @tr(count);
            property <string> s: "literal with @tr(\"inside\")";
        "#;
        assert_eq!(
            slint_keys_in_source(src),
            vec![
                ("Hello".to_string(), false),
                ("Hi {}".to_string(), true),
                ("Line\nbreak".to_string(), false),
                ("Contextual".to_string(), false),
                ("With {}".to_string(), true),
            ]
        );
    }

    #[test]
    fn scanner_reads_rust_keys_and_ignores_comments_strings_and_test_modules() {
        let src = r#"
            pub fn t(key: &str) -> String { key.to_string() }
            // t("line comment")
            /* t("block comment") */
            fn wire() {
                let a = t("Hello");
                let b = t_with("Hello {name}", &[("name", "x".into())]);
                let c = tn("{count} files", 2, &[]);
                let d = other.t("method call");
                let e = "t(\"inside a string\")";
                let f = t_with("Saved {n}", &[("n", "1".into()), ("size", "2".into())]);
                let g = t_with("Err {e}", &[("e", format!("{e:#}"))]);
            }
            #[cfg(test)]
            mod tests {
                #[test]
                fn helper() { let _ = t("test only"); }
            }
        "#;
        let (plain, plural) = rust_calls_in_source(src);
        assert_eq!(
            plain,
            vec![
                RustCall { key: "Err {e}".into(), kind: CallKind::WithArgs, args: BTreeSet::from(["e".to_string()]) },
                RustCall { key: "Hello".into(), kind: CallKind::Plain, args: BTreeSet::new() },
                RustCall {
                    key: "Hello {name}".into(),
                    kind: CallKind::WithArgs,
                    args: BTreeSet::from(["name".to_string()])
                },
                RustCall {
                    key: "Saved {n}".into(),
                    kind: CallKind::WithArgs,
                    args: BTreeSet::from(["n".to_string(), "size".to_string()])
                },
            ]
        );
        assert_eq!(
            plural,
            vec![RustCall {
                key: "{count} files".into(),
                kind: CallKind::Plural,
                args: BTreeSet::new()
            }]
        );
    }

    /// The call-site check compares the placeholders of a key with the names the call passes:
    /// `t` passes none, `t_with` passes the named pairs, `tn` adds `count` itself.
    #[test]
    fn call_arguments_must_supply_the_key_placeholders() {
        let call = |key: &str, kind: CallKind, args: &[&str]| RustCall {
            key: key.to_string(),
            kind,
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        assert!(check_call_arguments(&call("Hello", CallKind::Plain, &[])).is_empty());
        assert!(!check_call_arguments(&call("Hello {name}", CallKind::Plain, &[])).is_empty());
        assert!(check_call_arguments(&call("Hello {name}", CallKind::WithArgs, &["name"])).is_empty());
        assert!(
            !check_call_arguments(&call("Hello {name}", CallKind::WithArgs, &["other"])).is_empty(),
            "a typo in the placeholder name must be caught"
        );
        assert!(check_call_arguments(&call("{count} files", CallKind::Plural, &[])).is_empty());
        assert!(
            check_call_arguments(&call("{n} of {count} files", CallKind::Plural, &["n"])).is_empty()
        );
        assert!(
            !check_call_arguments(&call("{n} of {count} files", CallKind::Plural, &[])).is_empty(),
            "a named placeholder left out of a tn call must be caught"
        );
    }

    #[test]
    fn validator_flags_missing_ru_keys() {
        let ru = catalog(json!({ "Hello": "Привет" }));
        let catalogs = [("ru", &ru)];
        assert!(check_plain_key("Hello", &catalogs).is_empty());
        assert!(
            check_plain_key("Missing", &catalogs)
                .iter()
                .any(|p| p.contains("missing from ru.json"))
        );
        assert!(
            check_slint_key("Missing too", false, &catalogs)
                .iter()
                .any(|p| p.contains("missing from ru.json"))
        );
    }

    #[test]
    fn validator_flags_placeholder_mismatches() {
        let ru = catalog(json!({
            "Hello {name}": "Привет {other}",
            "{} of {}": "{} из {}",
            "Hi {}": "Привет {}, {}",
        }));
        let catalogs = [("ru", &ru)];
        assert!(
            check_plain_key("Hello {name}", &catalogs)
                .iter()
                .any(|p| p.contains("placeholders"))
        );
        assert!(
            check_slint_key("Hi {}", true, &catalogs)
                .iter()
                .any(|p| p.contains("placeholders"))
        );
        // Reordered positional arguments are fine.
        assert!(check_slint_key("{} of {}", true, &catalogs).is_empty());
        // Without arguments the @tr call never substitutes placeholders.
        assert!(check_slint_key("Hi {}", false, &catalogs).is_empty());
    }

    #[test]
    fn validator_flags_missing_plural_forms() {
        let en = catalog(json!({
            "{count} files": { "one": "{count} file", "other": "{count} files" }
        }));
        let ru = catalog(json!({
            "{count} files": { "one": "{count} файл", "other": "{count} файла" }
        }));
        let catalogs = [("en", &en), ("ru", &ru)];
        let problems = check_plural_key("{count} files", &catalogs);
        assert!(
            problems.iter().any(|p| p.contains("few") && p.contains("ru.json")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("many") && p.contains("ru.json")),
            "{problems:?}"
        );
        assert!(!problems.iter().any(|p| p.contains("en.json")), "{problems:?}");
    }

    #[test]
    fn validator_flags_placeholders_dropped_from_a_plural_form() {
        let en = catalog(json!({
            "{count} files of {total}": {
                "one": "{count} file of {total}",
                "other": "{count} files of {total}"
            }
        }));
        let ru = catalog(json!({
            "{count} files of {total}": {
                "one": "{count} файл",
                "few": "{count} файла из {total}",
                "many": "{count} файлов из {total}",
                "other": "{count} файла из {total}"
            }
        }));
        let catalogs = [("en", &en), ("ru", &ru)];
        let problems = check_plural_key("{count} files of {total}", &catalogs);
        assert!(
            problems
                .iter()
                .any(|p| p.contains("one") && p.contains("ru.json") && p.contains("placeholders")),
            "{problems:?}"
        );

        // `tn` substitutes `{count}` into that slot, so dropping it must fail.
        let ru = catalog(json!({
            "{count} files of {total}": {
                "one": "файл из {total}",
                "few": "{count} файла из {total}",
                "many": "{count} файлов из {total}",
                "other": "{count} файла из {total}"
            }
        }));
        let catalogs = [("en", &en), ("ru", &ru)];
        let problems = check_plural_key("{count} files of {total}", &catalogs);
        assert!(
            problems
                .iter()
                .any(|p| p.contains("one") && p.contains("ru.json") && p.contains("placeholders")),
            "{problems:?}"
        );
        assert_eq!(problems.len(), 1, "{problems:?}");

        // Every form carrying both placeholders is clean.
        let ru = catalog(json!({
            "{count} files of {total}": {
                "one": "{count} файл из {total}",
                "few": "{count} файла из {total}",
                "many": "{count} файлов из {total}",
                "other": "{count} файла из {total}"
            }
        }));
        let catalogs = [("en", &en), ("ru", &ru)];
        let problems = check_plural_key("{count} files of {total}", &catalogs);
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn validator_flags_private_use_glyphs() {
        let ru = catalog(json!({
            "Icon": "x\u{E000}",
            "Plain": "ok",
            "Bad key \u{E001}": "ok"
        }));
        let problems = pua_problems(&ru, "ru");
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn validator_flags_missing_catalogs() {
        let languages = [("", "System default"), ("en", "English"), ("ru", "Русский")];
        let ru = catalog(json!({ "Hello": "Привет" }));
        let catalogs = [("ru", &ru)];
        let problems = missing_catalog_problems(&languages, &catalogs);
        assert!(problems.iter().any(|p| p.contains("'en'")), "{problems:?}");
        assert!(!problems.iter().any(|p| p.contains("'ru'")), "{problems:?}");

        let empty: HashMap<String, Value> = HashMap::new();
        let catalogs = [("en", &empty), ("ru", &ru)];
        let problems = missing_catalog_problems(&languages, &catalogs);
        assert!(
            problems.iter().any(|p| p.contains("'en'") && p.contains("empty")),
            "{problems:?}"
        );
    }
}
