//! The local scope searches one immutable porcelain result. A path can have
//! different content in the worktree and index, so the destination includes
//! the side and exact status row, not just a file name.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    key: worker::Key,
    waiting: bool,
    available: bool,
}
impl Stamp {
    pub(super) fn read(tab: &Tab) -> Self {
        Self {
            key: tab.key(Scope::Status),
            waiting: tab.loading || tab.status_pending,
            available: tab.status.is_some() && tab.repo.as_ref().is_some_and(|r| !r.bare),
        }
    }
}
#[derive(Clone)]
pub(super) struct Choice {
    stamp: Stamp,
    index: usize,
    staged: bool,
    change: Change,
}
impl Choice {
    fn valid(&self, current: Stamp, status: Option<&[Change]>) -> bool {
        self.stamp.available
            && !self.stamp.waiting
            && self.stamp == current
            && status.and_then(|entries| entries.get(self.index)) == Some(&self.change)
            && change_list::included(&self.change, self.staged)
    }
}

fn local_entry(stamp: Stamp, index: usize, file: &Change, staged: bool) -> Entry {
    let hint = if file.is_conflicted() {
        "冲突".to_owned()
    } else if file.is_untracked() {
        "未跟踪".to_owned()
    } else if staged {
        format!("暂存区 · {}", file.index)
    } else {
        format!("工作区 · {}", file.worktree)
    };
    let detail = match file.old_path.as_ref() {
        Some(old) => format!("{} → {}", old.display(), file.path.display()),
        None => file
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "根目录".into()),
    };
    Entry {
        label: label(&file.path),
        detail,
        hint,
        symbol: Glyph::File,
        route: Route::Change(Choice {
            stamp,
            index,
            staged,
            change: file.clone(),
        }),
    }
}

// A single status row (e.g. MM) can contribute to both lists. Return the
// worktree first, as for an explicit open, without merging a D + ?? pair.
fn rows(status: &[Change], hits: &[usize], stamp: Stamp) -> Vec<Entry> {
    let mut out = Vec::new();
    for &index in hits {
        let Some(file) = status.get(index) else {
            continue;
        };
        for staged in [false, true] {
            if change_list::included(file, staged) {
                out.push(local_entry(stamp, index, file, staged));
                if out.len() > files::MAX_RESULTS {
                    return out;
                }
            }
        }
    }
    out
}

impl Shell {
    pub(crate) fn update_change_palette(&mut self, cx: &mut Context<Self>) {
        let Some(look) = self
            .nav
            .palette
            .as_ref()
            .and_then(|p| p.files.as_ref())
            .filter(|l| l.changes)
        else {
            return;
        };
        let current = self
            .tabs
            .get(self.active)
            .filter(|t| !self.overview && !t.demo)
            .map(Stamp::read);
        if look.stamp != current {
            self.query_workspace_files(cx)
        }
    }

    pub(super) fn search_changes(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(p) = self.nav.palette.as_mut() else {
            return;
        };
        let Some(look) = p.files.as_mut() else { return };
        let Some(t) = self
            .tabs
            .get(self.active)
            .filter(|t| !self.overview && !t.demo)
        else {
            look.note = "请先打开一个工作树".into();
            return;
        };
        let stamp = Stamp::read(t);
        look.stamp = Some(stamp);
        if stamp.waiting {
            look.note = "正在读取本地变更…".into();
            return;
        }
        let Some(status) = t.status.clone().filter(|_| stamp.available) else {
            look.note = "本地状态不可用，请先刷新工作树".into();
            return;
        };
        look.note = "正在筛选工作区与暂存区…".into();
        let input = p.input.clone();
        let token = look.token.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(70))
                .await;
            if token.is_cancelled() {
                return;
            }
            let cancel = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let hits =
                        Change::matching_paths(&status, &text, files::MAX_RESULTS + 1, &cancel)?;
                    Ok::<_, revgrove_git::Error>((status, hits))
                })
                .await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if s.overview || s.tabs.get(s.active).map(Stamp::read) != Some(stamp) {
                    return;
                }
                let Some(p) = s.nav.palette.as_mut().filter(|p| p.input == input) else {
                    return;
                };
                let Some(look) = p
                    .files
                    .as_mut()
                    .filter(|l| l.stamp == Some(stamp) && !token.is_cancelled())
                else {
                    return;
                };
                match result {
                    Ok((status, hits)) => {
                        let mut items = rows(&status, &hits, stamp);
                        let count = items.len();
                        items.truncate(files::MAX_RESULTS);
                        p.entries = items;
                        look.note = match count {
                            0 if status.is_empty() => "工作区和暂存区均无变更".into(),
                            0 => "没有匹配的本地变更，可按旧文件名查找重命名记录".into(),
                            n if n > files::MAX_RESULTS => {
                                format!("本地变更 · 前 {} 项", files::MAX_RESULTS)
                            }
                            n => format!("本地变更 · {n} 项 · 工作区和暂存区分别列出"),
                        };
                        trace(s.startup, "palette-changes-ready");
                    }
                    Err(e) => look.note = format!("无法查找本地变更 · {e}"),
                }
                cx.notify();
            });
        })
        .detach()
    }

    pub(super) fn choose_change(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy || self.overview {
            return;
        }
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| !t.demo && choice.valid(Stamp::read(t), t.status.as_deref()))
        else {
            self.notice = "工作树状态已变化，请重新查找文件".into();
            return;
        };
        t.open_file = None;
        t.change_list.reveal_opened_file();
        t.local_path(choice.staged, Some(choice.change.path), &self.jobs);
        self.nav.zen = false;
        self.focus.focus(w, cx);
        trace(
            self.startup,
            if choice.staged {
                "palette-open-index"
            } else {
                "palette-open-worktree"
            },
        );
    }

    pub(super) fn change_file_scope(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.nav.palette.as_ref() else {
            return;
        };
        let Some(state) = p.files.as_ref() else {
            return;
        };
        let field = p.input.clone();
        if field.read(cx).is_composing() {
            return;
        }
        let text = field.read(cx).content.trim_start();
        let q = if state.changes {
            text.strip_prefix("//").map(|v| format!("/{v}"))
        } else {
            text.strip_prefix('/').map(|v| format!("//{v}"))
        };
        if let Some(q) = q {
            field.update(cx, |input, cx| input.set_value(q, w, cx));
            field.focus_handle(cx).focus(w, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Route, Scope, Stamp, rows};
    #[test]
    fn index_and_worktree_are_explicit_and_old_choices_expire() {
        let files = vec![
            Change {
                path: "a".into(),
                old_path: None,
                index: 'M',
                worktree: 'M',
            },
            Change {
                path: "b".into(),
                old_path: None,
                index: 'D',
                worktree: ' ',
            },
            Change {
                path: "b".into(),
                old_path: None,
                index: '?',
                worktree: '?',
            },
            Change {
                path: "c".into(),
                old_path: None,
                index: 'U',
                worktree: 'U',
            },
        ];
        let stamp = Stamp {
            key: (1, Scope::Status, 8),
            waiting: false,
            available: true,
        };
        let choices = rows(&files, &[0, 1, 2, 3], stamp);
        let sides: Vec<_> = choices
            .iter()
            .map(|e| match &e.route {
                Route::Change(c) => (c.index, c.staged),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            sides,
            [(0, false), (0, true), (1, true), (2, false), (3, false)]
        );
        let mut next = stamp;
        next.key.2 += 1;
        let Route::Change(selected) = &choices[1].route else {
            unreachable!()
        };
        assert!(selected.valid(stamp, Some(&files)));
        assert!(!selected.valid(next, Some(&files)));
        assert!(!selected.valid(stamp, None));
        assert!(!selected.valid(stamp, Some(&files[1..])));
        assert!(!selected.valid(
            Stamp {
                waiting: true,
                ..stamp
            },
            Some(&files)
        ));
        assert!(!selected.valid(
            Stamp {
                key: (2, Scope::Status, 8),
                ..stamp
            },
            Some(&files)
        ));
    }
}
