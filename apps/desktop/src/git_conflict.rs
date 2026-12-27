//! Merge conflict marker parsing, resolution, git stage inspection, and atomic file writes.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_BLOB_CHECK_BYTES: usize = 8192;
const MAX_WORKTREE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictHunk {
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
    pub ours_label: String,
    pub theirs_label: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Conflict(ConflictHunk),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HunkChoice {
    Ours,
    Theirs,
    BothOursThenTheirs,
    BothTheirsThenOurs,
    Custom(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictStages {
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictFile {
    pub rel: String,
    pub stages: ConflictStages,
    pub worktree: String,
}

fn strip_eol(raw: &str) -> &str {
    let line = raw.strip_suffix('\n').unwrap_or(raw);
    line.strip_suffix('\r').unwrap_or(line)
}

fn is_start_marker(line: &str) -> bool {
    line == "<<<<<<<" || line.starts_with("<<<<<<< ")
}

fn is_base_marker(line: &str) -> bool {
    line == "|||||||" || line.starts_with("||||||| ")
}

fn is_sep_marker(line: &str) -> bool {
    line == "======="
}

fn is_end_marker(line: &str) -> bool {
    line == ">>>>>>>" || line.starts_with(">>>>>>> ")
}

fn marker_label(line: &str, marker: &str) -> String {
    line.strip_prefix(marker).unwrap_or("").trim().to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Ours,
    Base,
    Theirs,
}

struct OpenConflict {
    start_line: usize,
    raw: String,
    ours: String,
    base: String,
    theirs: String,
    has_base: bool,
    ours_label: String,
    theirs_label: String,
    section: Section,
}

struct ParsedConflict {
    hunk: ConflictHunk,
    raw: String,
}

enum RawSegment {
    Text(String),
    Conflict(ParsedConflict),
}

fn parse_raw_segments(content: &str) -> Vec<RawSegment> {
    let mut out: Vec<RawSegment> = Vec::new();
    let mut text = String::new();
    let mut open: Option<OpenConflict> = None;

    for (line_no, raw_line) in (1..).zip(content.split_inclusive('\n')) {
        let line = strip_eol(raw_line);
        match open.as_mut() {
            None => {
                if is_start_marker(line) {
                    if !text.is_empty() {
                        out.push(RawSegment::Text(std::mem::take(&mut text)));
                    }
                    open = Some(OpenConflict {
                        start_line: line_no,
                        raw: raw_line.to_owned(),
                        ours: String::new(),
                        base: String::new(),
                        theirs: String::new(),
                        has_base: false,
                        ours_label: marker_label(line, "<<<<<<<"),
                        theirs_label: String::new(),
                        section: Section::Ours,
                    });
                } else {
                    text.push_str(raw_line);
                }
            }
            Some(oc) => {
                oc.raw.push_str(raw_line);
                if is_end_marker(line) {
                    oc.theirs_label = marker_label(line, ">>>>>>>");
                    if let Some(done) = open.take() {
                        out.push(RawSegment::Conflict(ParsedConflict {
                            hunk: ConflictHunk {
                                ours: done.ours,
                                base: if done.has_base { Some(done.base) } else { None },
                                theirs: done.theirs,
                                ours_label: done.ours_label,
                                theirs_label: done.theirs_label,
                                start_line: done.start_line,
                                end_line: line_no,
                            },
                            raw: done.raw,
                        }));
                    }
                } else if oc.section != Section::Theirs && is_base_marker(line) {
                    oc.has_base = true;
                    oc.section = Section::Base;
                } else if oc.section != Section::Theirs && is_sep_marker(line) {
                    oc.section = Section::Theirs;
                } else {
                    match oc.section {
                        Section::Ours => oc.ours.push_str(raw_line),
                        Section::Base => oc.base.push_str(raw_line),
                        Section::Theirs => oc.theirs.push_str(raw_line),
                    }
                }
            }
        }
    }

    if let Some(unterminated) = open.take() {
        text.push_str(&unterminated.raw);
    }
    if !text.is_empty() {
        out.push(RawSegment::Text(text));
    }
    out
}

pub fn parse_conflict_segments(content: &str) -> Vec<Segment> {
    parse_raw_segments(content)
        .into_iter()
        .map(|seg| match seg {
            RawSegment::Text(t) => Segment::Text(t),
            RawSegment::Conflict(pc) => Segment::Conflict(pc.hunk),
        })
        .collect()
}

fn push_with_newline(out: &mut String, s: &str) {
    out.push_str(s);
    if !s.is_empty() && !s.ends_with('\n') {
        out.push('\n');
    }
}

fn hunk_to_marked_string(h: &ConflictHunk) -> String {
    let mut out = String::new();
    out.push_str("<<<<<<< ");
    out.push_str(&h.ours_label);
    out.push('\n');
    push_with_newline(&mut out, &h.ours);
    if let Some(base) = &h.base {
        out.push_str("||||||| merged common ancestors\n");
        push_with_newline(&mut out, base);
    }
    out.push_str("=======\n");
    push_with_newline(&mut out, &h.theirs);
    out.push_str(">>>>>>> ");
    out.push_str(&h.theirs_label);
    out.push('\n');
    out
}

pub fn segments_to_string(segments: &[Segment]) -> String {
    let mut out = String::new();
    for seg in segments {
        match seg {
            Segment::Text(t) => out.push_str(t),
            Segment::Conflict(h) => out.push_str(&hunk_to_marked_string(h)),
        }
    }
    out
}

pub fn has_unresolved_markers(content: &str) -> bool {
    content.split_inclusive('\n').any(|raw| is_start_marker(strip_eol(raw)))
}

pub fn hunk_count(content: &str) -> usize {
    parse_conflict_segments(content)
        .iter()
        .filter(|s| matches!(s, Segment::Conflict(_)))
        .count()
}

fn join_two_parts(first: &str, second: &str) -> String {
    let mut out = String::with_capacity(first.len() + second.len() + 1);
    push_with_newline(&mut out, first);
    out.push_str(second);
    out
}

pub fn resolve_hunk_text(hunk: &ConflictHunk, choice: &HunkChoice) -> String {
    match choice {
        HunkChoice::Ours => hunk.ours.clone(),
        HunkChoice::Theirs => hunk.theirs.clone(),
        HunkChoice::BothOursThenTheirs => join_two_parts(&hunk.ours, &hunk.theirs),
        HunkChoice::BothTheirsThenOurs => join_two_parts(&hunk.theirs, &hunk.ours),
        HunkChoice::Custom(s) => s.clone(),
    }
}

pub fn resolve_all(content: &str, choice: &HunkChoice) -> String {
    let mut out = String::new();
    for seg in parse_raw_segments(content) {
        match seg {
            RawSegment::Text(t) => out.push_str(&t),
            RawSegment::Conflict(pc) => out.push_str(&resolve_hunk_text(&pc.hunk, choice)),
        }
    }
    out
}

pub fn resolve_selected(content: &str, decisions: &[(usize, HunkChoice)]) -> String {
    let mut out = String::new();
    let mut index: usize = 0;
    for seg in parse_raw_segments(content) {
        match seg {
            RawSegment::Text(t) => out.push_str(&t),
            RawSegment::Conflict(pc) => {
                if let Some((_, choice)) = decisions.iter().find(|(i, _)| *i == index) {
                    out.push_str(&resolve_hunk_text(&pc.hunk, choice));
                } else {
                    out.push_str(&pc.raw);
                }
                index += 1;
            }
        }
    }
    out
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .output()
        .map_err(|e| format!("Failed to run git {}: {e}", args.join(" ")))
}

fn git_error(out: &std::process::Output, fallback: &str) -> String {
    let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if err.is_empty() { format!("{fallback} (status {})", out.status) } else { err }
}

fn has_nul_prefix(bytes: &[u8]) -> bool {
    let n = bytes.len().min(MAX_BLOB_CHECK_BYTES);
    bytes[..n].contains(&0)
}

pub fn unmerged_paths(cwd: &Path) -> Result<Vec<String>, String> {
    let out = run_git(cwd, &["ls-files", "-u", "-z"])?;
    if !out.status.success() {
        return Err(git_error(&out, "git ls-files -u failed"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for entry in text.split('\0') {
        if entry.is_empty() {
            continue;
        }
        if let Some(tab) = entry.find('\t') {
            let path = &entry[tab + 1..];
            if !path.is_empty() && seen.insert(path.to_owned()) {
                paths.push(path.to_owned());
            }
        }
    }
    Ok(paths)
}

fn cat_blob(cwd: &Path, sha: &str) -> Result<Option<String>, String> {
    let out = run_git(cwd, &["cat-file", "blob", sha])?;
    if !out.status.success() {
        return Err(git_error(&out, "git cat-file blob failed"));
    }
    if has_nul_prefix(&out.stdout) {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&out.stdout).into_owned()))
}

pub fn read_stages(cwd: &Path, rel: &str) -> Result<ConflictStages, String> {
    if rel.is_empty() || rel.contains('\0') {
        return Err("Invalid path for read_stages.".to_owned());
    }
    let out = run_git(cwd, &["ls-files", "-u", "-z", "--", rel])?;
    if !out.status.success() {
        return Err(git_error(&out, "git ls-files -u failed"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut stages = ConflictStages::default();
    for entry in text.split('\0') {
        if entry.is_empty() {
            continue;
        }
        let Some(tab) = entry.find('\t') else { continue };
        let path = &entry[tab + 1..];
        if path != rel {
            continue;
        }
        let mut fields = entry[..tab].split_whitespace();
        let _mode = fields.next();
        let Some(sha) = fields.next() else { continue };
        let Some(stage) = fields.next() else { continue };
        match stage {
            "1" => stages.base = cat_blob(cwd, sha)?,
            "2" => stages.ours = cat_blob(cwd, sha)?,
            "3" => stages.theirs = cat_blob(cwd, sha)?,
            _ => {}
        }
    }
    Ok(stages)
}

pub fn load_conflict_file(cwd: &Path, rel: &str) -> Result<ConflictFile, String> {
    let stages = read_stages(cwd, rel)?;
    let mut worktree = String::new();
    let full = cwd.join(rel);
    if let Ok(file) = File::open(&full) {
        let mut buf = Vec::new();
        file.take(MAX_WORKTREE_BYTES)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed to read {}: {e}", full.display()))?;
        if has_nul_prefix(&buf) {
            return Err("binary conflict file not supported".to_owned());
        }
        worktree = String::from_utf8_lossy(&buf).into_owned();
    }
    Ok(ConflictFile { rel: rel.to_owned(), stages, worktree })
}

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn tmp_sibling_path(path: &Path) -> PathBuf {
    let n = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let mut name = std::ffi::OsString::from(".");
    if let Some(fname) = path.file_name() {
        name.push(fname);
    }
    name.push(format!(".pi-rune-tmp-{}-{n}", std::process::id()));
    parent.join(name)
}

pub fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let tmp = tmp_sibling_path(path);
    let write_result = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp.display()))?;
        file.write_all(content.as_bytes())
            .and_then(|()| file.flush())
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp.display()))?;
        drop(file);
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&tmp, meta.permissions())
                .map_err(|e| format!("Failed to set permissions on {}: {e}", tmp.display()))?;
        }
        fs::rename(&tmp, path)
            .map_err(|e| format!("Failed to rename {} to {}: {e}", tmp.display(), path.display()))?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_result
}

pub fn stage_resolved(cwd: &Path, rel: &str) -> Result<(), String> {
    if rel.is_empty() || rel.contains('\0') {
        return Err("Invalid path to stage.".to_owned());
    }
    let full = cwd.join(rel);
    let bytes = fs::read(&full).map_err(|e| {
        format!("Refusing to stage '{rel}': working tree file is missing or unreadable ({e}). Resolve it on disk first (or use git rm to delete it).")
    })?;
    if has_nul_prefix(&bytes) {
        return Err(format!("Refusing to stage '{rel}': binary file is not supported."));
    }
    let text = String::from_utf8_lossy(&bytes);
    if has_unresolved_markers(&text) {
        return Err(format!("Refusing to stage '{rel}': unresolved conflict markers (<<<<<<<) are still present."));
    }
    let out = run_git(cwd, &["add", "--", rel])?;
    if !out.status.success() {
        return Err(git_error(&out, &format!("git add failed for '{rel}'")));
    }
    Ok(())
}

fn cap_block(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("\n…(truncated)");
        out
    } else {
        s.to_owned()
    }
}

pub fn build_ai_conflict_prompt(rel: &str, content: &str, selected: &[usize]) -> String {
    let segments = parse_conflict_segments(content);
    let hunks: Vec<(usize, &ConflictHunk)> = segments
        .iter()
        .filter_map(|s| match s {
            Segment::Conflict(h) => Some(h),
            Segment::Text(_) => None,
        })
        .enumerate()
        .collect();

    let chosen: Vec<(usize, &ConflictHunk)> = if selected.is_empty() {
        hunks
    } else {
        let mut indices: Vec<usize> = selected.to_vec();
        indices.sort_unstable();
        indices.dedup();
        hunks.into_iter().filter(|(idx, _)| indices.contains(idx)).collect()
    };

    let all_lines: Vec<&str> = content.lines().collect();
    let mut prompt = String::new();
    prompt.push_str(&format!("You are resolving git merge conflicts in the file `{rel}`.\n"));
    if selected.is_empty() {
        prompt.push_str("Below are all conflict hunks in the file.\n\n");
    } else {
        prompt.push_str(
            "Focus ONLY on the conflict hunk(s) listed below (by their 0-based conflict index). Leave other conflicts and unrelated code untouched unless strictly required for compilation.\n\n",
        );
    }

    for (index, hunk) in chosen {
        prompt.push_str(&format!("## Conflict #{index} (marker lines {}..={})\n", hunk.start_line, hunk.end_line));
        prompt.push_str(&format!("ours label: {}\ntheirs label: {}\n\n", hunk.ours_label, hunk.theirs_label));

        let before_start = hunk.start_line.saturating_sub(8).max(1);
        let before_end = hunk.start_line.saturating_sub(1).min(all_lines.len());
        prompt.push_str("Surrounding context before (up to 8 lines):\n```text\n");
        if before_start <= before_end {
            for line in all_lines[before_start - 1..before_end].iter().take(200) {
                prompt.push_str(line);
                prompt.push('\n');
            }
        }
        prompt.push_str("```\n");

        prompt.push_str(&format!("OURS (lines from {}..={}):\n```text\n", hunk.start_line, hunk.end_line));
        prompt.push_str(&cap_block(&hunk.ours, 6000));
        prompt.push_str("\n```\n");

        if let Some(base) = &hunk.base {
            prompt.push_str("BASE (common ancestor):\n```text\n");
            prompt.push_str(&cap_block(base, 6000));
            prompt.push_str("\n```\n");
        }

        prompt.push_str("THEIRS:\n```text\n");
        prompt.push_str(&cap_block(&hunk.theirs, 6000));
        prompt.push_str("\n```\n");

        let after_start = hunk.end_line.saturating_add(1);
        let after_end = hunk.end_line.saturating_add(8).min(all_lines.len());
        prompt.push_str("Surrounding context after (up to 8 lines):\n```text\n");
        if after_start <= after_end {
            for line in all_lines[after_start - 1..after_end].iter().take(200) {
                prompt.push_str(line);
                prompt.push('\n');
            }
        }
        prompt.push_str("```\n\n");
    }

    prompt.push_str(
        "Instructions:\n\
         1. Briefly explain what ours (HEAD) and theirs (incoming) each intended, and how their changes interact.\n\
         2. Resolve the conflict cleanly by editing the file directly (using your file editing tools): combine or choose the correct logic so the result compiles and keeps code and tests correct.\n\
         3. Do NOT leave any conflict markers (`<<<<<<<`, `=======`, `>>>>>>>`) behind in the resolved regions.\n",
    );
    prompt
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let n = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pi-rune-conflict-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git_out(cwd: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git").current_dir(cwd).args(args).output().expect("run git")
    }

    fn git_ok(cwd: &Path, args: &[&str]) {
        let out = git_out(cwd, args);
        assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    }

    fn commit_all(cwd: &Path, message: &str) {
        git_ok(cwd, &["add", "-A"]);
        git_ok(
            cwd,
            &[
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
    }

    #[test]
    fn merge_and_diff3_round_trip_and_counts() {
        let merge = "intro\n<<<<<<< HEAD\nour line 1\nour line 2\n=======\ntheir line\n>>>>>>> feature/b\noutro\n";
        let segs = parse_conflict_segments(merge);
        assert_eq!(segments_to_string(&segs), merge);
        assert_eq!(hunk_count(merge), 1);
        match &segs[1] {
            Segment::Conflict(h) => {
                assert_eq!(h.ours, "our line 1\nour line 2\n");
                assert_eq!(h.base, None);
                assert_eq!(h.theirs, "their line\n");
                assert_eq!(h.ours_label, "HEAD");
                assert_eq!(h.theirs_label, "feature/b");
                assert_eq!(h.start_line, 2);
                assert_eq!(h.end_line, 7);
            }
            Segment::Text(_) => panic!("expected conflict segment"),
        }

        let diff3 = "a\n<<<<<<< HEAD\nours\n||||||| merged common ancestors\nbase text\n=======\ntheirs\n>>>>>>> other\nz\n";
        assert_eq!(segments_to_string(&parse_conflict_segments(diff3)), diff3);
        let dsegs = parse_conflict_segments(diff3);
        match &dsegs[1] {
            Segment::Conflict(h) => assert_eq!(h.base.as_deref(), Some("base text\n")),
            Segment::Text(_) => panic!("expected diff3 conflict"),
        }
        assert!(!has_unresolved_markers("plain text\nno conflicts\n"));
        assert!(has_unresolved_markers(merge));
    }

    #[test]
    fn resolution_choices_and_selected() {
        let content = concat!(
            "top\n",
            "<<<<<<< HEAD\nours-a",
            "\n=======\ntheirs-a\n>>>>>>> b1\n",
            "middle\n",
            "<<<<<<< HEAD\nours-b\n",
            "=======\ntheirs-b\n>>>>>>> b2\n",
            "bottom\n",
        );
        // Hunk 0 ours lacks trailing newline before =======? Build a hunk explicitly for newline test.
        let custom_hunk = ConflictHunk {
            ours: "ours-no-nl".to_owned(),
            base: None,
            theirs: "theirs-no-nl".to_owned(),
            ours_label: "HEAD".to_owned(),
            theirs_label: "b".to_owned(),
            start_line: 1,
            end_line: 5,
        };
        assert_eq!(resolve_hunk_text(&custom_hunk, &HunkChoice::Ours), "ours-no-nl");
        assert_eq!(resolve_hunk_text(&custom_hunk, &HunkChoice::Theirs), "theirs-no-nl");
        assert_eq!(
            resolve_hunk_text(&custom_hunk, &HunkChoice::BothOursThenTheirs),
            "ours-no-nl\ntheirs-no-nl"
        );
        assert_eq!(
            resolve_hunk_text(&custom_hunk, &HunkChoice::BothTheirsThenOurs),
            "theirs-no-nl\nours-no-nl"
        );
        assert_eq!(
            resolve_hunk_text(&custom_hunk, &HunkChoice::Custom("my custom text".to_owned())),
            "my custom text"
        );

        let both = resolve_all(content, &HunkChoice::BothOursThenTheirs);
        assert!(!both.contains("<<<<<<<"));
        assert!(both.contains("ours-a\ntheirs-a\n"));

        let only_second = resolve_selected(content, &[(1, HunkChoice::Theirs)]);
        assert_eq!(only_second.matches("<<<<<<<").count(), 1);
        assert!(only_second.contains("<<<<<<< HEAD\nours-a\n=======\ntheirs-a\n>>>>>>> b1"));
        assert!(only_second.contains("theirs-b\nbottom\n"));
        assert!(!only_second.contains("ours-b"));
        assert_eq!(hunk_count(&only_second), 1);
        assert_eq!(resolve_selected(content, &[]), content);
    }

    #[test]
    fn setext_nested_and_unterminated_markers() {
        let setext = "Heading One\n=======\n\nHeading Two\n-------\nbody\n";
        let segs = parse_conflict_segments(setext);
        assert_eq!(segs, vec![Segment::Text(setext.to_owned())]);
        assert!(!has_unresolved_markers(setext));
        assert_eq!(hunk_count(setext), 0);

        let nested = "<<<<<<< HEAD\nours start\n<<<<<<< inner\nours after inner\n=======\ntheirs has <<<<<<< not-at-col0\n>>>>>>> b\nend\n";
        let nsegs = parse_conflict_segments(nested);
        assert_eq!(nsegs.len(), 2);
        assert_eq!(segments_to_string(&nsegs), nested);
        assert_eq!(hunk_count(nested), 1);

        let unterminated = "before\n<<<<<<< HEAD\nours stuff\n=======\ntheirs stuff\n";
        let usegs = parse_conflict_segments(unterminated);
        assert_eq!(usegs, vec![Segment::Text("before\n".to_owned()), Segment::Text("<<<<<<< HEAD\nours stuff\n=======\ntheirs stuff\n".to_owned())]);
        assert_eq!(segments_to_string(&usegs), unterminated);
        assert!(has_unresolved_markers(unterminated));
        assert_eq!(hunk_count(unterminated), 0);
        assert_eq!(resolve_all(unterminated, &HunkChoice::Ours), unterminated);
    }

    #[test]
    fn prompt_includes_selected_hunks_only_and_caps() {
        let mut filler = String::new();
        for i in 0..30 {
            filler.push_str(&format!("filler line {i}\n"));
        }
        let content = format!(
            "{filler}<<<<<<< HEAD\nUNIQUE_OURS_ALPHA\n=======\nUNIQUE_THEIRS_ALPHA\n>>>>>>> b1\n{filler}<<<<<<< HEAD\nUNIQUE_OURS_BETA\n=======\nUNIQUE_THEIRS_BETA\n>>>>>>> b2\n"
        );
        let all_prompt = build_ai_conflict_prompt("src/foo.rs", &content, &[]);
        assert!(all_prompt.contains("src/foo.rs"));
        assert!(all_prompt.contains("31..=35"));
        assert!(all_prompt.contains("UNIQUE_OURS_ALPHA"));
        assert!(all_prompt.contains("UNIQUE_THEIRS_BETA"));
        assert!(all_prompt.contains("<<<<<<<"));

        let selected_prompt = build_ai_conflict_prompt("src/foo.rs", &content, &[1]);
        assert!(selected_prompt.contains("UNIQUE_OURS_BETA"));
        assert!(selected_prompt.contains("UNIQUE_THEIRS_BETA"));
        assert!(!selected_prompt.contains("UNIQUE_OURS_ALPHA"));
        assert!(!selected_prompt.contains("UNIQUE_THEIRS_ALPHA"));
        assert!(selected_prompt.contains("Focus ONLY"));

        let huge = "x".repeat(7000);
        let capped_content = format!("<<<<<<< HEAD\n{huge}\n=======\ntiny\n>>>>>>> b\n");
        let capped_prompt = build_ai_conflict_prompt("big.rs", &capped_content, &[]);
        assert!(capped_prompt.contains("…(truncated)"));
        assert!(!capped_prompt.contains(&"x".repeat(7000)));
    }

    #[test]
    fn real_git_conflict_stages_and_atomic_resolution() {
        let dir = unique_temp_dir("real");
        git_ok(&dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("conflict.txt"), "line1\nbase value\nline3\n").unwrap();
        fs::write(dir.join("note.md"), "Title\n=======\n").unwrap();
        commit_all(&dir, "base");

        git_ok(&dir, &["checkout", "-q", "-b", "b1"]);
        fs::write(dir.join("conflict.txt"), "line1\nours value\nline3\n").unwrap();
        commit_all(&dir, "ours change");

        git_ok(&dir, &["checkout", "-q", "main"]);
        git_ok(&dir, &["checkout", "-q", "-b", "b2"]);
        fs::write(dir.join("conflict.txt"), "line1\ntheirs value\nline3\n").unwrap();
        commit_all(&dir, "theirs change");

        git_ok(&dir, &["checkout", "-q", "b1"]);
        let merge = git_out(&dir, &["merge", "--no-ff", "b2"]);
        assert!(!merge.status.success(), "merge should conflict");

        let unmerged = unmerged_paths(&dir).unwrap();
        assert_eq!(unmerged, vec!["conflict.txt".to_owned()]);

        let stages = read_stages(&dir, "conflict.txt").unwrap();
        let base = stages.base.as_deref().unwrap_or("");
        let ours = stages.ours.as_deref().unwrap_or("");
        let theirs = stages.theirs.as_deref().unwrap_or("");
        assert!(base.contains("base value"));
        assert!(ours.contains("ours value"));
        assert!(theirs.contains("theirs value"));
        assert_ne!(base, ours);
        assert_ne!(ours, theirs);

        let cf = load_conflict_file(&dir, "conflict.txt").unwrap();
        assert_eq!(cf.rel, "conflict.txt");
        assert!(has_unresolved_markers(&cf.worktree));

        assert!(stage_resolved(&dir, "conflict.txt").is_err());
        assert!(stage_resolved(&dir, "missing-file.txt").is_err());
        assert_eq!(unmerged_paths(&dir).unwrap().len(), 1);

        let resolved = resolve_all(&cf.worktree, &HunkChoice::Ours);
        assert_eq!(resolved, ours);
        let target = dir.join("conflict.txt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        }
        write_atomic(&target, &resolved).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o640);
        }

        stage_resolved(&dir, "conflict.txt").unwrap();
        assert!(unmerged_paths(&dir).unwrap().is_empty());
        assert!(read_stages(&dir, "conflict.txt").unwrap().base.is_none());

        // Untracked setext heading file is not an unresolved conflict.
        assert_eq!(fs::read_to_string(dir.join("note.md")).unwrap(), "Title\n=======\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
