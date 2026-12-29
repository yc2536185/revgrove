//! Bounded, read-only HEAD name lookup shared by history and the file palette.
use super::*;

impl Repository {
    pub fn head_tree_catalog(&self, cancel: &CancelToken) -> Result<TreeCatalog> {
        let id = process::capture(
            self.revision_command("rev-parse").args([
                "--verify",
                "--end-of-options",
                "HEAD^{commit}",
            ]),
            cancel,
            &[0],
        )?;
        self.tree_catalog(crate::line(&id)?, cancel)
    }
}

fn score(path: &str, needle: &str) -> Option<(u8, usize, usize)> {
    let name = path.rsplit('/').next()?;
    let len = path.len();
    if name == needle || path == needle {
        return Some((0, 0, len));
    }
    if name.starts_with(needle) {
        return Some((1, 0, len));
    }
    if let Some(i) = name.find(needle) {
        return Some((2, i, len));
    }
    if let Some(i) = path.find(needle) {
        return Some((3, i, len));
    }
    // A single forward pass, with a shorter span winning among subsequences.
    let mut letters = needle.chars().filter(|c| !c.is_whitespace());
    let mut wanted = letters.next()?;
    let mut start = None;
    for (i, ch) in path.char_indices() {
        if ch == wanted {
            let first = *start.get_or_insert(i);
            if let Some(next) = letters.next() {
                wanted = next
            } else {
                return Some((4, i - first, len));
            }
        }
    }
    None
}

/// Keep only the best results in memory. The ordinal is the final ordering
/// key, so a limited result is the exact prefix of the full sorted list.
fn best<'a>(
    paths: impl Iterator<Item = (usize, &'a Path, Option<&'a Path>)>,
    query: &str,
    limit: usize,
    cancel: &CancelToken,
) -> Result<Vec<usize>> {
    cancel.check()?;
    if query.len() > 4096 || query.contains(['\0', '\n', '\r']) {
        return Err(invalid("文件查询仅支持 4096 字节以内的单行文字"));
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let needle = query.trim().replace('\\', "/").to_lowercase();
    let rank = |path: &Path| {
        score(
            &path.to_string_lossy().replace('\\', "/").to_lowercase(),
            &needle,
        )
    };
    let mut top = std::collections::BinaryHeap::new();
    for (i, path, old_path) in paths {
        cancel.check()?;
        if needle.is_empty() {
            top.push(((0, 0, 0), i));
            if top.len() == limit {
                break;
            }
            continue;
        }
        let Some(value) = rank(path).into_iter().chain(old_path.and_then(rank)).min() else {
            continue;
        };
        if top.len() < limit {
            top.push((value, i));
        } else if let Some(mut last) = top.peek_mut()
            && (value, i) < *last
        {
            *last = (value, i);
        }
    }
    cancel.check()?;
    Ok(top.into_sorted_vec().into_iter().map(|(_, i)| i).collect())
}

impl TreeCatalog {
    /// Only ordinary files. Returned indices belong to this exact catalog.
    /// Ties preserve tree order, empty input returns the first files in order.
    pub fn matching_files(
        &self,
        query: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<usize>> {
        let candidates = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.kind == TreeKind::File)
            .map(|(i, entry)| (i, entry.path.as_path(), None));
        best(candidates, query, limit, cancel)
    }
}

impl crate::Change {
    /// Match either side of a rename but return its original status index
    /// only once. No filesystem lookup, checkout discovery or Git invocation.
    pub fn matching_paths(
        current: &[Self],
        query: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<usize>> {
        let candidates = current
            .iter()
            .enumerate()
            .map(|(i, c)| (i, c.path.as_path(), c.old_path.as_deref()));
        best(candidates, query, limit, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Change;
    fn changed(path: &str, old: Option<&str>) -> Change {
        Change {
            path: path.into(),
            old_path: old.map(Into::into),
            index: 'R',
            worktree: 'M',
        }
    }
    #[test]
    fn change_lookup_keeps_both_status_records_and_searches_renames_once() {
        let files = [
            changed("new/设备ST.txt", Some("former/a.txt")),
            changed("other/a.txt", None),
            changed("new/设备ST.txt", None),
            changed("a.txt.md", None),
        ];
        let token = CancelToken::new();
        let lookup = |text: &str, n| Change::matching_paths(&files, text, n, &token).unwrap();
        assert_eq!(lookup(r"former\a.txt", 8), [0]);
        assert_eq!(lookup("设备st.txt", 4), [0, 2]);
        assert_eq!(lookup("设备 s T", 4), [0, 2]);
        assert_eq!(lookup("a.txt", 10), [1, 0, 3]);
        assert_eq!(lookup("", 2), [0, 1]);
        assert!(lookup("txt", 0).is_empty());
        assert!(Change::matching_paths(&files, "a\nb", 2, &token).is_err());
        token.cancel();
        assert!(Change::matching_paths(&files, "", 3, &token).is_err());
    }
    #[test]
    fn bounded_file_search_returns_the_sorted_prefix_even_for_late_matches() {
        let mut files: Vec<_> = (0..4096)
            .map(|n| changed(&format!("root/{n:04}-tool.rs"), None))
            .collect();
        files.push(changed("tool.rs", None));
        let token = CancelToken::new();
        let lookup = |n| Change::matching_paths(&files, "tool.rs", n, &token).unwrap();
        let all = lookup(files.len());
        assert_eq!(all.len(), files.len());
        assert_eq!(all[0], 4096);
        for n in [1, 3, 200, 201, 2048] {
            assert_eq!(lookup(n), all[..n]);
        }
    }
}
