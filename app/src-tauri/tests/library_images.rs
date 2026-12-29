//! The Library's converted pictures, with the real helper (`pinakin-app
//! --decode-image`). TIFF decodes everywhere. HEIC and JPEG XL depend on what
//! is installed, so their test accepts either outcome and prints which it got.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use pinakin_app::library_images::{Kind, LibraryImages, Limits};
use pinakin_core::Config;
use pinakin_core::config::Library;

const HEIC: &[u8] = include_bytes!("../samples/sample.heic");
const TIFF: &[u8] = include_bytes!("../samples/sample.tif");
const JXL: &[u8] = include_bytes!("../samples/sample.jxl");
const APP: &str = env!("CARGO_BIN_EXE_pinakin-app");

struct Fixture {
    photos: PathBuf,
    cache: PathBuf,
    config: Config,
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (photos, cache) = (root.join("photos"), root.join("cache"));
        fs::create_dir(&photos).unwrap();
        let config = Config { library: Library { folders: vec![photos.clone()] }, ..Config::default() };
        Fixture { photos, cache, config, tmp }
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.photos.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn images(&self, limits: Limits) -> LibraryImages {
        LibraryImages::new(Some(self.cache.clone()), APP.into(), limits)
    }

    /// A helper that runs `script` in place of the decoder.
    fn fake(&self, script: &str, limits: Limits) -> LibraryImages {
        let program = self.tmp.path().join("fake");
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        LibraryImages::new(Some(self.cache.clone()), program, limits)
    }

    fn cached(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(&self.cache) else { return Vec::new() };
        entries.map(|e| e.unwrap().path()).collect()
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn code(images: &LibraryImages, path: &Path, config: &Config) -> String {
    images.converted(path, config).unwrap_err().code
}

#[test]
fn a_tiff_is_converted_once_and_kept_privately() {
    let f = Fixture::new();
    let photo = f.file("scan.TIFF", TIFF);
    let images = f.images(Limits::default());
    let first = images.converted(&photo, &f.config).unwrap();
    assert_eq!(first.kind, Kind::Jpeg);
    let picture = image::load_from_memory(&first.bytes).unwrap();
    assert_eq!((picture.width(), picture.height()), (64, 64));
    let cached = f.cached();
    assert_eq!(cached.len(), 1);
    assert_eq!((mode(&f.cache), mode(&cached[0])), (0o700, 0o600));
    // A second request doesn't decode: a decoder that always fails shows it.
    assert_eq!(f.fake("exit 1", Limits::default()).converted(&photo, &f.config).unwrap().bytes, first.bytes);
}

#[test]
fn a_changed_file_is_converted_again() {
    let f = Fixture::new();
    let photo = f.file("scan.tif", TIFF);
    let images = f.images(Limits::default());
    images.converted(&photo, &f.config).unwrap();
    fs::File::options()
        .write(true)
        .open(&photo)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(10))
        .unwrap();
    images.converted(&photo, &f.config).unwrap();
    assert_eq!(f.cached().len(), 2);
}

#[test]
fn the_cache_stays_within_its_size() {
    let f = Fixture::new();
    let a = f.file("a.tif", TIFF);
    let size = f.images(Limits::default()).converted(&a, &f.config).unwrap().bytes.len() as u64;
    let room_for_one = f.images(Limits { cache: size + 1, ..Limits::default() });
    room_for_one.converted(&f.file("b.tif", TIFF), &f.config).unwrap();
    assert_eq!(f.cached().len(), 1);
    // Larger than the whole cache: shown, not kept.
    let no_room = f.images(Limits { cache: size - 1, ..Limits::default() });
    no_room.converted(&f.file("c.tif", TIFF), &f.config).unwrap();
    assert_eq!(f.cached().len(), 1);
}

#[test]
fn the_folder_list_is_checked_before_the_cache() {
    let mut f = Fixture::new();
    let photo = f.file("scan.tif", TIFF);
    let images = f.images(Limits::default());
    images.converted(&photo, &f.config).unwrap();
    let outside = f.tmp.path().join("secret.tif");
    fs::write(&outside, TIFF).unwrap();
    let link = f.photos.join("link.tif");
    symlink(&outside, &link).unwrap();
    assert_eq!(code(&images, &outside, &f.config), "path_not_allowed");
    assert_eq!(code(&images, &link, &f.config), "path_not_allowed");
    f.config.library.folders.clear();
    assert_eq!(code(&images, &photo, &f.config), "path_not_allowed");
    assert_eq!(images.original(&photo, &f.config).unwrap_err().code, "path_not_allowed");
}

#[test]
fn damaged_and_misnamed_files_are_errors_and_the_next_one_works() {
    let f = Fixture::new();
    let images = f.images(Limits::default());
    let png = b"\x89PNG\r\n\x1a\nxxxx";
    for (name, bytes) in [
        ("empty.tif", &b""[..]),
        ("text.jxl", b"just some words"),
        ("png.heic", png),
        ("tiff.png", TIFF),
        ("jxl.tif", JXL),
    ] {
        let path = f.file(name, bytes);
        assert_eq!(code(&images, &path, &f.config), "not_that_image", "{name}");
    }
    assert_eq!(code(&images, &f.file("short.tif", &TIFF[..40]), &f.config), "image_damaged");
    assert!(f.cached().is_empty());
    assert!(images.converted(&f.file("good.tif", TIFF), &f.config).is_ok());
}

#[test]
fn web_formats_are_given_as_they_are_and_never_converted() {
    let f = Fixture::new();
    let images = f.images(Limits::default());
    let bytes = b"\x89PNG\r\n\x1a\nxxxx";
    let png = f.file("a.png", bytes);
    let original = images.original(&png, &f.config).unwrap();
    assert_eq!((original.kind, original.bytes.as_slice()), (Kind::Png, &bytes[..]));
    assert_eq!(code(&images, &png, &f.config), "image_unreadable");
}

#[test]
fn a_missing_decoder_is_named() {
    let f = Fixture::new();
    let images = f.fake("exit 1", Limits::default());
    for (name, bytes, format) in
        [("a.heic", HEIC, "HEIC"), ("a.jxl", JXL, "JPEG XL"), ("a.tif", TIFF, "TIFF")]
    {
        let error = images.converted(&f.file(name, bytes), &f.config).unwrap_err();
        assert_eq!(error.code, "decoder_missing");
        assert!(error.message.contains(format), "{}", error.message);
    }
    assert!(f.cached().is_empty());
}

#[test]
fn a_decoder_that_hangs_floods_or_refuses_the_size_is_stopped() {
    let f = Fixture::new();
    let photo = f.file("a.tif", TIFF);
    let quick = Limits { timeout: Duration::from_millis(500), ..Limits::default() };
    // The sleep is a child of the shell, so the whole group has to go.
    let started = std::time::Instant::now();
    assert_eq!(code(&f.fake("sleep 30; echo", quick), &photo, &f.config), "decode_timeout");
    assert!(started.elapsed() < Duration::from_secs(10));
    let small = Limits { output: 1000, ..Limits::default() };
    assert_eq!(code(&f.fake("exec head -c 5000 /dev/zero", small), &photo, &f.config), "decoder_missing");
    assert_eq!(code(&f.fake("exit 3", Limits::default()), &photo, &f.config), "image_too_large");
    assert!(f.cached().is_empty());
}

#[test]
fn heic_and_jpeg_xl_open_or_say_the_decoder_is_missing() {
    let f = Fixture::new();
    let images = f.images(Limits::default());
    for (name, bytes) in [("a.heic", HEIC), ("a.jxl", JXL)] {
        match images.converted(&f.file(name, bytes), &f.config) {
            Ok(picture) => {
                assert_eq!(picture.kind, Kind::Jpeg);
                eprintln!("{name}: decoded");
            }
            Err(e) => {
                assert_eq!(e.code, "decoder_missing");
                eprintln!("{name}: no decoder here");
            }
        }
    }
}
