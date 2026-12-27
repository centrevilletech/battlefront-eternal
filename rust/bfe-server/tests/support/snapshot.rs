/// The world fields of one shared snapshot part: id, schema and full payload.
pub fn snapshot_world_fields(part: &[u8]) -> Vec<(u32, u16, Vec<u8>)> {
    assert_eq!(&part[..4], b"BNS1");
    fn read<'a>(part: &'a [u8], at: &mut usize, n: usize) -> &'a [u8] {
        *at += n;
        &part[*at - n..*at]
    }
    let mut at = if part[15] == 0 { 24 } else { 20 };
    let length = u16::from_le_bytes(read(part, &mut at, 2).try_into().unwrap()) as usize;
    let end = at + length;
    let (mut count, mut shift) = (0usize, 0);
    loop {
        let byte = read(part, &mut at, 1)[0];
        count |= usize::from(byte & 127) << shift;
        shift += 7;
        if byte & 128 == 0 {
            break;
        }
    }
    let mut out = Vec::new();
    for _ in 0..count {
        let id = u32::from_le_bytes(read(part, &mut at, 4).try_into().unwrap());
        let schema = u16::from_le_bytes(read(part, &mut at, 2).try_into().unwrap());
        read(part, &mut at, 4);
        let mode = read(part, &mut at, 1)[0];
        if mode == 1 {
            continue;
        }
        let length = u16::from_le_bytes(read(part, &mut at, 2).try_into().unwrap()) as usize;
        let payload = read(part, &mut at, length).to_vec();
        if mode == 0 {
            out.push((id, schema, payload));
        }
    }
    assert!(at <= end);
    out
}
