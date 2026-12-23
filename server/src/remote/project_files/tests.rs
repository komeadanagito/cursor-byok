//! Exercises T3 workspace search and the shared project boundary for phone previews.

use std::fs;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::json;
use tempfile::{tempdir, TempDir};

use super::*;

fn write(dir: &TempDir, path: &str, bytes: impl AsRef<[u8]>) {
    let path = dir.path().join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn files(dir: &TempDir, query: &str) -> Value {
    read(
        dir.path(),
        Operation::Search(query.into()),
        &CancellationToken::new(),
    )
    .unwrap()
}

fn paths(dir: &TempDir, query: &str) -> Vec<String> {
    let files = files(dir, query);
    files["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["path"].as_str().unwrap().to_owned())
        .collect()
}

fn preview(dir: &TempDir, path: &str) -> Option<Value> {
    read(
        dir.path(),
        Operation::Preview(path.into()),
        &CancellationToken::new(),
    )
}

#[test]
fn dotfiles_remain_searchable_but_ignores_apply_to_listing_and_guessed_previews() {
    let root = tempdir().unwrap();
    write(
        &root,
        ".gitignore",
        "*.log\n!keep.log\nignored/\nreinclude/\n",
    );
    write(&root, ".ignore", "out/\n!reinclude/\n");
    write(
        &root,
        "src/.gitignore",
        "/secret*.txt\n!secret-public.txt\n",
    );
    for path in [
        ".gitignore-visible",
        ".github/build.yml",
        "keep.log",
        "src/secret-public.txt",
        "reinclude/yes",
    ] {
        write(&root, path, "ok");
        assert!(preview(&root, path).is_some(), "{path}");
    }
    let hidden = [
        ".git/config",
        "src/.git",
        "ignored/file",
        "src/forbidden.log",
        "src/secret.txt",
        "out/hide",
        "target/bin",
        "node_modules/dep/pkg",
        ".next/pkg",
        "dist/pkg",
    ];
    for path in hidden {
        write(&root, path, "secret");
        assert!(preview(&root, path).is_none(), "{path}");
    }
    let all = files(&root, "");
    assert_eq!(all["truncated"], false);
    let entries = all["entries"].as_array().unwrap();
    assert!(entries.contains(&json!({"path":".github","kind":"directory"})));
    assert!(entries.contains(&json!({"path":".gitignore","kind":"file"})));
    assert_eq!(paths(&root, "log"), ["keep.log"]);
    assert_eq!(paths(&root, "reinclude/yes"), ["reinclude/yes"]);
    for path in hidden {
        assert!(!entries.iter().any(|entry| entry["path"] == path), "{path}");
    }
}

#[test]
fn query_prefix_fuzzy_ranking_and_glob_filters_follow_t3() {
    let root = tempdir().unwrap();
    for path in [
        "ghfixci",
        "github-fix-ci",
        "src/Code.TS",
        "src/inner/Code.tsx",
        "src/vendor/test.ts",
        "src/[id].rs",
        ".env",
    ] {
        write(&root, path, "");
    }
    assert_eq!(paths(&root, "@.././Gfc"), ["ghfixci", "github-fix-ci"]);
    assert_eq!(
        paths(&root, "@./src code *.ts *.tsx !/inner/"),
        ["src/Code.TS"]
    );
    assert_eq!(
        paths(&root, "**/*.{tsx,ts} !vendor"),
        ["src/inner/Code.tsx"]
    );
    assert_eq!(paths(&root, "[id].rs"), ["src/[id].rs"]);
    assert_eq!(paths(&root, ".env"), [".env"]);
    assert!(paths(&root, "absent").is_empty());
}

#[test]
fn truncated_means_more_matches_or_an_incomplete_scan_not_merely_a_full_page() {
    let root = tempdir().unwrap();
    for i in 0..100 {
        write(&root, &format!("item-{i:03}.txt"), "");
    }
    let full = files(&root, "*.txt");
    assert_eq!(full["entries"].as_array().unwrap().len(), 100);
    assert_eq!(full["truncated"], false);
    write(&root, "item-100.txt", "");
    let extra = files(&root, "*.txt");
    assert_eq!(extra["entries"], full["entries"]);
    assert_eq!(extra["truncated"], true);
    assert_eq!(files(&root, "absent")["truncated"], false);
    assert!(read(
        root.path(),
        Operation::Search("x".repeat(8192)),
        &CancellationToken::new()
    )
    .is_none());
}

#[test]
fn preview_refuses_ambiguous_paths_and_never_splits_a_text_character() {
    let root = tempdir().unwrap();
    write(&root, "ok.txt", "text");
    write(&root, "binary", b"a\0bc");
    for path in [
        "",
        ".",
        "./ok.txt",
        "folder/../ok.txt",
        "folder//file",
        "/ok.txt",
        "../ok.txt",
        "C:\\file",
        "\\\\host\\share",
        "ok.txt:stream",
        "ok.txt\0",
        "binary",
    ] {
        assert!(preview(&root, path).is_none(), "{path}");
    }
    let text = "有".repeat((256 * 1024) / 3);
    write(&root, "long.txt", format!("{text}末尾"));
    let reply = preview(&root, "long.txt").unwrap();
    assert_eq!(reply["truncated"], true);
    assert_eq!(reply["bodyBase64"], STANDARD.encode(&text));
    write(&root, "wide.txt", [0xff, 0xfe, 0x41, 0, 0x42, 0]);
    assert_eq!(
        preview(&root, "wide.txt").unwrap()["bodyBase64"],
        STANDARD.encode("AB")
    );
}

#[cfg(unix)]
#[test]
fn links_and_replaced_directories_cannot_escape_a_search_or_preview() {
    use std::os::unix::fs::symlink;
    let root = tempdir().unwrap();
    let outside = tempdir().unwrap();
    write(&outside, "secret.txt", "no");
    write(&root, "src/secret.txt", "ok");
    symlink(outside.path().join("secret.txt"), root.path().join("link")).unwrap();
    symlink(outside.path(), root.path().join("other")).unwrap();
    assert_eq!(paths(&root, "secret"), ["src/secret.txt"]);
    fs::remove_dir_all(root.path().join("src")).unwrap();
    symlink(outside.path(), root.path().join("src")).unwrap();
    assert!(paths(&root, "").is_empty());
    for path in ["link", "other/secret.txt", "src/secret.txt"] {
        assert!(preview(&root, path).is_none());
    }
    assert!(read(
        &root.path().join("other"),
        Operation::Search(String::new()),
        &CancellationToken::new()
    )
    .is_none());
}

#[test]
fn revoked_grants_stop_search_and_preview_before_delivery() {
    let root = tempdir().unwrap();
    write(&root, "secret", "hidden");
    let grant = CancellationToken::new();
    grant.cancel();
    for operation in [
        Operation::Search("".into()),
        Operation::Preview("secret".into()),
    ] {
        assert!(read(root.path(), operation, &grant).is_none());
    }
}

#[test]
fn legacy_source_previews_preserve_t3s_chinese_and_korean_detections() {
    let root = tempdir().unwrap();
    // Vectors from packages/shared/src/filePreview.test.ts.
    for (text, bytes) in [
        ("你好", &[0xc4, 0xe3, 0xba, 0xc3][..]),
        (
            "안녕하세요",
            &[0xbe, 0xc8, 0xb3, 0xe7, 0xc7, 0xcf, 0xbc, 0xbc, 0xbf, 0xe4],
        ),
    ] {
        write(&root, "legacy.txt", bytes);
        let reply = preview(&root, "legacy.txt").unwrap();
        assert_eq!(reply["bodyBase64"], STANDARD.encode(text));
    }
}

#[cfg(unix)]
#[test]
fn replacing_an_ancestor_cannot_redirect_an_already_authorized_workspace() {
    use std::os::unix::fs::symlink;

    let root = tempdir().unwrap();
    let other = tempdir().unwrap();
    let project = root.path().join("projects/code");
    write(&root, "projects/code/test.rs", "first");
    write(&other, "code/test.rs", "second");
    let read_file = || {
        read(
            &project,
            Operation::Preview("test.rs".into()),
            &CancellationToken::new(),
        )
    };
    assert_eq!(read_file().unwrap()["bodyBase64"], STANDARD.encode("first"));
    fs::rename(root.path().join("projects"), root.path().join("original")).unwrap();
    symlink(other.path(), root.path().join("projects")).unwrap();
    assert!(read_file().is_none());
}

#[test]
fn screenshots_larger_than_the_text_limit_have_a_complete_decodable_preview() {
    let root = tempdir().unwrap();
    let mut seed = 1u32;
    let pixels = image::RgbImage::from_fn(960, 480, |_, _| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let [_, r, g, b] = seed.to_le_bytes();
        image::Rgb([r, g, b])
    });
    let path = root.path().join("screenshot.png");
    pixels.save(&path).unwrap();
    assert!(fs::metadata(path).unwrap().len() > MAX_FILE_BYTES);
    let result = preview(&root, "screenshot.png").unwrap();
    let bytes = STANDARD
        .decode(result["bodyBase64"].as_str().unwrap())
        .unwrap();
    let image = image::load_from_memory(&bytes).expect("a preview cannot be a partial image");
    assert_eq!(image.width(), 2 * image.height());
    assert_eq!(
        result["contentType"],
        image::guess_format(&bytes).unwrap().to_mime_type()
    );
    assert_eq!(result["truncated"], false);
}

#[test]
fn unsupported_binary_files_are_not_delivered_as_images_by_file_extension_alone() {
    let root = tempdir().unwrap();
    write(&root, "misleading.png", [0, 0, 0, 22, 0, 8, 0x51, 0xff]);
    assert!(preview(&root, "misleading.png").is_none());
    write(&root, "icon.svg", "<svg></svg>");
    assert_eq!(
        preview(&root, "icon.svg").unwrap()["contentType"],
        "text/plain; charset=utf-8"
    );
    write(&root, "image.png", b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        preview(&root, "image.png").unwrap()["contentType"],
        "image/png"
    );
}

#[test]
fn folder_lists_only_visible_direct_children_even_when_nested_files_fill_search() {
    let dir = tempdir().unwrap();
    for i in 0..120 {
        write(&dir, &format!("a b/nested/{i}"), "");
    }
    write(&dir, "a b/z.js", "");
    write(&dir, "a b/secret", "");
    write(&dir, ".gitignore", "secret\n");
    let children = |path: &str| {
        read(
            dir.path(),
            Operation::Children(path.into()),
            &CancellationToken::new(),
        )
    };
    let result = children("a b").unwrap();
    assert_eq!(
        result["entries"],
        json!([{"path":"a b/nested","kind":"directory"},{"path":"a b/z.js","kind":"file"}])
    );
    assert!(children("../").is_none());
    assert!(children(".git").is_none());
}
