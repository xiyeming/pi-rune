//! Git history viewer: recent commits on the left, the selected commit's metadata and changed
//! files on the right, opening per-commit diffs in `opencode-code-view::DiffViewer`.

use std::path::{Path, PathBuf};

use opencode_code_view::{DiffDocState, DiffViewer};
use opencode_ui::palette::Pal;
use opencode_ui::style::{CODE, UI, UI_MED};
use opencode_ui::widgets::LABEL;
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::diff::FileDiff;

use crate::git_ops::run_git;
use crate::state::State;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitSummary {
    pub sha: String,
    pub short: String,
    pub author: String,
    pub when: String,
    pub subject: String,
}

#[derive(Clone, Debug)]
pub struct CommitFile {
    pub path: String,
    pub status: char,
    pub added: usize,
    pub deleted: usize,
}

#[derive(Default)]
pub struct HistoryState {
    pub open: bool,
    pub commits: Vec<CommitSummary>,
    pub filter: TextEdit,
    pub file_filter: Option<String>,
    pub selected: Option<usize>,
    pub body: String,
    pub files: Vec<CommitFile>,
    pub loaded_for: Option<String>,
    pub diff: Option<DiffDocState>,
    pub diff_title: String,
    pub empty_diff: DiffDocState,
}

/// Parses `git log --pretty=format:%H%x1f%h%x1f%an%x1f%ad%x1f%s --date=relative` output.
pub fn parse_log(raw: &str) -> Vec<CommitSummary> {
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(5, '\u{1f}');
            let sha = parts.next()?.trim();
            if sha.len() < 7 {
                return None;
            }
            Some(CommitSummary {
                sha: sha.to_owned(),
                short: parts.next().unwrap_or("").to_owned(),
                author: parts.next().unwrap_or("").to_owned(),
                when: parts.next().unwrap_or("").to_owned(),
                subject: parts.next().unwrap_or("").to_owned(),
            })
        })
        .collect()
}

/// Parses `--name-status` + `--numstat` of a single commit (`git show --format= --numstat`).
pub fn parse_commit_files(name_status: &str, numstat: &str) -> Vec<CommitFile> {
    let mut stats = std::collections::HashMap::new();
    for line in numstat.lines() {
        let mut cols = line.splitn(3, '\t');
        let (Some(a), Some(d), Some(p)) = (cols.next(), cols.next(), cols.next()) else { continue };
        stats.insert(p.to_owned(), (a.parse().unwrap_or(0), d.parse().unwrap_or(0)));
    }
    name_status
        .lines()
        .filter_map(|line| {
            let mut cols = line.splitn(2, '\t');
            let status = cols.next()?.chars().next()?;
            let rest = cols.next()?;
            let path = crate::git_panel::decode_git_path(rest.rsplit_once('\t').map(|(_, p)| p).unwrap_or(rest));
            let (added, deleted) = stats.get(&path).copied().unwrap_or((0, 0));
            Some(CommitFile { path, status, added, deleted })
        })
        .collect()
}

fn git(root: &Path, args: &[&str]) -> String {
    run_git(root, args).unwrap_or_default()
}

pub fn open(state: &mut State, file: Option<String>) {
    let Some(root) = state.cwd.as_deref().map(PathBuf::from) else { return };
    state.history.open = true;
    state.history.file_filter = file.clone();
    state.history.filter = TextEdit::default();
    let range = file.as_ref().map(|f| vec!["--".to_owned(), f.clone()]).unwrap_or_default();
    let mut args = vec!["log".into(), "-n".into(), "100".into(), "--pretty=format:%H%x1f%h%x1f%an%x1f%ad%x1f%s".into(), "--date=relative".into()];
    args.extend(range);
    let raw = git(&root, &args.iter().map(String::as_str).collect::<Vec<_>>());
    state.history.commits = parse_log(&raw);
    let _ = PathBuf::new();
    state.history.loaded_for = state.cwd.clone();
    state.history.selected = None;
    if !state.history.commits.is_empty() {
        select(state, 0);
    }
    state.touch_chrome();
}

pub fn select(state: &mut State, index: usize) {
    let Some(root) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let Some(commit) = state.history.commits.get(index) else { return };
    let sha = commit.sha.clone();
    state.history.selected = Some(index);
    state.history.body = git(&root, &["show", "-s", "--format=%B", &sha]);
    let ns = git(&root, &["diff-tree", "--no-commit-id", "--name-status", "-r", "--root", &sha]);
    let num = git(&root, &["show", "--format=", "--numstat", &sha]);
    state.history.files = parse_commit_files(&ns, &num);
    state.history.diff = None;
    state.touch_chrome();
}

fn show_commit_diff(state: &mut State, only_path: Option<&str>) {
    let Some(root) = state.cwd.as_deref().map(PathBuf::from) else { return };
    let Some(index) = state.history.selected else { return };
    let Some(commit) = state.history.commits.get(index) else { return };
    let sha = commit.sha.clone();
    let parent = format!("{sha}^");
    let has_parent = run_git(&root, &["rev-parse", "--verify", &parent]).is_ok();
    let files: Vec<CommitFile> = match only_path {
        Some(p) => state.history.files.iter().filter(|f| f.path == p).cloned().collect(),
        None => state.history.files.clone(),
    };
    let mut diffs = Vec::new();
    for f in files {
        let before = if has_parent && f.status != 'A' {
            git(&root, &["show", &format!("{parent}:{}", f.path)])
        } else {
            String::new()
        };
        let after = if f.status != 'D' { git(&root, &["show", &format!("{sha}:{}", f.path)]) } else { String::new() };
        let old = (f.status != 'A').then(|| f.path.clone());
        let new = (f.status != 'D').then(|| f.path.clone());
        diffs.push(FileDiff::between(old, new, &before, &after));
    }
    let title = format!("{} {}", commit.short, commit.subject);
    state.history.diff = Some(DiffDocState::new(diffs));
    state.history.diff_title = title;
    state.touch_chrome();
}

pub fn keys(state: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if !state.history.open {
        return false;
    }
    if ev.key == Key::Escape {
        if state.history.diff.is_some() {
            state.history.diff = None;
        } else {
            state.history.open = false;
        }
        state.touch_chrome();
        return true;
    }
    false
}

pub fn layer(state: &State, cx: &mut Cx<State>) -> Option<El> {
    if !state.history.open {
        return None;
    }
    let pal = crate::view::palette();
    let p: &Pal = &pal;
    let win = cx.layout_size("window").unwrap_or([1100.0, 760.0]);
    if state.history.diff.is_some() {
        let viewer = DiffViewer::new(
            "git-history-diff",
            |s: &State| s.history.diff.as_ref().unwrap_or(&s.history.empty_diff),
            |s: &mut State| s.history.diff.as_mut().unwrap_or(&mut s.history.empty_diff),
        )
        .notes(crate::diff_notes::controller())
        .build(state, p);
        let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
            .key("history-diff-card")
            .w((win[0] - 48.0).clamp(480.0, 1100.0))
            .h((win[1] - 48.0).clamp(320.0, 800.0))
            .border(1.0, p.border)
            .clip_rounded(12.0)
            .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.history.diff = None; s.touch_chrome(); })
            .child(
                row().w_full().h(42.0).pl(16.0).pr(10.0).gap(8.0).center_y()
                    .child(text(state.history.diff_title.clone()).font(UI_MED).color(p.text).grow(1.0).shrink().truncate_fade())
                    .child(
                        row().key("history-diff-close").w(28.0).h(28.0).justify_center().center_y().pb(3.0).radius(6.0).hover(p.hover).hit()
                            .on_press(|s: &mut State| { s.history.diff = None; s.touch_chrome(); })
                            .child(text("×").font(opencode_ui::style::UI_MED).color(p.muted)),
                    ),
            )
            .child(el().w_full().h(0.5).fill(p.border))
            .child(col().key("history-diff-body").w_full().grow(1.0).shrink().min_h(0.0).px(4.0).pb(4.0).child(crate::diff_notes::toolbar(state, p)).child(viewer));
        return Some(
            col().key("history-diff-overlay").absolute(0.0, 0.0).w_full().h_full().fill(p.bg_deep.alpha(0.5)).justify_center().center_y().child(card),
        );
    }

    let query = state.history.filter.text.trim().to_lowercase();
    let mut list = col().key("history-commit-list").w_full().gap(2.0).padding(8.0);
    let mut visible = 0usize;
    for (idx, c) in state.history.commits.iter().enumerate() {
        if !query.is_empty()
            && !c.subject.to_lowercase().contains(&query)
            && !c.short.to_lowercase().contains(&query)
            && !c.author.to_lowercase().contains(&query)
        {
            continue;
        }
        visible += 1;
        let on = state.history.selected == Some(idx);
        list = list.child(
            col()
                .key(format!("history-commit-{idx}"))
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .fill(if on { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.35))
                .hit()
                .on_press(move |s: &mut State| select(s, idx))
                .gap(4.0)
                .child(
                    text(c.subject.clone())
                        .font(if on { UI_MED } else { UI })
                        .color(if on { p.text } else { p.text.alpha(0.86) })
                        .w_full()
                        .truncate_fade(),
                )
                .child(
                    row().w_full().gap(6.0).center_y()
                        .child(
                            row()
                                .h(18.0)
                                .px(5.0)
                                .center_y()
                                .radius(4.0)
                                .fill(p.layer2.alpha(0.55))
                                .child(text(c.short.clone()).font(CODE).color(p.accent)),
                        )
                        .child(text(c.author.clone()).font(LABEL).color(p.muted).grow(1.0).shrink().truncate())
                        .child(text(c.when.clone()).font(LABEL).color(p.faint)),
                ),
        );
    }
    if state.history.commits.is_empty() {
        list = list.child(
            col().w_full().padding(16.0).gap(4.0)
                .child(text(crate::i18n::t("No commits found")).font(UI).color(p.muted))
                .child(text(crate::i18n::t("This branch has no commits yet.")).font(LABEL).color(p.faint)),
        );
    } else if visible == 0 {
        list = list.child(text(crate::i18n::t("No matching commits")).font(UI).color(p.muted).padding(12.0));
    }

    let detail = if let Some(idx) = state.history.selected {
        let c = &state.history.commits[idx];
        // `%B` repeats the subject as its first line; show it once as the title and keep the
        // remaining paragraphs as the muted description.
        let raw_body = state.history.body.trim();
        let description = raw_body.split_once('\n').map(|(_, rest)| rest.trim()).unwrap_or("").to_owned();
        let mut files_col = col().key("history-files").w_full().gap(2.0);
        for (fi, f) in state.history.files.iter().enumerate() {
            let path = f.path.clone();
            let (badge, badge_color) = match f.status {
                'A' => ("A", p.success),
                'D' => ("D", p.danger),
                'R' => ("R", p.info),
                _ => ("M", p.warning),
            };
            files_col = files_col.child(
                row()
                    .key(format!("history-file-{fi}"))
                    .w_full()
                    .h(30.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(6.0)
                    .hover(p.hover.alpha(0.4))
                    .hit()
                    .on_press(move |s: &mut State| show_commit_diff(s, Some(&path)))
                    .child(
                        row()
                            .size(18.0, 18.0)
                            .radius(4.0)
                            .center()
                            .fill(badge_color.alpha(0.16))
                            .child(text(badge).font(LABEL).color(badge_color)),
                    )
                    .child(text(f.path.clone()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade())
                    .children((f.added > 0).then(|| text(format!("+{}", f.added)).font(LABEL).color(p.success)))
                    .children((f.deleted > 0).then(|| text(format!("−{}", f.deleted)).font(LABEL).color(p.danger))),
            );
        }
        let total_added: usize = state.history.files.iter().map(|f| f.added).sum();
        let total_deleted: usize = state.history.files.iter().map(|f| f.deleted).sum();
        col()
            .key("history-detail")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h_full()
            .padding(16.0)
            .gap(12.0)
            .child(
                row().w_full().gap(8.0).center_y()
                    .child(
                        row()
                            .h(20.0)
                            .px(6.0)
                            .center_y()
                            .radius(5.0)
                            .fill(p.layer2.alpha(0.6))
                            .child(text(c.short.clone()).font(CODE).color(p.accent)),
                    )
                    .child(text(c.author.clone()).font(LABEL).color(p.muted).shrink().truncate())
                    .child(text("·").font(LABEL).color(p.faint))
                    .child(text(c.when.clone()).font(LABEL).color(p.faint))
                    .child(el().grow(1.0))
                    .child(
                        row()
                            .key("history-full-diff")
                            .role("button")
                            .label(crate::i18n::t("View full diff"))
                            .h(28.0)
                            .px(10.0)
                            .center_y()
                            .radius(6.0)
                            .fill(p.layer2.alpha(0.55))
                            .hover(p.hover.alpha(0.6))
                            .hit()
                            .on_press(|s: &mut State| show_commit_diff(s, None))
                            .child(text(crate::i18n::t("View full diff")).font(UI).color(p.text)),
                    ),
            )
            .child(
                col()
                    .key("history-message-card")
                    .w_full()
                    .radius(8.0)
                    .fill(p.layer1.alpha(0.4))
                    .border(1.0, p.border)
                    .padding(12.0)
                    .gap(6.0)
                    .max_h(180.0)
                    .scroll(rune::ScrollSpec { stick_bottom: false })
                    .child(text(c.subject.clone()).font(UI_MED).color(p.text).wrap().w_full())
                    .children((!description.is_empty()).then(|| {
                        text(description).font(UI).color(p.muted).wrap().w_full()
                    })),
            )
            .child(
                row().w_full().gap(8.0).center_y()
                    .child(
                        text(format!("{} ({})", crate::i18n::t("Changed files"), state.history.files.len()))
                            .font(LABEL)
                            .color(p.muted),
                    )
                    .children((total_added > 0).then(|| text(format!("+{}", total_added)).font(LABEL).color(p.success)))
                    .children((total_deleted > 0).then(|| text(format!("−{}", total_deleted)).font(LABEL).color(p.danger)))
                    .child(el().grow(1.0)),
            )
            .child(
                col()
                    .key("history-files-scroll")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .scroll(rune::ScrollSpec { stick_bottom: false })
                    .child(files_col),
            )
    } else {
        col().key("history-empty").grow(1.0).w_full().center()
            .child(text(crate::i18n::t("Select a commit")).font(UI).color(p.muted))
    };

    let left = col()
        .key("history-left")
        .w(320.0)
        .h_full()
        .child(
            row().key("history-search").w_full().h(38.0).px(12.0).gap(8.0).center_y()
                .child(rune::icon(&rune_theme_opencode::icons::MAGNIFYING_GLASS, 14.0).color(p.faint))
                .child(
                    opencode_ui::style::field(&state.history.filter, UI)
                        .key("history-search-in")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .color(p.text)
                        .caret(p.text, p.selection)
                        .placeholder(crate::i18n::t("Search commits…"), p.faint)
                        .on_edit(|s: &mut State| &mut s.history.filter),
                ),
        )
        .child(el().w_full().h(0.5).fill(p.border))
        .child(
            col()
                .key("history-list-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(list),
        );

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::List)
        .key("history-card")
        .w((win[0] * 0.86).clamp(680.0, 1120.0))
        .h((win[1] * 0.84).clamp(400.0, 780.0))
        .border(1.0, p.border)
        .clip_rounded(12.0)
        .modal_tx(true, |s: &mut State, _tx: &mut Tx| { s.history.open = false; s.touch_chrome(); })
        .child(
            row().w_full().h(44.0).pl(16.0).pr(10.0).gap(8.0).center_y()
                .child(text(crate::i18n::t("Git history")).font(UI_MED).color(p.text))
                .children(state.history.file_filter.as_ref().map(|f| {
                    row()
                        .h(20.0)
                        .px(6.0)
                        .center_y()
                        .radius(5.0)
                        .fill(p.layer2.alpha(0.55))
                        .child(text(f.clone()).font(LABEL).color(p.muted).truncate_fade())
                }))
                .child(el().grow(1.0))
                .child(
                    row().key("history-close").w(28.0).h(28.0).justify_center().center_y().pb(3.0).radius(6.0).hover(p.hover).hit()
                        .on_press(|s: &mut State| { s.history.open = false; s.touch_chrome(); })
                        .child(text("×").font(opencode_ui::style::UI_MED).color(p.muted)),
                ),
        )
        .child(el().w_full().h(0.5).fill(p.border))
        .child(
            row()
                .key("history-split")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(left)
                .child(el().w(1.0).h_full().fill(p.border))
                .child(detail),
        );

    Some(
        col().key("history-overlay").absolute(0.0, 0.0).w_full().h_full().fill(p.bg_deep.alpha(0.45)).justify_center().center_y().child(card),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_pretty_log_lines() {
        let raw = "abcdef123456\x1fabcdef1\x1fAlice\x1f2 hours ago\x1fFix reconnect\n1234567\x1f1234567\x1fBob\x1f3 days ago\x1fInitial commit\n";
        let commits = super::parse_log(raw);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short, "abcdef1");
        assert_eq!(commits[0].subject, "Fix reconnect");
    }

    #[test]
    fn joins_name_status_with_numstat() {
        let files = super::parse_commit_files("M\tsrc/a.rs\nA\tsrc/b.rs\n", "10\t2\tsrc/a.rs\n5\t0\tsrc/b.rs\n");
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].added, files[0].deleted), (10, 2));
        assert_eq!(files[1].status, 'A');
    }
}

#[cfg(test)]
mod probe_history {
    #[test]
    fn probe() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let ns = crate::git_ops::run_git(&root, &["diff-tree", "--no-commit-id", "--name-status", "-r", "--root", "5d3e65e"]).unwrap_or_default();
        let files = super::parse_commit_files(&ns, "");
        eprintln!("ns_first={:?} files={:?}", ns.lines().next(), files.first());
    }
}
