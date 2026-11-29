//! The committed parity page (`docs/parity.md`) names the digest of the
//! harness that generated it. A change to what the harness measures or how
//! it reads a number changes that digest, and this test (which needs no game
//! data) then fails until the page is generated again on a machine with the
//! game files: `docs/parity-harness.md` says how.

use bfe_parity::page::{harness_digest, page_digest};
use std::path::Path;

#[test]
fn the_committed_parity_page_was_made_by_this_harness() {
    let rust = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("the workspace folder");
    let page = std::fs::read_to_string(rust.join("../docs/parity.md")).expect("docs/parity.md is committed");
    let current = harness_digest(|file| std::fs::read_to_string(rust.join(file)).ok()).expect("the harness files");
    assert_eq!(
        page_digest(&page),
        Some(current.as_str()),
        "docs/parity.md was made by another version of the parity harness: generate it again (docs/parity-harness.md)"
    );
}
