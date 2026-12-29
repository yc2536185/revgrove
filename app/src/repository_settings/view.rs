use super::*;
use crate::glyph::{Glyph, glyph};
use revgrove_operations::ConfigValue;
use ui::*;

fn help(p: Colors, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(p.dim))
        .child(text.into())
}

fn displayed(value: &Option<String>, hidden: bool) -> &str {
    if hidden {
        "已隐藏（不支持的格式）"
    } else {
        value.as_deref().unwrap_or("未设置")
    }
}

fn effective(p: Colors, row: &ConfigValue) -> Div {
    let value = displayed(&row.effective, row.effective_hidden);
    let from = row.source.map_or("无配置", |scope| scope.label());
    let suffix = if row.duplicate {
        " · 存在重复键，不能直接修改"
    } else if row.overridden() {
        " · 有其他配置覆盖"
    } else {
        ""
    };
    help(p, format!("生效值  {value}   ·   来源  {from}{suffix}"))
}

fn choice_label(key: ConfigKey, value: &'static str) -> &'static str {
    use ConfigKey::*;
    match (key, value) {
        (AutoCrlf, "true") => "检出 CRLF",
        (AutoCrlf, "input") => "提交转 LF",
        (AutoCrlf, "false") => "关闭",
        (Eol, "native") => "系统默认",
        (Eol, "lf") => "LF",
        (Eol, "crlf") => "CRLF",
        (SafeCrlf, "true") => "拒绝",
        (SafeCrlf, "warn") => "警告",
        (SafeCrlf, "false") => "关闭",
        (PullFf, "only") => "仅快进",
        (PullFf, "true") => "优先快进",
        (PullFf, "false") => "创建合并提交",
        (PullRebase | CurrentBranchRebase, "false") => "合并",
        (PullRebase | CurrentBranchRebase, "true") => "变基",
        (PullRebase | CurrentBranchRebase, "merges") => "保留合并变基",
        (BranchAutoSetupMerge, "true") => "远程起点",
        (BranchAutoSetupMerge, "false") => "关闭",
        (BranchAutoSetupMerge, "simple") => "仅同名",
        (BranchAutoSetupMerge, "inherit") => "沿用原上游",
        (BranchAutoSetupRebase, "never") => "从不",
        (BranchAutoSetupRebase, "local") => "本地起点",
        (BranchAutoSetupRebase, "remote") => "远程起点",
        (_, "always") => "始终",
        _ => value,
    }
}

impl Shell {
    pub(crate) fn repository_settings_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let d = self
            .repository_settings
            .as_ref()
            .expect("active settings dialog");
        let mut heading = row()
            .gap_2()
            .child(glyph(Glyph::Settings))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("仓库设置"),
            )
            .child(
                cut()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(d.repo.root.display().to_string()),
            );
        if d.run.is_none() && d.plan.is_none() {
            heading = heading.child(
                btn("repo-settings-refresh", p, false)
                    .child(glyph(Glyph::Refresh))
                    .child("重新读取")
                    .tooltip(tip("重新读取本仓设置，放弃尚未提交的表单修改", p))
                    .on_click(
                        cx.listener(|s, _, w, cx| s.repository_settings_job(Job::Read, w, cx)),
                    ),
            );
        }
        let mut panel = col()
            .id("repository-settings-panel")
            .w(px(766.))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .overflow_y_scroll()
            .gap_3()
            .p_5()
            .rounded_lg()
            .bg(rgb(p.panel))
            .text_color(rgb(p.text))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .child(heading)
            .child(help(
                p,
                "本仓所有工作树共享 .git/config 和 info/exclude。工作树单独配置可覆盖仓库设置。",
            ));
        let mut footer = row().justify_end().gap_2();
        if !d.run.as_ref().is_some_and(|run| run.writing) {
            let (id, label) = if d.plan.is_some() {
                ("repo-settings-back", "返回修改")
            } else {
                ("repo-settings-close", "关闭")
            };
            footer = footer.child(
                btn(id, p, false)
                    .child(label)
                    .on_click(cx.listener(|s, _, w, cx| s.leave_repository_settings(w, cx))),
            );
        }
        if let Some(run) = &d.run {
            panel = panel.child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::Clock))
                    .child(if run.writing {
                        "正在保存本地设置"
                    } else {
                        "正在核对本仓配置"
                    }),
            );
        } else if let Some(plan) = &d.plan {
            panel = panel.child(
                col()
                    .gap_2()
                    .bg(rgb(p.bg))
                    .rounded_md()
                    .p_3()
                    .children(plan.summary().lines().map(|s| div().child(s.to_owned()))),
            );
            let shown = Some(plan.id());
            footer = footer.child(
                primary("repo-settings-confirm", p)
                    .id(ReviewId::button("repo-settings-confirm", shown))
                    .child("确认保存")
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(plan) = s
                            .repository_settings
                            .as_ref()
                            .and_then(|d| d.plan.as_ref())
                            .and_then(|review| review.confirm(shown))
                        {
                            s.repository_settings_job(Job::Apply(plan), w, cx)
                        }
                    })),
            );
        } else if let Some(settings) = &d.settings {
            panel = panel.child(
                row().gap_1().flex_wrap().children(
                    [
                        ("repo-settings-identity", "提交身份", Page::Identity),
                        ("repo-settings-endings", "换行", Page::Endings),
                        ("repo-settings-branches", "拉取与分支", Page::Branches),
                        ("repo-settings-ignore", "本地忽略", Page::Exclude),
                    ]
                    .into_iter()
                    .map(|(id, title, page)| {
                        btn(id, p, page == d.page)
                            .child(title)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(d) = &mut s.repository_settings {
                                    if d.composing(cx) {
                                        return;
                                    }
                                    d.page = page;
                                    d.error.clear();
                                    d.notice.clear();
                                    s.focus.focus(w, cx);
                                    cx.notify();
                                }
                            }))
                    }),
                ),
            );
            if settings.worktree_config {
                panel = panel.child(
                    row()
                        .gap_2()
                        .child(badge(p, "worktreeConfig 已启用"))
                        .child(help(
                            p,
                            "请核对每项生效值，工作树覆盖不会随本地设置一同改写。",
                        )),
                );
            }
            panel = panel.child(match d.page {
                Page::Identity => self.identity_fields(d, settings, p, cx),
                Page::Endings | Page::Branches => self.policy_fields(d, settings, p, cx),
                Page::Exclude => self.ignore_fields(d, p, cx),
            });
            if self.actions.readonly {
                panel = panel.child(help(p, "当前为只读模式。"));
            } else if d.page != Page::Exclude {
                footer = footer.child(
                    primary("repo-settings-preview", p)
                        .child("预览本仓修改")
                        .on_click(cx.listener(|s, _, w, cx| s.review_repository_settings(w, cx))),
                );
            }
        }
        if !d.error.is_empty() {
            panel = panel.child(
                div()
                    .rounded_md()
                    .p_2()
                    .bg(rgb(p.del))
                    .text_color(rgb(p.red))
                    .child(d.error.clone()),
            );
        } else if !d.notice.is_empty() {
            panel = panel.child(div().text_color(rgb(p.green)).child(d.notice.clone()));
        }
        overlay(panel.child(footer))
    }

    fn identity_fields(
        &self,
        d: &Dialog,
        settings: &RepositorySettings,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let mut body = col().gap_3().flex_shrink_0();
        if settings.missing_identity() {
            body = body.child(
                row()
                    .gap_2()
                    .text_color(rgb(p.accent))
                    .child(glyph(Glyph::Warning))
                    .child("提交身份尚不完整。请填写姓名和邮箱，便于在本仓创建提交。"),
            );
        }
        for (key, id, reset, input) in [
            (ConfigKey::UserName, "repo-name", "repo-clear-name", &d.name),
            (
                ConfigKey::UserEmail,
                "repo-email",
                "repo-clear-email",
                &d.email,
            ),
        ] {
            let Some(value) = settings.get(key) else {
                continue;
            };
            let mut line = row().gap_2().child(div().w(px(98.)).child(key.label()));
            if self.actions.readonly || value.duplicate {
                line =
                    line.child(cut().child(displayed(&value.local, value.local_hidden).to_owned()));
            } else {
                line = line
                    .child(
                        crate::probe::instrument(div().id(id), &id.into())
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(input_field(input, p)),
                    )
                    .child(btn(reset, p, false).child("恢复继承").on_click(cx.listener(
                        move |s, _, w, cx| {
                            if let Some(d) = &mut s.repository_settings {
                                let field = if key == ConfigKey::UserName {
                                    &d.name
                                } else {
                                    &d.email
                                };
                                field.update(cx, |f, c| f.reset(w, c));
                                d.draft.insert(key, None);
                                cx.notify();
                            }
                        },
                    )));
            }
            body = body.child(col().gap_1().child(line).child(effective(p, value)));
        }
        body.child(help(
            p,
            "输入框仅显示本仓直接设置。清空将移除本仓覆盖，不会更改全局身份或已有提交。",
        ))
    }

    fn policy_fields(
        &self,
        d: &Dialog,
        settings: &RepositorySettings,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        use ConfigKey::*;
        let keys: &[ConfigKey] = if d.page == Page::Endings {
            &[AutoCrlf, Eol, SafeCrlf]
        } else {
            &[
                PullFf,
                PullRebase,
                BranchAutoSetupMerge,
                BranchAutoSetupRebase,
                CurrentBranchRebase,
            ]
        };
        let mut body = col().gap_3().flex_shrink_0();
        if d.page == Page::Branches
            && let Some(name) = settings.branch.as_deref()
            && name
                .chars()
                .all(|ch| ch.is_alphanumeric() || "_-./+".contains(ch))
        {
            body = body.child(
                row()
                    .gap_2()
                    .child(help(p, "当前分支"))
                    .child(badge(p, name.to_owned())),
            );
        }
        for &key in keys {
            let Some(value) = settings.get(key) else {
                body = body.child(help(p, "当前未检出本地分支，不能修改该分支的变基策略。"));
                continue;
            };
            let selected = d.draft.get(&key).unwrap_or(&value.local);
            let mut line = row()
                .gap_1()
                .flex_wrap()
                .child(div().w(px(142.)).child(key.label()));
            if !self.actions.readonly && !value.duplicate {
                for (i, option) in std::iter::once(None)
                    .chain(key.choices().iter().copied().map(Some))
                    .enumerate()
                {
                    let active = selected.as_deref() == option
                        && (!value.local_hidden || d.draft.contains_key(&key));
                    let label = option.map_or("继承", |v| choice_label(key, v));
                    line = line.child(
                        btn(("repo-value", key as usize * 10 + i), p, active)
                            .child(label)
                            .tooltip(tip(option.unwrap_or("移除本仓设置"), p))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(d) = &mut s.repository_settings {
                                    d.draft.insert(key, option.map(str::to_owned));
                                    d.error.clear();
                                    cx.notify();
                                }
                            })),
                    );
                }
            } else {
                line = line.child(displayed(&value.local, value.local_hidden).to_owned());
            }
            body = body.child(
                col().gap_1().child(line).child(
                    row()
                        .gap_2()
                        .child(badge(p, key.identifier()))
                        .child(effective(p, value)),
                ),
            );
        }
        body.child(help(p,if d.page==Page::Endings {
            "自动换行设置可能覆盖 core.eol。保存只更新配置，不会改写或重新暂存现有文件。"
        } else {
            "这些选项控制 Git 的默认行为。应用同步面板仍只允许快进或仅抓取，当前上游可在“上游”面板单独管理。"
        }))
    }

    fn ignore_fields(&self, d: &Dialog, p: Colors, cx: &Context<Self>) -> Div {
        let mut body = col().gap_2().flex_shrink_0().child(help(
            p,
            "仅作用于未跟踪文件，不修改项目 .gitignore。以 / 开头可将规则限定到仓库根目录。",
        ));
        let Some(data) = &d.rules else { return body };
        let rules = match data.as_ref() {
            Ok(list) => list,
            Err(message) => return body.child(div().text_color(rgb(p.red)).child(message.clone())),
        };
        if !self.actions.readonly {
            body =
                body.child(
                    row()
                        .gap_2()
                        .child(
                            crate::probe::instrument(
                                div().id("repo-ignore-input"),
                                &"repo-ignore-input".into(),
                            )
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(input_field(&d.ignore, p)),
                        )
                        .child(primary("repo-ignore-add", p).child("预览添加").on_click(
                            cx.listener(|s, _, w, cx| s.review_repository_settings(w, cx)),
                        )),
                );
        }
        if rules.rules.is_empty() {
            body = body.child(help(p, "暂无可编辑的本地忽略规则。"));
        } else {
            let rows = Arc::new(rules.rules.clone());
            let read_only = self.actions.readonly;
            body = body.child(
                uniform_list(
                    "repo-ignore-rows",
                    rows.len(),
                    cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|i| {
                                let item = rows[i].clone();
                                let mut line = row()
                                    .gap_2()
                                    .h(px(32.))
                                    .w_full()
                                    .child(help(p, item.line.to_string()).w(px(35.)))
                                    .child(cut().flex_1().child(item.pattern.clone()));
                                if !read_only {
                                    line = line.child(
                                        btn(("repo-ignore-remove", i), p, false)
                                            .child(glyph(Glyph::Trash))
                                            .child("移除")
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                s.repository_settings_job(
                                                    Job::Ignore(IgnoreAction::Remove(item.clone())),
                                                    w,
                                                    cx,
                                                )
                                            })),
                                    );
                                }
                                line
                            })
                            .collect()
                    }),
                )
                .w_full()
                .h(px(rules.rules.len().min(7) as f32 * 32.))
                .flex_shrink_0(),
            );
        }
        if rules.hidden != 0 {
            body = body.child(help(
                p,
                format!(
                    "还有 {} 项自定义、不可显示或超出列表范围的规则。未展示内容保留原样。",
                    rules.hidden
                ),
            ));
        }
        body
    }
}
