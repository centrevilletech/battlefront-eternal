//! Check that formatting changed layout only: each Rust file named on standard input
//! must lex to the same tokens as its committed copy (`git show HEAD:<path>`), apart
//! from what rustfmt adds or removes without changing meaning: a trailing comma before
//! a closing delimiter, the commas between match arms, a trailing comma in a generic list or `where`
//! clause, a rename to the same name in `use`, braces around a closure's or match arm's
//! expression, the semicolon after `return`, `break` or `continue`, whitespace at the
//! end of a documentation comment's lines, and `#[rustfmt::skip]` (the formatting
//! commit adds it to the generated modules).
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use std::{fs, io, path::Path, process::Command};

fn punct(token: &TokenTree, c: char) -> bool {
    matches!(token, TokenTree::Punct(p) if p.as_char() == c)
}

fn has_statement_end(group: &Group) -> bool {
    group.stream().into_iter().any(|t| punct(&t, ';'))
}

fn flatten(tokens: TokenStream, out: &mut Vec<String>) {
    let mut items: Vec<TokenTree> = tokens.into_iter().collect();
    // rustfmt ends `return`, `break` and `continue` with a semicolon: `{ return }` is `{ return; }`.
    if items.last().is_some_and(|t| punct(t, ';')) {
        let body = &items[..items.len() - 1];
        let start = body.iter().rposition(|t| punct(t, ';')).map_or(0, |i| i + 1);
        if matches!(body.get(start), Some(TokenTree::Ident(i)) if ["return", "break", "continue"].contains(&i.to_string().as_str())) {
            items.pop();
        }
    }
    // In a match the commas only separate arms, and rustfmt adds or drops them as it
    // puts arm expressions in blocks or takes them out.
    let arms = items.windows(2).any(|pair| punct(&pair[0], '=') && punct(&pair[1], '>'));
    for (index, token) in items.iter().enumerate() {
        let previous = index.checked_sub(1).map(|i| &items[i]);
        match token {
            TokenTree::Group(group) => {
                // rustfmt puts a closure's or a match arm's expression in braces when it spans lines.
                let arrow = index >= 2 && punct(&items[index - 1], '>') && punct(&items[index - 2], '=');
                if group.delimiter() == Delimiter::Brace
                    && (previous.is_some_and(|t| punct(t, '|')) || arrow)
                    && !has_statement_end(group)
                {
                    flatten(group.stream(), out);
                    continue;
                }
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                out.push(open.into());
                flatten(group.stream(), out);
                if out.last().is_some_and(|last| last == ",") {
                    out.pop();
                }
                out.push(close.into());
            }
            TokenTree::Punct(p) if p.as_char() == ',' && arms => {}
            // rustfmt adds a trailing comma to generic lists and `where` clauses.
            TokenTree::Punct(p)
                if p.as_char() == ','
                    && items.get(index + 1).is_some_and(|next| {
                        punct(next, '>') || matches!(next, TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
                    }) => {}
            // It drops a rename to the same name (`use a::{b as b}`).
            TokenTree::Ident(name)
                if previous.is_some_and(|t| matches!(t, TokenTree::Ident(i) if i == "as"))
                    && index >= 2
                    && matches!(&items[index - 2], TokenTree::Ident(i) if i == name)
                    && out.last().is_some_and(|last| last == "as") =>
            {
                out.pop();
            }
            TokenTree::Literal(literal) => {
                let text = literal.to_string();
                // A nested tuple index `t.0.2` lexes as one float; rustfmt writes `t.0 .2`'s tokens apart.
                if previous.is_some_and(|t| punct(t, '.')) {
                    if let Some((a, b)) = text.split_once('.') {
                        if !a.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) {
                            out.extend([a.to_string(), ".".into(), b.to_string()]);
                            continue;
                        }
                    }
                }
                // Doc comments arrive as string literals and rustfmt trims their line ends.
                // It never edits other literals, so trimming every string costs no real check.
                match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
                    Some(inner) => {
                        let lines: Vec<&str> = inner.split("\\n").map(str::trim_end).collect();
                        out.push(format!("\"{}\"", lines.join("\\n").trim_end()));
                    }
                    None => out.push(text),
                }
            }
            other => out.push(other.to_string()),
        }
    }
}

pub fn tokens(source: &str) -> Result<Vec<String>, String> {
    let stream: TokenStream = source.parse().map_err(|e| format!("{e}"))?;
    let mut out = Vec::new();
    flatten(stream, &mut out);
    let skip = ["#", "[", "rustfmt", ":", ":", "skip", "]"];
    let mut kept = Vec::with_capacity(out.len());
    let mut i = 0;
    while i < out.len() {
        if out[i..].starts_with(&skip.map(String::from)) {
            i += skip.len();
        } else {
            kept.push(std::mem::take(&mut out[i]));
            i += 1;
        }
    }
    Ok(kept)
}

pub fn run(root: &Path) -> Result<(), String> {
    let mut differ = Vec::new();
    for line in io::stdin().lines() {
        let path = line.map_err(|e| e.to_string())?;
        let committed = Command::new("git").current_dir(root).args(["show", &format!("HEAD:{path}")])
            .output().map_err(|e| e.to_string())?;
        if !committed.status.success() {
            return Err(format!("{path}: not in HEAD"));
        }
        let before = String::from_utf8(committed.stdout).map_err(|e| format!("{path}: {e}"))?;
        let after = fs::read_to_string(root.join(&path)).map_err(|e| format!("{path}: {e}"))?;
        let (old, new) = (tokens(&before).map_err(|e| format!("{path}: {e}"))?,
                          tokens(&after).map_err(|e| format!("{path}: {e}"))?);
        if old != new {
            let at = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let context = |t: &[String]| t[at.saturating_sub(6)..(at + 6).min(t.len())].join(" ");
            differ.push(format!("{path}\n  was: {}\n  now: {}", context(&old), context(&new)));
        }
    }
    if differ.is_empty() {
        Ok(())
    } else {
        Err(format!("tokens changed in {} file(s):\n{}", differ.len(), differ.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::tokens;

    #[test]
    fn rustfmt_rewrites_are_the_same_but_any_other_token_is_not() {
        let original = "/// Sum.  \nfn f(a: u32,b: u32)->u32{ let v=[a,b]; v[0]+v[1] }";
        let formatted = "/// Sum.\nfn f(a: u32, b: u32) -> u32 {\n    let v = [\n        a,\n        b,\n    ];\n    v[0] + v[1]\n}\n";
        assert_eq!(tokens(original).unwrap(), tokens(formatted).unwrap());
        assert_eq!(tokens("mod a;").unwrap(), tokens("#[rustfmt::skip]\nmod a;").unwrap());
        let same = [
            ("fn f() { v.map(|x| x + 1); }", "fn f() { v.map(|x| { x + 1 }); }"),
            ("fn f() -> u8 { match a { 1 => { 2 }, _ => 3, } }", "fn f() -> u8 { match a { 1 => 2, _ => { 3 } } }"),
            ("fn f() -> u8 { match a { 1 => 2, _ => 3 } }", "fn f() -> u8 { match a { 1 => {\n 2\n }\n _ => 3, } }"),
            ("fn f() { let Some(a) = b else { return }; }", "fn f() { let Some(a) = b else { return; }; }"),
            ("fn f<T: A>(x: T) -> u8 where T: B { x.0.2 }", "fn f<T: A,>(x: T) -> u8 where T: B, { x.0 .2 }"),
            ("use a::{b as b, c};", "use a::{b, c};"),
        ];
        for (a, b) in same {
            assert_eq!(tokens(a).unwrap(), tokens(b).unwrap(), "{a}");
        }
        // A block that ends with a value is not one that ends with a statement.
        assert_ne!(tokens("fn f() -> u8 { a }").unwrap(), tokens("fn f() -> u8 { a; }").unwrap());
        assert_ne!(tokens("use a::{b as c};").unwrap(), tokens("use a::{b};").unwrap());
        assert_ne!(tokens("fn f() { v.map(|x| { g(x); x }); }").unwrap(), tokens("fn f() { v.map(|x| g(x) x); }").unwrap());
        for changed in [
            "/// Sum.\nfn f(a: u32, b: u32) -> u32 { let v = [b, a]; v[0] + v[1] }",
            "/// Sum.\nfn f(a: u32, b: u32) -> u32 { let v = [a, b]; (v[0]) + v[1] }",
            "/// Sum!\nfn f(a: u32, b: u32) -> u32 { let v = [a, b]; v[0] + v[1] }",
            "/// Sum.\nfn f(a: u32, b: u32) -> u32 { let v = [a, b]; v[0] + v[1]; }",
        ] {
            assert_ne!(tokens(original).unwrap(), tokens(changed).unwrap(), "{changed}");
        }
    }
}
