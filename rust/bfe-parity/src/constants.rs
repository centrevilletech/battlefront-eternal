//! An inventory of the numbers written into source code: which come from
//! loaded game data, which carry a note of where they came from, and which
//! carry none. It reads Rust source as text, line by line; it is a census to
//! direct the work of citing sources (`docs/parity-harness.md`, "Sources for
//! constants"), not a parser.
//!
//! - A named constant (`const NAME: f64 = ...`, or any `const` whose value
//!   holds a decimal number) is **sourced** when the comment above it has a
//!   line starting `Source:`, **noted** when it has another comment, **bare**
//!   when it has none, and **provisional** when its name starts with
//!   `PROVISIONAL_`.
//! - A decimal number written inline is a **data default** when its line
//!   also names a game data field (a quoted word starting with a capital
//!   letter) and reads it with a fallback, **noted** when the line or the
//!   line above carries a comment, and **bare** otherwise. Numbers that are
//!   arithmetic rather than tuning (0, 1, 2, 0.5, a tenth, a hundred,
//!   angles of a quarter, half or whole turn, and anything below 0.001) are
//!   not counted.
//!
//! A test module at the end of a file (`#[cfg(test)]` before `mod`) and the
//! lines after it are skipped.

/// What a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Form {
    Named,
    DataDefault,
    Inline,
}

/// Where a finding's number came from, as far as the text says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Sourced,
    Noted,
    Bare,
    Provisional,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub line: u32,
    pub form: Form,
    pub status: Status,
    pub value: f64,
}

/// Numbers that are arithmetic, not tuning.
fn trivial(v: f64) -> bool {
    let v = v.abs();
    v < 0.001 || [0.0, 1.0, 2.0, 0.5, 0.1, 10.0, 100.0, 1000.0, 90.0, 180.0, 360.0].contains(&v)
}

/// The code part of a line (string contents blanked, a trailing `//` comment
/// cut), whether it had such a comment, and whether it quotes a data field.
fn code_of(line: &str) -> (String, bool, bool) {
    let mut code = String::with_capacity(line.len());
    let mut quoted_key = false;
    let mut chars = line.chars().peekable();
    let mut comment = false;
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut text = String::new();
            let mut escaped = false;
            for d in chars.by_ref() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if d == '\\' {
                    escaped = true;
                    continue;
                }
                if d == '"' {
                    break;
                }
                text.push(d);
            }
            if text.chars().next().is_some_and(|f| f.is_ascii_uppercase()) && text.chars().all(|c| c.is_ascii_alphanumeric()) {
                quoted_key = true;
            }
            code.push_str("\"\"");
            continue;
        }
        if c == '\'' {
            // A char literal ('x', '\n'); a lifetime has no closing quote soon.
            let rest: String = chars.clone().take(3).collect();
            if let Some(end) = rest.find('\'') {
                for _ in 0..=end {
                    chars.next();
                }
                code.push_str("' '");
                continue;
            }
        }
        if c == '/' && chars.peek() == Some(&'/') {
            comment = true;
            break;
        }
        code.push(c);
    }
    (code, comment, quoted_key)
}

/// The decimal numbers written in a code part (`1.5`, `3.`, `2e-3`, `0.25_f64`).
fn numbers(code: &str) -> Vec<f64> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let starts = c.is_ascii_digit() && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'.'));
        if !starts {
            i += 1;
            continue;
        }
        let mut j = i;
        let mut decimal = false;
        while j < bytes.len() {
            let d = bytes[j];
            if d.is_ascii_digit() || d == b'_' {
                j += 1;
            } else if d == b'.' && !decimal && bytes.get(j + 1) != Some(&b'.') && !bytes.get(j + 1).is_some_and(|n| n.is_ascii_alphabetic() || *n == b'_') {
                decimal = true;
                j += 1;
            } else if (d == b'e' || d == b'E') && bytes.get(j + 1).is_some_and(|n| n.is_ascii_digit() || *n == b'-' || *n == b'+') {
                decimal = true;
                j += 2;
            } else {
                break;
            }
        }
        let text: String = code[i..j].chars().filter(|c| *c != '_').collect();
        let suffixed = code[j..].starts_with("f64") || code[j..].starts_with("f32");
        if decimal || suffixed {
            if let Ok(v) = text.trim_end_matches('.').parse::<f64>() {
                out.push(v);
            }
        }
        i = j.max(i + 1);
    }
    out
}

/// The const's name on a line that declares one.
fn const_name(code: &str) -> Option<&str> {
    let t = code.trim_start();
    let t = t.strip_prefix("pub(crate) ").or_else(|| t.strip_prefix("pub(super) ")).or_else(|| t.strip_prefix("pub ")).unwrap_or(t);
    let t = t.strip_prefix("const ")?;
    let end = t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
    Some(&t[..end])
}

/// Every counted number of a source file, in order.
pub fn scan(text: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut comment: Vec<&str> = Vec::new();
    // A constant whose value runs over several lines: its line, status and numbers so far.
    let mut open: Option<(u32, Status, Vec<f64>)> = None;
    let lines: Vec<&str> = text.lines().collect();
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if line.starts_with("#[cfg(test)]") && lines.get(index + 1).is_some_and(|n| n.trim_start().starts_with("mod ")) {
            break;
        }
        if line.starts_with("//") {
            comment.push(line);
            continue;
        }
        if line.is_empty() {
            comment.clear();
            continue;
        }
        if line.starts_with("#[") {
            continue;
        }
        let (code, trailing, quoted) = code_of(line);
        let noted = !comment.is_empty() || trailing;
        let sourced = comment.iter().any(|c| c.trim_start_matches('/').trim_start().starts_with("Source:"));
        comment.clear();
        let found = numbers(&code);
        let ends = code.trim_end().ends_with(';');
        if let Some((at, status, mut values)) = open.take() {
            values.extend(found);
            if ends {
                if let Some(&v) = values.iter().find(|v| !trivial(**v)) {
                    out.push(Finding { line: at, form: Form::Named, status, value: v });
                }
            } else {
                open = Some((at, status, values));
            }
            continue;
        }
        if let Some(name) = const_name(&code) {
            let status = if name.starts_with("PROVISIONAL_") {
                Status::Provisional
            } else if sourced {
                Status::Sourced
            } else if noted {
                Status::Noted
            } else {
                Status::Bare
            };
            let at = index as u32 + 1;
            if !ends {
                open = Some((at, status, found));
            } else if let Some(&v) = found.iter().find(|v| !trivial(**v)) {
                out.push(Finding { line: at, form: Form::Named, status, value: v });
            }
            continue;
        }
        let fallback_read = ["or(", "nn(", "_or(", "prop_f64(", "number(", "unwrap_or(", "or_nullish("].iter().any(|r| code.contains(r));
        for v in found.into_iter().filter(|v| !trivial(*v)) {
            let (form, status) = match (quoted && fallback_read, noted) {
                (true, true) => (Form::DataDefault, Status::Noted),
                (true, false) => (Form::DataDefault, Status::Bare),
                (false, true) => (Form::Inline, Status::Noted),
                (false, false) => (Form::Inline, Status::Bare),
            };
            out.push(Finding { line: index as u32 + 1, form, status, value: v });
        }
    }
    out
}

/// A file's counts: named constants by status, data defaults, inline numbers
/// noted and bare.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub named_sourced: u32,
    pub named_noted: u32,
    pub named_bare: u32,
    pub provisional: u32,
    pub data_defaults: u32,
    pub inline_noted: u32,
    pub inline_bare: u32,
}

impl Counts {
    pub fn of(findings: &[Finding]) -> Counts {
        let mut c = Counts::default();
        for f in findings {
            match (f.form, f.status) {
                (_, Status::Provisional) => c.provisional += 1,
                (Form::Named, Status::Sourced) => c.named_sourced += 1,
                (Form::Named, Status::Noted) => c.named_noted += 1,
                (Form::Named, _) => c.named_bare += 1,
                (Form::DataDefault, _) => c.data_defaults += 1,
                (Form::Inline, Status::Bare) => c.inline_bare += 1,
                (Form::Inline, _) => c.inline_noted += 1,
            }
        }
        c
    }

    pub fn add(&mut self, o: &Counts) {
        self.named_sourced += o.named_sourced;
        self.named_noted += o.named_noted;
        self.named_bare += o.named_bare;
        self.provisional += o.provisional;
        self.data_defaults += o.data_defaults;
        self.inline_noted += o.inline_noted;
        self.inline_bare += o.inline_bare;
    }

    /// Numbers with no note of where they came from.
    pub fn unsourced(&self) -> u32 {
        self.named_bare + self.provisional + self.inline_bare
    }
}
