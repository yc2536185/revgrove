use super::*;
use revgrove_git::GraphCache;

fn metric(p: Colors, label: &'static str, count: u64, note: String) -> Div {
    col()
        .flex_1()
        .min_w(px(170.))
        .gap_1()
        .p_3()
        .bg(rgb(p.panel))
        .border_1()
        .border_color(rgb(p.line))
        .rounded_md()
        .child(div().text_color(rgb(p.dim)).child(label))
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(count.to_string()),
        )
        .child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(note))
}

impl Shell {
    pub(super) fn object_controls(&self, h: &Hub, p: Colors, cx: &Context<Self>) -> Div {
        let Some(report) = &h.objects else {
            return col();
        };
        let n = report.counts;
        let (state, message, warning) = match report.graph {
            GraphCache::Missing => ("object-cache-missing", "尚未创建".to_owned(), false),
            GraphCache::Verified(bytes) => (
                "object-cache-verified",
                format!("已通过 Git 验证 · {bytes} 字节"),
                false,
            ),
            GraphCache::Invalid => ("object-cache-invalid", "无法通过验证".to_owned(), true),
            GraphCache::Split => ("object-cache-split", "检测到分层缓存目录".to_owned(), false),
        };
        let title = |name: &'static str| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(17.))
                .child(name)
        };
        let muted = |message: &'static str| div().text_color(rgb(p.dim)).child(message);
        let mut card = col()
            .gap_3()
            .child(title(Page::Objects.label()))
            .child(muted(
                "统计当前仓库共用的本地对象库。不删除对象，不执行自动清理，不更改工作区文件。",
            ))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(metric(
                        p,
                        "松散对象",
                        n.loose,
                        format!("占用 {} KiB", n.loose_kib),
                    ))
                    .child(metric(
                        p,
                        "已打包对象",
                        n.packed,
                        format!("{} 个包 · {} KiB", n.packs, n.pack_kib),
                    ))
                    .child(metric(
                        p,
                        "未识别文件",
                        n.garbage,
                        format!("占用 {} KiB", n.garbage_kib),
                    )),
            )
            .child(div().text_color(rgb(p.dim)).child(format!(
                "其中 {} 个松散对象也已打包。统计包含重复副本，磁盘占用按 Git 报告的 KiB 显示。",
                n.also_packed
            )))
            .child(
                div()
                    .mt_1()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .pt_3()
                    .child(
                        row().gap_3().flex_wrap().child(title("提交图缓存")).child(
                            crate::probe::instrument(div().id(state), &state.into())
                                .text_color(rgb(if warning { p.red } else { p.dim }))
                                .child(message),
                        ),
                    ),
            )
            .child(muted(
                "Git 通过缓存加快提交历史查询。缓存由关联工作树共享，创建时需要额外的磁盘空间。",
            ));
        if let Some(reason) = report.blocked {
            card = card.child(
                div()
                    .text_color(rgb(if warning { p.red } else { p.dim }))
                    .child(reason),
            );
        } else if self.actions.readonly {
            card = card.child(muted("当前为只读模式，只能查看对象统计。"));
        } else {
            let report = report.clone();
            card = card.child(
                row().child(
                    primary("object-cache-preview", p)
                        .child("预览创建提交图缓存")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.start_plan(Intent::CommitGraph(report.clone()), w, cx)
                        })),
                ),
            );
        }
        card
    }
}
