//! Zero-dependency lightweight JSON utilities for WebRTC signaling & config files.

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Finds `"key"\s*:\s*` at top-level or nested level (for non-overlapping field names)
fn find_key_value_start<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if let Some((parsed_key, after_quote)) = parse_json_string(&json[i..]) {
                let rest = json[i + after_quote..].trim_start();
                if rest.starts_with(':') && parsed_key == key {
                    return Some(rest[1..].trim_start());
                }
                i += after_quote;
                continue;
            }
        }
        i += 1;
    }
    None
}

fn parse_json_string(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = 1;
    let chars: Vec<(usize, char)> = s[1..].char_indices().collect();
    let mut idx = 0;
    while idx < chars.len() {
        let (byte_off, ch) = chars[idx];
        if ch == '"' {
            return Some((out, 1 + byte_off + 1));
        }
        if ch == '\\' {
            idx += 1;
            if idx >= chars.len() {
                return None;
            }
            let (_, esc) = chars[idx];
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    if idx + 4 < chars.len() {
                        let hex: String = chars[idx + 1..=idx + 4].iter().map(|&(_, c)| c).collect();
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                            }
                        }
                        idx += 4;
                    }
                }
                other => out.push(other),
            }
        } else {
            out.push(ch);
        }
        let _ = i;
        i = byte_off;
        idx += 1;
    }
    None
}

pub fn extract_str(json: &str, key: &str) -> Option<String> {
    let rest = find_key_value_start(json, key)?;
    if rest.starts_with('"') {
        parse_json_string(rest).map(|(val, _)| val)
    } else {
        None
    }
}

pub fn extract_u32(json: &str, key: &str) -> Option<u32> {
    let rest = find_key_value_start(json, key)?;
    let num_str: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    num_str.parse::<u32>().ok()
}

pub fn extract_bool(json: &str, key: &str) -> Option<bool> {
    let rest = find_key_value_start(json, key)?;
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Extracts the exact raw JSON value slice (`{...}`, `[...]`, `"..."`, primitive) for `key`.
pub fn extract_raw(json: &str, key: &str) -> Option<String> {
    let rest = find_key_value_start(json, key)?;
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    match bytes[0] {
        b'"' => {
            let (_, consumed) = parse_json_string(rest)?;
            Some(rest[..consumed].to_string())
        }
        b'{' | b'[' => {
            let open = bytes[0];
            let close = if open == b'{' { b'}' } else { b']' };
            let mut depth = 0usize;
            let mut in_str = false;
            let mut escape = false;
            for (i, &b) in bytes.iter().enumerate() {
                if in_str {
                    if escape {
                        escape = false;
                    } else if b == b'\\' {
                        escape = true;
                    } else if b == b'"' {
                        in_str = false;
                    }
                    continue;
                }
                if b == b'"' {
                    in_str = true;
                } else if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                    if depth == 0 {
                        return Some(rest[..=i].to_string());
                    }
                }
            }
            None
        }
        _ => {
            let end = rest
                .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
                .unwrap_or(rest.len());
            Some(rest[..end].to_string())
        }
    }
}
