//! Lazy commit inspector. Its read has an independent generation so
//! switching commits, worktrees or back to the patch cancels stale metadata.
use super::*;
use crate::{
    glyph::{Glyph, draw},
    ui::*,
};
use revgrove_git::{CommitDetails, Person};
use unicode_segmentation::UnicodeSegmentation;
#[path = "commit_links.rs"]
mod links;
#[path = "commit_signature.rs"]
mod signature;

#[derive(Default)]
pub struct Inspector {
    pub request: Request,
    id: String,
    result: Option<Result<Arc<CommitDetails>, String>>,
    pub deferred_files: bool,
    links: Option<links::Preview>,
    pointer: links::MessagePointer,
    signature: signature::Panel,
}
impl Inspector {
    pub fn clear(&mut self) {
        self.request.next();
        self.id.clear();
        self.result = None;
        self.links = None;
        self.pointer = Default::default();
        self.signature = Default::default();
        self.deferred_files = false;
    }
}
impl Tab {
    pub(crate) fn showing_commit_details(&self) -> bool {
        self.detail_open
            && !self.show_local
            && self.custom_compare.is_none()
            && !self.demo
            && self.selected.is_some()
            && !self.comparing_file_revisions()
    }

    pub fn details(&self) -> Option<&CommitDetails> {
        let commit = self.selected.and_then(|i| self.history.commits.get(i))?;
        let item = self.metadata.result.as_ref()?.as_ref().ok()?;
        (item.oid == commit.id && !self.show_local).then_some(item)
    }
    pub fn show_details(&mut self, on: bool, jobs: &Jobs) {
        if on && self.exit_revisions_for_reload() {
            self.metadata.deferred_files = true;
        }
        self.detail_open = on;
        if !on {
            let fetch = self.metadata.deferred_files;
            self.metadata.clear();
            if fetch
                && !self.show_local
                && let Some(repo) = self.repo.clone()
                && let Some(target) = self.target.clone()
            {
                self.requests[1].next();
                jobs.files(
                    self.key(Scope::Detail),
                    self.requests[1].token.clone(),
                    repo,
                    target,
                );
            }
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let Some(commit) = self.selected.and_then(|i| self.history.commits.get(i)) else {
            return;
        };
        if self.metadata.id == commit.id && !matches!(self.metadata.result, Some(Err(_))) {
            return;
        }
        let oid = commit.id.clone();
        self.metadata.request.next();
        self.metadata.links = None;
        self.metadata.pointer = Default::default();
        self.metadata.signature = Default::default();
        self.metadata.result = None;
        self.metadata.id = oid.clone();
        let key = self.key(Scope::Metadata);
        jobs.run(key, self.metadata.request.token.clone(), move |c| {
            Ok(Payload::CommitInfo(
                repo.commit_details(&oid, c)
                    .map(Arc::new)
                    .map_err(|e| e.to_string()),
            ))
        });
    }
    pub fn receive_details(&mut self, result: Result<Arc<CommitDetails>, String>) -> bool {
        if !self.showing_commit_details()
            || self
                .selected
                .and_then(|i| self.history.commits.get(i))
                .is_none_or(|selected| selected.id != self.metadata.id)
        {
            return false;
        }
        self.metadata.result = Some(result);
        true
    }
}

fn copy_button(
    id: impl Into<ElementId>,
    data: String,
    caption: &'static str,
    p: Colors,
    cx: &Context<Shell>,
) -> Stateful<Div> {
    btn(id, p, false)
        .h(px(25.))
        .px_1()
        .child(draw(Glyph::Copy, 14.))
        .aria_label(caption)
        .tooltip(tip(caption, p))
        .on_click(cx.listener(move |s, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(data.clone()));
            s.notice = "已复制到剪贴板".to_owned();
            cx.notify()
        }))
}
fn person_badge(
    person: &Person,
    columns: crate::history::Columns,
    label: &'static str,
    id: &'static str,
    p: Colors,
    cx: &Context<Shell>,
) -> Div {
    let name = person.name.trim();
    let glyph = name.graphemes(true).next().unwrap_or("?").to_uppercase();
    let display = format!("{}  <{}>", name, person.email);
    let date = columns.person_date(&person.date);
    row()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .size(px(35.))
                .flex_shrink_0()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .bg(rgb(p.sel))
                .text_color(rgb(p.accent))
                .child(glyph),
        )
        .child(
            col()
                .flex_1()
                .gap_px()
                .child(
                    row()
                        .gap_1()
                        .child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(label))
                        .child(
                            cut()
                                .id(id)
                                .font_weight(FontWeight::SEMIBOLD)
                                .tooltip(tip(display.clone(), p))
                                .child(display),
                        ),
                )
                .child(
                    cut()
                        .id(SharedString::from(format!("{id}-when")))
                        .text_size(p.font(12.))
                        .text_color(rgb(p.dim))
                        .tooltip(tip(person.date.clone(), p))
                        .child(date),
                ),
        )
        .child(copy_button(
            SharedString::from(format!("{id}-copy")),
            person.email.clone(),
            "复制邮箱",
            p,
            cx,
        ))
}

impl Shell {
    pub fn commit_details_view(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let mut surface = col().flex_1().bg(rgb(p.bg)).overflow_hidden();
        let Some(info) = t.details() else {
            if let Some(Err(msg)) = &t.metadata.result {
                return surface
                    .child(div().p_4().text_color(rgb(p.red)).child(msg.clone()))
                    .child(
                        row().px_4().child(
                            btn("retry-details", p, true)
                                .child("重新读取")
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.tabs[s.active].show_details(true, &s.jobs);
                                    cx.notify();
                                })),
                        ),
                    );
            }
            return surface.child(
                div()
                    .p_5()
                    .text_color(rgb(p.dim))
                    .child("正在读取提交对象和变更统计…"),
            );
        };
        if let Some(preview) = &t.metadata.links {
            return preview.view(p, cx);
        }
        if let Some(review) = t.metadata.signature.view(info, p, cx) {
            return review;
        }
        let wide = self.nav.panels.history > 890.;
        let mut body = col().p_4().gap_3().flex_shrink_0();
        let people = div()
            .flex()
            .gap_3()
            .when(!wide, |d| d.flex_col())
            .child(person_badge(
                &info.author,
                self.settings.history_columns,
                "作者",
                "author",
                p,
                cx,
            ))
            .child(person_badge(
                &info.committer,
                self.settings.history_columns,
                "提交者",
                "committer",
                p,
                cx,
            ));
        let id = info.oid.clone();
        let tree = info.tree.clone();
        let related = id.clone();
        // Details label a particular immutable object. Never reinterpret a
        // delayed click on that card as a command for a different commit.
        let visit = t.history_visit();
        let key = t.key(Scope::Metadata);
        let current = move |s: &Shell| {
            s.active_history_visit(visit).is_some_and(|tab| {
                tab.detail_open && tab.key(Scope::Metadata) == key && tab.details().is_some()
            })
        };
        let mut summary = row()
            .gap_2()
            .flex_wrap()
            .py_1()
            .child(div().text_color(rgb(p.dim)).child("提交"))
            .child(
                cut()
                    .id("commit-oid")
                    .font_family("Consolas")
                    .text_color(rgb(p.accent))
                    .tooltip(tip(id.clone(), p))
                    .child(id.clone()),
            )
            .child(copy_button(
                "copy-oid",
                id.clone(),
                "复制完整提交 ID",
                p,
                cx,
            ))
            .child(div().w(px(1.)).h(px(14.)).bg(rgb(p.line)))
            .child(
                btn("commit-tree", p, false)
                    .child(draw(Glyph::Folder, 15.))
                    .child(short(&tree).to_owned())
                    .tooltip(tip("浏览该提交的文件树", p))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if current(s) {
                            s.open_revision(id.clone(), w, cx)
                        }
                    })),
            )
            .child(copy_button("copy-tree", tree, "复制目录树 ID", p, cx))
            .child(
                btn("details-relations", p, false)
                    .child(draw(Glyph::Merge, 15.))
                    .child("父子提交与引用")
                    .tooltip(tip("检查父子关系、包含引用和比较端点", p))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if current(s) {
                            s.open_relations(related.clone(), w, cx)
                        }
                    })),
            );
        if !info.encoding.is_empty() {
            summary = summary.child(badge(p, info.encoding.clone()))
        }
        summary = summary.child(t.metadata.signature.badge(info, p, cx));
        body = body.child(people).child(summary);
        if !info.message.is_empty() {
            let message = info.message.trim_end();
            let end = message.floor_char_boundary(message.len().min(32 * 1024));
            let shown = links::local_message(t, info, message, end, p, cx);
            body = body.child(
                div()
                    .bg(rgb(p.panel))
                    .rounded_md()
                    .p_3()
                    .border_1()
                    .border_color(rgb(p.line))
                    .child(shown)
                    .when(end < message.len(), |d| {
                        d.child(
                            div()
                                .text_color(rgb(p.dim))
                                .child("提交说明较长，仅显示开头，可使用顶部按钮复制完整说明。"),
                        )
                    }),
            );
        }
        let mut parents = row()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .text_color(rgb(p.dim))
                    .child(if info.parents.is_empty() {
                        "根提交".into()
                    } else {
                        format!("父提交  {}", info.parents.len())
                    }),
            );
        for (i, parent) in info.parents.iter().take(48).enumerate() {
            let oid = parent.clone();
            let base = parent.clone();
            let tip_id = info.oid.clone();
            parents = parents.child(
                row()
                    .border_1()
                    .border_color(rgb(p.line))
                    .rounded_md()
                    .gap_px()
                    .child(
                        btn(("parent", i), p, false)
                            .font_family("Consolas")
                            .text_color(rgb(p.accent))
                            .child(short(parent).to_owned())
                            .tooltip(tip(format!("在提交图中定位  {parent}"), p))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if current(s) {
                                    s.jump(&oid, w, cx)
                                }
                            })),
                    )
                    .child(
                        btn(("parent-diff", i), p, false)
                            .child(draw(Glyph::Split, 14.))
                            .child("比较")
                            .tooltip(tip(format!("与第 {} 个父提交比较", i + 1), p))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if !current(s) {
                                    return;
                                }
                                let label = format!(
                                    "父提交 {}   {}  →  {}",
                                    i + 1,
                                    short(&base),
                                    short(&tip_id)
                                );
                                s.compare_oid(base.clone(), tip_id.clone(), label, w, cx);
                            })),
                    )
                    .child(copy_button(
                        ("parent-copy", i),
                        parent.clone(),
                        "复制父提交 ID",
                        p,
                        cx,
                    )),
            );
        }
        if info.parents.len() > 48 {
            let all = info.parents.join("\n");
            parents = parents.child(
                btn("all-parent-ids", p, false)
                    .child("复制所有父提交")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(all.clone()))
                    })),
            );
        }
        body = body.child(parents);
        let stats = info.stats;
        let linked = info.oid.clone();
        let mut counts = bar(p)
            .h(px(40.))
            .gap_2()
            .px_4()
            .child(
                btn("show-commit-files", p, true)
                    .child(draw(Glyph::Changes, 15.))
                    .child(format!("查看 {} 个变更文件", stats.files))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.tabs[s.active].show_details(false, &s.jobs);
                        cx.notify()
                    })),
            )
            .child(
                btn("commit-hosted", p, false)
                    .child("托管链接")
                    .tooltip(tip("在本机预览此提交、议题和当前分支的合并请求地址", p))
                    .on_click(cx.listener(move |s, _, _, cx| s.preview_links(&linked, cx))),
            )
            .child(
                div()
                    .text_color(rgb(p.green))
                    .child(format!("+{}", stats.added)),
            )
            .child(
                div()
                    .text_color(rgb(p.red))
                    .child(format!("−{}", stats.removed)),
            );
        if stats.binary > 0 {
            counts = counts.child(badge(p, format!("二进制 {}", stats.binary)))
        }
        if stats.renamed > 0 {
            counts = counts.child(badge(p, format!("重命名 {}", stats.renamed)))
        }
        if info.parents.len() > 1 {
            counts = counts.child(cut().text_color(rgb(p.dim)).child("按第一父提交统计"))
        }
        surface = surface.child(
            col()
                .id("commit-details-content")
                .flex_1()
                .overflow_y_scroll()
                .child(body),
        );
        surface.child(counts)
    }
}
