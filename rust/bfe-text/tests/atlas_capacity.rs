//! A fresh process starts with the original quality limit.
use bfe_text::glyph;

#[test]
fn a_full_hud_batch_fits_even_in_its_first_frame() {
    // As many different glyphs as the renderer can submit in a batch, at the size limit.
    bfe_text::begin_frame();
    let missing = (0x4e00..0x5600u16)
        .filter(|&code| glyph(&[code], 600, 160., 1.).is_none_or(|g| g.uv[0] >= g.uv[2]))
        .count();
    assert_eq!(missing, 0);
}
