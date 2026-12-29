//! A post-operation observation is display-only. Retrying always builds
//! another preview from a fresh selection or from unchanged original refs.
use super::*;
use revgrove_operations::BranchObservation;

pub(super) const HEIGHT: usize = 65;

pub(super) fn row_view(
    index: usize,
    name: &str,
    before: &str,
    state: &BranchObservation,
    p: Colors,
) -> Stateful<Div> {
    let (key, label, current, warning) = match state {
        BranchObservation::Unchanged => ("delete-unchanged", "未改变", before, false),
        BranchObservation::Moved(oid) => ("delete-moved", "已移动", oid.as_str(), true),
        BranchObservation::Missing => ("delete-missing", "已缺失", "无此本地分支", false),
        BranchObservation::MissingWithSettings => (
            "delete-settings",
            "已缺失 · 仍有本地配置",
            "无此本地分支",
            true,
        ),
        BranchObservation::Unknown => ("delete-unknown", "无法核实", "请刷新后核对", true),
    };
    let id = (key, index);
    let detail = |title: &str, value: &str| {
        cut()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(rgb(p.dim))
            .child(format!("{title}   {value}"))
    };
    probe::instrument(col().id(id), &id.into())
        .h(px(HEIGHT as f32))
        .justify_center()
        .border_b_1()
        .border_color(rgb(p.line))
        .child(
            row()
                .gap_2()
                .child(
                    cut()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name.to_owned()),
                )
                .child(badge(p, label).text_color(rgb(if warning { p.red } else { p.text }))),
        )
        .child(detail("原指向", before))
        .child(detail("当前", current))
        .tooltip(tip(
            format!("{name}\n原指向  {before}\n当前  {current}\n{label}"),
            p,
        ))
}
