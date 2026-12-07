//! The tests, and the first two modules are the ones that matter: an address
//! that cannot spell a path, and a store that proves it on a real disk.

use std::path::{Path, PathBuf};

use crate::key::{HashKey, ObjectKey};
use crate::local::LocalDisk;
use crate::meta::{ContentType, Filename, ObjectInfo};
use crate::rt::block_on;
use crate::spec::{CropAnchor, VariantMode, VariantSpec};
use crate::storage::Storage;
use crate::token::{FileTokenKey, FileTokens};
use crate::StorageError;

/// Every way a person has ever tried to leave a directory.
const TRAVERSALS: &[&str] = &[
    "../../etc/passwd",
    "../../../../../../../../etc/passwd",
    "..",
    ".",
    "./",
    "../",
    "..\\..\\windows\\system32\\config\\sam",
    "....//....//etc/passwd",
    "..;/etc/passwd",
    "%2e%2e%2f%2e%2e%2fetc%2fpasswd",
    "%2E%2E/%2E%2E/etc/passwd",
    "..%252f..%252fetc",
    "%c0%ae%c0%ae/etc/passwd",
    "..%c0%af..%c0%afetc%c0%afpasswd",
    "/etc/passwd",
    "/",
    "//etc/passwd",
    "\\\\server\\share\\secret",
    "C:\\Windows\\win.ini",
    "c:/windows/win.ini",
    "file:///etc/passwd",
    "\u{ff0e}\u{ff0e}/etc/passwd",
    "\u{2215}etc\u{2215}passwd",
    "etc/passwd\u{0}.png",
    "\0",
    "\n../etc/passwd",
    "a/../../b",
    "~/.ssh/id_rsa",
    "$HOME/.ssh/id_rsa",
];

mod addresses {
    use super::*;

    #[test]
    fn no_traversal_parses_as_an_address() {
        for attempt in TRAVERSALS {
            assert!(
                matches!(ObjectKey::parse(attempt), Err(StorageError::InvalidKey)),
                "{attempt:?} parsed as an address"
            );
        }
    }

    #[test]
    fn only_sixty_four_lowercase_hex_parses() {
        let valid = "0".repeat(64);
        assert!(ObjectKey::parse(&valid).is_ok());
        for bad in [
            "",
            "0",
            &"0".repeat(63),
            &"0".repeat(65),
            &"z".repeat(64),
            &"A".repeat(64),
            &format!("{}/", "0".repeat(63)),
            &format!("{}.", "0".repeat(63)),
            &format!(" {}", "0".repeat(64)),
        ] {
            assert!(
                ObjectKey::parse(bad).is_err(),
                "{bad:?} parsed as an address"
            );
        }
    }

    #[test]
    fn the_hex_form_is_always_sixty_four_safe_characters() {
        // The structural claim, stated as a property: whatever the bytes, the
        // rendering is drawn from one closed, path-safe alphabet.
        for seed in 0u8..=255 {
            let key = ObjectKey::of(&[seed; 7]);
            let hex = key.to_hex();
            assert_eq!(hex.len(), 64);
            assert!(hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
            assert_eq!(ObjectKey::parse(&hex).unwrap(), key);
        }
    }

    #[test]
    fn content_addressing_dedupes_and_verifies() {
        let a = ObjectKey::of(b"hello");
        let b = ObjectKey::of(b"hello");
        assert_eq!(a, b);
        assert_ne!(a, ObjectKey::of(b"hellp"));
        assert!(a.verifies(b"hello"));
        assert!(!a.verifies(b"hellp"));
    }

    #[test]
    fn a_keyed_address_still_dedupes_but_cannot_be_guessed() {
        let key = HashKey::from_secret(b"deployment secret");
        let other = HashKey::from_secret(b"another deployment");
        assert_eq!(
            ObjectKey::keyed(&key, b"hello"),
            ObjectKey::keyed(&key, b"hello")
        );
        // Without the key, the file in hand does not give you the address.
        assert_ne!(ObjectKey::keyed(&key, b"hello"), ObjectKey::of(b"hello"));
        assert_ne!(
            ObjectKey::keyed(&key, b"hello"),
            ObjectKey::keyed(&other, b"hello")
        );
        // And the integrity check is for plain addressing only, which is what
        // its documentation says.
        assert!(!ObjectKey::keyed(&key, b"hello").verifies(b"hello"));
    }

    #[test]
    fn a_random_address_does_not_dedupe() {
        let a = ObjectKey::random().unwrap();
        let b = ObjectKey::random().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn the_address_is_an_etag() {
        let key = ObjectKey::of(b"hello");
        assert_eq!(key.etag(), format!("\"{}\"", key.to_hex()));
    }

    #[test]
    fn a_secret_is_not_printed() {
        assert_eq!(
            format!("{:?}", HashKey::from_secret(b"s")),
            "HashKey(<redacted>)"
        );
        assert_eq!(
            format!("{:?}", FileTokenKey::from_secret(b"s")),
            "FileTokenKey(<redacted>)"
        );
    }
}

mod filenames {
    use super::*;

    #[test]
    fn a_traversal_cannot_survive_sanitising() {
        for attempt in TRAVERSALS {
            if let Some(name) = Filename::sanitise(attempt) {
                let text = name.as_str();
                assert!(!text.contains('/'), "{attempt:?} kept a separator");
                assert!(!text.contains('\\'), "{attempt:?} kept a separator");
                assert!(!text.starts_with('.'), "{attempt:?} kept a leading dot");
                assert!(!text.contains('\0'), "{attempt:?} kept a NUL");
                assert!(!text.chars().any(char::is_control));
                assert!(text.len() <= crate::MAX_FILENAME_LEN);
            }
        }
        assert_eq!(
            Filename::sanitise("../../etc/passwd").unwrap().as_str(),
            "etcpasswd"
        );
        assert_eq!(
            Filename::sanitise("..").map(|n| n.as_str().to_string()),
            None
        );
        assert_eq!(
            Filename::sanitise("/").map(|n| n.as_str().to_string()),
            None
        );
    }

    #[test]
    fn a_right_to_left_override_is_removed() {
        // `exe\u{202e}gnp.txt` renders as `exetxt.png` in a file listing.
        let name = Filename::sanitise("invoice\u{202e}gnp.exe").unwrap();
        assert_eq!(name.as_str(), "invoicegnp.exe");
    }

    #[test]
    fn a_long_name_is_truncated_rather_than_refused() {
        let name = Filename::sanitise(&"a".repeat(10_000)).unwrap();
        assert_eq!(name.as_str().len(), crate::MAX_FILENAME_LEN);
    }

    #[test]
    fn an_extension_is_lowercased() {
        assert_eq!(
            Filename::sanitise("Photo.JPEG").unwrap().extension(),
            Some("jpeg".to_string())
        );
        assert_eq!(Filename::sanitise("plain").unwrap().extension(), None);
    }
}

mod content_types {
    use super::*;

    #[test]
    fn a_header_injection_is_not_a_media_type() {
        for attempt in [
            "text/html\r\nX-Evil: 1",
            "text/html\nSet-Cookie: a=b",
            "text/html\0",
            "text/ html",
            "texthtml",
            "/html",
            "text/",
            "",
            "   ",
            "text/html; charset=\"utf-8\r\n\"",
        ] {
            assert!(
                ContentType::parse(attempt).is_none(),
                "{attempt:?} parsed as a media type"
            );
        }
    }

    #[test]
    fn the_essence_is_lowercased_and_parameters_are_kept() {
        let ct = ContentType::parse("TEXT/Plain; Charset=UTF-8").unwrap();
        assert_eq!(ct.as_str(), "text/plain; charset=UTF-8");
        assert_eq!(ct.essence(), "text/plain");
        assert!(!ct.is_safe_to_inline());
    }

    #[test]
    fn sniffing_knows_four_formats_and_no_more() {
        assert_eq!(
            ContentType::sniff(b"\x89PNG\r\n\x1a\n...")
                .unwrap()
                .as_str(),
            "image/png"
        );
        assert_eq!(
            ContentType::sniff(b"\xff\xd8\xff\xe0").unwrap().as_str(),
            "image/jpeg"
        );
        assert_eq!(
            ContentType::sniff(b"GIF89a....").unwrap().as_str(),
            "image/gif"
        );
        assert_eq!(
            ContentType::sniff(b"RIFF\0\0\0\0WEBPVP8 ")
                .unwrap()
                .as_str(),
            "image/webp"
        );
        assert!(ContentType::sniff(b"<!DOCTYPE html>").is_none());
        assert!(ContentType::sniff(b"").is_none());
        assert!(ContentType::sniff(b"\x89PN").is_none());
    }

    #[test]
    fn only_images_are_inline_safe() {
        assert!(ContentType::parse("image/png").unwrap().is_safe_to_inline());
        assert!(!ContentType::parse("text/html").unwrap().is_safe_to_inline());
        assert!(!ContentType::parse("image/svg+xml")
            .unwrap()
            .is_safe_to_inline());
        assert!(!ContentType::octet_stream().is_safe_to_inline());
    }
}

mod specs {
    use super::*;

    #[test]
    fn the_whole_syntax_parses() {
        let cases = [
            ("100x200", 100, 200, VariantMode::Crop(CropAnchor::Centre)),
            ("100x200t", 100, 200, VariantMode::Crop(CropAnchor::Top)),
            ("100x200b", 100, 200, VariantMode::Crop(CropAnchor::Bottom)),
            ("100x200f", 100, 200, VariantMode::Fit),
            ("0x200", 0, 200, VariantMode::Scale),
            ("100x0", 100, 0, VariantMode::Scale),
            ("1x1", 1, 1, VariantMode::Crop(CropAnchor::Centre)),
        ];
        for (text, width, height, mode) in cases {
            let spec = VariantSpec::parse(text).unwrap();
            assert_eq!(
                (spec.width(), spec.height(), spec.mode()),
                (width, height, mode)
            );
            // The canonical spelling is what the cache path uses, so it has to
            // round-trip exactly.
            assert_eq!(spec.to_string(), text);
        }
    }

    #[test]
    fn nothing_else_parses() {
        for attempt in [
            "",
            "x",
            "100",
            "100x",
            "x100",
            "0x0",
            "100x200z",
            "100x200T",
            "100x200ff",
            "100x200 ",
            " 100x200",
            "+100x200",
            "-100x200",
            "100X200",
            "100x200x300",
            "007x200",
            "00x200",
            "0100x200",
            "100x0t",
            "0x200f",
            "99999x1",
            "5000x5000",
            "1e3x200",
            "100x200%2f..",
            "../../etc/passwd",
            "100x200/../../etc",
            "100x200\0",
            "100x200\n",
        ] {
            assert!(
                VariantSpec::parse(attempt).is_err(),
                "{attempt:?} parsed as a size"
            );
        }
        for attempt in TRAVERSALS {
            assert!(
                VariantSpec::parse(attempt).is_err(),
                "{attempt:?} parsed as a size"
            );
        }
    }

    #[test]
    fn the_constructor_checks_what_the_parser_checks() {
        assert!(VariantSpec::new(10, 10, VariantMode::Fit).is_ok());
        assert!(VariantSpec::new(0, 10, VariantMode::Scale).is_ok());
        assert!(VariantSpec::new(0, 0, VariantMode::Scale).is_err());
        assert!(VariantSpec::new(10, 10, VariantMode::Scale).is_err());
        assert!(VariantSpec::new(0, 10, VariantMode::Fit).is_err());
        assert!(VariantSpec::new(crate::MAX_VARIANT_DIM + 1, 10, VariantMode::Fit).is_err());
    }

    #[test]
    fn a_rendered_spec_is_always_one_safe_path_component() {
        for width in [0u32, 1, 7, 4096] {
            for height in [0u32, 1, 7, 4096] {
                for mode in [
                    VariantMode::Crop(CropAnchor::Centre),
                    VariantMode::Crop(CropAnchor::Top),
                    VariantMode::Crop(CropAnchor::Bottom),
                    VariantMode::Fit,
                    VariantMode::Scale,
                ] {
                    if let Ok(spec) = VariantSpec::new(width, height, mode) {
                        let text = spec.to_string();
                        assert!(text
                            .bytes()
                            .all(|b| b.is_ascii_digit() || matches!(b, b'x' | b't' | b'b' | b'f')));
                        assert_eq!(VariantSpec::parse(&text).unwrap(), spec);
                    }
                }
            }
        }
    }
}

mod disk {
    use super::*;

    fn store() -> (tempfile::TempDir, LocalDisk) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let store = LocalDisk::open(dir.path()).expect("a store");
        (dir, store)
    }

    fn walk(dir: &Path, into: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("readable") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                walk(&path, into);
            } else {
                into.push(path);
            }
        }
    }

    #[test]
    fn an_object_round_trips() {
        let (_dir, store) = store();
        let about = ObjectInfo::new()
            .with_filename("holiday.png")
            .with_declared_type("image/png");
        let key = store
            .put_blocking(b"\x89PNG\r\n\x1a\nbody", &about)
            .unwrap();

        assert!(store.exists_blocking(&key).unwrap());
        assert_eq!(store.get_blocking(&key).unwrap(), b"\x89PNG\r\n\x1a\nbody");

        let meta = store.meta_blocking(&key).unwrap();
        assert_eq!(meta.key, key);
        assert_eq!(meta.size, 12);
        assert_eq!(meta.content_type.as_str(), "image/png");
        assert_eq!(meta.filename.unwrap().as_str(), "holiday.png");

        store.delete_blocking(&key).unwrap();
        assert!(!store.exists_blocking(&key).unwrap());
        assert!(matches!(
            store.get_blocking(&key),
            Err(StorageError::NotFound)
        ));
        assert!(matches!(
            store.meta_blocking(&key),
            Err(StorageError::NotFound)
        ));
        // Idempotent, because a retried delete must not fail.
        store.delete_blocking(&key).unwrap();
    }

    #[test]
    fn a_user_supplied_name_never_leaves_the_root() {
        let (dir, store) = store();
        let root = store.root().to_path_buf();
        for attempt in TRAVERSALS {
            let about = ObjectInfo::new()
                .with_filename(attempt)
                .with_declared_type("text/html");
            let key = store
                .put_blocking(format!("payload for {attempt}").as_bytes(), &about)
                .unwrap();
            let spec = VariantSpec::parse("10x10").unwrap();
            store.put_variant_blocking(&key, spec, b"derived").unwrap();
        }

        let mut files = Vec::new();
        walk(&root, &mut files);
        assert!(!files.is_empty());
        for path in &files {
            assert!(path.starts_with(&root), "{path:?} escaped the root");
            // Every component below the root is hex, a fixed directory name, a
            // metadata sidecar or a cache name. Nothing a client sent.
            for component in path.strip_prefix(&root).unwrap().components() {
                let text = component.as_os_str().to_string_lossy().to_string();
                let text = text.strip_suffix(".meta").unwrap_or(&text).to_string();
                let allowed =
                    matches!(text.as_str(), "objects" | "variants" | "tmp" | ".gitignore")
                        || text.bytes().all(|b| b.is_ascii_hexdigit())
                        || text == VariantSpec::parse("10x10").unwrap().cache_name();
                assert!(allowed, "{text:?} is not a name this crate generates");
            }
        }
        // And the obvious end of it: nothing called `passwd`, anywhere.
        assert!(!files
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "passwd")));
        // Nor did anything appear beside the root.
        let mut siblings = Vec::new();
        walk(dir.path(), &mut siblings);
        assert_eq!(siblings.len(), files.len());
    }

    #[test]
    fn identical_content_is_stored_once_and_keeps_the_first_metadata() {
        let (_dir, store) = store();
        let first = ObjectInfo::new()
            .with_filename("mine.pdf")
            .with_declared_type("application/pdf");
        let second = ObjectInfo::new()
            .with_filename("yours.html")
            .with_declared_type("text/html");

        let a = store.put_blocking(b"shared bytes", &first).unwrap();
        let b = store.put_blocking(b"shared bytes", &second).unwrap();
        assert_eq!(a, b);

        // The second uploader must not be able to change what the first
        // person's file is served as.
        let meta = store.meta_blocking(&a).unwrap();
        assert_eq!(meta.filename.unwrap().as_str(), "mine.pdf");
        assert_eq!(meta.content_type.as_str(), "application/pdf");

        let mut files = Vec::new();
        walk(&store.root().join("objects"), &mut files);
        assert_eq!(files.len(), 2, "one object and one sidecar");
    }

    #[test]
    fn the_content_decides_the_media_type() {
        let (_dir, store) = store();
        // A PNG labelled as HTML is served as a PNG.
        let lying = ObjectInfo::new().with_declared_type("text/html");
        let key = store.put_blocking(b"\x89PNG\r\n\x1a\nx", &lying).unwrap();
        assert_eq!(
            store.meta_blocking(&key).unwrap().content_type.as_str(),
            "image/png"
        );

        // Something unrecognised keeps the declared type, and the serving half
        // is told not to render it inline.
        let declared = ObjectInfo::new().with_declared_type("application/pdf");
        let key = store.put_blocking(b"%PDF-1.7", &declared).unwrap();
        let meta = store.meta_blocking(&key).unwrap();
        assert_eq!(meta.content_type.as_str(), "application/pdf");
        assert!(!meta.content_type.is_safe_to_inline());

        // Nothing claimed and nothing recognised.
        let key = store.put_blocking(b"anything", &ObjectInfo::new()).unwrap();
        assert_eq!(
            store.meta_blocking(&key).unwrap().content_type.as_str(),
            "application/octet-stream"
        );
    }

    #[test]
    fn a_keyed_store_addresses_differently_but_behaves_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalDisk::open(dir.path())
            .unwrap()
            .with_hash_key(HashKey::from_secret(b"deployment secret"));
        let key = store.put_blocking(b"hello", &ObjectInfo::new()).unwrap();
        assert_ne!(key, ObjectKey::of(b"hello"));
        assert_eq!(store.address_of(b"hello"), key);
        assert_eq!(store.get_blocking(&key).unwrap(), b"hello");
        // The plain address of the same bytes is not stored, which is the
        // whole point: holding the file does not tell you where it lives.
        assert!(!store.exists_blocking(&ObjectKey::of(b"hello")).unwrap());
    }

    #[test]
    fn a_caller_chosen_address_does_not_dedupe() {
        let (_dir, store) = store();
        let a = ObjectKey::random().unwrap();
        let b = ObjectKey::random().unwrap();
        store
            .put_at_blocking(&a, b"same", &ObjectInfo::new())
            .unwrap();
        store
            .put_at_blocking(&b, b"same", &ObjectInfo::new())
            .unwrap();
        assert_eq!(store.get_blocking(&a).unwrap(), b"same");
        assert_eq!(store.get_blocking(&b).unwrap(), b"same");
        store.delete_blocking(&a).unwrap();
        // Deleting one leaves the other, which is what a random address buys.
        assert!(store.exists_blocking(&b).unwrap());
    }

    #[test]
    fn an_existing_address_is_never_overwritten() {
        let (_dir, store) = store();
        let key = ObjectKey::random().unwrap();
        store
            .put_at_blocking(&key, b"first", &ObjectInfo::new())
            .unwrap();
        store
            .put_at_blocking(&key, b"second", &ObjectInfo::new())
            .unwrap();
        assert_eq!(store.get_blocking(&key).unwrap(), b"first");
    }

    #[test]
    fn deleting_an_object_deletes_its_variants() {
        let (_dir, store) = store();
        let key = store.put_blocking(b"source", &ObjectInfo::new()).unwrap();
        let spec = VariantSpec::parse("50x50t").unwrap();
        store.put_variant_blocking(&key, spec, b"thumb").unwrap();
        assert_eq!(
            store.get_variant_blocking(&key, spec).unwrap(),
            Some(b"thumb".to_vec())
        );

        store.delete_blocking(&key).unwrap();
        // A thumbnail of a deleted document is still the document.
        assert_eq!(store.get_variant_blocking(&key, spec).unwrap(), None);
    }

    #[test]
    fn a_missing_variant_is_not_an_error() {
        let (_dir, store) = store();
        let key = store.put_blocking(b"source", &ObjectInfo::new()).unwrap();
        let spec = VariantSpec::parse("10x10f").unwrap();
        assert_eq!(store.get_variant_blocking(&key, spec).unwrap(), None);
    }

    #[test]
    fn nothing_is_left_in_the_temporary_directory() {
        let (_dir, store) = store();
        for i in 0..20 {
            store
                .put_blocking(format!("body {i}").as_bytes(), &ObjectInfo::new())
                .unwrap();
        }
        let mut leftovers = Vec::new();
        walk(&store.root().join("tmp"), &mut leftovers);
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_store_is_not_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, store) = store();
        let key = store.put_blocking(b"private", &ObjectInfo::new()).unwrap();
        let mut files = Vec::new();
        walk(store.root(), &mut files);
        assert!(!files.is_empty());
        for path in files {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{path:?} is readable by others");
        }
        let mode = std::fs::metadata(store.root().join("objects"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
        let _ = key;
    }

    #[test]
    fn the_trait_works_through_a_trait_object() {
        let dir = tempfile::tempdir().unwrap();
        let store: std::sync::Arc<dyn Storage> =
            std::sync::Arc::new(LocalDisk::open(dir.path()).unwrap());
        block_on(async {
            let key = store
                .put(b"\x89PNG\r\n\x1a\nx", &ObjectInfo::new())
                .await
                .unwrap();
            assert!(store.exists(&key).await.unwrap());
            assert_eq!(store.get(&key).await.unwrap(), b"\x89PNG\r\n\x1a\nx");
            assert_eq!(store.meta(&key).await.unwrap().size, 9);
            let spec = VariantSpec::parse("8x8").unwrap();
            assert_eq!(store.get_variant(&key, spec).await.unwrap(), None);
            store.put_variant(&key, spec, b"thumb").await.unwrap();
            assert_eq!(
                store.get_variant(&key, spec).await.unwrap(),
                Some(b"thumb".to_vec())
            );
            store.delete(&key).await.unwrap();
            assert!(!store.exists(&key).await.unwrap());
        });
    }

    #[test]
    fn concurrent_puts_of_one_file_agree() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(LocalDisk::open(dir.path()).unwrap());
        let keys: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let store = std::sync::Arc::clone(&store);
                    scope.spawn(move || {
                        store
                            .put_blocking(b"the same bytes", &ObjectInfo::new())
                            .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(keys.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(store.get_blocking(&keys[0]).unwrap(), b"the same bytes");
    }

    // -- what the module documentation claims, where nothing checked it yet --

    /// The paths this backend builds, for a test that needs to put something
    /// in one of them before the backend does. Spelled out rather than
    /// reached through the private helpers, so a change to the layout fails
    /// here rather than passing against itself.
    fn object_path(root: &Path, key: &ObjectKey) -> PathBuf {
        let hex = key.to_hex();
        root.join("objects")
            .join(&hex[0..2])
            .join(&hex[2..4])
            .join(&hex)
    }

    fn meta_path(root: &Path, key: &ObjectKey) -> PathBuf {
        let mut path = object_path(root, key).into_os_string();
        path.push(".meta");
        PathBuf::from(path)
    }

    #[test]
    fn opening_a_store_where_one_is_already_there_finds_what_was_put_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let about = ObjectInfo::new()
            .with_filename("holiday.png")
            .with_declared_type("image/png");

        let first = LocalDisk::open(dir.path()).unwrap();
        let key = first
            .put_blocking(b"\x89PNG\r\n\x1a\nbody", &about)
            .unwrap();
        drop(first);

        // `open` creates if needed; the needed half is the only one anything
        // tested. Opening onto an existing store must not clear it, re-create
        // it, or change the address anything already stored is at.
        let second = LocalDisk::open(dir.path()).unwrap();
        assert_eq!(second.get_blocking(&key).unwrap(), b"\x89PNG\r\n\x1a\nbody");
        let meta = second.meta_blocking(&key).unwrap();
        assert_eq!(meta.content_type.as_str(), "image/png");
        assert_eq!(meta.filename.unwrap().as_str(), "holiday.png");
        assert_eq!(second.address_of(b"\x89PNG\r\n\x1a\nbody"), key);
    }

    #[test]
    fn opening_a_store_on_a_path_that_is_a_file_fails_without_naming_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let occupied = dir.path().join("not-a-directory");
        std::fs::write(&occupied, b"somebody else's file").unwrap();

        // `.err()` rather than `expect_err`, because `LocalDisk` has no
        // `Debug` to print -- it holds a `HashKey`.
        let error = LocalDisk::open(&occupied)
            .err()
            .expect("a file is not a store");
        assert!(matches!(error, StorageError::Backend(_)));
        // `error` claims the context "names the operation, never the path",
        // because a path here carries an object address.
        let text = error.to_string();
        assert!(text.contains("create the storage root"), "{text}");
        assert!(
            !text.contains(occupied.to_str().unwrap()),
            "the error printed the path: {text}"
        );
        // And it did not quietly become the store.
        assert!(occupied.is_file());
    }

    /// The gap between "every write is atomic" and "an object is whole".
    ///
    /// `put_at` writes two files: the object, then the sidecar. Each one is
    /// atomic on its own; the pair is not. A crash between the two leaves
    /// the object without its sidecar. The identical upload, which is what a
    /// retry is, writes the missing sidecar, so the media type and the
    /// filename come back.
    #[test]
    fn a_half_written_object_is_repaired_by_a_retry() {
        let (_dir, store) = store();
        let about = ObjectInfo::new()
            .with_filename("holiday.png")
            .with_declared_type("image/png");
        let key = store
            .put_blocking(b"\x89PNG\r\n\x1a\nbody", &about)
            .unwrap();

        // What a crash between the two `write_atomic` calls leaves behind.
        std::fs::remove_file(meta_path(store.root(), &key)).unwrap();
        let meta = store.meta_blocking(&key).unwrap();
        assert_eq!(meta.content_type.as_str(), "application/octet-stream");

        assert_eq!(
            store
                .put_blocking(b"\x89PNG\r\n\x1a\nbody", &about)
                .unwrap(),
            key
        );
        let meta = store.meta_blocking(&key).unwrap();
        assert_eq!(meta.content_type.as_str(), "image/png");
        assert_eq!(meta.filename.unwrap().as_str(), "holiday.png");
    }

    #[test]
    fn a_variant_of_an_object_that_is_gone_is_refused() {
        let (_dir, store) = store();
        let key = store.put_blocking(b"source", &ObjectInfo::new()).unwrap();
        let spec = VariantSpec::parse("50x50t").unwrap();
        store.delete_blocking(&key).unwrap();
        assert!(matches!(
            store.put_variant_blocking(&key, spec, b"thumb"),
            Err(StorageError::NotFound)
        ));
        assert_eq!(store.get_variant_blocking(&key, spec).unwrap(), None);
    }

    #[test]
    fn a_declared_image_type_is_not_believed_for_bytes_that_are_not_one() {
        let (_dir, store) = store();
        let lying = ObjectInfo::new().with_declared_type("image/png");
        let key = store
            .put_blocking(b"<script>alert(1)</script>", &lying)
            .unwrap();
        let meta = store.meta_blocking(&key).unwrap();
        assert_eq!(meta.content_type.as_str(), "application/octet-stream");
        assert!(!meta.content_type.is_safe_to_inline());
    }

    #[test]
    fn the_root_ignores_itself_in_git() {
        let (_dir, store) = store();
        let ignore = std::fs::read_to_string(store.root().join(".gitignore")).unwrap();
        assert!(ignore.lines().any(|l| l == "*"), "{ignore}");
        // A second open keeps what is there.
        std::fs::write(store.root().join(".gitignore"), "*\n!keep\n").unwrap();
        let again = LocalDisk::open(store.root()).unwrap();
        let ignore = std::fs::read_to_string(again.root().join(".gitignore")).unwrap();
        assert_eq!(ignore, "*\n!keep\n");
    }

    #[cfg(feature = "runtime")]
    #[test]
    fn inside_a_tokio_runtime_the_store_runs_on_the_blocking_pool() {
        let dir = tempfile::tempdir().unwrap();
        let store: std::sync::Arc<dyn Storage> =
            std::sync::Arc::new(LocalDisk::open(dir.path()).unwrap());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let key = store.put(b"bytes", &ObjectInfo::new()).await.unwrap();
            assert_eq!(store.get(&key).await.unwrap(), b"bytes");
            assert!(store.exists(&key).await.unwrap());
            store.delete(&key).await.unwrap();
            assert!(!store.exists(&key).await.unwrap());
        });
    }

    /// The temporary directory is cleaned on the failure path and emptied by
    /// the rename on the success path. A process that dies between the two
    /// leaves a file that only the sweep at the next `open` reclaims, once
    /// it is a day old (D78).
    ///
    /// `nothing_is_left_in_the_temporary_directory` proves the success path.
    /// This proves the other half of the claim -- that the leftover is never
    /// *served* -- and that only an old one is removed, by `open`.
    #[test]
    fn a_crashed_write_leaves_a_temporary_file_that_is_unreachable_until_open_sweeps_it() {
        let (dir, store) = store();
        let orphan = store.root().join("tmp").join("0123456789abcdef");
        std::fs::write(&orphan, b"half of an upload").unwrap();

        // Nothing any address reaches is that file: the only names below
        // `objects/` and `variants/` are hex and canonical sizes.
        let key = store
            .put_blocking(b"a real object", &ObjectInfo::new())
            .unwrap();
        assert_eq!(store.get_blocking(&key).unwrap(), b"a real object");
        let mut served = Vec::new();
        walk(&store.root().join("objects"), &mut served);
        walk(&store.root().join("variants"), &mut served);
        assert!(!served.iter().any(|p| p == &orphan));

        // A write does not reclaim it, and an open keeps it while it is
        // young: its writer may still be at work in another process.
        for i in 0..5 {
            store
                .put_blocking(format!("later {i}").as_bytes(), &ObjectInfo::new())
                .unwrap();
        }
        LocalDisk::open(dir.path()).unwrap();
        assert!(orphan.exists(), "a young temporary file stays");

        // A day old, the next open removes it.
        let two_days = std::time::Duration::from_secs(2 * 86_400);
        std::fs::File::options()
            .write(true)
            .open(&orphan)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - two_days)
            .unwrap();
        LocalDisk::open(dir.path()).unwrap();
        assert!(!orphan.exists(), "an old temporary file goes at open");
    }

    /// `FsBucket` sweeps its `tmp/` at open as `LocalDisk` does (D78).
    #[test]
    fn a_disk_bucket_sweeps_old_temporary_files_at_open() {
        let dir = tempfile::tempdir().unwrap();
        crate::FsBucket::open(dir.path()).unwrap();
        let old = dir.path().join("tmp").join("old");
        let young = dir.path().join("tmp").join("young");
        std::fs::write(&old, b"left by a crash").unwrap();
        std::fs::write(&young, b"in flight").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(90_000))
            .unwrap();
        crate::FsBucket::open(dir.path()).unwrap();
        assert!(!old.exists());
        assert!(young.exists());
    }

    #[test]
    fn storing_an_image_derives_no_variant_until_one_is_asked_for() {
        let (_dir, store) = store();
        let key = store
            .put_blocking(b"\x89PNG\r\n\x1a\nbody", &ObjectInfo::new())
            .unwrap();
        assert_eq!(
            store.meta_blocking(&key).unwrap().content_type.as_str(),
            "image/png"
        );

        // A recognised image and no thumbnail: `put` does not guess what
        // sizes anybody will ask for, and with the `variants` feature off it
        // could not make one.
        let mut derived = Vec::new();
        walk(&store.root().join("variants"), &mut derived);
        assert!(derived.is_empty(), "{derived:?}");
        for spec in ["300x200t", "64x64f", "100x100b"] {
            let spec = VariantSpec::parse(spec).unwrap();
            assert_eq!(store.get_variant_blocking(&key, spec).unwrap(), None);
        }
        // Still nothing: asking is not deriving either.
        let mut derived = Vec::new();
        walk(&store.root().join("variants"), &mut derived);
        assert!(derived.is_empty(), "{derived:?}");

        // Only putting one puts one, and only the one that was put.
        let asked = VariantSpec::parse("300x200t").unwrap();
        store.put_variant_blocking(&key, asked, b"thumb").unwrap();
        let mut derived = Vec::new();
        walk(&store.root().join("variants"), &mut derived);
        assert_eq!(derived.len(), 1);
        assert_eq!(
            store.get_variant_blocking(&key, asked).unwrap(),
            Some(b"thumb".to_vec())
        );
        assert_eq!(
            store
                .get_variant_blocking(&key, VariantSpec::parse("64x64f").unwrap())
                .unwrap(),
            None
        );
    }

    #[test]
    fn every_path_an_address_builds_is_lexically_under_the_root() {
        let (_dir, store) = store();
        let root = store.root().to_path_buf();
        // Addresses from both routes a caller can reach: content and random.
        let mut keys = vec![ObjectKey::of(b"hashed"), ObjectKey::of(&[0xff; 64])];
        for _ in 0..16 {
            keys.push(ObjectKey::random().unwrap());
        }
        for key in &keys {
            store
                .put_at_blocking(key, b"content", &ObjectInfo::new())
                .unwrap();
            let spec = VariantSpec::parse("10x10").unwrap();
            store.put_variant_blocking(key, spec, b"derived").unwrap();
            for built in [object_path(&root, key), meta_path(&root, key)] {
                assert!(built.starts_with(&root), "{built:?}");
                assert!(!built.to_string_lossy().contains(".."), "{built:?}");
            }
        }
        let mut files = Vec::new();
        walk(&root, &mut files);
        for path in files {
            assert!(path.starts_with(&root), "{path:?} escaped the root");
        }
    }

    /// The traversal defence is on the *name* and not on the *resolution*,
    /// and this is where the difference shows.
    ///
    /// The claim in `crate` and in this module is exact and it holds: an
    /// [`ObjectKey`] renders as sixty-four hex characters, so no filename,
    /// URL segment or header ever becomes a path component, and every path
    /// this backend builds is lexically under the root --
    /// `every_path_an_address_builds_is_lexically_under_the_root` is that.
    ///
    /// What neither claim covers is a path component that is already a
    /// symlink when the backend arrives. `std::fs::read`, `Path::exists` and
    /// `create_dir_all` all follow one. So anybody who can create an entry
    /// inside `<root>/objects` can make `get` read a file outside the root,
    /// and make `put_at` write one there. The root is `0700`, so that is a
    /// process running as this uid, a restored backup, or an `rsync` that
    /// carried a link -- not a request. It is a limit of the defence rather
    /// than a hole in it, and it is written down here because the
    /// documentation reads as though resolution were covered too.
    ///
    /// If this test starts failing because the backend grew an
    /// `O_NOFOLLOW` or a `symlink_metadata` check, the limit is closed:
    /// delete the test.
    #[cfg(unix)]
    #[test]
    fn a_symlink_planted_in_the_store_is_followed_out_of_the_root() {
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret");
        std::fs::write(&secret, b"not this store's bytes").unwrap();

        // Reading out: a link where an object would be.
        let (_dir, store) = store();
        let key = ObjectKey::of(b"never stored");
        let planted = object_path(store.root(), &key);
        std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&secret, &planted).unwrap();

        assert!(store.exists_blocking(&key).unwrap());
        assert_eq!(
            store.get_blocking(&key).unwrap(),
            b"not this store's bytes",
            "a planted link is followed"
        );
        // And the early return on `exists` means the real bytes are never
        // written over it, so the link survives the upload that should have
        // replaced it.
        store
            .put_at_blocking(&key, b"never stored", &ObjectInfo::new())
            .unwrap();
        assert_eq!(store.get_blocking(&key).unwrap(), b"not this store's bytes");
        assert_eq!(
            std::fs::read(&secret).unwrap(),
            b"not this store's bytes",
            "the file outside was at least not overwritten"
        );

        // Writing out: a link where a bucket directory would be. A second
        // store, because the first one's objects directory now holds a link.
        let second = tempfile::tempdir().unwrap();
        let store = LocalDisk::open(second.path()).unwrap();
        let key = ObjectKey::of(b"escaping");
        let hex = key.to_hex();
        std::os::unix::fs::symlink(
            outside.path(),
            store.root().join("objects").join(&hex[0..2]),
        )
        .unwrap();
        store
            .put_at_blocking(&key, b"escaping", &ObjectInfo::new())
            .unwrap();
        assert!(
            outside.path().join(&hex[2..4]).join(&hex).exists(),
            "the object landed outside the root"
        );
    }
}

mod tokens {
    use super::*;

    fn tokens() -> FileTokens {
        FileTokens::new(FileTokenKey::from_secret(b"deployment secret"))
    }

    /// D123: one string per object in a window, a new one in the next, a
    /// life between half the TTL and the TTL, and `verify` unchanged.
    #[test]
    fn a_windowed_token_is_one_string_per_window_and_lives_at_most_the_ttl() {
        let tokens = tokens().with_ttl(120);
        let key = ObjectKey::of(b"photo");
        let window = tokens.ttl() / 2;
        // 1_700_000_040 + 120 is a multiple of 60, so a window starts here.
        let start = 1_700_000_040;
        let first = tokens.issue_windowed_at(&key, window, start);
        for now in start..start + window {
            let again = tokens.issue_windowed_at(&key, window, now);
            assert_eq!(again.as_str(), first.as_str(), "at {now}");
            let life = again.expires_at - now;
            assert!(
                life > tokens.ttl() / 2 && life <= tokens.ttl(),
                "life {life} at {now}"
            );
            assert_eq!(tokens.verify_at(again.as_str(), now).unwrap(), key);
        }
        let next = tokens.issue_windowed_at(&key, window, start + window);
        assert_ne!(next.as_str(), first.as_str());
        // Another object, another string.
        let other = tokens.issue_windowed_at(&ObjectKey::of(b"other"), window, start);
        assert_ne!(other.as_str(), first.as_str());
        // An old token, minted per call, still verifies.
        let plain = tokens.issue_at(&key, start);
        assert_eq!(tokens.verify_at(plain.as_str(), start + 1).unwrap(), key);
        // A window past the TTL is held to it: never a token that outlives it.
        let wide = tokens.issue_windowed_at(&key, 10_000, start + 7);
        assert!(wide.expires_at - (start + 7) <= tokens.ttl());
        assert!(wide.expires_at > start + 7);
    }

    #[test]
    fn a_token_opens_the_object_it_was_minted_for() {
        let tokens = tokens();
        let key = ObjectKey::of(b"private");
        let token = tokens.issue_at(&key, 1_700_000_000);
        assert_eq!(token.key, key);
        assert_eq!(token.expires_at, 1_700_000_000 + crate::DEFAULT_TTL);
        assert_eq!(
            tokens.verify_at(token.as_str(), 1_700_000_000).unwrap(),
            key
        );
    }

    #[test]
    fn a_token_expires() {
        let tokens = tokens().with_ttl(60);
        let key = ObjectKey::of(b"private");
        let token = tokens.issue_at(&key, 1_000);
        assert!(tokens.verify_at(token.as_str(), 1_059).is_ok());
        // On the second it expires, not after it.
        assert!(matches!(
            tokens.verify_at(token.as_str(), 1_060),
            Err(StorageError::InvalidToken)
        ));
        assert!(matches!(
            tokens.verify_at(token.as_str(), 9_999),
            Err(StorageError::InvalidToken)
        ));
    }

    #[test]
    fn the_expiry_cannot_be_extended() {
        let tokens = tokens().with_ttl(60);
        let key = ObjectKey::of(b"private");
        let token = tokens.issue_at(&key, 1_000).into_string();
        let (payload, mac) = token.split_once('.').unwrap();
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine;
        let mut bytes = URL_SAFE_NO_PAD.decode(payload).unwrap();
        let len = bytes.len();
        bytes[len - 1] = 0xff;
        let forged = format!("{}.{}", URL_SAFE_NO_PAD.encode(&bytes), mac);
        assert!(matches!(
            tokens.verify_at(&forged, 1_000),
            Err(StorageError::InvalidToken)
        ));
    }

    #[test]
    fn a_token_cannot_be_pointed_at_another_object() {
        let tokens = tokens();
        let mine = ObjectKey::of(b"mine");
        let yours = ObjectKey::of(b"yours");
        let token = tokens.issue_at(&mine, 0).into_string();
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        use base64::Engine;
        let (payload, mac) = token.split_once('.').unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(payload).unwrap();
        bytes[1..1 + crate::KEY_BYTES].copy_from_slice(yours.as_bytes());
        let forged = format!("{}.{}", URL_SAFE_NO_PAD.encode(&bytes), mac);
        assert!(matches!(
            tokens.verify_at(&forged, 0),
            Err(StorageError::InvalidToken)
        ));
        // And the honest one still only opens what it names.
        assert_eq!(tokens.verify_at(&token, 0).unwrap(), mine);
    }

    #[test]
    fn another_key_does_not_verify() {
        let key = ObjectKey::of(b"private");
        let token = tokens().issue_at(&key, 0).into_string();
        let other = FileTokens::new(FileTokenKey::from_secret(b"another deployment"));
        assert!(matches!(
            other.verify_at(&token, 0),
            Err(StorageError::InvalidToken)
        ));
    }

    #[test]
    fn the_two_key_derivations_are_separated() {
        // One deployment secret feeds both an address key and a token key.
        // Signing a token with the address key's material must produce
        // something the token key refuses, or the two uses share a signature.
        use sha2::{Digest, Sha256};
        let secret = b"deployment secret";
        let mut hash = Sha256::new();
        hash.update(b"brocanth-storage/address-key/v1");
        hash.update(secret);
        let address_material: [u8; 32] = hash.finalize().into();

        let key = ObjectKey::of(b"x");
        let token = FileTokens::new(FileTokenKey::from_bytes(address_material))
            .issue_at(&key, 0)
            .into_string();
        let honest = FileTokens::new(FileTokenKey::from_secret(secret));
        assert!(matches!(
            honest.verify_at(&token, 0),
            Err(StorageError::InvalidToken)
        ));
    }

    #[test]
    fn rubbish_is_rejected_without_an_explanation() {
        let tokens = tokens();
        for attempt in [
            "",
            ".",
            "..",
            "a.b",
            "....",
            "not base64!.also not",
            "AAAA.AAAA",
            &"A".repeat(300),
            "../../etc/passwd",
            &format!("{}.{}", "A".repeat(55), "A".repeat(43)),
        ] {
            assert!(
                matches!(
                    tokens.verify_at(attempt, 0),
                    Err(StorageError::InvalidToken)
                ),
                "{attempt:?} verified"
            );
        }
    }

    #[test]
    fn a_token_is_not_printed() {
        let token = tokens().issue_at(&ObjectKey::of(b"x"), 0);
        let shown = format!("{token:?}");
        assert!(shown.contains("<redacted>"));
        assert!(!shown.contains(token.as_str()));
    }

    #[test]
    fn a_generated_key_works_and_differs() {
        let key = ObjectKey::of(b"x");
        let a = FileTokens::new(FileTokenKey::generate().unwrap());
        let b = FileTokens::new(FileTokenKey::generate().unwrap());
        let token = a.issue_at(&key, 0).into_string();
        assert_eq!(a.verify_at(&token, 0).unwrap(), key);
        assert!(b.verify_at(&token, 0).is_err());
    }

    #[test]
    fn the_system_clock_path_works_too() {
        let tokens = tokens();
        let key = ObjectKey::of(b"x");
        let token = tokens.issue(&key);
        assert_eq!(tokens.verify(token.as_str()).unwrap(), key);
        assert!(crate::token::now() > 1_700_000_000);
    }
}

#[cfg(feature = "variants")]
mod images {
    use super::*;
    use crate::variants::{derive_variant, render};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut image = image::RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            // A gradient, so a crop anchored at the top and one anchored at
            // the bottom are distinguishable.
            *pixel = image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
        }
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn dimensions(bytes: &[u8]) -> (u32, u32) {
        image::load_from_memory(bytes)
            .map(|i| (i.width(), i.height()))
            .unwrap()
    }

    #[test]
    fn a_crop_is_exactly_the_requested_size() {
        let source = png(400, 200);
        for spec in ["100x100", "100x100t", "100x100b"] {
            let variant = render(&source, VariantSpec::parse(spec).unwrap()).unwrap();
            assert_eq!(dimensions(&variant.bytes), (100, 100), "{spec}");
            assert_eq!(variant.content_type.as_str(), "image/jpeg");
            assert!(variant.content_type.is_safe_to_inline());
        }
    }

    #[test]
    fn the_anchor_changes_which_pixels_survive() {
        let source = png(200, 400);
        let top = render(&source, VariantSpec::parse("100x100t").unwrap()).unwrap();
        let bottom = render(&source, VariantSpec::parse("100x100b").unwrap()).unwrap();
        let centre = render(&source, VariantSpec::parse("100x100").unwrap()).unwrap();
        assert_ne!(top.bytes, bottom.bytes);
        assert_ne!(top.bytes, centre.bytes);
        assert_ne!(centre.bytes, bottom.bytes);
    }

    #[test]
    fn a_fit_never_crops() {
        let source = png(400, 200);
        let variant = render(&source, VariantSpec::parse("100x100f").unwrap()).unwrap();
        // 400x200 inside 100x100 is 100x50: the aspect ratio is preserved and
        // one axis comes out short.
        assert_eq!(dimensions(&variant.bytes), (100, 50));
    }

    #[test]
    fn a_free_dimension_follows_the_aspect_ratio() {
        let source = png(400, 200);
        let by_width = render(&source, VariantSpec::parse("100x0").unwrap()).unwrap();
        assert_eq!(dimensions(&by_width.bytes), (100, 50));
        let by_height = render(&source, VariantSpec::parse("0x100").unwrap()).unwrap();
        assert_eq!(dimensions(&by_height.bytes), (200, 100));
    }

    #[test]
    fn transparency_survives_as_a_png() {
        let mut image = image::RgbaImage::new(40, 40);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba([10, 20, 30, 0]);
        }
        let mut source = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut source),
                image::ImageFormat::Png,
            )
            .unwrap();
        let variant = render(&source, VariantSpec::parse("20x20").unwrap()).unwrap();
        assert_eq!(variant.content_type.as_str(), "image/png");
        assert_eq!(
            ContentType::sniff(&variant.bytes).unwrap().as_str(),
            "image/png"
        );
    }

    #[test]
    fn a_declared_bomb_is_refused_before_it_is_decoded() {
        // A valid PNG header claiming 40000x40000 and no image data at all.
        // Fifty kilobytes of this would decode to 6.4 GB; it never gets that
        // far, because the header is read and refused on its own.
        let bomb = png_header(40_000, 40_000);
        assert!(matches!(
            render(&bomb, VariantSpec::parse("10x10").unwrap()),
            Err(StorageError::ImageTooLarge {
                width: 40_000,
                height: 40_000
            })
        ));
        // And one that is inside the per-axis cap but past the pixel budget.
        let wide = png_header(19_000, 19_000);
        assert!(matches!(
            render(&wide, VariantSpec::parse("10x10").unwrap()),
            Err(StorageError::ImageTooLarge { .. })
        ));
    }

    #[test]
    fn a_non_image_is_refused_before_a_decoder_sees_it() {
        for bytes in [
            &b"<!DOCTYPE html><script>alert(1)</script>"[..],
            &b"%PDF-1.7"[..],
            &b""[..],
            &b"\x1f\x8b\x08"[..],
        ] {
            assert!(matches!(
                render(bytes, VariantSpec::parse("10x10").unwrap()),
                Err(StorageError::NotAnImage)
            ));
        }
    }

    #[test]
    fn a_truncated_image_is_an_error_and_not_a_panic() {
        let source = png(40, 40);
        let truncated = &source[..source.len() / 2];
        assert!(matches!(
            render(truncated, VariantSpec::parse("10x10").unwrap()),
            Err(StorageError::Image(_))
        ));
    }

    #[test]
    fn a_variant_is_computed_once_and_then_read_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalDisk::open(dir.path()).unwrap();
        let key = store
            .put_blocking(&png(200, 100), &ObjectInfo::new())
            .unwrap();
        let spec = VariantSpec::parse("50x50").unwrap();

        let first = block_on(derive_variant(&store, &key, spec)).unwrap();
        assert_eq!(dimensions(&first.bytes), (50, 50));
        assert!(store.get_variant_blocking(&key, spec).unwrap().is_some());

        // Remove the source. A second call that still answers proves the
        // second call did not decode anything.
        std::fs::remove_file(
            store
                .root()
                .join("objects")
                .join(&key.to_hex()[0..2])
                .join(&key.to_hex()[2..4])
                .join(key.to_hex()),
        )
        .unwrap();
        let second = block_on(derive_variant(&store, &key, spec)).unwrap();
        assert_eq!(second.bytes, first.bytes);
        assert_eq!(second.content_type.as_str(), "image/jpeg");
    }

    #[test]
    fn deriving_from_nothing_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalDisk::open(dir.path()).unwrap();
        let spec = VariantSpec::parse("10x10").unwrap();
        assert!(matches!(
            block_on(derive_variant(&store, &ObjectKey::random().unwrap(), spec)),
            Err(StorageError::NotFound)
        ));
    }

    /// A structurally complete PNG that declares a huge size and carries
    /// almost no data. This is the decompression bomb in its cheapest form:
    /// the header promises billions of pixels and the file is a hundred bytes.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(
            &mut out,
            b"IDAT",
            &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff],
        );
        chunk(&mut out, b"IEND", &[]);
        out
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        let mut framed = Vec::with_capacity(4 + body.len());
        framed.extend_from_slice(kind);
        framed.extend_from_slice(body);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&framed);
        out.extend_from_slice(&crc32(&framed).to_be_bytes());
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
}

/// The Postgres backend, against a real server.
///
/// # The test story, stated plainly
///
/// These cannot run with no server, and this crate's other fifty-three tests
/// must keep running on a laptop with nothing installed. So the suite is
/// compiled only with `--features postgres` and runs only when
/// `BROCANTH_TEST_DATABASE_URL` names a database it may create two tables in:
///
/// ```sh
/// BROCANTH_TEST_DATABASE_URL=postgres://localhost/brocanth_storage_test \
///   cargo test -p brocanth-storage --features postgres
/// ```
///
/// Not a testcontainer. That would put `testcontainers`, `bollard`, `hyper`
/// and a Docker daemon between `cargo test` and an answer, in the one crate
/// whose whole argument is that a feature which is off means the code is
/// absent — and it would still fail, less legibly, on a machine with no
/// Docker. An environment variable costs nothing and `brocanth-jobs` already
/// skips its Postgres suite the same way, so there is one convention to learn.
///
/// **A skip is loud.** [`announce_skip`] writes a banner straight to the
/// standard error handle, going round libtest's capture, because libtest
/// throws away what a *passing* test printed and a passing test is exactly the
/// case this message is about. A suite that passes by running nothing is worse
/// than one that is honestly empty.
///
/// What runs without a server is the statement-text suite in
/// [`crate::postgres::sql`]: that the primary key is `bytea`, that `size` is a
/// column rather than a detoast, that the foreign key cascades, and that no
/// insert in this backend can ever rewrite a row. Those are the properties the
/// design rests on, and they are checked on every `cargo test --all-features`
/// whether or not a database was named.
///
/// One database serves every test here and they run in parallel, so nothing
/// truncates anything. Each test works on its own addresses instead, which is
/// also what two applications sharing a database would do.
#[cfg(feature = "postgres")]
mod pg {
    use super::*;
    use crate::postgres::{PgStorage, DEFAULT_MAX_OBJECT_BYTES, OBJECT_SIZE_CEILING};

    /// Says, once and where it cannot be swallowed, that the suite did not
    /// run.
    fn announce_skip() {
        use std::io::Write as _;
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // Not `eprintln!`. libtest redirects that macro and discards what
            // a passing test wrote; writing to the handle itself does not go
            // through the redirect.
            let _ = std::io::stderr().write_all(
                b"\n\
                  ============================================================\n\
                  SKIPPED: the brocanth-storage Postgres tests did not run.\n\
                  Nothing below was checked against a server.\n\
                  Set BROCANTH_TEST_DATABASE_URL to a database this suite may\n\
                  create tables in, for example:\n\
                    BROCANTH_TEST_DATABASE_URL=postgres://localhost/brocanth_storage_test\n\
                  ============================================================\n\n",
            );
        });
    }

    /// A reactor. `crate::rt::block_on` drives a future on the calling thread
    /// and has no I/O driver, so it cannot drive a socket.
    fn reactor() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a reactor")
    }

    /// Runs `body` against a migrated store, or announces a skip and does
    /// nothing.
    fn with_store<F>(body: F)
    where
        F: AsyncFnOnce(PgStorage),
    {
        let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
        else {
            announce_skip();
            return;
        };
        reactor().block_on(async move {
            let store = PgStorage::connect(&url).await.expect("connecting");
            store.migrate().await.expect("creating the tables");
            body(store).await;
        });
    }

    /// Bytes no other test in this file will store, so one database serves
    /// them all with no truncation and no ordering.
    fn unique(what: &str) -> Vec<u8> {
        let key = ObjectKey::random().expect("randomness");
        format!("brocanth-storage test {what} {key}").into_bytes()
    }

    #[test]
    fn an_object_round_trips_and_delete_is_idempotent() {
        with_store(async |store| {
            let body = unique("round trip");
            let about = ObjectInfo::new()
                .with_filename("contract.pdf")
                .with_declared_type("application/pdf");
            let key = store.put(&body, &about).await.expect("put");

            assert!(store.exists(&key).await.expect("exists"));
            assert_eq!(store.get(&key).await.expect("get"), body);

            let meta = store.meta(&key).await.expect("meta");
            assert_eq!(meta.key, key);
            assert_eq!(meta.size, body.len() as u64);
            // These bytes sniff as nothing, so the declared type is what is
            // left — and `is_safe_to_inline` still answers `false`, which is
            // the bit the serving half needs.
            assert_eq!(meta.content_type.as_str(), "application/pdf");
            assert!(!meta.content_type.is_safe_to_inline());
            assert_eq!(meta.filename.unwrap().as_str(), "contract.pdf");

            store.delete(&key).await.expect("delete");
            assert!(!store.exists(&key).await.expect("exists"));
            assert!(matches!(store.get(&key).await, Err(StorageError::NotFound)));
            assert!(matches!(
                store.meta(&key).await,
                Err(StorageError::NotFound)
            ));
            // Idempotent, because a delete retried after a timeout must not
            // fail the second time.
            store.delete(&key).await.expect("delete again");
            store.delete(&key).await.expect("delete a third time");
        });
    }

    #[test]
    fn the_content_decides_the_media_type() {
        with_store(async |store| {
            let mut body = b"\x89PNG\r\n\x1a\n".to_vec();
            body.extend_from_slice(&unique("sniffing"));
            let about = ObjectInfo::new().with_declared_type("text/html");
            let key = store.put(&body, &about).await.expect("put");
            let meta = store.meta(&key).await.expect("meta");
            assert_eq!(meta.content_type.as_str(), "image/png");
            assert!(meta.content_type.is_safe_to_inline());
            store.delete(&key).await.expect("delete");
        });
    }

    #[test]
    fn identical_content_is_stored_once_and_keeps_the_first_metadata() {
        with_store(async |store| {
            let body = unique("the metadata rewrite attack");
            let mine = ObjectInfo::new()
                .with_filename("mine.pdf")
                .with_declared_type("application/pdf");
            let yours = ObjectInfo::new()
                .with_filename("yours.html")
                .with_declared_type("text/html");

            let a = store.put(&body, &mine).await.expect("first put");
            let b = store.put(&body, &yours).await.expect("second put");
            assert_eq!(a, b, "the same bytes must get the same address");

            // The attack: uploading a copy of somebody else's file must not
            // change what their file is served as. `ON CONFLICT DO NOTHING`
            // left the first row alone, so it does not.
            let meta = store.meta(&a).await.expect("meta");
            assert_eq!(meta.content_type.as_str(), "application/pdf");
            assert_eq!(meta.filename.unwrap().as_str(), "mine.pdf");

            store.delete(&a).await.expect("delete");
        });
    }

    #[test]
    fn concurrent_puts_of_one_file_agree_and_still_refuse_the_rewrite() {
        with_store(async |store| {
            let body = std::sync::Arc::new(unique("concurrent puts"));
            let store = std::sync::Arc::new(store);
            let mine = ObjectInfo::new()
                .with_filename("mine.pdf")
                .with_declared_type("application/pdf");

            let mut tasks = Vec::new();
            for _ in 0..8 {
                let store = std::sync::Arc::clone(&store);
                let body = std::sync::Arc::clone(&body);
                let about = mine.clone();
                tasks.push(tokio::spawn(async move { store.put(&body, &about).await }));
            }
            let mut keys = Vec::new();
            for task in tasks {
                keys.push(task.await.expect("a task").expect("put"));
            }
            assert!(keys.windows(2).all(|pair| pair[0] == pair[1]));

            // Eight racing inserts, one row, no unique violation and nobody's
            // metadata overwritten — including by the late arrival below.
            let yours = ObjectInfo::new()
                .with_filename("yours.html")
                .with_declared_type("text/html");
            store.put(&body, &yours).await.expect("a late put");

            let meta = store.meta(&keys[0]).await.expect("meta");
            assert_eq!(meta.content_type.as_str(), "application/pdf");
            assert_eq!(meta.filename.unwrap().as_str(), "mine.pdf");
            assert_eq!(store.get(&keys[0]).await.expect("get"), *body);

            store.delete(&keys[0]).await.expect("delete");
        });
    }

    #[test]
    fn an_existing_address_is_never_overwritten() {
        with_store(async |store| {
            let key = ObjectKey::random().expect("randomness");
            let first = unique("first");
            let second = unique("second");
            store
                .put_at(&key, &first, &ObjectInfo::new())
                .await
                .expect("first");
            store
                .put_at(&key, &second, &ObjectInfo::new())
                .await
                .expect("second");
            assert_eq!(store.get(&key).await.expect("get"), first);
            store.delete(&key).await.expect("delete");
        });
    }

    #[test]
    fn a_keyed_store_addresses_differently_but_behaves_the_same() {
        with_store(async |store| {
            let body = unique("keyed addressing");
            let plain = store.address_of(&body);
            let keyed = PgStorage::from_pool(store.pool().clone())
                .with_hash_key(HashKey::from_secret(b"deployment secret"));
            let key = keyed.put(&body, &ObjectInfo::new()).await.expect("put");
            assert_ne!(key, plain, "the key must change the address");
            assert_eq!(
                key,
                ObjectKey::keyed(&HashKey::from_secret(b"deployment secret"), &body)
            );
            assert_eq!(keyed.get(&key).await.expect("get"), body);
            // Dedupe still works under the key.
            assert_eq!(
                keyed.put(&body, &ObjectInfo::new()).await.expect("put"),
                key
            );
            keyed.delete(&key).await.expect("delete");
        });
    }

    #[test]
    fn a_variant_round_trips_and_dies_with_its_parent() {
        with_store(async |store| {
            let body = unique("a variant");
            let key = store.put(&body, &ObjectInfo::new()).await.expect("put");
            let spec: VariantSpec = "50x50t".parse().expect("a spec");

            assert_eq!(
                store.get_variant(&key, spec).await.expect("miss"),
                None,
                "a miss is ordinary control flow, not an error"
            );
            store
                .put_variant(&key, spec, b"thumb")
                .await
                .expect("put a variant");
            assert_eq!(
                store.get_variant(&key, spec).await.expect("hit"),
                Some(b"thumb".to_vec())
            );
            // Writing it twice is safe and leaves the cached bytes alone.
            store
                .put_variant(&key, spec, b"thumb")
                .await
                .expect("put it again");
            assert_eq!(
                store.get_variant(&key, spec).await.expect("hit"),
                Some(b"thumb".to_vec())
            );

            // A thumbnail of a deleted document is still the document, so the
            // foreign key cascades.
            store.delete(&key).await.expect("delete");
            assert_eq!(store.get_variant(&key, spec).await.expect("gone"), None);
        });
    }

    #[test]
    fn a_variant_of_an_object_that_is_not_there_is_refused() {
        with_store(async |store| {
            let key = ObjectKey::random().expect("randomness");
            let spec: VariantSpec = "10x10f".parse().expect("a spec");
            // The foreign key makes an orphan unrepresentable rather than
            // merely unlikely, so the honest answer is that the parent is
            // missing.
            assert!(matches!(
                store.put_variant(&key, spec, b"orphan").await,
                Err(StorageError::NotFound)
            ));
            assert_eq!(store.get_variant(&key, spec).await.expect("none"), None);
        });
    }

    #[test]
    fn an_object_past_the_limit_is_refused_before_it_is_sent() {
        with_store(async |store| {
            let small = PgStorage::from_pool(store.pool().clone())
                .with_max_object_bytes(64)
                .expect("a limit");
            let body = vec![b'x'; 65];
            let key = small.address_of(&body);
            assert!(matches!(
                small.put(&body, &ObjectInfo::new()).await,
                Err(StorageError::TooLarge {
                    size: 65,
                    limit: 64
                })
            ));
            // Refused, not half-stored.
            assert!(!small.exists(&key).await.expect("exists"));

            // Exactly at the limit is stored.
            let fits = vec![b'y'; 64];
            let key = small.put(&fits, &ObjectInfo::new()).await.expect("put");
            assert_eq!(small.meta(&key).await.expect("meta").size, 64);

            // A variant is capped too.
            let spec: VariantSpec = "10x10f".parse().expect("a spec");
            assert!(matches!(
                small.put_variant(&key, spec, &[b'z'; 65]).await,
                Err(StorageError::TooLarge { .. })
            ));
            small.delete(&key).await.expect("delete");
        });
    }

    #[test]
    fn the_trait_works_through_a_trait_object() {
        with_store(async |store| {
            let store: std::sync::Arc<dyn Storage> = std::sync::Arc::new(store);
            let body = unique("a trait object");
            let key = store.put(&body, &ObjectInfo::new()).await.expect("put");
            assert_eq!(store.get(&key).await.expect("get"), body);
            store.delete(&key).await.expect("delete");
        });
    }

    #[test]
    fn migrating_twice_is_a_no_op() {
        with_store(async |store| {
            store.migrate().await.expect("again");
            store.migrate().await.expect("and again");
        });
    }

    // -- these need no server ----------------------------------------------

    #[test]
    fn the_size_limit_refuses_a_nonsense_setting() {
        // `connect_lazy` opens no connection, so this needs no server. It does
        // need a reactor: `sqlx` builds its pool's idle reaper on construction
        // and panics outside a Tokio context.
        reactor().block_on(async {
            let configure = |bytes| {
                let pool = sqlx::postgres::PgPool::connect_lazy("postgres://localhost/unused")
                    .expect("a lazy pool");
                PgStorage::from_pool(pool).with_max_object_bytes(bytes)
            };
            assert!(configure(0).is_err(), "a limit of zero stores nothing");
            assert!(configure(OBJECT_SIZE_CEILING + 1).is_err());
            assert!(configure(OBJECT_SIZE_CEILING).is_ok());
            assert!(configure(1).is_ok());
            assert_eq!(
                configure(DEFAULT_MAX_OBJECT_BYTES)
                    .expect("the default is within the ceiling")
                    .max_object_bytes(),
                DEFAULT_MAX_OBJECT_BYTES
            );
        });
    }
}

mod formats {
    use super::*;
    use crate::spec::VariantFormat;

    #[test]
    fn a_format_is_one_spelling_and_a_suffix_of_its_own_in_the_cache_path() {
        let spec = VariantSpec::parse("300x200t").unwrap();
        assert_eq!(spec.to_string(), "300x200t");
        let webp = spec.with_format(Some(VariantFormat::WebP));
        assert_eq!(webp.to_string(), "300x200t.webp");
        assert_ne!(webp, spec);
        assert_eq!(webp.with_format(None), spec);
        assert_eq!(VariantFormat::parse("jpeg").unwrap(), VariantFormat::Jpeg);
        for refused in ["jpg", "JPEG", "webp ", "", "gif"] {
            assert!(VariantFormat::parse(refused).is_err(), "{refused:?}");
        }
        // The size text never carries a format: `fmt` is its own parameter.
        assert!(VariantSpec::parse("300x200.webp").is_err());
    }

    #[test]
    fn a_cached_variant_in_another_format_is_kept_apart_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalDisk::open(dir.path()).unwrap();
        let key = block_on(store.put(b"source", &ObjectInfo::new())).unwrap();
        let spec = VariantSpec::parse("30x20").unwrap();
        let webp = spec.with_format(Some(VariantFormat::WebP));
        block_on(store.put_variant(&key, webp, b"webp bytes")).unwrap();
        assert_eq!(block_on(store.get_variant(&key, spec)).unwrap(), None);
        assert_eq!(
            block_on(store.get_variant(&key, webp)).unwrap().as_deref(),
            Some(&b"webp bytes"[..])
        );
    }
}

/// The conformance suites (`crate::conformance`) on every backend.
///
/// The disk runs always. Postgres runs with `BROCANTH_TEST_DATABASE_URL`, S3
/// with `BROCANTH_STORAGE_TEST_S3`, GCS with `BROCANTH_STORAGE_TEST_GCS`,
/// Azure with `BROCANTH_STORAGE_TEST_AZURE`, each behind its feature, and a skip says so on the standard error handle, past
/// libtest's capture (see [`pg`]):
///
/// ```sh
/// BROCANTH_STORAGE_TEST_S3=http://minioadmin:minioadmin@localhost:9000/brocanth-test \
/// BROCANTH_STORAGE_TEST_GCS=http://localhost:4443/brocanth-test \
/// BROCANTH_STORAGE_TEST_AZURE=http://devstoreaccount1:KEY@localhost:10000/brocanth-test \
///   cargo test -p brocanth-storage --features s3,gcs,azure -- conformance
/// ```
///
/// The S3 bucket must exist (CI creates it with `curl --aws-sigv4`); the GCS
/// and Azure runs create their own on the emulator. Every run works under a prefix of
/// its own, so parallel runs share a bucket and clean only what they wrote.
mod streams;

#[cfg(feature = "variants")]
mod render;

#[cfg(feature = "variants")]
mod renderer;

mod conformance {
    use std::sync::Arc;

    use crate::conformance::{bucket, storage, storage_streams, Can};
    use crate::rt::block_on;
    use crate::{FsBucket, LocalDisk, ObjectStorage, Storage};

    #[test]
    fn local_disk_keeps_the_storage_contract() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
        block_on(storage(
            store,
            Can {
                limit: None,
                signs: false,
                fetch: None,
                big: false,
                create_only: true,
                verifies: false,
                disposition: false,
                copies: true,
            },
        ));
    }

    #[test]
    fn object_storage_on_a_disk_keeps_the_storage_contract() {
        let dir = tempfile::tempdir().unwrap();
        let bucket = Arc::new(FsBucket::open(dir.path()).unwrap());
        let store: Arc<dyn Storage> =
            Arc::new(ObjectStorage::new(bucket).with_max_object_bytes(4096));
        block_on(storage(
            store,
            Can {
                limit: Some(4096),
                signs: false,
                fetch: None,
                big: false,
                create_only: true,
                verifies: false,
                disposition: false,
                copies: true,
            },
        ));
    }

    /// The sweep, on a disk through `LocalDisk` and through
    /// `ObjectStorage` (`docs/image-variants.md` D121), and on one root
    /// both write: each lists the other's variants.
    #[test]
    fn a_disk_store_sweeps_its_stale_variants() {
        let dir = tempfile::tempdir().unwrap();
        block_on(crate::conformance::sweep(Arc::new(
            LocalDisk::open(dir.path().join("disk")).unwrap(),
        )));
        block_on(crate::conformance::sweep(Arc::new(ObjectStorage::new(
            Arc::new(FsBucket::open(dir.path().join("objects")).unwrap()),
        ))));

        use crate::{ObjectInfo, VariantSpec};
        let shared = dir.path().join("shared");
        let disk = LocalDisk::open(&shared).unwrap();
        let objects = ObjectStorage::new(Arc::new(FsBucket::open(&shared).unwrap()));
        let spec = VariantSpec::parse("300x200t").unwrap();
        let key = block_on(disk.put(b"\x89PNG\r\n\x1a\nshared", &ObjectInfo::new())).unwrap();
        // Written through the bucket: a sidecar lies beside the variant,
        // and the disk lists the variant alone.
        block_on(objects.put_variant(&key, spec, b"by the bucket")).unwrap();
        let listed = block_on(disk.variants(&key)).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].name, spec.cache_name());
        assert_eq!(block_on(objects.variants(&key)).unwrap(), listed);
        assert_eq!(block_on(disk.drop_variants(&key, &|_| false)).unwrap(), 1);
        assert!(block_on(objects.variants(&key)).unwrap().is_empty());
        let hex = key.to_hex();
        assert!(
            !shared
                .join("variants")
                .join(&hex[0..2])
                .join(&hex[2..4])
                .join(&hex)
                .exists(),
            "the sidecar went with the variant, and the empty directory too"
        );
    }

    #[test]
    fn fs_bucket_keeps_the_bucket_contract() {
        let dir = tempfile::tempdir().unwrap();
        let b = Arc::new(FsBucket::open(dir.path()).unwrap());
        block_on(bucket(
            b,
            "run",
            Can {
                limit: None,
                signs: false,
                fetch: None,
                big: true,
                create_only: true,
                verifies: false,
                disposition: false,
                copies: true,
            },
        ));
    }

    #[test]
    fn an_fs_bucket_refuses_its_reserved_names() {
        use crate::{Bucket, ObjectPath, PutOptions, StorageError};
        let dir = tempfile::tempdir().unwrap();
        let b = FsBucket::open(dir.path()).unwrap();
        for reserved in ["tmp/x", "a/b.meta", ".gitignore"] {
            let p = ObjectPath::parse(reserved).unwrap();
            assert!(
                matches!(
                    block_on(b.put(&p, b"x".as_slice().into(), PutOptions::new())),
                    Err(StorageError::InvalidPath(_))
                ),
                "{reserved}"
            );
        }
        assert!(block_on(b.list("")).unwrap().is_empty());
    }

    /// The claim that lets a project move between `LocalDisk` and
    /// `ObjectStorage` on a disk without moving a file.
    #[test]
    fn local_disk_and_object_storage_read_each_others_files() {
        use crate::{HashKey, ObjectInfo, VariantSpec};
        let dir = tempfile::tempdir().unwrap();
        let hash = HashKey::from_secret(b"one secret for both");
        let disk = LocalDisk::open(dir.path())
            .unwrap()
            .with_hash_key(hash.clone());
        let objects =
            ObjectStorage::new(Arc::new(FsBucket::open(dir.path()).unwrap())).with_hash_key(hash);
        let spec = VariantSpec::parse("300x200t").unwrap();

        let png = b"\x89PNG\r\n\x1a\nwritten by the disk".to_vec();
        let about = ObjectInfo::new().with_filename("ünï.png");
        let key = disk.put_blocking(&png, &about).unwrap();
        disk.put_variant_blocking(&key, spec, b"thumb").unwrap();
        assert_eq!(objects.address_of(&png), key);
        assert_eq!(block_on(objects.get(&key)).unwrap(), png);
        let meta = block_on(objects.meta(&key)).unwrap();
        assert_eq!(meta, disk.meta_blocking(&key).unwrap());
        assert_eq!(
            block_on(objects.get_variant(&key, spec)).unwrap().unwrap(),
            b"thumb"
        );
        // Both name it by its cache name, the render revision first (D117).
        let hex = key.to_hex();
        let listed = block_on(crate::bucket::Bucket::list(
            &FsBucket::open(dir.path()).unwrap(),
            &format!("variants/{}/{}/{hex}/", &hex[0..2], &hex[2..4]),
        ))
        .unwrap();
        let names: Vec<&str> = listed.iter().map(|l| l.path.as_str()).collect();
        assert_eq!(
            names,
            [format!(
                "variants/{}/{}/{hex}/{}",
                &hex[0..2],
                &hex[2..4],
                spec.cache_name()
            )]
        );

        let png2 = b"\x89PNG\r\n\x1a\nwritten by objects".to_vec();
        let key2 = block_on(objects.put(&png2, &about)).unwrap();
        block_on(objects.put_variant(&key2, spec, b"thumb2")).unwrap();
        assert_eq!(disk.get_blocking(&key2).unwrap(), png2);
        assert_eq!(
            disk.meta_blocking(&key2).unwrap(),
            block_on(objects.meta(&key2)).unwrap()
        );
        assert_eq!(
            disk.get_variant_blocking(&key2, spec).unwrap().unwrap(),
            b"thumb2"
        );

        // A delete by either takes the object and its variants.
        block_on(objects.delete(&key)).unwrap();
        assert!(!disk.exists_blocking(&key).unwrap());
        assert_eq!(disk.get_variant_blocking(&key, spec).unwrap(), None);
        disk.delete_blocking(&key2).unwrap();
        assert!(!block_on(objects.exists(&key2)).unwrap());
        assert_eq!(block_on(objects.get_variant(&key2, spec)).unwrap(), None);
    }

    /// What a disk store can do with a stream: everything, and 20 MiB.
    fn streaming() -> Can<'static> {
        Can {
            limit: None,
            signs: false,
            fetch: None,
            big: true,
            create_only: true,
            verifies: false,
            disposition: false,
            copies: true,
        }
    }

    fn tmp_is_empty(root: &std::path::Path) {
        let left: Vec<_> = std::fs::read_dir(root.join("tmp")).unwrap().collect();
        assert!(left.is_empty(), "files stayed in tmp/: {left:?}");
    }

    #[test]
    fn local_disk_keeps_the_streaming_contract() {
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
        assert!(store.streams());
        block_on(storage_streams(store, None, streaming()));
        tmp_is_empty(dir.path());
    }

    #[test]
    fn object_storage_on_a_disk_keeps_the_streaming_contract() {
        let dir = tempfile::tempdir().unwrap();
        let bucket: Arc<dyn crate::Bucket> = Arc::new(FsBucket::open(dir.path()).unwrap());
        let store: Arc<dyn Storage> = Arc::new(ObjectStorage::new(bucket.clone()));
        assert!(store.streams());
        block_on(storage_streams(store, Some(bucket), streaming()));
        tmp_is_empty(dir.path());
    }

    /// The same, with an address key: the hash of a stream is the HMAC
    /// `put` computes.
    #[test]
    fn a_keyed_store_streams_to_the_keyed_address() {
        use crate::{HashKey, ObjectInfo};
        let dir = tempfile::tempdir().unwrap();
        let hash = HashKey::from_secret(b"stream key");
        let disk = LocalDisk::open(dir.path().join("disk"))
            .unwrap()
            .with_hash_key(hash.clone());
        let objects = ObjectStorage::new(Arc::new(
            FsBucket::open(dir.path().join("objects")).unwrap(),
        ))
        .with_hash_key(hash);
        let bytes = b"\x89PNG\r\n\x1a\nkeyed".repeat(10_000);
        for store in [&disk as &dyn Storage, &objects] {
            let parts: Vec<Vec<u8>> = bytes.chunks(4097).map(<[u8]>::to_vec).collect();
            let key =
                block_on(store.put_stream(super::streams::of(parts), &ObjectInfo::new(), u64::MAX))
                    .unwrap();
            assert_eq!(key, disk.address_of(&bytes));
            assert_ne!(key, crate::ObjectKey::of(&bytes));
        }
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn pg_storage_keeps_the_streaming_contract_buffered() {
        let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
        else {
            super::cloud::skip("Postgres", "BROCANTH_TEST_DATABASE_URL");
            return;
        };
        super::cloud::reactor().block_on(async move {
            let store = crate::PgStorage::connect(&url).await.expect("connecting");
            store.migrate().await.expect("creating the tables");
            // D76: buffered, under its cap; it says so.
            assert!(!store.streams());
            let store: Arc<dyn Storage> = Arc::new(store);
            assert!(!store.streams());
            let deferred = crate::Deferred::new();
            deferred.set(store.clone());
            assert!(!deferred.streams());
            storage_streams(store, None, streaming()).await;
        });
    }

    /// The sweep reads the whole `brocanth_object_variants` table, so it
    /// runs in a schema of its own: the other tests share the public one.
    #[cfg(feature = "postgres")]
    #[test]
    fn pg_storage_sweeps_its_stale_variants() {
        use std::str::FromStr as _;
        let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
        else {
            super::cloud::skip("Postgres", "BROCANTH_TEST_DATABASE_URL");
            return;
        };
        super::cloud::reactor().block_on(async move {
            let schema = format!(
                "variant_sweep_{}",
                &crate::ObjectKey::random().unwrap().to_hex()[..12]
            );
            let admin = sqlx::PgPool::connect(&url).await.expect("connecting");
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                .execute(&admin)
                .await
                .expect("a schema");
            let options = sqlx::postgres::PgConnectOptions::from_str(&url)
                .expect("a Postgres URL")
                .options([("search_path", schema.as_str())]);
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .connect_with(options)
                .await
                .expect("connecting");
            let store = crate::PgStorage::from_pool(pool.clone());
            store.migrate().await.expect("creating the tables");
            crate::conformance::sweep(Arc::new(store)).await;
            pool.close().await;
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
                .execute(&admin)
                .await
                .expect("drop the schema");
            admin.close().await;
        });
    }

    #[cfg(feature = "postgres")]
    #[test]
    fn pg_storage_keeps_the_storage_contract() {
        let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
        else {
            super::cloud::skip("Postgres", "BROCANTH_TEST_DATABASE_URL");
            return;
        };
        super::cloud::reactor().block_on(async move {
            let store = crate::PgStorage::connect(&url)
                .await
                .expect("connecting")
                .with_max_object_bytes(4096)
                .unwrap();
            store.migrate().await.expect("creating the tables");
            storage(
                Arc::new(store),
                Can {
                    limit: Some(4096),
                    signs: false,
                    fetch: None,
                    big: false,
                    create_only: true,
                    verifies: false,
                    disposition: false,
                    copies: true,
                },
            )
            .await;
        });
    }
}

/// The harness the S3, GCS and Azure runs share: a reactor, a loud skip, a
/// fetcher for signed URLs, and the variables parsed.
#[cfg(any(
    feature = "postgres",
    feature = "s3",
    feature = "gcs",
    feature = "azure"
))]
pub(crate) mod cloud {
    /// A reactor with I/O and timers: the clients need both.
    pub fn reactor() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a reactor")
    }

    /// Says, past libtest's capture, that a backend's suite did not run.
    pub fn skip(backend: &str, var: &str) {
        use std::io::Write as _;
        let _ = std::io::stderr().write_all(
            format!(
                "\n============================================================\n\
                 SKIPPED: the {backend} conformance suite did not run.\n\
                 Set {var} to run it (docs/object-storage.md §7).\n\
                 ============================================================\n\n"
            )
            .as_bytes(),
        );
    }

    /// `http://key:secret@host:port/bucket`, as its parts.
    #[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
    pub struct Target {
        pub endpoint: String,
        // Read by the S3 and Azure runs; the GCS emulator takes no key.
        #[cfg_attr(not(any(feature = "s3", feature = "azure")), allow(dead_code))]
        pub user: Option<(String, String)>,
        pub bucket: String,
    }

    #[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
    pub fn target(var: &str) -> Option<Target> {
        let raw = std::env::var(var).ok().filter(|v| !v.trim().is_empty())?;
        let (scheme, rest) = raw.split_once("://").expect("a URL with a scheme");
        let (authority, bucket) = rest.split_once('/').expect("a URL with a bucket path");
        let (user, host) = match authority.rsplit_once('@') {
            Some((user, host)) => {
                let (k, s) = user.split_once(':').expect("key:secret before @");
                (Some((unescape(k), unescape(s))), host)
            }
            None => (None, authority),
        };
        Some(Target {
            endpoint: format!("{scheme}://{host}"),
            user,
            bucket: bucket.trim_end_matches('/').to_string(),
        })
    }

    /// A user part of a URL, percent-decoded: an Azure account key holds
    /// `/`, `+` and `=`, written `%2F`, `%2B` and `%3D`.
    #[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
    fn unescape(text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let hex = bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            match (bytes[i], hex) {
                (b'%', Some(b)) => {
                    out.push(b);
                    i += 3;
                }
                (b, _) => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).expect("UTF-8")
    }

    /// A prefix no other run uses.
    #[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
    pub fn run_prefix() -> String {
        format!(
            "run-{}",
            &crate::ObjectKey::random().unwrap().to_hex()[..16]
        )
    }

    /// Signed URLs read and written with `reqwest`.
    #[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
    pub struct Reqwest(pub reqwest::Client);

    #[cfg(any(feature = "s3", feature = "gcs", feature = "azure"))]
    impl crate::conformance::Fetch for Reqwest {
        fn get<'a>(&'a self, url: &'a str) -> crate::conformance::Fut<'a, Result<Vec<u8>, String>> {
            Box::pin(async move {
                let r = self.0.get(url).send().await.map_err(|e| e.to_string())?;
                let status = r.status();
                let body = r.bytes().await.map_err(|e| e.to_string())?;
                if !status.is_success() {
                    return Err(format!("{status}: {}", String::from_utf8_lossy(&body)));
                }
                Ok(body.to_vec())
            })
        }

        fn put<'a>(
            &'a self,
            url: &'a str,
            body: Vec<u8>,
        ) -> crate::conformance::Fut<'a, Result<(), String>> {
            Box::pin(async move {
                let r = self
                    .0
                    .put(url)
                    // Azure wants the blob type on a put; S3 and GCS
                    // ignore the header.
                    .header("x-ms-blob-type", "BlockBlob")
                    .body(body)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = r.status();
                if !status.is_success() {
                    let body = r.text().await.unwrap_or_default();
                    return Err(format!("{status}: {body}"));
                }
                Ok(())
            })
        }

        fn send<'a>(
            &'a self,
            method: &'a str,
            url: &'a str,
        ) -> crate::conformance::Fut<'a, Result<crate::conformance::Fetched, String>> {
            Box::pin(async move {
                let method =
                    reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
                let r = self
                    .0
                    .request(method, url)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = r.status().as_u16();
                let headers = r
                    .headers()
                    .iter()
                    .map(|(n, v)| {
                        (
                            n.as_str().to_ascii_lowercase(),
                            String::from_utf8_lossy(v.as_bytes()).into_owned(),
                        )
                    })
                    .collect();
                let body = r.bytes().await.map_err(|e| e.to_string())?.to_vec();
                Ok(crate::conformance::Fetched {
                    status,
                    headers,
                    body,
                })
            })
        }
    }
}

#[cfg(feature = "s3")]
mod s3 {
    use std::sync::Arc;

    use super::cloud::{reactor, run_prefix, skip, target, Reqwest, Target};
    use crate::cloud::{CloudBucket, S3Config};
    use crate::conformance::{bucket, storage, stored_disposition, Can};
    use crate::{Bucket, ObjectStorage};

    const VAR: &str = "BROCANTH_STORAGE_TEST_S3";

    fn config(t: &Target, prefix: Option<String>) -> S3Config {
        S3Config {
            bucket: t.bucket.clone(),
            region: "us-east-1".into(),
            endpoint: Some(t.endpoint.clone()),
            path_style: true,
            access_key_id: t.user.as_ref().map(|u| u.0.clone()),
            secret_access_key: t.user.as_ref().map(|u| u.1.clone()),
            session_token: None,
            prefix,
            ..S3Config::default()
        }
    }

    fn with_target(body: impl AsyncFnOnce(Target)) {
        let Some(t) = target(VAR) else {
            skip("S3", VAR);
            return;
        };
        reactor().block_on(body(t));
    }

    #[test]
    fn s3_keeps_the_bucket_contract() {
        with_target(async |t| {
            let b = Arc::new(CloudBucket::s3(&config(&t, None)).expect("a client"));
            let fetch = Reqwest(reqwest::Client::new());
            bucket(
                b,
                &run_prefix(),
                Can {
                    limit: None,
                    signs: true,
                    fetch: Some(&fetch),
                    big: true,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
        });
    }

    #[test]
    fn s3_keeps_the_storage_contract_under_a_prefix() {
        with_target(async |t| {
            let b = Arc::new(CloudBucket::s3(&config(&t, Some(run_prefix()))).expect("a client"));
            let fetch = Reqwest(reqwest::Client::new());
            let store = ObjectStorage::new(b.clone()).with_max_object_bytes(4096);
            stored_disposition(&store).await;
            storage(
                Arc::new(store),
                Can {
                    limit: Some(4096),
                    signs: true,
                    fetch: Some(&fetch),
                    big: false,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
            // The prefix is this run's alone, so the sweep reads only it.
            crate::conformance::sweep(Arc::new(ObjectStorage::new(b.clone()))).await;
            // Everything the store wrote is under its prefix, and the suite
            // deleted it all.
            assert!(b.list("").await.unwrap().is_empty());
        });
    }

    #[test]
    fn s3_keeps_the_streaming_contract_under_a_prefix() {
        with_target(async |t| {
            let b: Arc<dyn Bucket> =
                Arc::new(CloudBucket::s3(&config(&t, Some(run_prefix()))).expect("a client"));
            crate::conformance::storage_streams(
                Arc::new(ObjectStorage::new(b.clone())),
                Some(b.clone()),
                Can {
                    limit: None,
                    signs: true,
                    fetch: None,
                    big: true,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
            assert!(b.list("").await.unwrap().is_empty());
        });
    }

    /// The phase 1 spike of `docs/object-storage.md` §13 (question 2,
    /// D90): does MinIO refuse a `CopyObject` with `If-None-Match: *` onto
    /// a taken key? `object_store` sends the header when
    /// `copy_if_not_exists` names it, and expects a 412.
    ///
    /// It does not: MinIO takes the copy and replaces the object. So the
    /// setting cannot be the create-only copy on S3, and `CloudBucket`
    /// keeps a `head`, then a copy. If a later MinIO starts to refuse,
    /// this test fails, and D90 is worth a second look.
    #[test]
    fn minio_ignores_if_none_match_on_a_copy() {
        use object_store::aws::{AmazonS3Builder, S3CopyIfNotExists};
        use object_store::path::Path;
        use object_store::{CopyMode, CopyOptions, ObjectStore, ObjectStoreExt as _};
        with_target(async |t| {
            let (key, secret) = t.user.clone().expect("key:secret");
            let s3 = AmazonS3Builder::new()
                .with_bucket_name(&t.bucket)
                .with_region("us-east-1")
                .with_endpoint(&t.endpoint)
                .with_allow_http(true)
                .with_access_key_id(key)
                .with_secret_access_key(secret)
                .with_copy_if_not_exists(S3CopyIfNotExists::Header(
                    "If-None-Match".into(),
                    "*".into(),
                ))
                .build()
                .unwrap();
            let base = run_prefix();
            let (from, taken, free) = (
                Path::from(format!("{base}/from")),
                Path::from(format!("{base}/taken")),
                Path::from(format!("{base}/free")),
            );
            s3.put(&from, b"from".to_vec().into()).await.unwrap();
            s3.put(&taken, b"taken".to_vec().into()).await.unwrap();
            let create = || CopyOptions {
                mode: CopyMode::Create,
                ..Default::default()
            };
            let taken_over = s3.copy_opts(&from, &taken, create()).await;
            assert!(taken_over.is_ok(), "MinIO refused it now: {taken_over:?}");
            let now = s3.get(&taken).await.unwrap().bytes().await.unwrap();
            assert_eq!(&now[..], b"from", "the copy replaced the object");
            s3.copy_opts(&from, &free, create())
                .await
                .expect("a create-only copy to a free key");
            for p in [from, taken, free] {
                s3.delete(&p).await.unwrap();
            }
        });
    }

    #[test]
    fn a_missing_bucket_and_a_bad_key_fail_the_probe_with_help() {
        with_target(async |t| {
            let missing = CloudBucket::s3(&S3Config {
                bucket: "brocanth-no-such-bucket".into(),
                ..config(&t, None)
            })
            .unwrap();
            let said = missing.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("does not exist") && said.contains("help:"),
                "{said}"
            );

            let wrong = CloudBucket::s3(&S3Config {
                secret_access_key: Some("not-the-secret".into()),
                ..config(&t, None)
            })
            .unwrap();
            let said = wrong.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("credentials were refused") && said.contains("help:"),
                "{said}"
            );

            let unreachable = CloudBucket::s3(&S3Config {
                endpoint: Some("http://127.0.0.1:9".into()),
                ..config(&t, None)
            })
            .unwrap();
            let said = unreachable.probe().await.unwrap_err().to_string();
            assert!(said.contains("--storage.probe=false"), "{said}");
        });
    }

    /// The session token goes with each request: a token the server never
    /// issued is refused, where the same key and secret alone are taken.
    #[test]
    fn a_session_token_goes_with_the_key() {
        with_target(async |t| {
            let forged = CloudBucket::s3(&S3Config {
                session_token: Some("not-a-token-this-server-issued".into()),
                ..config(&t, None)
            })
            .unwrap();
            let said = forged.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("credentials were refused") && said.contains("session_token_file"),
                "{said}"
            );
            let plain = CloudBucket::s3(&config(&t, None)).unwrap();
            plain.probe().await.expect("the key alone is taken");

            // Temporary credentials from the server's STS: the three go
            // together, and the bucket contract holds on them.
            let Some((key, secret, token)) = assume_role(&t).await else {
                skip(
                    "S3 session token",
                    "an S3 server with STS AssumeRole (MinIO)",
                );
                return;
            };
            let temporary = Arc::new(
                CloudBucket::s3(&S3Config {
                    access_key_id: Some(key.clone()),
                    secret_access_key: Some(secret.clone()),
                    session_token: Some(token),
                    ..config(&t, None)
                })
                .unwrap(),
            );
            temporary.probe().await.expect("temporary credentials");
            let fetch = Reqwest(reqwest::Client::new());
            bucket(
                temporary,
                &run_prefix(),
                Can {
                    limit: None,
                    signs: true,
                    fetch: Some(&fetch),
                    big: false,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
            // The temporary key without its token is refused.
            let tokenless = CloudBucket::s3(&S3Config {
                access_key_id: Some(key),
                secret_access_key: Some(secret),
                ..config(&t, None)
            })
            .unwrap();
            assert!(tokenless.probe().await.is_err());
        });
    }

    /// A role from settings (D63): the key assumes it through the server's
    /// STS, and the role's temporary credentials sign every request and
    /// every signed URL. A key the server does not know fails the probe
    /// with a `help:` line that names `role_arn`.
    #[test]
    fn a_role_assumed_from_the_key_keeps_the_bucket_contract() {
        with_target(async |t| {
            if t.user.is_none() || assume_role(&t).await.is_none() {
                skip(
                    "S3 assumed role",
                    "an S3 server with STS AssumeRole (MinIO)",
                );
                return;
            }
            let role = S3Config {
                role_arn: Some("arn:aws:iam::123456789012:role/brocanth-test".into()),
                role_session_name: Some("conformance".into()),
                role_external_id: Some("brocanth-test".into()),
                role_duration: Some(std::time::Duration::from_secs(900)),
                ..config(&t, None)
            };
            let b = Arc::new(CloudBucket::s3(&role).expect("a client"));
            b.probe().await.expect("the role's credentials");
            // A signed URL carries the role's session token: the key alone
            // signs nothing.
            let url = b
                .signed_url(
                    crate::bucket::SignedMethod::Get,
                    &crate::bucket::ObjectPath::parse("objects/ab").unwrap(),
                    std::time::Duration::from_secs(60),
                    &crate::bucket::SignedGet::none(),
                )
                .await
                .unwrap()
                .unwrap();
            assert!(url.contains("X-Amz-Security-Token="), "{url}");
            let fetch = Reqwest(reqwest::Client::new());
            bucket(
                b,
                &run_prefix(),
                Can {
                    limit: None,
                    signs: true,
                    fetch: Some(&fetch),
                    big: false,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;

            let stranger = CloudBucket::s3(&S3Config {
                access_key_id: Some("not-a-key-this-server-knows".into()),
                ..role.clone()
            })
            .unwrap();
            let said = stranger.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("credentials were refused") && said.contains("role_arn"),
                "{said}"
            );
        });
    }

    /// Asks the server's STS for temporary credentials, signed with the
    /// run's key by `object_store`'s own SigV4. `None` when the server has
    /// no STS (or the run has no key).
    async fn assume_role(t: &Target) -> Option<(String, String, String)> {
        use object_store::aws::{AwsAuthorizer, AwsCredential};
        use object_store::client::HttpRequestBody;

        let (key_id, secret_key) = t.user.clone()?;
        let credential = AwsCredential {
            key_id,
            secret_key,
            token: None,
        };
        let body = "Action=AssumeRole&Version=2011-06-15&DurationSeconds=900";
        let mut request = http::Request::builder()
            .method("POST")
            .uri(format!("{}/", t.endpoint))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(HttpRequestBody::from(body.to_string()))
            .ok()?;
        AwsAuthorizer::new(&credential, "sts", "us-east-1")
            .try_authorize(&mut request, None)
            .ok()?;
        let mut send = reqwest::Client::new()
            .post(format!("{}/", t.endpoint))
            .body(body);
        for (name, value) in request.headers() {
            send = send.header(name.as_str(), value.as_bytes());
        }
        let answer = send.send().await.ok()?;
        if !answer.status().is_success() {
            return None;
        }
        let xml = answer.text().await.ok()?;
        let field = |name: &str| {
            let open = format!("<{name}>");
            let start = xml.find(&open)? + open.len();
            let end = start + xml[start..].find('<')?;
            Some(xml[start..end].to_string())
        };
        Some((
            field("AccessKeyId")?,
            field("SecretAccessKey")?,
            field("SessionToken")?,
        ))
    }
}

#[cfg(feature = "gcs")]
mod gcs {
    use std::sync::Arc;

    use super::cloud::{reactor, run_prefix, skip, target, Reqwest, Target};
    use crate::cloud::{CloudBucket, GcsConfig};
    use crate::conformance::{bucket, storage, Can};
    use crate::{Bucket, ObjectStorage};

    const VAR: &str = "BROCANTH_STORAGE_TEST_GCS";

    /// A service-account key made for this run with `openssl`, so a signed
    /// URL can be made; `None` when there is no `openssl`. Never checked in:
    /// a private key in a public repository is a finding even when it is a
    /// test's.
    fn key() -> Option<String> {
        let out = std::process::Command::new("openssl")
            .args([
                "genpkey",
                "-algorithm",
                "RSA",
                "-pkeyopt",
                "rsa_keygen_bits:2048",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let pem = String::from_utf8(out.stdout).ok()?.replace('\n', "\\n");
        Some(format!(
            r#"{{"type":"service_account","client_email":"conformance@brocanth.test","private_key_id":"conformance","private_key":"{pem}"}}"#
        ))
    }

    fn config(t: &Target, prefix: Option<String>, credentials: Option<String>) -> GcsConfig {
        GcsConfig {
            bucket: t.bucket.clone(),
            credentials,
            endpoint: Some(t.endpoint.clone()),
            prefix,
        }
    }

    /// The emulator takes a bucket with no credential.
    async fn create_bucket(t: &Target) {
        let r = reqwest::Client::new()
            .post(format!("{}/storage/v1/b?project=brocanth", t.endpoint))
            .header("content-type", "application/json")
            .body(format!(r#"{{"name":"{}"}}"#, t.bucket))
            .send()
            .await
            .expect("the emulator answers");
        assert!(
            r.status().is_success() || r.status().as_u16() == 409,
            "creating the bucket: {}",
            r.status()
        );
    }

    fn with_target(body: impl AsyncFnOnce(Target)) {
        let Some(t) = target(VAR) else {
            skip("GCS", VAR);
            return;
        };
        reactor().block_on(async move {
            create_bucket(&t).await;
            body(t).await;
        });
    }

    #[test]
    fn gcs_keeps_the_bucket_contract() {
        with_target(async |t| {
            let key = key();
            let signs = key.is_some();
            if !signs {
                skip("GCS signed URL", "an `openssl` on PATH");
            }
            let b = Arc::new(CloudBucket::gcs(&config(&t, None, key)).expect("a client"));
            let fetch = Reqwest(reqwest::Client::new());
            bucket(
                b,
                &run_prefix(),
                Can {
                    limit: None,
                    signs,
                    fetch: signs.then_some(&fetch as _),
                    // The emulator has no XML multipart upload (405), and
                    // ignores `ifGenerationMatch=0`. GCS has both; these
                    // two paths are checked against S3 only.
                    big: false,
                    create_only: false,
                    verifies: false,
                    disposition: false,
                    copies: false,
                },
            )
            .await;
        });
    }

    #[test]
    fn gcs_keeps_the_storage_contract_under_a_prefix() {
        with_target(async |t| {
            let key = key();
            let signs = key.is_some();
            let b =
                Arc::new(CloudBucket::gcs(&config(&t, Some(run_prefix()), key)).expect("a client"));
            let fetch = Reqwest(reqwest::Client::new());
            let store = ObjectStorage::new(b.clone()).with_max_object_bytes(4096);
            // No `stored_disposition` here: the emulator drops
            // `Content-Disposition` from an XML-API put. S3 proves it.
            storage(
                Arc::new(store),
                Can {
                    limit: Some(4096),
                    signs,
                    fetch: signs.then_some(&fetch as _),
                    big: false,
                    create_only: true,
                    verifies: false,
                    disposition: false,
                    copies: false,
                },
            )
            .await;
            // The prefix is this run's alone, so the sweep reads only it.
            crate::conformance::sweep(Arc::new(ObjectStorage::new(b.clone()))).await;
            assert!(b.list("").await.unwrap().is_empty());
        });
    }

    #[test]
    fn gcs_keeps_the_streaming_contract_under_a_prefix() {
        with_target(async |t| {
            let b: Arc<dyn Bucket> = Arc::new(
                CloudBucket::gcs(&config(&t, Some(run_prefix()), None)).expect("a client"),
            );
            crate::conformance::storage_streams(
                Arc::new(ObjectStorage::new(b.clone())),
                Some(b.clone()),
                Can {
                    limit: None,
                    signs: false,
                    fetch: None,
                    // No XML multipart upload on the emulator: the streams
                    // stay under one part. S3 and Azure put 20 MiB.
                    big: false,
                    create_only: false,
                    verifies: false,
                    disposition: false,
                    copies: false,
                },
            )
            .await;
            assert!(b.list("").await.unwrap().is_empty());
        });
    }

    #[test]
    fn a_missing_gcs_bucket_fails_the_probe_with_help() {
        with_target(async |t| {
            let missing = CloudBucket::gcs(&GcsConfig {
                bucket: "brocanth-no-such-bucket".into(),
                ..config(&t, None, None)
            })
            .unwrap();
            let said = missing.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("does not exist") && said.contains("help:"),
                "{said}"
            );
        });
    }
}

#[cfg(feature = "azure")]
pub(crate) mod azure {
    use std::sync::Arc;

    use super::cloud::{reactor, run_prefix, skip, target, Reqwest, Target};
    use crate::cloud::{AzureConfig, CloudBucket};
    use crate::conformance::{bucket, storage, stored_disposition, Can};
    use crate::{Bucket, ObjectStorage};

    const VAR: &str = "BROCANTH_STORAGE_TEST_AZURE";

    /// `http://account:key@host:port/container`: the account's URL is the
    /// endpoint with the account as its path, as Azurite serves it.
    pub(crate) fn config(t: &Target, prefix: Option<String>) -> AzureConfig {
        let (account, key) = t.user.clone().expect("account:key before @");
        AzureConfig {
            endpoint: Some(format!("{}/{account}", t.endpoint)),
            account,
            container: t.bucket.clone(),
            access_key: Some(key),
            prefix,
        }
    }

    /// Creates the container on the emulator: `object_store` has no call
    /// that makes one, so the run sends the one REST call itself, signed
    /// with the account key (Shared Key). 409: it is there already.
    pub(crate) async fn create_container(t: &Target) {
        let (account, key) = t.user.clone().expect("account:key before @");
        let url = format!("{}/{account}/{}?restype=container", t.endpoint, t.bucket);
        let date = http_date(std::time::SystemTime::now());
        let version = "2021-08-06";
        // PUT, eleven empty standard headers (a zero length is empty), the
        // `x-ms-` headers, then the account and the path with the query.
        let to_sign = format!(
            "PUT\n\n\n\n\n\n\n\n\n\n\n\nx-ms-date:{date}\nx-ms-version:{version}\n/{account}/{account}/{}\nrestype:container",
            t.bucket
        );
        let r = reqwest::Client::new()
            .put(&url)
            .header("x-ms-date", &date)
            .header("x-ms-version", version)
            .header("content-length", "0")
            .header(
                "authorization",
                format!("SharedKey {account}:{}", shared_key(&key, &to_sign)),
            )
            .send()
            .await
            .expect("the emulator answers");
        let status = r.status().as_u16();
        assert!(
            status == 201 || status == 409,
            "creating the container: {status}: {}",
            r.text().await.unwrap_or_default()
        );
    }

    /// The Shared Key signature: HMAC-SHA256 under the decoded account key,
    /// in base64.
    fn shared_key(key: &str, to_sign: &str) -> String {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;
        use hmac::{Hmac, KeyInit, Mac};
        let key = STANDARD.decode(key).expect("the account key is base64");
        let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&key).expect("any length");
        mac.update(to_sign.as_bytes());
        STANDARD.encode(mac.finalize().into_bytes())
    }

    /// An HTTP date, `Sun, 06 Nov 1994 08:49:37 GMT`, with no date crate.
    fn http_date(at: std::time::SystemTime) -> String {
        let secs = at
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_secs();
        let (days, rest) = (secs / 86_400, secs % 86_400);
        let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
        // Days to a civil date (Howard Hinnant's algorithm).
        let z = days as i64 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        let name = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ][(month - 1) as usize];
        format!(
            "{weekday}, {day:02} {name} {year} {:02}:{:02}:{:02} GMT",
            rest / 3600,
            rest % 3600 / 60,
            rest % 60
        )
    }

    #[test]
    fn an_http_date_is_rfc_1123() {
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(784_111_777);
        assert_eq!(http_date(at), "Sun, 06 Nov 1994 08:49:37 GMT");
    }

    fn with_target(body: impl AsyncFnOnce(Target)) {
        let Some(t) = target(VAR) else {
            skip("Azure", VAR);
            return;
        };
        reactor().block_on(async move {
            create_container(&t).await;
            body(t).await;
        });
    }

    #[test]
    fn azure_keeps_the_bucket_contract() {
        with_target(async |t| {
            let b = Arc::new(CloudBucket::azure(&config(&t, None)).expect("a client"));
            let fetch = Reqwest(reqwest::Client::new());
            bucket(
                b,
                &run_prefix(),
                Can {
                    limit: None,
                    // A SAS of our own, overrides inside (D60).
                    signs: true,
                    fetch: Some(&fetch),
                    big: true,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
        });
    }

    #[test]
    fn azure_keeps_the_storage_contract_under_a_prefix() {
        with_target(async |t| {
            let b =
                Arc::new(CloudBucket::azure(&config(&t, Some(run_prefix()))).expect("a client"));
            let store = ObjectStorage::new(b.clone()).with_max_object_bytes(4096);
            stored_disposition(&store).await;
            let fetch = Reqwest(reqwest::Client::new());
            storage(
                Arc::new(store),
                Can {
                    limit: Some(4096),
                    signs: true,
                    fetch: Some(&fetch),
                    big: false,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
            // The prefix is this run's alone, so the sweep reads only it.
            crate::conformance::sweep(Arc::new(ObjectStorage::new(b.clone()))).await;
            assert!(b.list("").await.unwrap().is_empty());
        });
    }

    #[test]
    fn azure_keeps_the_streaming_contract_under_a_prefix() {
        with_target(async |t| {
            let b: Arc<dyn Bucket> =
                Arc::new(CloudBucket::azure(&config(&t, Some(run_prefix()))).expect("a client"));
            let store = Arc::new(ObjectStorage::new(b.clone()));
            crate::conformance::storage_streams(
                store,
                Some(b.clone()),
                Can {
                    limit: None,
                    signs: true,
                    fetch: None,
                    big: true,
                    create_only: true,
                    verifies: true,
                    disposition: true,
                    copies: true,
                },
            )
            .await;
            assert!(b.list("").await.unwrap().is_empty());
        });
    }

    /// The phase 1 spike of `docs/object-storage.md` §13 (D74): `object_store`
    /// does not wait for `x-ms-copy-status`. Azurite answers a copy inside
    /// one account as done: the status is `success` at once, and the copy
    /// is whole when the call returns.
    #[test]
    fn an_azure_copy_is_done_when_it_returns() {
        with_target(async |t| {
            let base = run_prefix();
            let b = CloudBucket::azure(&config(&t, Some(base))).expect("a client");
            let from = crate::ObjectPath::parse("spike/from").unwrap();
            let to = crate::ObjectPath::parse("spike/to").unwrap();
            let bytes = vec![5u8; 6 * 1024 * 1024];
            b.put(&from, bytes.clone().into(), crate::PutOptions::new())
                .await
                .unwrap();
            b.copy(&from, &to, true).await.expect("copy");
            let url = b
                .signed_url(
                    crate::SignedMethod::Get,
                    &to,
                    std::time::Duration::from_secs(60),
                    &crate::SignedGet::none(),
                )
                .await
                .unwrap()
                .unwrap();
            let r = reqwest::Client::new().head(&url).send().await.unwrap();
            assert_eq!(r.status().as_u16(), 200);
            assert_eq!(
                r.headers()
                    .get("x-ms-copy-status")
                    .and_then(|v| v.to_str().ok()),
                Some("success")
            );
            assert_eq!(
                b.get(&to, None).await.unwrap().bytes().await.unwrap(),
                bytes
            );
            b.delete(&from).await.unwrap();
            b.delete(&to).await.unwrap();
        });
    }

    #[test]
    fn a_missing_container_and_a_bad_key_fail_the_probe_with_help() {
        with_target(async |t| {
            let missing = CloudBucket::azure(&AzureConfig {
                container: "brocanth-no-such-container".into(),
                ..config(&t, None)
            })
            .unwrap();
            let said = missing.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("container \"brocanth-no-such-container\" does not exist")
                    && said.contains("help:"),
                "{said}"
            );

            // A key of the right shape that is not the account's.
            let wrong = CloudBucket::azure(&AzureConfig {
                access_key: Some("bm90LXRoZS1hY2NvdW50LWtleS1hdC1hbGwtbm90LWF0LWFsbA==".into()),
                ..config(&t, None)
            })
            .unwrap();
            let said = wrong.probe().await.unwrap_err().to_string();
            assert!(
                said.contains("credentials were refused") && said.contains("access_key_file"),
                "{said}"
            );

            let unreachable = CloudBucket::azure(&AzureConfig {
                endpoint: Some("http://127.0.0.1:9/devstoreaccount1".into()),
                ..config(&t, None)
            })
            .unwrap();
            let said = unreachable.probe().await.unwrap_err().to_string();
            assert!(said.contains("--storage.probe=false"), "{said}");
        });
    }
}
