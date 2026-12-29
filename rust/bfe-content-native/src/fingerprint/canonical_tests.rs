use super::{digest, json, json_digest, parsed, serialize};

fn compare(bytes: &[u8]) {
    let old = parsed(bytes).and_then(|value| serialize(&value));
    let mut text = Vec::new();
    if json::canonical(bytes, |piece| text.extend_from_slice(piece.as_bytes())) {
        assert_eq!(Ok(&text), old.as_ref(), "{bytes:?}");
    } else {
        // An overflowing number can be hidden by a later duplicate key. In
        // that case the value-based fallback still has to accept the file.
        assert!(text.is_empty());
    }
    assert_eq!(json_digest(bytes), old.map(|v| digest(&v)), "{bytes:?}");
}

#[test]
fn text_and_value_fingerprints_agree_on_generated_and_damaged_files() {
    for doc in [
        r#"[-0,-0.0,-0e999,1e5,1.2300E+10,1e-7,0.000001,1e21,1e20,9007199254740993]"#,
        r#"[1.7976931348623157e308,5e-324,-1e-9999,2.2250738585072014e-308,0.500000000000000055511151231257827021181583404541015625]"#,
        r#"{"x":1e999,"\u0078":0}"#, r#"{"x":0,"x":1e999}"#,
        r#"{"\ud800\udc00":"\b\f\n\r\t\/\\\"","\ue000":1,"𐀀":"\u0000","10":0,"2":null}"#,
        r#""\ud800""#, r#""\udc00""#, r#"{"\ud800":1}"#, "\u{feff}{}", " \t\r\n[true,false,null] ",
    ] {
        compare(doc.as_bytes());
    }
    compare(b"{\"\xff\":\"\xed\xa0\x80\"}");
    compare(b"\xf0\x9f");
    for depth in 255..=258 {
        for (start, end) in [("[", "]"), ("{\"x\":", "}")] {
            compare(format!("{}0{}", start.repeat(depth), end.repeat(depth)).as_bytes());
        }
    }
    let mut seed = 4231u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as usize
    };
    for i in 0..512 {
        let digits = format!("{}{:09}{:09}", 1 + next() % 9, next() % 1000000000, next() % 1000000000);
        let point = next() % 14 + 1;
        let number = format!("{}.{}", &digits[..point], &digits[point..15 + i % 5]);
        let mut doc = format!(r#"{{"z":[null,{{"b":-{number},"a":{}e{}}}],"a":"é\uD83D\uDE00""#, next(), next() % 30);
        for _ in 0..16 {
            doc.push_str(&format!(",\"k{}\":{}", next() % 17, next()));
        }
        doc.push('}');
        let mut bytes = doc.into_bytes();
        compare(&bytes);
        compare(&bytes[..next() % bytes.len()]);
        for _ in 0..4 {
            let at = next() % bytes.len();
            let old = bytes[at];
            bytes[at] = [b'\\', b'"', b']', b' ', 0xff, b'0', b'e', 0][next() % 8];
            compare(&bytes);
            bytes[at] = old;
        }
    }
}

#[test]
fn same_size_repairs_and_replacements_refresh_both_map_views() {
    use bfe_content::files::{DirFiles, Files};
    use std::fs;

    let root = std::env::temp_dir().join(format!("bfe-map-update-{}", std::process::id()));
    fs::create_dir_all(root.join("maps/mod")).unwrap();
    let path = "maps/mod/map.json";
    let map = root.join(path);
    let files = || DirFiles::from_resolved_root(&root, super::GameFamily::Swbf1);
    let read = |disk: &DirFiles| {
        let query = "?map=mod&side=blue";
        (super::hash(disk, query).unwrap(), super::play::hash(disk, query).unwrap())
    };
    let write = |file: &std::path::Path, at, plant| {
        let padding = " ".repeat(1024 * 1024);
        fs::write(file, format!(r#"{{"x":{at},"foliage":{{"instances":[{plant}{padding}]}}}}"#)).unwrap();
    };
    write(&map, 1, 2);
    let modified = fs::metadata(&map).unwrap().modified().unwrap();
    let restore = |file: &std::path::Path| fs::File::options().write(true).open(file).unwrap().set_modified(modified).unwrap();
    let original = read(&files());
    let snapshot = files();
    snapshot.read_played(path).unwrap();
    write(&map, 1, 3);
    restore(&map);
    let moved = read(&files());
    assert_ne!(original.0, moved.0);
    assert_eq!(original.1, moved.1);
    assert_eq!(read(&snapshot), original);

    let staged = root.join("new.json");
    write(&staged, 4, 3);
    restore(&staged);
    fs::rename(staged, &map).unwrap();
    let replaced = read(&files());
    assert_ne!(moved.0, replaced.0);
    assert_ne!(moved.1, replaced.1);
    write(&map, 1, 2);
    restore(&map);
    assert_eq!(read(&files()), original);
    fs::remove_dir_all(root).unwrap();
}
