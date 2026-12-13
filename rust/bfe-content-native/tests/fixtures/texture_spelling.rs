use super::{Directory, Library};
use bfe_render::texture_format::Format;
use std::fs;

#[test]
fn copied_content_keeps_asset_ids_and_the_requested_storage_format() {
    let dir = Directory::new();
    let folder = dir.0.join("maps/sky/textures");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("SKY.png"),
        include_bytes!("../../../../tests/fixtures/renderer-textures/opaque.png"),
    )
    .unwrap();
    fs::write(
        folder.join("Sky.KTX2"),
        include_bytes!("../../../../tests/fixtures/renderer-textures/opaque.ktx2"),
    )
    .unwrap();
    fs::write(
        folder.join("ktx2.json"),
        br#"{"files":{"sky.png":{"ktx2":"sky.ktx2"},"SKY.png":{"ktx2":"SKY.ktx2"}}}"#,
    )
    .unwrap();
    let png = "maps/sky/textures/sky.png";
    let mut plain = Library::new(&dir.0, false, 16, 2).unwrap();
    let a = plain.load(png).unwrap();
    assert_eq!(plain.images[a].format, Format::Rgba);
    assert_eq!(plain.images[a].path, png);
    let mut packed = Library::new(&dir.0, true, 16, 2).unwrap();
    let b = packed.load(png).unwrap();
    assert_eq!(packed.load(png).unwrap(), b);
    assert_eq!(packed.images[b].format, Format::Bc7);
    assert_eq!(packed.images[b].path, "maps/sky/textures/sky.ktx2");
    assert_eq!(packed.cpu_pixels(b).unwrap().as_ref(), plain.images[a].data);
    assert_eq!(
        packed.read(&format!("{png}?v=5")).unwrap(),
        fs::read(folder.join("SKY.png")).unwrap()
    );
}

#[test]
fn exact_files_win_and_ambiguous_or_unrelated_names_do_not_fold() {
    let dir = Directory::new();
    let folder = dir.0.join("textures");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("Sky.png"), [1]).unwrap();
    if folder.join("sky.png").exists() {
        return; // This volume cannot hold distinct spellings.
    }
    fs::write(folder.join("SKY.png"), [2]).unwrap();
    fs::write(folder.join("Sky.webp"), [3]).unwrap();
    fs::write(folder.join("Code.json"), [4]).unwrap();
    fs::write(dir.0.join("images/Sky.png"), [5]).unwrap();
    let library = Library::new(&dir.0, false, 16, 0).unwrap();
    assert!(library
        .read("textures/sky.png")
        .unwrap_err()
        .contains("ambiguous"));
    assert_eq!(library.read("textures/Sky.png").unwrap(), [1]);
    assert_eq!(library.read("textures/SKY.png").unwrap(), [2]);
    assert_eq!(library.read("textures/sky.webp").unwrap(), [3]);
    assert!(library.read("textures/code.json").is_err());
    assert!(library.read("images/sky.png").is_err());
    assert!(library.read("textures/../textures/sky.webp").is_err());
}

#[cfg(unix)]
#[test]
fn case_fallback_cannot_follow_a_leaf_or_directory_out_of_the_library() {
    use std::os::unix::fs::symlink;
    let dir = Directory::new();
    let other = Directory::new();
    fs::create_dir(dir.0.join("textures")).unwrap();
    let outside = other.0.join("Sky.png");
    fs::write(&outside, [17]).unwrap();
    symlink(&outside, dir.0.join("textures/Sky.png")).unwrap();
    symlink(&other.0, dir.0.join("images/textures")).unwrap();
    let library = Library::new(&dir.0, false, 16, 0).unwrap();
    for name in [
        "textures/Sky.png",
        "textures/sky.png",
        "images/textures/sky.png",
    ] {
        assert!(library.read(name).unwrap_err().contains("escapes"));
    }
}
