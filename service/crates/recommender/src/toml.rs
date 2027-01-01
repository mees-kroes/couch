//! Minimal, strict TOML reader for `recommender.toml`.
//! Supports `[section]` tables, `#` comments, strings, booleans, integers and floats.
//! Rejects unknown syntax, duplicate keys, and unclosed strings with line numbers.
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TomlValue {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TomlEntry {
    pub section: String,
    pub key: String,
    pub value: TomlValue,
    pub line: usize,
}

pub(crate) fn parse_toml(text: &str) -> Result<Vec<TomlEntry>, String> {
    let mut section = String::new();
    let mut entries = Vec::new();
    let mut seen: BTreeMap<(String, String), usize> = BTreeMap::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_comment(raw_line)?.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else {
                return Err(format!("line {line_no}: unclosed table header"));
            };
            let name = name.trim();
            if !is_ident(name) {
                return Err(format!("line {line_no}: invalid section name '{name}'"));
            }
            name.clone_into(&mut section);
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(format!("line {line_no}: expected 'key = value'"));
        };
        let key = raw_key.trim();
        if !is_ident(key) {
            return Err(format!("line {line_no}: invalid key name '{key}'"));
        }
        let val_str = raw_val.trim();
        if val_str.is_empty() {
            return Err(format!("line {line_no}: missing value for '{key}'"));
        }
        let value = parse_value(val_str, line_no)?;
        let full = (section.clone(), key.to_owned());
        if let Some(prev_line) = seen.insert(full, line_no) {
            return Err(format!(
                "line {line_no}: duplicate key '{section}.{key}' (first defined at line {prev_line})"
            ));
        }
        entries.push(TomlEntry {
            section: section.clone(),
            key: key.to_owned(),
            value,
            line: line_no,
        });
    }
    Ok(entries)
}

fn is_ident(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn strip_comment(line: &str) -> Result<&str, String> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (pos, chr) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if chr == '\\' {
                escaped = true;
            } else if chr == '"' {
                in_double = false;
            }
        } else if in_single {
            if chr == '\'' {
                in_single = false;
            }
        } else if chr == '"' {
            in_double = true;
        } else if chr == '\'' {
            in_single = true;
        } else if chr == '#' {
            return Ok(line.split_at_checked(pos).map_or(line, |(head, _)| head));
        }
    }
    if in_double || in_single {
        return Err("unterminated string literal".to_owned());
    }
    Ok(line)
}

fn parse_value(text: &str, line_no: usize) -> Result<TomlValue, String> {
    if let Some(inner) = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return Ok(TomlValue::String(unescape_double(inner, line_no)?));
    }
    if let Some(inner) = text
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return Ok(TomlValue::String(inner.to_owned()));
    }
    if text == "true" {
        return Ok(TomlValue::Bool(true));
    }
    if text == "false" {
        return Ok(TomlValue::Bool(false));
    }
    let clean: String = text.chars().filter(|chr| *chr != '_').collect();
    if !clean.contains(['.', 'e', 'E'])
        && let Ok(int_val) = clean.parse::<i64>()
    {
        return Ok(TomlValue::Int(int_val));
    }
    if let Ok(float_val) = clean.parse::<f64>()
        && float_val.is_finite()
    {
        return Ok(TomlValue::Float(float_val));
    }
    Err(format!("line {line_no}: cannot parse value '{text}'"))
}

fn unescape_double(inner: &str, line_no: usize) -> Result<String, String> {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(chr) = chars.next() {
        if chr != '\\' {
            out.push(chr);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            _ => return Err(format!("line {line_no}: unsupported escape sequence")),
        }
    }
    Ok(out)
}
