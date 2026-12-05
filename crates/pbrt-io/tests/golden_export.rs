//! Golden hashes of the text export. The direct-preview pipeline (see
//! routes through the shared emitter; these constants pin the canonicalized
//! scene.pbrt so any formatting drift fails before it can ship.
//!
//! Canonicalization: imports assign fresh UUIDs, so `resource_{uuid}` and
//! `assets/{uuid}-name` tokens are replaced with first-appearance ordinals
//! (`<u0>`, `<u1>`, ...) before hashing. Traversal order is deterministic,
//! so the same structure always canonicalizes to the same text.
use pbrt_io::{ImportOptions, export_project, import_project};
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path};

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}
/// Replace the `resource_{uuid}` / `assets/{uuid}` UUIDs with first-appearance
/// ordinals so fresh imports of the same scene hash identically. Traversal
/// order is deterministic, so the numbering (and the hash) is stable.
fn canonicalize(bytes: &[u8]) -> String {
    let text = String::from_utf8(bytes.to_vec()).expect("scene.pbrt must be UTF-8");
    let chars: Vec<char> = text.chars().collect();
    let mut ordinals = std::collections::BTreeMap::<String, usize>::new();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if is_uuid_at(&chars, index) {
            let uuid: String = chars[index..index + 36].iter().collect();
            let next = ordinals.len();
            let slot = *ordinals.entry(uuid).or_insert(next);
            out.push_str(&format!("<u{slot}>"));
            index += 36;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// Canonical 8-4-4-4-12 lowercase hex spelling at `index`.
fn is_uuid_at(chars: &[char], index: usize) -> bool {
    if index + 36 > chars.len() {
        return false;
    }
    for (offset, c) in chars[index..index + 36].iter().enumerate() {
        match offset {
            8 | 13 | 18 | 23 => {
                if *c != '-' {
                    return false;
                }
            }
            _ => {
                if !is_hex(*c) {
                    return false;
                }
            }
        }
    }
    true
}

fn golden(source: &str, expected: &str) {
    let temp = tempfile::tempdir().unwrap();
    let (store, session) = import_project(
        &fixture(source),
        &temp.path().join("project"),
        &ImportOptions::default(),
        || false,
    )
    .unwrap();
    let exported = export_project(
        &session.snapshot(),
        &store,
        &temp.path().join("bundle"),
        None,
        || false,
    )
    .unwrap();
    let bytes = fs::read(&exported).unwrap();
    let actual = format!("{:x}", Sha256::digest(canonicalize(&bytes).as_bytes()));
    println!("NEWHASH {source} {actual}");
    if std::env::var("PBRT_UI_GOLDEN_IGNORE").is_ok() {
        return;
    }
    assert_eq!(
        actual, expected,
        "{source}: scene.pbrt drifted from the golden hash (P5 violation); \
         investigate before touching any emitter logic"
    );
}

// 2026-11-07: hashes repinned for the deliberate 2026-11-05 "persist
// explicit scene render camera selection and settings" emission format
// (the selected camera's start/end Transform pair plus its own Camera
// directive at the end of Options) and for no longer double-emitting that
// Camera node in the generic options pass (export/import idempotency).
// For matrix-preview this also moves the first Transform in the text to
// the camera block; the fixture-matrix pins live in
// direct_preview_parity::matrix_directives_keep_their_lexical_shape.
// 2026-11-09: repinned for transform-parent resolution (identity/coordinate
// resets resolved at import and pose-based camera emission: a
// posed static camera now writes a single inverse-pose `Transform` instead of
// the start/end ActiveTransform pair.
// 2026-12-05: matrix-preview is static; import folds its equal shutter
// samples and no longer emits animation directives.
#[test]
fn export_text_is_pinned_by_golden_hashes() {
    // Hashes are content pins, not secrets: any intentional change to the
    // emission format must update them in the same commit with a reason.
    golden(
        "minimal.pbrt",
        "c0fb52b9abd62ab715dc6158f15c2db8e20aa0b88f08a3d41bd75a09a8521382",
    );
    golden(
        "editor-preview.pbrt",
        "2e5b9fc84e78bc4599cc17744ee26990f4a82fa2f66500c4b692261659190e2c",
    );
    golden(
        "instances-preview.pbrt",
        "cbad73d88d3242664a5a2a174968998b5dcca62aad5cb78adae6589af10ca39d",
    );
    golden(
        "render-preview.pbrt",
        "0b9eee51d17c1f8fd842da3f22a0ee973c12b9d4f9958f6be2110239e6c9d2a9",
    );
    golden(
        "matrix-preview.pbrt",
        "c5361cedcf68b4aab1d95d38e0911897ea861b309e82af512f92d6b35f7beb47",
    );
}
