//! Number::toString's shortest-candidate election with bounded work storage.
//! Wire JSON writes into an existing byte arena, so neither the decimal
//! candidates nor their exact binary distances may allocate during capture.
use core::{cmp::Ordering, fmt::{self, Write}};

#[derive(Clone, Copy)]
struct Text { bytes: [u8; 32], len: usize }
impl Text {
    fn new() -> Self { Self { bytes: [0; 32], len: 0 } }
    fn text(&self) -> Result<&str, fmt::Error> { core::str::from_utf8(&self.bytes[..self.len]).map_err(|_| fmt::Error) }
    fn raw(&mut self, bytes: &[u8]) -> fmt::Result {
        let end = self.len + bytes.len();
        let target = self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?;
        target.copy_from_slice(bytes); self.len = end; Ok(())
    }
    fn byte(&mut self, byte: u8) -> fmt::Result { self.raw(&[byte]) }
}
impl Write for Text { fn write_str(&mut self, text: &str) -> fmt::Result { self.raw(text.as_bytes()) } }
fn decimal(mut value: u64) -> Text {
    let mut out = Text::new(); let mut reverse = [0; 20]; let mut count = 0;
    loop { reverse[count] = b'0' + (value % 10) as u8; count += 1; value /= 10; if value == 0 { break; } }
    for &byte in reverse[..count].iter().rev() { out.bytes[out.len] = byte; out.len += 1; }
    out
}

// A finite double's elected candidate needs at most 1,131 binary bits.
// Forty limbs leave room above that bound, including subnormal distances.
// Every extend still checks its bound before indexing, even for bad work.
#[derive(Clone, Copy)]
struct Big { words: [u32; 40], len: usize }
impl Big {
    fn new(value: u64) -> Self {
        let mut words = [0; 40]; words[0] = value as u32; words[1] = (value >> 32) as u32;
        Self { words, len: if words[1] == 0 { 1 } else { 2 } }
    }
    fn trim(&mut self) { while self.len > 1 && self.words[self.len - 1] == 0 { self.len -= 1; } }
    fn cmp(&self, other: &Self) -> Ordering {
        if self.len != other.len { return self.len.cmp(&other.len); }
        for i in (0..self.len).rev() { let cmp = self.words[i].cmp(&other.words[i]); if cmp != Ordering::Equal { return cmp; } }
        Ordering::Equal
    }
    fn ten(&mut self) -> fmt::Result {
        let mut carry = 0u64;
        for word in &mut self.words[..self.len] { let next = *word as u64 * 10 + carry; *word = next as u32; carry = next >> 32; }
        if carry != 0 { *self.words.get_mut(self.len).ok_or(fmt::Error)? = carry as u32; self.len += 1; }
        Ok(())
    }
    fn shift(&mut self, bits: usize) -> fmt::Result {
        let whole = bits / 32; let part = bits % 32;
        let next = self.len + whole + usize::from(part != 0);
        if next > self.words.len() { return Err(fmt::Error); }
        self.words.copy_within(..self.len, whole); self.words[..whole].fill(0);
        self.len += whole;
        if part != 0 {
            let mut carry = 0;
            for word in &mut self.words[whole..self.len] { let previous = *word; *word = (previous << part) | carry; carry = previous >> (32 - part); }
            if carry != 0 { self.words[self.len] = carry; self.len += 1; }
        }
        self.trim(); Ok(())
    }
    fn difference(&self, other: &Self) -> Self {
        let (hi, lo) = if self.cmp(other) == Ordering::Less { (other, self) } else { (self, other) };
        let mut out = Self::new(0); out.len = hi.len; let mut borrow = 0i64;
        for i in 0..hi.len {
            let low = if i < lo.len { lo.words[i] as i64 } else { 0 };
            let value = hi.words[i] as i64 - low - borrow; borrow = i64::from(value < 0); out.words[i] = value as u32;
        }
        out.trim(); out
    }
    fn zero(&self) -> bool { self.len == 1 && self.words[0] == 0 }
}
/// A finite double's size as `mantissa x 2^exponent`.
fn parts(x: f64) -> (u64, i32) {
    let bits = x.abs().to_bits(); let raw = (bits >> 52) as i32; let hidden = 1 << 52; let fraction = bits & (hidden - 1);
    if raw == 0 { (fraction, -1074) } else { (fraction | hidden, raw - 1075) }
}
fn distance(x: f64, candidate: u64, exponent: i32) -> Result<Big, fmt::Error> {
    let (mantissa, binary) = parts(x);
    let mut a = Big::new(candidate); let mut b = Big::new(mantissa);
    for _ in 0..exponent.max(0) { a.ten()?; }
    if binary < 0 { a.shift((-binary) as usize)?; } else { b.shift(binary as usize)?; }
    for _ in 0..(-exponent).max(0) { b.ten()?; }
    Ok(a.difference(&b))
}
fn layout(digits: &Text, n: i32) -> Result<Text, fmt::Error> {
    let bytes = &digits.bytes[..digits.len]; let k = digits.len as i32; let mut out = Text::new();
    if k <= n && n <= 21 {
        out.raw(bytes)?; for _ in 0..n - k { out.byte(b'0')?; }
    } else if n > 0 && n <= 21 {
        out.raw(&bytes[..n as usize])?; out.byte(b'.')?; out.raw(&bytes[n as usize..])?;
    } else if n > -6 && n <= 0 {
        out.raw(b"0.")?; for _ in 0..-n { out.byte(b'0')?; } out.raw(bytes)?;
    } else {
        out.byte(bytes[0])?;
        if bytes.len() > 1 { out.byte(b'.')?; out.raw(&bytes[1..])?; }
        out.byte(b'e')?; let exponent = n - 1; out.byte(if exponent < 0 { b'-' } else { b'+' })?;
        let exponent = decimal(exponent.unsigned_abs() as u64); out.raw(&exponent.bytes[..exponent.len])?;
    }
    Ok(out)
}
fn positive(x: f64) -> Result<Text, fmt::Error> {
    // LowerExp is a candidate generator, not the JavaScript oracle: Rust
    // occasionally chooses another equally short decimal. Elect exactly as
    // numfmt::elect_shortest does, with the spec's closest/even ordering.
    let mut scientific = Text::new(); write!(&mut scientific, "{:e}", x)?;
    let (mantissa, exponent) = scientific.text()?.split_once('e').ok_or(fmt::Error)?;
    let n = exponent.parse::<i32>().map_err(|_| fmt::Error)? + 1;
    let mut digits = Text::new();
    for byte in mantissa.bytes().filter(|&b| b != b'.') { digits.byte(byte)?; }
    while digits.len > 1 && digits.bytes[digits.len - 1] == b'0' { digits.len -= 1; }
    let number = digits.text()?.parse::<u64>().map_err(|_| fmt::Error)?;
    let exponent = n - digits.len as i32;
    if distance(x, number, exponent)?.zero() { return layout(&digits, n); }
    let mut best: Option<(Big, Text, i32)> = None;
    for delta in -2i64..=2 {
        let candidate = number as i64 + delta; if candidate <= 0 { continue; }
        let mut normalized = candidate as u64; let raw = decimal(normalized); let n = exponent + raw.len as i32;
        while normalized.is_multiple_of(10) { normalized /= 10; }
        let digits = decimal(normalized); let text = layout(&digits, n)?;
        if text.text()?.parse::<f64>().ok().map(f64::to_bits) != Some(x.to_bits()) { continue; }
        let exact = distance(x, candidate as u64, exponent)?;
        let take = best.as_ref().is_none_or(|(before, old, _)| {
            if digits.len != old.len { return digits.len < old.len; }
            match exact.cmp(before) {
                Ordering::Less => true, Ordering::Greater => false,
                Ordering::Equal => digits.bytes[digits.len - 1].is_multiple_of(2) && !old.bytes[old.len - 1].is_multiple_of(2),
            }
        });
        if take { best = Some((exact, digits, n)); }
    }
    match best { Some((_, digits, n)) => layout(&digits, n), None => layout(&digits, n) }
}

/// JSON.stringify(number), including -0 and nonfinite values. The result
/// occupies at most 25 bytes and belongs to the caller's fixed array.
pub fn json_number_into(x: f64, output: &mut [u8; 32]) -> Option<usize> {
    let mut text = Text::new();
    if !x.is_finite() { text.raw(b"null").ok()?; }
    else if x == 0. { text.byte(b'0').ok()?; }
    else {
        if x < 0. { text.byte(b'-').ok()?; }
        let digits = positive(x.abs()).ok()?; text.raw(&digits.bytes[..digits.len]).ok()?;
    }
    output[..text.len].copy_from_slice(&text.bytes[..text.len]); Some(text.len)
}

/// The part of a JSON number's own text that `Number::toString` of its value writes (all of it but
/// a fraction's closing zeros; "-0" for negative zero), where the text itself shows that it does.
/// None where it does not or might not: the value has to be written out then. A document of
/// millions of coordinates, nearly all written with their shortest digits, is read many times
/// faster this way.
pub fn plain_number(text: &str) -> Option<&str> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let fraction = fraction.trim_end_matches('0');
    let numeric = |digits: &str| digits.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || whole.len() > 1 && whole.starts_with('0') || !numeric(whole) || !numeric(fraction) { return None; }
    let point = usize::from(!fraction.is_empty());
    let plain = &text[..text.len() - unsigned.len() + whole.len() + point + fraction.len()];
    let leading = if whole == "0" { fraction.len() - fraction.trim_start_matches('0').len() } else { 0 };
    let digits = if whole == "0" { fraction.len() - leading } else { whole.len() + fraction.len() };
    // Below 0.000001 the value is written with an exponent. Decimals of at most 15 digits
    // each have a double of their own, so none is written as another.
    (leading <= 5 && (digits <= 15 || digits <= 17 && elected(whole, fraction, digits))).then_some(plain)
}

/// Whether this decimal of 16 or 17 significant digits, `fraction` not ending in 0, is the one
/// elected for its double: no shorter one reads back as it, and none as long is as close.
/// Exact, on a scale where the double is `mantissa x 5^places` and its last bit `5^places`.
fn elected(whole: &str, fraction: &str, digits: usize) -> bool {
    let places = fraction.len() as u32;
    let mut text = Text::new();
    if text.raw(whole.as_bytes()).and_then(|()| text.byte(b'.')).and_then(|()| text.raw(fraction.as_bytes())).is_err() { return false; }
    let Some(value) = text.text().ok().and_then(|t| t.parse::<f64>().ok()) else { return false };
    let (mantissa, binary) = parts(value);
    let Some(shift) = (-binary).checked_sub(places as i32).filter(|shift| (0..=68).contains(shift)) else { return false };
    fn wide(n: impl Into<u128>) -> u128 { n.into() }
    let number = whole.bytes().chain(fraction.bytes()).fold(0, |n, b| n * 10 + wide(b - b'0'));
    let bit = wide(5u8).pow(places); let exact = bit * wide(mantissa);
    // Just above a power of ten, shorter steps begin below it: left to the full election.
    if places == 0 || number < wide(10u8).pow(digits as u32 - 1) + 100 || (number << shift).abs_diff(exact) * 2 >= 1 << shift { return false; }
    // The shorter decimals nearest it are the multiples of ten on both sides.
    let below = (number - number % 10) << shift; let above = below + (10 << shift);
    (exact - below) * 2 > bit && (above - exact) * 2 > bit
}

/// +(value.toFixed(4)), used by creature publication clocks. Multiplying
/// by 10,000 in f64 can move a halfway value across its rounding point.
/// The exact mantissa product fits u128 for every value below 1e21.
pub fn fixed_four_number(x: f64) -> Option<f64> {
    if !x.is_finite() || x.abs() >= 1e21 { return Some(x); }
    let (mantissa, binary) = parts(x);
    let value = mantissa as u128 * 10000;
    let rounded = if binary >= 0 { value.checked_shl(binary as u32)? }
        else { let shift = (-binary) as u32;
            if shift > 128 { 0 } else if shift == 128 { value >> 127 }
            else { (value >> shift) + ((value >> (shift - 1)) & 1) } };
    let mut reverse = [b'0'; 32]; let mut count = 0; let mut value = rounded;
    loop { reverse[count] = b'0' + (value % 10) as u8; count += 1; value /= 10; if value == 0 { break; } }
    // Parsing the exact decimal once avoids double rounding from converting
    // the wide integer to f64 before division by its decimal scale.
    let mut text = Text::new(); if x < 0. { text.byte(b'-').ok()?; }
    for i in (0..count.max(5)).rev() { text.byte(reverse[i]).ok()?; if i == 4 { text.byte(b'.').ok()?; } }
    text.text().ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    // Every text taken as it stands is what the election writes; the shortest texts, which nearly
    // every number of a prepared file has, are taken.
    #[test]
    fn a_number_taken_from_its_own_text_is_the_text_of_its_value() {
        let written = |text: &str| { let x = text.parse::<f64>().unwrap(); if x == 0. && x.is_sign_negative() { "-0".into() } else { crate::numfmt::number_to_string(x) } };
        let mut taken = 0; let (mut shortest_ones, mut refused) = (0, 0); let mut bits = 0.1f64.to_bits();
        let mut check = |text: &str| { if let Some(plain) = plain_number(text) { taken += 1; assert_eq!(plain, written(text), "{text}"); return true; } false };
        for text in ["0", "-0", "-0.0", "0.000", "1.0", "100", "-12.50", "0.000001", "0.30000000000000004", "123456789012345", "9007199254740993", "9007199254740993.5",
            "0.1000000000000000055", "0.10000000000000001", "0.9999999999999999", "0.99999999999999994", "1.0000000000000002", "10.000000000000002", "0.0000012345678901234567",
            "5000000000000000.5", "4503599627370497.5", "2251799813685248.2", "0.5000000000000001", "1024.0000000000002", "72057594037927945", "1e5", "1.5e3"] { check(text); }
        for text in ["01", "", "-", ".5", "1.2.3", "+1", "0.0000001", "1e5", "NaN"] { assert_eq!(plain_number(text), None, "{text}"); }
        for round in 0..5000 {
            bits ^= bits << 13; bits ^= bits >> 7; bits ^= bits << 17;
            // Doubles from about 0.000001 to a million million, written shortest and with 15 to 17 digits.
            let x = f64::from_bits(bits % (60 << 52) + (1003 << 52));
            let shortest = written(&format!("{x}"));
            if x >= 1e-6 { shortest_ones += 1; refused += usize::from(!check(&shortest)); }
            let exponent = format!("{x:e}").split_once('e').unwrap().1.parse::<i32>().unwrap();
            check(&format!("{x:.*}", (15 + round % 4 - exponent).max(0) as usize));
        }
        // A few of the largest lie halfway between two decimals, which only the full election settles.
        assert!(taken > 5000 && refused * 20 < shortest_ones, "{taken} taken, {refused} of {shortest_ones} refused");
    }
    #[test]
    fn retained_digits_match_the_exact_election_across_double_exponents() {
        let mut bits = 8217923123u64; let mut bytes = [0; 32];
        let edge = [0., -0., f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MAX, f64::MIN_POSITIVE,
            f64::from_bits(1), 1e-7, 1e-6, 1e20, 1e21, 1000000000000000100.];
        for x in edge.into_iter().chain((0..100000).map(|_| {
            bits ^= bits << 13; bits ^= bits >> 7; bits ^= bits << 17; f64::from_bits(bits)
        })) {
            let count = json_number_into(x, &mut bytes).expect("bounded double formatting");
            assert_eq!(core::str::from_utf8(&bytes[..count]).unwrap(), crate::numfmt::json_number(x), "bits {:016x}", x.to_bits());
            let expected = crate::numfmt::to_fixed(x, 4.).unwrap().parse::<f64>().unwrap();
            let actual = fixed_four_number(x).unwrap();
            assert!(crate::same_value(actual, expected), "fixed bits {:016x}: {actual:?} != {expected:?}", x.to_bits());
        }
    }
}
