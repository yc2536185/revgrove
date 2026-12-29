//! Bounded conflict inspection. The exact bytes and stage IDs
//! travel separately from the text shown by the renderer.
use super::*;
#[path = "conflict_blocks.rs"]
mod block_tools;
#[path = "conflict_guard.rs"]
mod guard;
#[path = "conflict_tool.rs"]
mod tool;
use crate::{
    glyph::{Glyph, glyph},
    plans::Intent,
    ui::*,
};
use revgrove_git::CancelToken;
use revgrove_operations::{
    Operations,
    sequence::{ConflictView, Resolution},
};

const PREVIEW_BYTES: usize = 512 * 1024;
const PREVIEW_ROWS: usize = 20_000;
const LINE_CHARS: usize = 2048;

struct Source {
    rows: Vec<String>,
    meta: String,
    truncated: bool,
    markers: Vec<usize>,
    marked_rows: Vec<usize>,
}
impl Source {
    fn install_markers(&mut self, marks: Vec<(usize, u8)>) {
        self.marked_rows = marks.iter().map(|&(index, _)| index).collect();
        self.markers = marks
            .into_iter()
            .filter_map(|(index, kind)| (kind == b'<').then_some(index))
            .collect();
        if self.markers.is_empty() {
            self.markers.clone_from(&self.marked_rows);
        }
    }
    fn copy_text(&self, original: Option<&[u8]>) -> Option<String> {
        if self.rows.is_empty() {
            return None;
        }
        if self.truncated {
            return Some(self.rows.join("\n"));
        }
        Some(std::str::from_utf8(original?).ok()?.to_owned())
    }

    fn read(content: Option<&[u8]>) -> Self {
        let mut out = Self {
            rows: Vec::new(),
            meta: "这一侧没有此文件".into(),
            truncated: false,
            markers: vec![],
            marked_rows: vec![],
        };
        let Some(bytes) = content else { return out };
        let n = bytes.len();
        if n == 0 {
            out.meta = "空文件 · 0 B".into();
            return out;
        }
        if bytes.contains(&0) {
            out.meta = format!("二进制 · {n} B");
            return out;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            out.meta = format!("非 UTF-8 · {n} B");
            return out;
        };
        let end = text.floor_char_boundary(PREVIEW_BYTES.min(n));
        out.truncated = end != n;
        for line in text[..end].lines() {
            if out.rows.len() == PREVIEW_ROWS {
                out.truncated = true;
                break;
            }
            let mut part: String = line.chars().take(LINE_CHARS).collect();
            if part.len() < line.len() {
                part.push('…');
                out.truncated = true;
            }
            out.rows.push(part.replace('\t', "    "));
        }
        out.meta = format!("{n} B{}", if out.truncated { " · 节选" } else { "" });
        out
    }
}
pub struct Inspection {
    view: Arc<ConflictView>,
    sources: [Source; 4],
    blocks: Result<Arc<block_tools::Prepared>, String>,
}
impl Inspection {
    fn prepare(v: ConflictView, ops: &Operations<'_>) -> Self {
        let blocks = ops
            .conflict_blocks(&v)
            .map(block_tools::Prepared::new)
            .map(Arc::new)
            .map_err(|e| e.to_string());
        let mut sources = std::array::from_fn(|i| {
            Source::read(if i == 0 {
                v.current_bytes()
            } else {
                v.stage_bytes(i as u8)
            })
        });
        let count = sources[0].rows.len();
        if count > 0 {
            sources[0].install_markers(v.marker_rows(count));
        }
        Self {
            view: Arc::new(v),
            sources,
            blocks,
        }
    }
    fn label(&self, side: usize) -> &'static str {
        match side {
            1 => "共同祖先（阶段 1）",
            2 => self.view.ours_label(),
            3 => self.view.theirs_label(),
            _ => "工作区文件",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Both,
    Base,
    Working,
}
impl Layout {
    fn indexes(self) -> &'static [usize] {
        match self {
            Self::Both => &[2, 3],
            Self::Base => &[1, 0],
            Self::Working => &[0],
        }
    }
}
pub struct Inspector {
    ticket: u64,
    tab: u64,
    checkout: (worker::Key, u64),
    cancel: CancelToken,
    path: PathBuf,
    error: String,
    data: Option<Arc<Inspection>>,
    layout: Layout,
    scroll: UniformListScrollHandle,
    at: Option<usize>,
    shift: f32,
    blocks: Option<block_tools::Draft>,
    tool: Option<tool::Dialog>,
    pending: Option<guard::Pending>,
}
impl Drop for Inspector {
    fn drop(&mut self) {
        self.cancel.cancel()
    }
}
impl Inspector {
    fn set(&mut self, layout: Layout) {
        self.layout = layout;
        self.at = None;
        self.shift = 0.;
        self.scroll = UniformListScrollHandle::new();
    }
    fn next(&mut self, backwards: bool) {
        let Some(data) = &self.data else { return };
        let marks = &data.sources[0].markers;
        if marks.is_empty() {
            return;
        }
        let n = marks.len();
        self.layout = Layout::Working;
        let i = match (self.at, backwards) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.at = Some(i);
        self.shift = 0.;
        self.scroll
            .scroll_to_item_strict(marks[i].saturating_sub(2), ScrollStrategy::Top);
    }
}
impl Shell {
    pub fn inspect_conflict(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = t.repo.clone() else { return };
        if self.actions.busy || self.plan.is_some() || self.external_merge_running() {
            return;
        }
        if self.has_conflict_draft() {
            self.ask_conflict(guard::Pending::Reload(path), w, cx);
            return;
        }
        self.next += 1;
        let ticket = self.next;
        let cancel = CancelToken::new();
        self.conflict = Some(Inspector {
            ticket,
            tab: t.id,
            checkout: (t.key(Scope::Load), t.visited),
            cancel: cancel.clone(),
            path: path.clone(),
            data: None,
            error: String::new(),
            layout: Layout::Both,
            scroll: UniformListScrollHandle::new(),
            at: None,
            shift: 0.,
            blocks: None,
            tool: None,
            pending: None,
        });
        self.jobs
            .run((t.id, Scope::Detail, ticket), cancel, move |c| {
                let ops = Operations::new(&repo, c);
                let data = ops
                    .inspect_conflict(&path)
                    .map(|view| Inspection::prepare(view, &ops))
                    .map(Arc::new)
                    .map_err(|e| e.to_string());
                Ok(Payload::Conflict(ticket, data))
            });
        self.focus.focus(w, cx);
        cx.notify();
    }
    pub fn receive_conflict(&mut self, ticket: u64, data: Result<Arc<Inspection>, String>) -> bool {
        let Some(ins) = self.conflict.as_mut().filter(|ins| {
            ins.ticket == ticket && self.tabs.get(self.active).is_some_and(|t| t.id == ins.tab)
        }) else {
            return false;
        };
        match data {
            Ok(value) => {
                ins.data = Some(value);
                trace(self.startup, "conflict-ready")
            }
            Err(error) => {
                ins.error = error;
                trace(self.startup, "conflict-error")
            }
        }
        true
    }
    pub fn conflict_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(i) = &mut self.conflict else {
            return false;
        };
        if i.pending.is_some() {
            if e.keystroke.key == "escape" {
                self.keep_conflict(w, cx);
            }
            return true;
        }
        if i.tool.is_some() {
            self.merge_tool_keys(e, w, cx);
            return true;
        }
        if i.blocks.as_ref().is_some_and(|d| d.active) {
            self.block_keys(e, w, cx);
            return true;
        }
        match e.keystroke.key.as_str() {
            "escape" => {
                self.close_conflict(w, cx);
            }
            "f5" => {
                let path = i.path.clone();
                self.inspect_conflict(path, w, cx);
            }
            "f3" => i.next(e.keystroke.modifiers.shift),
            "left" => i.shift = (i.shift - 84.).max(0.),
            "right" => i.shift = (i.shift + 84.).min(20_480.),
            "1" => i.set(Layout::Both),
            "2" => i.set(Layout::Base),
            "3" => i.set(Layout::Working),
            _ => return true,
        }
        cx.notify();
        true
    }
    fn conflict_columns(
        &self,
        ins: &Inspector,
        data: &Arc<Inspection>,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let sides = ins.layout.indexes();
        let mut titles = bar(p).gap_0().px_0();
        for &index in sides {
            let src = &data.sources[index];
            let title = data.label(index);
            let color = match index {
                2 => p.accent,
                3 => p.green,
                _ => p.text,
            };
            let mut title_row = row()
                .flex_1()
                .min_w_0()
                .gap_2()
                .px_3()
                .child(
                    cut()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.dim))
                        .child(src.meta.clone()),
                );
            if !src.rows.is_empty() {
                let value = data.clone();
                title_row = title_row.child(
                    btn(("copy-conflict", index), p, false)
                        .child(glyph(Glyph::Copy))
                        .tooltip(tip(
                            if src.truncated {
                                "复制显示的节选"
                            } else {
                                "复制原始文本，保留 Tab 和换行"
                            },
                            p,
                        ))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            let bytes = if index == 0 {
                                value.view.current_bytes()
                            } else {
                                value.view.stage_bytes(index as u8)
                            };
                            if let Some(text) = value.sources[index].copy_text(bytes) {
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                            }
                        })),
                );
            }
            titles = titles.child(title_row);
        }
        let rows = sides
            .iter()
            .map(|i| data.sources[*i].rows.len())
            .max()
            .unwrap_or(0);
        let mut scene = col().flex_1().bg(rgb(p.bg)).child(titles);
        if rows == 0 {
            return scene.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(p.dim))
                    .child("当前版本没有可预览的文本"),
            );
        }
        let data = data.clone();
        let shift = ins.shift;
        let list = uniform_list("conflict-code", rows, move |range, _, _| {
            range
                .map(|n| {
                    let mut r = row().h(px(22.)).font_family("Consolas").w_full();
                    for &i in sides {
                        let line = data.sources[i].rows.get(n);
                        let strong =
                            i == 0 && data.sources[0].marked_rows.binary_search(&n).is_ok();
                        let text = line.cloned().unwrap_or_default();
                        let count = if line.is_some() {
                            (n + 1).to_string()
                        } else {
                            String::new()
                        };
                        let cell = row()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap_2()
                            .pr_2()
                            .border_r_1()
                            .border_color(rgb(p.line))
                            .when(strong, |d| d.bg(rgb(p.sel)).text_color(rgb(p.accent)))
                            .child(
                                div()
                                    .w(px(54.))
                                    .text_right()
                                    .text_size(px(12.))
                                    .text_color(rgb(p.dim))
                                    .child(count),
                            )
                            .child(
                                div().overflow_hidden().flex_1().child(
                                    div()
                                        .relative()
                                        .left(px(-shift))
                                        .whitespace_nowrap()
                                        .child(text),
                                ),
                            );
                        r = r.child(cell);
                    }
                    r
                })
                .collect()
        });
        scene = scene.child(scroll_list("rail-conflict", list, &ins.scroll, p, cx));
        scene
    }
    pub fn conflict_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let ins = self.conflict.as_ref()?;
        if let Some(pending) = &ins.pending {
            return Some(self.conflict_warning(pending, p, cx));
        }
        let path = ins.path.clone();
        let protected = ins.tool.is_some() || ins.blocks.as_ref().is_some_and(|d| d.protected());
        let ticket = ins.ticket;
        let locate = path.clone();
        let mut dialog = col()
            .w(relative(0.94))
            .h(relative(0.9))
            .bg(rgb(p.panel))
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(p.line))
            .child(
                bar(p)
                    .id(("conflict-toolbar", ticket as usize))
                    .h(px(46.))
                    .gap_2()
                    .child(glyph(Glyph::Merge).text_color(rgb(p.accent)))
                    .child(div().font_weight(FontWeight::BOLD).child("检查冲突"))
                    .child(cut().flex_1().child(path.display().to_string()))
                    .child(
                        btn("conflict-explorer", p, false)
                            .child(glyph(Glyph::Folder))
                            .child("定位文件")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.locate_conflict_file(
                                    locate.clone(),
                                    move |s, t, name, _| {
                                        s.conflict.as_ref().is_some_and(|i| {
                                            i.ticket == ticket
                                                && i.tab == t.id
                                                && i.checkout == (t.key(Scope::Load), t.visited)
                                                && i.pending.is_none()
                                                && i.path == name
                                        })
                                    },
                                    cx,
                                )
                            })),
                    )
                    .when(protected || self.has_conflict_draft(), |d| {
                        d.child(badge(p, "尚未写入"))
                    })
                    .when(!protected, |d| {
                        d.child(
                            btn("conflict-refresh", p, false)
                                .child(glyph(Glyph::Refresh))
                                .child("重新读取   F5")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.inspect_conflict(path.clone(), w, cx)
                                })),
                        )
                        .child(
                            btn("conflict-close", p, false)
                                .child(glyph(Glyph::Close))
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.close_conflict(w, cx);
                                })),
                        )
                    }),
            );
        if let Some(data) = &ins.data {
            if let Some(tool) = &ins.tool {
                return Some(overlay(dialog.child(self.merge_tool_panel(tool, p, cx))));
            }
            if let Some(draft) = ins.blocks.as_ref().filter(|d| d.active) {
                return Some(overlay(dialog.child(self.block_panel(data, draft, p, cx))));
            }
            let mut tools = bar(p).h(px(42.)).px_3();
            for (id, name, mode) in [
                ("conflict-both", "双方", Layout::Both),
                ("conflict-base", "祖先与工作区", Layout::Base),
                ("conflict-current", "工作区", Layout::Working),
            ] {
                tools = tools.child(btn(id, p, ins.layout == mode).child(name).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(i) = &mut s.conflict {
                            i.set(mode);
                            cx.notify()
                        }
                    }),
                ));
            }
            if !self.actions.readonly {
                tools = match &data.blocks {
                    Ok(_) => tools
                        .child(
                            primary("conflict-blocks", p)
                                .child("逐块处理")
                                .on_click(cx.listener(|s, _, w, cx| s.show_blocks(w, cx))),
                        )
                        .child(
                            btn("conflict-merge-tool", p, false)
                                .child("外部合并")
                                .tooltip(tip("在本机三方工具中编辑临时副本，退出后复核结果", p))
                                .on_click(cx.listener(|s, _, w, cx| s.open_merge_tool(w, cx))),
                        ),
                    Err(reason) => tools.child(
                        btn("conflict-blocks-unavailable", p, false)
                            .text_color(rgb(p.dim))
                            .child("逐块不可用")
                            .tooltip(tip(reason.clone(), p)),
                    ),
                };
            }
            tools = tools.child(div().flex_1());
            let count = data.sources[0].markers.len();
            if count > 0 {
                tools = tools.child(badge(
                    p,
                    format!("冲突标记  {}/{}", ins.at.map_or(0, |n| n + 1), count),
                ));
                for (id, name, back) in [
                    ("conflict-prev", "上一处", true),
                    ("conflict-next", "下一处   F3", false),
                ] {
                    tools = tools.child(btn(id, p, false).child(name).on_click(cx.listener(
                        move |s, _, _, cx| {
                            if let Some(i) = &mut s.conflict {
                                i.next(back);
                                cx.notify()
                            }
                        },
                    )));
                }
            }
            dialog = dialog
                .child(tools)
                .child(self.conflict_columns(ins, data, p, cx));
            let mut foot = row().gap_2().flex_shrink_0().px_3().h(px(53.)).child(
                cut()
                    .flex_1()
                    .text_color(rgb(p.dim))
                    .text_size(px(12.))
                    .child("按行号并排浏览 · ← → 横移 · 选择整侧会替换文件并暂存"),
            );
            if !self.actions.readonly {
                for (id, name, method) in [
                    ("resolve-ours", "采用阶段 2", Resolution::Ours),
                    ("resolve-theirs", "采用阶段 3", Resolution::Theirs),
                    ("resolve-mark", "标记已解决", Resolution::MarkResolved),
                ] {
                    let intent = Intent::Resolve(data.view.clone(), method);
                    let hint = match method {
                        Resolution::Ours => data.view.ours_label(),
                        Resolution::Theirs => data.view.theirs_label(),
                        Resolution::MarkResolved => "暂存已手工编辑的工作区文件",
                        Resolution::Blocks => "逐块处理",
                    };
                    let button = btn(id, p, true)
                        .h(px(31.))
                        .child(name)
                        .tooltip(tip(hint, p))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.review_alternative(intent.clone(), w, cx)
                        }));
                    foot = foot.child(button);
                }
            }
            dialog = dialog.child(foot);
        } else if !ins.error.is_empty() {
            dialog = dialog.child(div().p_5().text_color(rgb(p.red)).child(ins.error.clone()));
        } else {
            dialog = dialog.child(
                div()
                    .p_5()
                    .text_color(rgb(p.dim))
                    .child("正在核对冲突索引与工作区…"),
            );
        }
        Some(overlay(dialog))
    }
}
pub fn preview(
    ops: &Operations<'_>,
    view: &ConflictView,
    choice: Resolution,
) -> revgrove_git::Result<revgrove_operations::sequence::ResolutionPreview> {
    let plan = ops.preview_resolution(view.path(), choice)?;
    if &*plan != view {
        return Err(revgrove_git::Error {
            code: None,
            kind: revgrove_git::ErrorKind::InvalidInput,
            message: "冲突文件或索引阶段已经改变，请关闭预览并按 F5 重新读取".into(),
        });
    }
    Ok(plan)
}
pub fn describe(bytes: Option<&[u8]>) -> String {
    match bytes {
        None => "结果为删除文件".into(),
        Some(data) => format!(
            "结果为 {} B · 预览后会再次核对工作区、索引阶段和操作状态",
            data.len()
        ),
    }
}
/// A cheap, read-only hint for the main view. The management page and write
/// proposal always perform their own full, checked state reads.
#[derive(Default)]
pub struct Indicator {
    name: Option<&'static str>,
    conflicts: usize,
}
impl Indicator {
    pub fn read(repo: &Repository, changes: &[Change]) -> Self {
        let conflicts = changes.iter().filter(|c| c.is_conflicted()).count();
        let name = [
            ("rebase-merge", "变基"),
            ("rebase-apply/applying", "应用邮件补丁"),
            ("rebase-apply", "变基"),
            ("MERGE_HEAD", "合并"),
            ("CHERRY_PICK_HEAD", "拣选"),
            ("REVERT_HEAD", "还原提交"),
            ("sequencer", "执行提交序列"),
        ]
        .into_iter()
        .find(|(marker, _)| repo.git_dir.join(marker).exists())
        .map(|(_, name)| name);
        Self { name, conflicts }
    }
    pub fn banner(&self, p: Colors, cx: &Context<Shell>) -> Option<Div> {
        if self.conflicts == 0 && self.name.is_none() {
            return None;
        }
        let title = self.name.map_or("需要解决冲突".to_owned(), |name| {
            format!("正在{name}")
        });
        let summary = if self.conflicts > 0 {
            format!("{} 个文件仍有冲突", self.conflicts)
        } else {
            "请检查操作状态和暂存区".into()
        };
        Some(
            bar(p)
                .gap_3()
                .px_3()
                .bg(rgb(if self.conflicts > 0 { p.del } else { p.sel }))
                .child(glyph(Glyph::Merge))
                .child(div().font_weight(FontWeight::BOLD).child(title))
                .child(cut().flex_1().child(summary))
                .child(
                    btn("sequence-banner", p, false)
                        .child("查看当前操作")
                        .child(glyph(Glyph::Chevron))
                        .on_click(cx.listener(|s, _, w, cx| s.open_hub(hub::Page::State, w, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{LINE_CHARS, PREVIEW_BYTES, PREVIEW_ROWS, Source};
    #[test]
    fn copy_uses_original_tabs_bom_mixed_line_endings_and_final_newline() {
        for text in [
            "\u{feff}中文\tA\r\n乙\n",
            "\t\r\n末尾",
            "\n\n",
            "a\r\nb\n\n",
        ] {
            let bytes = Some(text.as_bytes());
            assert_eq!(Source::read(bytes).copy_text(bytes).as_deref(), Some(text));
        }
        let long = "x".repeat(LINE_CHARS + 1);
        let data = Some(long.as_bytes());
        let preview = Source::read(data);
        assert!(preview.truncated);
        assert_eq!(preview.copy_text(data), Some(preview.rows.join("\n")));
        assert!(
            Source::read(Some(b"foo\0"))
                .copy_text(Some(b"foo\0"))
                .is_none()
        );
    }
    #[test]
    fn no_lossy_or_ambiguous_conflict_preview() {
        assert_ne!(Source::read(None).meta, Source::read(Some(&[])).meta);
        assert!(Source::read(Some(b"a\0b")).rows.is_empty());
        assert!(Source::read(Some(&[0xff])).rows.is_empty());
        let mut source = Source::read(Some(b"\r\n<<<<<<< A\n==========\n>>>>>>>\n"));
        source.install_markers(vec![(1, b'<'), (2, b'='), (3, b'>')]);
        assert_eq!(source.markers, [1]);
        assert_eq!(source.marked_rows, [1, 2, 3]);
        source.install_markers(vec![(3, b'>')]);
        assert_eq!(source.markers, [3]);
    }
    #[test]
    fn unicode_conflict_limits_are_ui_only() {
        let raw = "测".repeat(PREVIEW_BYTES);
        let data = Source::read(Some(raw.as_bytes()));
        assert!(data.truncated);
        assert_eq!(data.rows[0].chars().count(), LINE_CHARS + 1);
        let data = Source::read(Some("\n".repeat(PREVIEW_ROWS + 10).as_bytes()));
        assert_eq!(data.rows.len(), PREVIEW_ROWS);
        assert!(data.truncated);
    }
}
