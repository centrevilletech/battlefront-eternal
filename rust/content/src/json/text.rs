//! Reading a document as text, building none of its values. A prepared map may hold
//! hundreds of thousands of plants the simulation never reads (72 MB on one 2004 map);
//! as values they take seconds and hundreds of megabytes.

use super::{JsonError, Parser, MAX_NESTING_DEPTH};
use crate::mission::utf16_cmp;
use std::borrow::Cow;
use std::ops::Range;

/// The document without the placed plants of a map (`foliage.instances`, left as an
/// empty list): only the renderer reads them. None when it places none, or is not JSON.
pub fn without_placements(bytes: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut p = Parser { b: bytes, text, i: 0 };
    let mut placed: Vec<Range<usize>> = Vec::new();
    p.space();
    p.members(|p, key| {
        if key != "foliage" || p.b.get(p.i) != Some(&b'{') {
            return p.pass(1);
        }
        p.members(|p, key| {
            let start = p.i;
            p.pass(2)?;
            if key == "instances" && p.b[start] == b'[' {
                placed.push(start + 1..p.i - 1);
            }
            Ok(())
        })
    })
    .ok()?;
    p.space();
    if p.i != bytes.len() || placed.iter().all(Range::is_empty) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() - placed.iter().map(Range::len).sum::<usize>());
    let mut from = 0;
    for list in placed {
        out.extend_from_slice(&bytes[from..list.start]);
        from = list.end;
    }
    out.extend_from_slice(&bytes[from..]);
    Some(out)
}

/// The document's canonical text, as the content fingerprints hash it: no white space,
/// each object's keys in UTF-16 order (a key written twice takes its last value), numbers
/// as `Number.prototype.toString` writes them (and -0 as itself). It is handed to `take`
/// in pieces, in order; false, with nothing handed over, for a document this cannot write.
pub fn canonical(bytes: &[u8], mut take: impl FnMut(&str)) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut p = Parser { b: text.as_bytes(), text: &text, i: 0 };
    let mut w = Writer { out: String::with_capacity(bytes.len()), members: Vec::new(), spare: String::new() };
    p.space();
    // The outermost object's members stay where they were written: a map's plants are
    // nearly all of its text, which is not copied again to put its keys in order.
    let object = p.b.get(p.i) == Some(&b'{');
    let read = if object { p.canonical_members(&mut w, 0) } else { p.canonical(&mut w, 0) };
    p.space();
    if read.is_err() || p.i != p.b.len() {
        return false;
    }
    if !object {
        take(&w.out);
        return true;
    }
    w.settle(0);
    take("{");
    for (at, member) in w.settled(0).enumerate() {
        if at > 0 {
            take(",");
        }
        take(&w.out[member]);
    }
    take("}");
    true
}

/// Canonical text being written, and the members of the objects open in it: each one's key
/// and where it was written. One of each for the whole document, however many objects it has.
struct Writer<'a> {
    out: String,
    members: Vec<(Cow<'a, str>, Range<usize>)>,
    spare: String,
}

impl Writer<'_> {
    /// Puts the members from `first` on in the order of their keys; whether they were already.
    fn settle(&mut self, first: usize) -> bool {
        let members = &mut self.members[first..];
        let in_order = members.windows(2).all(|pair| utf16_cmp(&pair[0].0, &pair[1].0).is_lt());
        if !in_order {
            // The sort is stable: of a key written twice, the last one written is the last here.
            members.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
        }
        in_order
    }

    /// Where each member that counts is, once settled.
    fn settled(&self, first: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let members = &self.members[first..];
        members.iter().enumerate().filter(|(at, (key, _))| members.get(at + 1).is_none_or(|(next, _)| next != key)).map(|(_, (_, member))| member.clone())
    }
}

impl<'a> Parser<'a> {
    /// Each member of the object here, its value read by `value`.
    fn members(&mut self, mut value: impl FnMut(&mut Self, Cow<'a, str>) -> Result<(), JsonError>) -> Result<(), JsonError> {
        if self.b.get(self.i) != Some(&b'{') {
            return Err(self.error("expected {"));
        }
        self.i += 1;
        self.space();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(());
        }
        loop {
            self.space();
            if self.b.get(self.i) != Some(&b'"') {
                return Err(self.error("expected a property name"));
            }
            let key = self.plain_string()?;
            self.space();
            if self.b.get(self.i) != Some(&b':') {
                return Err(self.error("expected :"));
            }
            self.i += 1;
            self.space();
            value(self, key)?;
            self.space();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(self.error("expected , or }")),
            }
        }
    }

    /// Each item of the array here, read by `item`.
    fn items(&mut self, mut item: impl FnMut(&mut Self) -> Result<(), JsonError>) -> Result<(), JsonError> {
        self.i += 1;
        self.space();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Ok(());
        }
        loop {
            self.space();
            item(self)?;
            self.space();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(self.error("expected , or ]")),
            }
        }
    }

    /// The string here, from the document itself when nothing in it is escaped.
    fn plain_string(&mut self) -> Result<Cow<'a, str>, JsonError> {
        let start = self.i + 1;
        let end = self.b[start..].iter().position(|b| matches!(b, b'"' | b'\\' | 0..=0x1f)).map(|at| start + at);
        match end {
            Some(end) if self.b[end] == b'"' => {
                self.i = end + 1;
                Ok(Cow::Borrowed(&self.text[start..end]))
            }
            _ => self.string().map(Cow::Owned),
        }
    }

    /// Reads past the value here, holding it to the same grammar as `value`.
    fn pass(&mut self, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(self.error("too deep"));
        }
        match self.b.get(self.i) {
            Some(b'{') => self.members(|p, _| p.pass(depth + 1)),
            Some(b'[') => self.items(|p| p.pass(depth + 1)),
            Some(b'"') => self.plain_string().map(drop),
            Some(b'-' | b'0'..=b'9') => self.number_text().map(drop),
            _ => self.value(depth).map(drop),
        }
    }

    fn canonical(&mut self, w: &mut Writer<'a>, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_NESTING_DEPTH {
            return Err(self.error("too deep"));
        }
        match self.b.get(self.i) {
            Some(b'{') => {
                w.out.push('{');
                let (start, first) = (w.out.len(), w.members.len());
                self.canonical_members(w, depth)?;
                if !w.settle(first) {
                    let mut ordered = std::mem::take(&mut w.spare);
                    ordered.clear();
                    for member in w.settled(first) {
                        if !ordered.is_empty() {
                            ordered.push(',');
                        }
                        ordered.push_str(&w.out[member]);
                    }
                    w.out.truncate(start);
                    w.out.push_str(&ordered);
                    w.spare = ordered;
                }
                w.members.truncate(first);
                w.out.push('}');
            }
            Some(b'[') => {
                w.out.push('[');
                let mut first = true;
                self.items(|p| {
                    if !std::mem::take(&mut first) {
                        w.out.push(',');
                    }
                    p.canonical(w, depth + 1)
                })?;
                w.out.push(']');
            }
            Some(b'"') => {
                let text = self.plain_string()?;
                string_into(&text, &mut w.out);
            }
            Some(b'-' | b'0'..=b'9') => {
                let text = self.number_text()?;
                match jsrt::numfmt::plain_number(text) {
                    Some(plain) => w.out.push_str(plain),
                    None => {
                        let value = text.parse::<f64>().map_err(|_| self.error("bad number"))?;
                        if !value.is_finite() {
                            return Err(self.error("number out of range"));
                        }
                        if value == 0. && value.is_sign_negative() {
                            w.out.push('-');
                        }
                        w.out.push_str(&jsrt::numfmt::number_to_string(value));
                    }
                }
            }
            _ => {
                let start = self.i;
                self.value(depth)?;
                w.out.push_str(&self.text[start..self.i]);
            }
        }
        Ok(())
    }

    /// Writes the members of the object here as they come, commas between them, and notes each.
    fn canonical_members(&mut self, w: &mut Writer<'a>, depth: usize) -> Result<(), JsonError> {
        let first = w.members.len();
        self.members(|p, key| {
            if w.members.len() > first {
                w.out.push(',');
            }
            let start = w.out.len();
            string_into(&key, &mut w.out);
            w.out.push(':');
            p.canonical(w, depth + 1)?;
            w.members.push((key, start..w.out.len()));
            Ok(())
        })
    }
}

/// A string as `JSON.stringify` writes it.
fn string_into(text: &str, out: &mut String) {
    if text.bytes().any(|b| matches!(b, b'"' | b'\\' | 0..=0x1f)) {
        out.push_str(&serde_json::to_string(text).expect("UTF-8 JSON string"));
    } else {
        out.push('"');
        out.push_str(text);
        out.push('"');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &[u8]) -> Option<String> {
        let mut out = String::new();
        canonical(bytes, |piece| out.push_str(piece)).then_some(out)
    }

    #[test]
    fn canonical_text_orders_keys_and_writes_numbers_the_javascript_way() {
        let raw = r#" { "b" : [ 1.0, -0.0, -0, 0.000, 1e2, 1E-7, 0.1500, 123456789012345680000, 0.056926101791861916 ],
            "a": {"z": "q\"\u00e9\/", "\uD83D\uDE00": 1, "\uFB01": 2, "z": null}, "b": [true , false], "": {} , "c":[]} "#;
        assert_eq!(text(raw.as_bytes()).unwrap(), "{\"\":{},\"a\":{\"z\":null,\"\u{1f600}\":1,\"\u{fb01}\":2},\"b\":[true,false],\"c\":[]}");
        assert_eq!(text(b"[1.0,-0.0,-0,0.000,1e2,1E-7,0.1500,123456789012345680000,0.056926101791861916]").unwrap(),
            "[1,-0,-0,0,100,1e-7,0.15,123456789012345680000,0.056926101791861916]");
        assert_eq!(text(br#""a\nb""#).unwrap(), r#""a\nb""#);
        for bad in [&b"{\"a\":1,}"[..], b"[1 2]", b"{} x", b"1e999", b"[01]", b"", b"nul", b"{\"a\"}", b"\"a"] {
            assert_eq!(text(bad), None, "{bad:?}");
        }
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(text(deep(MAX_NESTING_DEPTH + 1).as_bytes()).is_some());
        assert!(text(deep(MAX_NESTING_DEPTH + 2).as_bytes()).is_none());
    }

    #[test]
    fn a_map_without_its_placed_plants_keeps_every_other_byte() {
        let cut = |raw: &str| without_placements(raw.as_bytes()).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(cut(r#"{"name":"dune", "foliage": {"classes":{"grass":{"instances":[1]}}, "instances" : [ {"class":"grass"}, {"m":[1.5,"]"]} ] }, "x":[2]}"#).unwrap(),
            r#"{"name":"dune", "foliage": {"classes":{"grass":{"instances":[1]}}, "instances" : [] }, "x":[2]}"#);
        // Nothing placed, another object's list, or no JSON: read as it is.
        for raw in [r#"{"foliage":null}"#, r#"{"foliage":{"instances":[]}}"#, r#"{"props":{"instances":[1]}}"#, r#"{"foliage":{"instances":[1}}"#, r#"[1]"#, ""] {
            assert_eq!(cut(raw), None, "{raw}");
        }
    }
}
