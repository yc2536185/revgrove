//! Suggested destinations are plain text, never a directory creation.
//! All accepted paths still go through the ordinary worktree preview.
use super::*;

/// Accept a single matching quote pair, as produced by Explorer's copy path.
pub(super) fn entered(value: &str) -> &Path {
    let value = value.trim();
    Path::new(
        value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value),
    )
}

impl Intent {
    pub(super) fn new_tree_branch_field(&self) -> Option<usize> {
        match self {
            Self::Add {
                source: Start::New, ..
            } => Some(1),
            Self::Add {
                source: Start::Track | Start::Remote | Start::Tag,
                ..
            } => Some(2),
            _ => None,
        }
    }
}

/// Keep suggestions literal. Never sanitize a directory name into a
/// different branch. The preview runs Git's definitive ref and collision checks.
fn branch_leaf(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    if name.starts_with(['.', '-'])
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("@{")
        || matches!(name, "HEAD" | "@")
        || name.contains(['~', '^', ':', '?', '*', '[', '\\'])
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    Some(name)
}

impl Flow {
    pub(super) fn watch_destination(&self, cx: &mut Context<Shell>) {
        if !matches!(self.intent, Intent::Add { .. }) {
            return;
        }
        cx.observe(&self.fields[0], |s, field, cx| {
            if let Some(f) = &s.plan
                && f.fields[0] == field
                && !f.pending
                && f.preview.is_none()
            {
                cx.notify();
            }
        })
        .detach()
    }

    fn destination(&self, cx: &App) -> revgrove_git::Result<PathBuf> {
        WorktreePlan::resolve_path(&self.repo.root, entered(&self.fields[0].read(cx).content))
    }

    pub(super) fn destination_hint(&self, p: Colors, cx: &App) -> AnyElement {
        let input = self.fields[0].read(cx);
        let (id, text, color) = if input.content.trim().is_empty() || input.is_composing() {
            (
                "tree-target-hint",
                r"同级工作树可填写 ..\新目录".to_owned(),
                p.dim,
            )
        } else {
            match self.destination(cx) {
                Ok(path) => ("tree-target", format!("目标  {}", path.display()), p.accent),
                Err(e) => ("tree-target-invalid", e.to_string(), p.red),
            }
        };
        probe::instrument(cut().id(id), &id.into())
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgb(color))
            .child(text.clone())
            .tooltip(tip(text, p))
            .into_any_element()
    }
}

impl Shell {
    pub(super) fn branch_from_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(flow) = &mut self.plan else { return };
        let Some(i) = flow.intent.new_tree_branch_field() else {
            return;
        };
        if self.actions.readonly
            || self.actions.busy
            || flow.pending
            || flow.preview.is_some()
            || flow.fields.iter().any(|f| f.read(cx).is_composing())
        {
            return;
        }
        let name = flow
            .destination(cx)
            .map_err(|e| e.to_string())
            .and_then(|target| {
                branch_leaf(&target)
                    .map(str::to_owned)
                    .ok_or_else(|| "目录名不适合作为分支名，请手动填写新分支名称。".to_owned())
            });
        match name {
            Ok(name) => {
                flow.fields[i].update(cx, |e, cx| {
                    e.replace_draft(&name, w, cx);
                    e.select_all(w, cx);
                });
                flow.error.clear();
                flow.choices = false;
                trace(self.startup, "tree-folder-filled");
            }
            Err(error) => {
                flow.error = error;
                trace(self.startup, "tree-folder-rejected");
            }
        }
        flow.fields[i].focus_handle(cx).focus(w, cx);
        cx.notify();
    }
}

pub(super) fn suggestion(
    root: &Path,
    linked: bool,
    mode: Start,
    name: &str,
    oid: &str,
) -> Option<PathBuf> {
    let parent = root.parent()?;
    let folder = if linked {
        parent.to_owned()
    } else {
        let mut sibling = root.file_name()?.to_owned();
        sibling.push("-worktrees");
        parent.join(sibling)
    };
    let text = name.trim();
    let text = if matches!(mode, Start::Track | Start::Remote) {
        text.split_once('/').map_or(text, |(_, rest)| rest)
    } else {
        text
    };
    let mut leaf: String = text
        .chars()
        .map(|ch| {
            if ch.is_control() || r#"/\:*?"<>|"#.contains(ch) {
                '-'
            } else {
                ch
            }
        })
        .take(100)
        .collect();
    leaf.truncate(leaf.trim_end_matches(['.', ' ']).len());
    if mode == Start::Detached && !oid.is_empty() {
        leaf = format!("detached-{}", oid.chars().take(8).collect::<String>());
    } else if leaf.is_empty() || leaf.eq_ignore_ascii_case(".git") {
        leaf = "new-worktree".into();
    }
    if WorktreePlan::is_device_name(&leaf) {
        leaf.insert_str(0, "worktree-");
    }
    Some(folder.join(leaf))
}

#[cfg(test)]
mod tests {
    use super::{Intent, Path, Start, branch_leaf, entered, suggestion};
    #[test]
    fn only_new_branch_slots_accept_an_explicit_directory_name() {
        let field = |source| {
            Intent::Add {
                source,
                start: String::new(),
                branch: String::new(),
            }
            .new_tree_branch_field()
        };
        assert_eq!(field(Start::New), Some(1));
        for source in [Start::Track, Start::Remote, Start::Tag] {
            assert_eq!(field(source), Some(2));
        }
        assert_eq!(field(Start::Local), None);
        assert_eq!(field(Start::Detached), None);
        assert_eq!(Intent::Repair.new_tree_branch_field(), None);
    }
    #[test]
    fn folder_name_is_literal_and_bad_candidates_are_left_for_manual_input() {
        assert_eq!(
            branch_leaf(entered(r#" "../含 空格/修复-2.1/" "#)),
            Some("修复-2.1")
        );
        for text in [
            "",
            "bad name",
            "-bad",
            "a..b",
            "@{1}",
            "@",
            "HEAD",
            ".hidden",
            "name.lock",
            "name~1",
            "q[",
        ] {
            assert_eq!(branch_leaf(Path::new(text)), None, "{text}");
        }
    }
    #[test]
    fn suggestions_stay_next_to_the_checkout_and_keep_remote_branch_hierarchy_readable() {
        let root = Path::new("work/project");
        assert_eq!(
            suggestion(root, false, Start::Track, "origin/fix/中文", "").unwrap(),
            Path::new("work/project-worktrees/fix-中文")
        );
        assert_eq!(
            suggestion(root, true, Start::Tag, "版本/一", "").unwrap(),
            Path::new("work/版本-一")
        );
        assert_eq!(
            suggestion(root, true, Start::Local, "CON.txt", "").unwrap(),
            Path::new("work/worktree-CON.txt")
        );
        assert_eq!(
            suggestion(root, true, Start::Tag, "LPT².txt", "").unwrap(),
            Path::new("work/worktree-LPT².txt")
        );
        assert_eq!(
            suggestion(root, true, Start::Local, "..", "").unwrap(),
            Path::new("work/new-worktree")
        );
        assert_eq!(
            suggestion(root, true, Start::Detached, "", "0123456789").unwrap(),
            Path::new("work/detached-01234567")
        );
    }
}
