//! `filesystem` as 0.1.1 answered it (the outcomes of `tools/device/calls.py filesystem`).

use super::Fixture;
use crate::error::ErrorCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn files_are_written_edited_read_and_managed() {
    let f = Fixture::new();
    let fs = "filesystem";
    assert_eq!(
        f.fails(fs, "manage", json!({"operation": "delete", "recursive": true, "target": f.path("")})),
        ErrorCode::NotFound
    );
    f.call(fs, "manage", json!({"operation": "mkdir", "parents": true, "target": f.path("/a/b")}));
    assert_eq!(f.fails(fs, "manage", json!({"operation": "mkdir", "target": f.path("/a")})), ErrorCode::AlreadyExists);

    let written =
        f.call(fs, "write", json!({"mode": "create", "target": f.path("/a/one.txt"), "content": "hello\nworld\n"}));
    assert_eq!(
        written,
        json!({"bytes_written": 12, "sha256": "4a1e67f2fe1d1cc7b31d0ca2ec441da4778203a036a77da10344c85e24ff0f92"})
    );
    assert_eq!(
        f.fails(fs, "write", json!({"mode": "create", "target": f.path("/a/one.txt"), "content": "again"})),
        ErrorCode::AlreadyExists
    );
    f.call(fs, "write", json!({"mode": "replace", "target": f.path("/a/one.txt"), "content": "line1\nline2\nline3\n"}));
    let edited = f.call(
        fs,
        "write",
        json!({"mode": "edit", "target": f.path("/a/one.txt"), "replacements": [{"old": "line2", "new": "LINE2"}]}),
    );
    assert_eq!(edited["sha256"], "4a93310ba44ada03b621f14b37ce728e05d4488b093e93c7db6fe5184ab0c88a");
    assert_eq!(
        f.fails(
            fs,
            "write",
            json!({"mode": "edit", "target": f.path("/a/one.txt"), "replacements": [{"old": "absent", "new": "x"}]})
        ),
        ErrorCode::InvalidArgument
    );
    f.call(
        fs,
        "write",
        json!({"mode": "create", "target": f.path("/a/bin.dat"), "content": "AAEC/w==", "encoding": "base64"}),
    );

    let whole = f.call(fs, "read", json!({"target": f.path("/a/one.txt")}));
    assert_eq!(whole["data"], "line1\nLINE2\nline3\n");
    assert_eq!(whole["truncated"], false);
    let page = f.call(fs, "read", json!({"target": f.path("/a/one.txt"), "offset": 3, "max_bytes": 4}));
    assert_eq!(
        page,
        json!({"data": "e1\nL", "next_offset": 7, "returned_bytes": 4, "total_size": 18, "truncated": true})
    );
    assert_eq!(f.call(fs, "read", json!({"target": f.path("/a/bin.dat"), "encoding": "base64"}))["data"], "AAEC/w==");
    assert_eq!(f.fails(fs, "read", json!({"target": f.path("/a/missing.txt")})), ErrorCode::NotFound);
    assert_eq!(f.fails(fs, "read", json!({"target": f.path("/a")})), ErrorCode::InvalidArgument);

    let file = f.call(fs, "inspect", json!({"target": f.path("/a/one.txt")}));
    assert_eq!((file["type"].clone(), file["size"].clone()), (json!("file"), json!(18)));
    f.call(
        fs,
        "manage",
        json!({"operation": "copy", "source": f.path("/a/one.txt"), "destination": f.path("/a/two.txt")}),
    );
    f.call(
        fs,
        "manage",
        json!({"operation": "copy", "source": f.path("/a"), "destination": f.path("/c"), "recursive": true}),
    );
    assert!(f.file("/c/b").is_dir() && f.file("/c/two.txt").is_file());
    f.call(
        fs,
        "manage",
        json!({"operation": "move", "source": f.path("/a/two.txt"), "destination": f.path("/a/three.txt")}),
    );
    assert_eq!(
        f.fails(
            fs,
            "manage",
            json!({"operation": "move", "source": f.path("/a/three.txt"), "destination": f.path("/a/one.txt")})
        ),
        ErrorCode::AlreadyExists
    );
    let listed = f.call(fs, "inspect", json!({"target": f.path(""), "recursive": true, "max_entries": 2}));
    assert_eq!(listed["entries"].as_array().unwrap().len(), 2);
    assert_eq!(f.fails(fs, "manage", json!({"operation": "delete", "target": f.path("/a")})), ErrorCode::NotEmpty);
    f.call(fs, "manage", json!({"operation": "delete", "recursive": true, "target": f.path("/c")}));
    assert!(!f.file("/c").exists());
    assert_eq!(
        f.fails(fs, "inspect", json!({"target": {"type": "path", "value": "relative/path"}})),
        ErrorCode::InvalidArgument
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_is_not_copied_or_moved_into_itself() {
    let f = Fixture::new();
    f.call("filesystem", "manage", json!({"operation": "mkdir", "parents": true, "target": f.path("/tree/inner")}));
    let into_itself = |operation| json!({"operation": operation, "source": f.path("/tree"), "destination": f.path("/tree/inner/copy"), "recursive": true});
    assert_eq!(f.fails("filesystem", "manage", into_itself("copy")), ErrorCode::InvalidArgument);
    assert_eq!(f.fails("filesystem", "manage", into_itself("move")), ErrorCode::InvalidArgument);
    assert!(!f.file("/tree/inner/copy").exists());
    assert!(f.file("/tree/inner").is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_fit_a_frame_and_keep_character_boundaries() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.file("")).unwrap();
    let bytes = vec![0xff_u8; 300_000];
    std::fs::write(f.file("/binary"), &bytes).unwrap();
    let mut offset = 0;
    let mut restored = Vec::new();
    loop {
        let page = f.call(
            "filesystem",
            "read",
            json!({"target": f.path("/binary"), "offset": offset, "max_bytes": bytes.len(), "encoding": "base64"}),
        );
        assert_eq!(page["total_size"], bytes.len());
        assert!(page.to_string().len() < crate::tools::FRAME_LIMIT);
        restored.extend(STANDARD.decode(page["data"].as_str().unwrap()).unwrap());
        let Some(next) = page["next_offset"].as_u64() else {
            assert_eq!(page["truncated"], false);
            break;
        };
        assert_eq!(next, offset + page["returned_bytes"].as_u64().unwrap());
        offset = next;
    }
    assert_eq!(restored, bytes);

    let text = "a\u{1}\u{1f600}".repeat(50_000);
    std::fs::write(f.file("/text"), &text).unwrap();
    let read =
        |offset: u64, max_bytes: u64| json!({"target": f.path("/text"), "offset": offset, "max_bytes": max_bytes});
    let small = f.call("filesystem", "read", read(0, 3));
    assert_eq!((small["data"].clone(), small["next_offset"].clone()), (json!("a\u{1}"), json!(2)));
    assert_eq!(f.fails("filesystem", "read", read(2, 1)), ErrorCode::InvalidArgument);
    assert_eq!(f.fails("filesystem", "read", read(3, 8)), ErrorCode::InvalidArgument);
    let (mut offset, mut restored) = (0, String::new());
    loop {
        let page = f.call("filesystem", "read", read(offset, 1_048_576));
        assert!(page.to_string().len() < crate::tools::FRAME_LIMIT);
        restored.push_str(page["data"].as_str().unwrap());
        let Some(next) = page["next_offset"].as_u64() else {
            break;
        };
        assert!(next > offset && text.is_char_boundary(next as usize));
        offset = next;
    }
    assert_eq!(restored, text);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_is_not_published_over_a_file_that_changed_after_it_was_read() {
    use crate::tools::filesystem::{version, write_atomically};
    let f = Fixture::new();
    f.call("filesystem", "manage", json!({"operation": "mkdir", "parents": true, "target": f.path("")}));
    f.call("filesystem", "write", json!({"mode": "create", "target": f.path("/x.txt"), "content": "read"}));
    let path = f.base.join("files/x.txt");
    let read = version(&std::fs::symlink_metadata(&path).unwrap());
    std::fs::write(&path, "written by someone else").unwrap();
    let refused = write_atomically(&path, b"edited", false, Some(read)).unwrap_err();
    assert_eq!(refused.code, ErrorCode::RevisionConflict);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "written by someone else");
    let current = version(&std::fs::symlink_metadata(&path).unwrap());
    write_atomically(&path, b"edited", false, Some(current)).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited");
}
