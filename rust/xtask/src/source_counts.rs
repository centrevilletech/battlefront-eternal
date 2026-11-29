//! Count authored Rust tokens on all platforms, including tests and macro bodies.
//! The compiler lexer distinguishes identifiers and numeric suffixes from text.
use proc_macro2::{TokenStream, TokenTree};
use std::{collections::BTreeMap, fs, io, path::Path};

fn count(tokens: TokenStream, counts: &mut [usize; 2]) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => count(group.stream(), counts),
            TokenTree::Ident(ident) => match ident.to_string().trim_start_matches("r#") {
                "unsafe" => counts[0] += 1,
                "u64" | "i64" | "u128" | "i128" | "AtomicU64" | "AtomicI64" | "AtomicU128"
                | "AtomicI128" | "NonZeroU64" | "NonZeroI64" | "NonZeroU128" | "NonZeroI128" => {
                    counts[1] += 1;
                }
                _ => {}
            },
            TokenTree::Literal(literal) => {
                let spelling = literal.to_string();
                if spelling.starts_with(|c: char| c.is_ascii_digit())
                    && ["u64", "i64", "u128", "i128"].iter().any(|s| spelling.ends_with(s))
                {
                    counts[1] += 1;
                }
            }
            TokenTree::Punct(_) => {}
        }
    }
}

pub fn run(root: &Path) -> Result<(), String> {
    let mut results = BTreeMap::new();
    for line in io::stdin().lines() {
        let path = line.map_err(|e| e.to_string())?;
        let source = fs::read_to_string(root.join(&path)).map_err(|e| format!("{path}: {e}"))?;
        let tokens = source.parse().map_err(|e| format!("{path}: {e}"))?;
        let mut counts = [0; 2];
        count(tokens, &mut counts);
        results.insert(path, counts);
    }
    println!("{}", serde_json::to_string(&results).map_err(|e| e.to_string())?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_operations_in_macros_and_suffixed_literals_on_disabled_targets() {
        let program = r##"
            /* unsafe /* i128 */ u64 */ const NOTE: &str = r#"unsafe 4u64"#;
            #[cfg(windows)] macro_rules! native { () => { unsafe { call(0x20_u64) } } }
            type Words = (i64, AtomicU64, NonZeroI128, u128);
            const SMALL: u32 = 32;
        "##;
        let mut counts = [0; 2];
        count(program.parse().unwrap(), &mut counts);
        assert_eq!(counts, [1, 5]);
    }
}
