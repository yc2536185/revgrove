//! Explicit workspace-only import and export. The preview contains exactly
//! what can be appended. No Git reads start until the user selects a space.
use super::*;
use crate::{
    glyph::{Glyph, draw, glyph},
    ui::*,
};

#[path = "catalog_exchange.rs"]
mod format;
use format::Preview;

pub struct Dialog {
    export: bool,
    all: bool,
    field: Entity<TextInput>,
    issue: String,
    busy: bool,
    message: String,
    loaded: Option<Preview>,
    chosen: Vec<bool>,
    selected: usize,
    list: UniformListScrollHandle,
    items: UniformListScrollHandle,
}

impl Shell {
    pub fn exchange(&mut self, export: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy {
            return;
        }
        let field = TextInput::create(
            if export {
                "选择新的工作空间备份文件 .json"
            } else {
                "选择 SourceGit 的 preference.json 或工作空间备份"
            },
            cx,
        );
        field.focus_handle(cx).focus(w, cx);
        self.nav.palette = None;
        self.menu = None;
        self.exchange = Some(Dialog {
            export,
            all: false,
            field,
            issue: String::new(),
            busy: false,
            message: String::new(),
            loaded: None,
            chosen: vec![],
            selected: 0,
            list: Default::default(),
            items: Default::default(),
        });
        cx.notify()
    }
    fn choose_exchange(&self, w: &mut Window, cx: &Context<Self>) {
        let Some(d) = self.exchange.as_ref().filter(|d| !d.busy) else {
            return;
        };
        let field = d.field.clone();
        let export = d.export;
        let picker = rfd::AsyncFileDialog::new().add_filter("JSON", &["json"]);
        cx.spawn_in(w, async move |this, cx| {
            let file = if export {
                picker
                    .set_title("工作空间另存为新文件")
                    .set_file_name("RevGrove-workspaces.json")
                    .save_file()
                    .await
            } else {
                picker
                    .set_title("选择工作空间文件或 SourceGit 的配置文件")
                    .pick_file()
                    .await
            };
            if let Some(file) = file {
                let _ = cx.update(|w, cx| {
                    let _ = this.update(cx, |s, cx| {
                        if let Some(d) = s.exchange.as_mut().filter(|d| d.field == field && !d.busy)
                        {
                            field.update(cx, |e, cx| {
                                e.set_value(file.path().to_string_lossy().into_owned(), w, cx)
                            });
                            d.issue.clear();
                            d.message.clear();
                            cx.notify()
                        }
                    });
                });
            }
        })
        .detach()
    }
    fn preview_exchange(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self
            .exchange
            .as_mut()
            .filter(|d| !d.busy && d.loaded.is_none())
        else {
            return;
        };
        if d.field.read(cx).is_composing() {
            return;
        }
        let path = PathBuf::from(d.field.read(cx).content.trim().trim_matches('"'));
        d.message.clear();
        if !path.is_absolute() {
            d.issue = "请填写完整的 JSON 文件路径".into();
            cx.notify();
            return;
        }
        let export = d.export;
        let saved_name = path.display().to_string();
        let all = d.all;
        let field = d.field.clone();
        let library = self.settings.library.clone();
        d.issue.clear();
        d.busy = true;
        self.actions.busy = export;
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if export {
                        let spaces = if all {
                            &library.spaces[..]
                        } else {
                            std::slice::from_ref(library.active())
                        };
                        format::export(&path, spaces).map(|n| (n, None))
                    } else {
                        Preview::read(&path, &library).map(|data| (data.spaces.len(), Some(data)))
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if export {
                    s.actions.busy = false;
                    s.activity.record(
                        "导出工作空间",
                        if outcome.is_ok() {
                            activity::Outcome::Done
                        } else {
                            activity::Outcome::Incomplete
                        },
                    );
                }
                let Some(d) = s.exchange.as_mut().filter(|d| d.field == field) else {
                    return;
                };
                d.busy = false;
                match outcome {
                    Ok((n, None)) => {
                        d.message = format!("已导出 {n} 个工作空间 · {saved_name}");
                        trace(s.startup, "workspace-exported");
                    }
                    Ok((n, Some(data))) => {
                        d.chosen = vec![true; n];
                        d.loaded = Some(data);
                        d.selected = 0;
                        d.list = Default::default();
                        d.items = Default::default();
                        trace(s.startup, "workspace-import-ready");
                    }
                    Err(err) => {
                        d.issue = err;
                        trace(s.startup, "workspace-transfer-error")
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn accept_exchange(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.exchange.as_mut().filter(|d| !d.busy) else {
            return;
        };
        let Some(data) = &d.loaded else { return };
        if self.transient || self.settings.error.is_some() {
            d.issue = "当前窗口未启用会话保存，请使用常规窗口导入".into();
            cx.notify();
            return;
        }
        let chosen = data
            .spaces
            .iter()
            .zip(&d.chosen)
            .filter(|(_, on)| **on)
            .map(|(s, _)| s.clone())
            .collect::<Vec<_>>();
        if chosen.is_empty() {
            return;
        }
        let old = self.settings.library.spaces.len();
        let count = chosen.len();
        self.settings.library.spaces.extend(chosen);
        if let Err(e) = self.settings.save() {
            self.settings.library.spaces.truncate(old);
            d.issue = format!("会话保存失败，未添加工作空间 · {e}");
            cx.notify();
            return;
        }
        self.notice = format!("已添加 {count} 个工作空间 · 在左侧选择一个空间开始浏览");
        self.exchange = None;
        self.overview = true;
        self.dashboard.sidebar.scroll_to_item(old);
        self.focus.focus(w, cx);
        trace(self.startup, "workspace-imported");
        cx.notify()
    }
    fn close_exchange(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = &self.exchange
            && !(d.busy && d.export)
        {
            self.exchange = None;
            self.focus.focus(w, cx);
            cx.notify()
        }
    }
    pub fn exchange_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = self.exchange.as_ref() else {
            return false;
        };
        if d.field.read(cx).is_composing() {
            return true;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.close_exchange(w, cx),
            "enter" if !d.busy && !d.export && d.loaded.is_none() && !event.is_held => {
                self.preview_exchange(cx)
            }
            _ => {}
        }
        true
    }

    fn import_preview(&self, d: &Dialog, data: &Preview, p: Colors, cx: &Context<Self>) -> Div {
        let left = uniform_list(
            "available-spaces",
            data.spaces.len(),
            cx.processor(move |s, r: std::ops::Range<usize>, _, cx| {
                r.filter_map(|i| {
                    let d = s.exchange.as_ref()?;
                    let space = d.loaded.as_ref()?.spaces.get(i)?;
                    let name = space.name.clone();
                    let selected = d.chosen[i];
                    Some(
                        btn(("import-space", i), p, d.selected == i)
                            .h(px(40.))
                            .w_full()
                            .child(
                                btn(("import-check", i), p, selected)
                                    .w(px(24.))
                                    .h(px(24.))
                                    .px_1()
                                    .border_1()
                                    .border_color(rgb(p.line))
                                    .when(selected, |b| b.child(draw(Glyph::Check, 14.)))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(d) = &mut s.exchange {
                                            d.chosen[i] = !d.chosen[i];
                                            d.selected = i;
                                            d.items.scroll_to_item_strict(0, ScrollStrategy::Top);
                                            cx.notify()
                                        }
                                    })),
                            )
                            .child(cut().flex_1().child(name))
                            .child(badge(p, space.repos.len().to_string()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(d) = &mut s.exchange {
                                    d.selected = i;
                                    d.items.scroll_to_item_strict(0, ScrollStrategy::Top);
                                    cx.notify()
                                }
                            })),
                    )
                })
                .collect()
            }),
        );
        let selected = &data.spaces[d.selected];
        let count = selected.repos.len();
        let items = uniform_list(
            "imported-items",
            count,
            cx.processor(move |s, r: std::ops::Range<usize>, _, _| {
                r.filter_map(|i| {
                    let d = s.exchange.as_ref()?;
                    let item = d.loaded.as_ref()?.spaces.get(d.selected)?.repos.get(i)?;
                    let path = item.path.display().to_string();
                    let name = if item.group.is_empty() {
                        item.title()
                    } else {
                        format!("{}  /  {}", item.group, item.title())
                    };
                    Some(
                        col()
                            .id(("import-repository", i))
                            .h(px(50.))
                            .justify_center()
                            .px_2()
                            .border_b_1()
                            .border_color(rgb(p.line))
                            .child(
                                row()
                                    .gap_1()
                                    .when(item.pinned, |d| {
                                        d.child(draw(Glyph::Star, 13.).text_color(rgb(p.accent)))
                                    })
                                    .child(
                                        cut()
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(name),
                                    ),
                            )
                            .child(
                                cut()
                                    .text_size(px(12.))
                                    .text_color(rgb(p.dim))
                                    .child(path.clone()),
                            )
                            .tooltip(tip(path, p)),
                    )
                })
                .collect()
            }),
        );
        col()
            .flex_1()
            .gap_2()
            .child(
                row()
                    .gap_2()
                    .child(badge(
                        p,
                        if data.original {
                            "SourceGit 原版配置"
                        } else {
                            "Rust 工作空间备份"
                        },
                    ))
                    .child(format!(
                        "{} 个空间 · 已跳过 {} 个无效或重复条目",
                        data.spaces.len(),
                        data.skipped
                    )),
            )
            .child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(
                "以新工作空间追加，同名空间自动加序号。切换到新空间后才会开始访问对应仓库。",
            ))
            .when(data.networks > 0, |d| {
                d.child(div().text_color(rgb(p.red)).child(format!(
                    "含 {} 条网络共享路径，请在导入前确认来源可信。",
                    data.networks
                )))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .rounded_md()
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(p.line))
                    .child(
                        col()
                            .w(relative(0.36))
                            .bg(rgb(p.bg))
                            .border_r_1()
                            .border_color(rgb(p.line))
                            .child(scroll_list("rail-import-spaces", left, &d.list, p, cx)),
                    )
                    .child(
                        col()
                            .flex_1()
                            .child(
                                bar(p)
                                    .child(cut().flex_1().child(selected.name.clone()))
                                    .child(badge(p, format!("{} 个标签", selected.tabs.len()))),
                            )
                            .child(scroll_list("rail-import-items", items, &d.items, p, cx)),
                    ),
            )
    }

    pub fn exchange_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.exchange.as_ref()?;
        let loading = d.busy;
        let mut dialog = col()
            .w(relative(0.91))
            .max_w(px(815.))
            .when(d.loaded.is_some(), |v| v.h(relative(0.88)).max_h(px(590.)))
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .rounded_lg()
            .gap_3()
            .p_5()
            .child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::Layers).text_color(rgb(p.accent)))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(18.))
                            .child(if d.export {
                                "导出工作空间"
                            } else {
                                "导入工作空间"
                            }),
                    ),
            );
        if let Some(data) = &d.loaded {
            dialog = dialog.child(self.import_preview(d, data, p, cx))
        } else {
            if d.export {
                let count = self.settings.library.spaces.len();
                let mut modes = row().gap_2();
                for (id, name, all) in [
                    ("export-active", "当前工作空间", false),
                    ("export-all", "全部工作空间", true),
                ] {
                    modes = modes.child(btn(id, p, d.all == all).child(name).on_click(cx.listener(
                        move |s, _, _, cx| {
                            if let Some(d) = s.exchange.as_mut().filter(|d| !d.busy) {
                                d.all = all;
                                d.issue.clear();
                                d.message.clear();
                                cx.notify()
                            }
                        },
                    )))
                }
                dialog=dialog.child(modes.child(badge(p,format!("{} 个空间",if d.all{count}else{1}))))
                  .child(div().text_color(rgb(p.dim)).child("备份为未加密的 JSON，包含本机仓库路径、别名、标签和分组。仅新建文件，不覆盖已有文件。"));
            } else {
                dialog=dialog.child(div().text_color(rgb(p.dim))
                   .child("支持原版 SourceGit 的 preference.json 与本程序导出的 JSON。只读取工作空间和仓库目录，不读取凭据、代理、外部命令或 Git 程序设置。"))
                   .child(div().text_color(rgb(p.dim)).child("原版仓库树汇总到独立空间，嵌套分组按路径保留。原版的工作空间分别导入，并保留对应的标签顺序与活动项。"));
            }
            dialog = dialog.child(
                row()
                    .gap_2()
                    .child(
                        probe::instrument(
                            row().id("exchange-path").flex_1().min_w_0(),
                            &"exchange-path".into(),
                        )
                        .child(input_field(&d.field, p)),
                    )
                    .when(!loading, |r| {
                        r.child(
                            btn("exchange-browse", p, true)
                                .child(glyph(Glyph::Folder))
                                .child("浏览…")
                                .on_click(cx.listener(|s, _, w, cx| s.choose_exchange(w, cx))),
                        )
                    }),
            );
        }
        if !d.issue.is_empty() {
            dialog = dialog.child(div().text_color(rgb(p.red)).child(d.issue.clone()))
        }
        if !d.message.is_empty() {
            dialog = dialog.child(div().text_color(rgb(p.green)).child(d.message.clone()))
        }
        let mut controls = row().gap_2().justify_end().flex_shrink_0();
        if !loading || !d.export {
            controls = controls.child(
                btn("exchange-close", p, false)
                    .child(if !d.message.is_empty() {
                        "完成"
                    } else {
                        "取消   Esc"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.close_exchange(w, cx))),
            );
        }
        if loading {
            controls = controls.child("正在处理…")
        } else if d.loaded.is_some() {
            let count = d.chosen.iter().filter(|c| **c).count();
            if count > 0 {
                controls = controls.child(
                    primary("exchange-apply", p)
                        .child(format!("添加 {count} 个工作空间"))
                        .on_click(cx.listener(|s, _, w, cx| s.accept_exchange(w, cx))),
                );
            }
        } else {
            controls = controls.child(
                primary("exchange-start", p)
                    .child(if d.export {
                        "保存备份"
                    } else {
                        "读取并预览"
                    })
                    .on_click(cx.listener(|s, _, _, cx| s.preview_exchange(cx))),
            );
        }
        Some(overlay(dialog.child(controls)))
    }
}
