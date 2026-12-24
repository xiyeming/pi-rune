//! Composer attachments: how a paste becomes an [`Attachment`], and how it reaches pi.
//!
//! pi's protocol carries **images inline only** (`prompt.images` / `steer.images`, each
//! `{type:"image", data:<base64>, mimeType}`). There is no file-reference channel, so an attachment
//! is always bytes the client holds — a pasted screenshot, or an image file the user dropped.
//!
//! The *chips*, the paste hook, and the remove buttons are not ours: `session_view`'s composer
//! draws them from `ComposerHost::composer_attachments`, so the only thing this module owns is the
//! conversion and the send-time base64.

use std::sync::Arc;

use base64::Engine as _;
use opencode_kit::model::Attachment;
use opencode_kit::prompt::PathAttachment;
use pi_protocol::command::{ImageContent, ImageKind};

use crate::state::State;

/// How many attachments one prompt may carry. pi has no documented cap; this keeps a paste storm
/// from turning into a 100 MB request.
pub const MAX_ATTACHMENTS: usize = 8;

/// The largest single attachment accepted, the same 20 MB OpenCode allows inline.
pub const MAX_BYTES: usize = 20 << 20;

/// The MIME type a file's name says it is, when pi reads that type.
fn mime_for(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    })
}

/// Adds an attachment, refusing duplicates and anything past [`MAX_BYTES`]. Returns whether it
/// went in.
pub fn push(state: &mut State, att: Attachment) -> bool {
    if att.bytes.len() > MAX_BYTES || state.attachments.len() >= MAX_ATTACHMENTS {
        return false;
    }
    // The same screenshot pasted twice is one attachment: name plus length identifies a paste,
    // because a second paste of the same bitmap re-encodes to the same PNG.
    if state
        .attachments
        .iter()
        .any(|other| other.name == att.name && other.bytes.len() == att.bytes.len())
    {
        return false;
    }
    state.attachments.push(att);
    state.touch_chrome();
    true
}

/// Reads image files from the clipboard's file list. pi has nowhere to put a text file, so a
/// non-image path is ignored rather than attached and rejected later.
pub fn push_files(state: &mut State, files: &[std::path::PathBuf]) -> bool {
    let mut took = false;
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(mime) = mime_for(name) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        took |= push(
            state,
            Attachment {
                mime: mime.to_owned(),
                name: name.to_owned(),
                bytes: Arc::from(bytes),
                media: None,
            },
        );
    }
    took
}

/// The MIME OpenCode gives a folder reference.
pub const DIRECTORY_MIME: &str = "application/x-directory";

/// Attaches files or folders by **path**: anything pi cannot take inline.
///
/// pi's protocol has no path channel — `prompt.images` is bytes only — so a path attachment is
/// carried the way a `@` mention is: as text in the prompt, which the agent then reads with its own
/// tools. It is also what makes folders attachable at all.
pub fn push_path(state: &mut State, path: &std::path::Path) -> bool {
    let dir = path.is_dir();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let mime = if dir {
        DIRECTORY_MIME.to_owned()
    } else {
        mime_for(&name).unwrap_or("text/plain").to_owned()
    };
    // Images and only images go inline: anything else is a reference the agent reads.
    if !dir && mime.starts_with("image/") {
        return push_files(state, std::slice::from_ref(&path.to_path_buf()));
    }
    let shown = relative_to_cwd(state, path);
    if state.path_attachments.iter().any(|other| other.path == shown) {
        return false;
    }
    if state.path_attachments.len() + state.attachments.len() >= MAX_ATTACHMENTS {
        return false;
    }
    state.path_attachments.push(PathAttachment {
        name,
        mime,
        path: shown,
        mentions: Vec::new(),
    });
    state.touch_chrome();
    true
}

/// A path as the prompt shows it: relative to the workspace when it is inside it.
fn relative_to_cwd(state: &State, path: &std::path::Path) -> String {
    if let Some(cwd) = &state.cwd
        && let Ok(rest) = path.strip_prefix(cwd)
    {
        return rest.to_string_lossy().replace('\\', "/");
    }
    path.to_string_lossy().replace('\\', "/")
}

/// Drops a path attachment by its `path`.
pub fn remove_path(state: &mut State, path: &str) {
    let at = state.path_attachments.iter().position(|att| att.path == path);
    if let Some(at) = at {
        state.path_attachments.remove(at);
        state.touch_chrome();
    }
}

/// Wire form of a path reference in a prompt. Pi 1.11's own `@` completion inserts plain paths
/// without a leading `@` (file tools now keep a literal leading `@` for real files such as
/// `@types/global.d.ts`). Paths containing whitespace — including Unicode spaces like U+3000 —
/// are wrapped in backticks so the boundary is unambiguous to the model; inner codepoints are
/// never rewritten.
pub fn format_path_reference(path: &str) -> String {
    if !path.is_empty() && !path.chars().any(char::is_whitespace) {
        return path.to_owned();
    }
    if path.contains('`') {
        format!("\"{}\"", path.replace('"', "\\\""))
    } else {
        format!("`{path}`")
    }
}

/// The path references the next prompt carries, one per line as plain (or backticked) paths.
///
/// `covered` holds the paths already written into the prompt by a composer pill: a path picked
/// from the `@` menu is already in the text as an atom, and naming it twice would send it twice.
pub fn path_mentions(state: &State, covered: &std::collections::HashSet<String>) -> String {
    state
        .path_attachments
        .iter()
        .filter(|att| !covered.contains(&att.path))
        .map(|att| format_path_reference(&att.path))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The wire form of the current attachments, in the order they were attached.
pub fn images(state: &State) -> Vec<ImageContent> {
    let engine = base64::engine::general_purpose::STANDARD;
    state
        .attachments
        .iter()
        .map(|att| ImageContent {
            kind: ImageKind::Image,
            data: engine.encode(&att.bytes),
            mime_type: att.mime.clone(),
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn png(name: &str) -> Attachment {
        Attachment {
            mime: "image/png".into(),
            name: name.into(),
            bytes: Arc::from(PNG_1X1),
            media: None,
        }
    }

    #[test]
    fn the_same_paste_twice_is_one_attachment() {
        let mut state = State::default();
        assert!(push(&mut state, png("pasted.png")));
        assert!(!push(&mut state, png("pasted.png")));
        assert_eq!(state.attachments.len(), 1);
    }

    #[test]
    fn attachments_become_base64_images_for_the_wire() {
        let mut state = State::default();
        push(&mut state, png("shot.png"));
        let images = images(&state);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime_type, "image/png");
        assert!(images[0].data.starts_with("iVBORw0KGgo"), "PNG header in base64");
    }

    #[test]
    fn the_cap_refuses_rather_than_grows() {
        let mut state = State::default();
        for index in 0..(MAX_ATTACHMENTS + 3) {
            push(&mut state, png(&format!("f{index}.png")));
        }
        assert_eq!(state.attachments.len(), MAX_ATTACHMENTS);
    }

    #[test]
    fn a_non_image_file_is_not_attached() {
        let mut state = State::default();
        let path = std::env::temp_dir().join("pi-client-notes.txt");
        std::fs::write(&path, b"hello").ok();
        assert!(!push_files(&mut state, std::slice::from_ref(&path)));
        assert!(state.attachments.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn path_references_match_pi_1_11_plain_path_rules() {
        assert_eq!(format_path_reference("src/main.rs"), "src/main.rs");
        assert_eq!(format_path_reference("executor_lib/"), "executor_lib/");
        assert_eq!(format_path_reference("@types/global.d.ts"), "@types/global.d.ts");
        assert_eq!(format_path_reference("src/my file.rs"), "`src/my file.rs`");
        assert_eq!(format_path_reference("会議　メモ.md"), "`会議　メモ.md`");
        assert_eq!(format_path_reference("dir `tick`/a b.txt"), "\"dir `tick`/a b.txt\"");
    }

    #[test]
    fn path_mentions_emit_plain_paths_and_skip_pill_covered_ones() {
        let mut state = State::default();
        state.cwd = Some("/work".into());
        let dir = std::env::temp_dir().join(format!("pi-rune-attach-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // push_path checks is_dir on disk for mime; non-existing paths under temp are files (plain text).
        push_path(&mut state, &dir.join("a.rs"));
        state.path_attachments.clear();
        // Use direct relative paths via state fixture: test dedupe against pill `path:` ids.
        state.path_attachments.push(opencode_kit::prompt::PathAttachment {
            name: "a.rs".into(),
            mime: "text/plain".into(),
            path: "src/a.rs".into(),
            mentions: Vec::new(),
        });
        state.path_attachments.push(opencode_kit::prompt::PathAttachment {
            name: "b file.rs".into(),
            mime: "text/plain".into(),
            path: "src/b file.rs".into(),
            mentions: Vec::new(),
        });
        let covered = ["src/a.rs".to_owned()].into_iter().collect();
        assert_eq!(path_mentions(&state, &covered), "`src/b file.rs`");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
