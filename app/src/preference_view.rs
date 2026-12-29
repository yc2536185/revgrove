use super::*;
fn heading(name: &'static str) -> Div {
    div()
        .font_weight(FontWeight::BOLD)
        .text_size(px(18.))
        .child(name)
}
fn description(p: Colors, value: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(p.dim))
        .text_size(p.font(12.))
        .child(value.into())
}
fn block(p: Colors) -> Div {
    col()
        .p_3()
        .rounded_md()
        .flex_shrink_0()
        .gap_3()
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.panel))
}
impl Shell {
    fn setting(
        &self,
        p: Colors,
        label: &'static str,
        options: &[(&'static str, &'static str, Choice)],
        cx: &Context<Self>,
    ) -> Div {
        let mut controls = row().gap_1().flex_wrap().justify_end();
        for &(key, name, value) in options {
            let active = value.selected(&self.settings);
            controls = controls.child(
                btn(key, p, active)
                    .h(px(29.))
                    .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(name)
                    .on_click(cx.listener(move |s, _, w, cx| s.use_choice(value, w, cx))),
            );
        }
        row()
            .gap_2()
            .flex_shrink_0()
            .child(div().min_w(px(115.)).flex_1().child(label))
            .child(controls)
    }
    fn graph_preferences(&self, p: Colors, cx: &Context<Self>) -> Div {
        let mut dates = row().gap_1().flex_wrap();
        for i in 0..=10u8 {
            dates = dates.child(
                btn(
                    ("calendar", i as usize),
                    p,
                    self.settings.history_columns.date_format == i,
                )
                .child(history::Columns::date_example(i))
                .on_click(
                    cx.listener(move |s, _, w, cx| s.use_choice(Choice::DateFormat(i), w, cx)),
                ),
            );
        }
        col().gap_3()
            .child(heading("提交图与详情"))
            .child(block(p)
                .child(self.setting(p, "布局", &[
                    ("history-stacked","上下排列",Choice::Horizontal(false)),
                    ("history-horizontal","左右排列",Choice::Horizontal(true))
                ],cx))
                .child(description(p,"左右排列时，拖动中间的分隔条调整比例，双击恢复默认。宽度不足时临时采用上下排列。隐藏侧栏可为提交图留出更多空间。")))
            .child(block(p)
                .child(self.setting(p,"图中的标签",&[("graph-tags-on","显示",Choice::Tags(true)),("graph-tags-off","隐藏",Choice::Tags(false))],cx))
                .child(self.setting(p,"同名分支",&[("graph-refs-separate","分别显示",Choice::CompactRefs(false)),("graph-refs-compact","合并显示",Choice::CompactRefs(true))],cx))
                .child(description(p,"同一提交上的本地和远程同名分支可共用一个标记。悬停查看名称，单击查看关系。")))
            .child(block(p)
                .child(self.setting(p,"时间格式",&[("graph-date","日期",Choice::DateMode(0)),("graph-datetime","日期和时间",Choice::DateMode(1)),("graph-relative","相对时间",Choice::DateMode(2))],cx))
                .child(self.setting(p,"时制",&[("clock-24","24 小时",Choice::HalfDay(false)),("clock-12","12 小时",Choice::HalfDay(true))],cx))
                .child(dates)
                .child(description(p,"可在历史列表的“列”菜单分别显示作者时间和提交者时间。两列共用本机时区和时间格式，提交详情保留原始时区偏移。")))
    }
    fn legibility(&self, p: Colors, cx: &Context<Self>) -> Div {
        col().gap_3().child(heading("界面文字与对比度"))
            .child(block(p)
                .child(self.setting(p,"界面字体",&[
                    ("font-yahei","微软雅黑",Choice::Family(UiFont::YaHei)),
                    ("font-segoe","Segoe UI",Choice::Family(UiFont::Segoe)),
                    ("font-deng","等线",Choice::Family(UiFont::Deng))
                ],cx))
                .child(self.setting(p,"基础字号",&[
                    ("font-12","12",Choice::Font(12)),("font-13","13",Choice::Font(13)),
                    ("font-14","14",Choice::Font(14)),("font-15","15",Choice::Font(15))
                ],cx))
                .child(self.setting(p,"对比度",&[
                    ("contrast-off","标准",Choice::Contrast(Some(false))),("contrast-on","增强",Choice::Contrast(Some(true))),
                    ("contrast-system","跟随 Windows",Choice::Contrast(None))
                ],cx)))
            .child(block(p).child(row().gap_2().child(glyph(Glyph::Branch)).child("合并来自功能分支的提交").child(badge(p,"main")))
                .child(row().gap_3().child(div().text_color(rgb(p.green)).child("+ 新增一行")).child(div().text_color(rgb(p.red)).child("− 删除一行")))
                .child(description(p,"Ctrl+= 放大界面文字，Ctrl+− 缩小，Ctrl+0 恢复为 13。代码和 Diff 的字号可在差异细节中单独选择。")))
            .child(description(p,if self.settings.choices.system_contrast {
                match self.settings.windows_contrast {
                    Some(true)=>"Windows 已开启高对比度，当前使用增强配色。界面明暗仍按外观设置。",
                    Some(false)=>"Windows 高对比度已关闭，当前使用标准配色。系统切换后约两秒更新。",
                    None=>"无法读取 Windows 高对比度状态，继续使用上次手动选择。"
                }
            }else{"增强对比度使用独立的明暗配色。跟随 Windows 会自动切换标准与增强，不会更改系统设置。"}))
    }

    fn appearance_preferences(&self, p: Colors, cx: &Context<Self>) -> Div {
        col()
            .gap_3()
            .child(heading("外观与阅读"))
            .child(
                block(p)
                    .child(self.setting(
                        p,
                        "窗口主题",
                        &[
                            ("pref-system", "跟随系统", Choice::Theme(None)),
                            ("pref-light", "浅色", Choice::Theme(Some(true))),
                            ("pref-dark", "深色", Choice::Theme(Some(false))),
                        ],
                        cx,
                    ))
                    .child(self.setting(
                        p,
                        "强调色",
                        &[
                            ("pref-blue", "海蓝", Choice::Accent(Accent::Blue)),
                            ("pref-teal", "青绿", Choice::Accent(Accent::Teal)),
                            ("pref-violet", "紫色", Choice::Accent(Accent::Violet)),
                        ],
                        cx,
                    ))
                    .child(self.setting(
                        p,
                        "提交行距",
                        &[
                            ("pref-tight", "紧凑", Choice::Density(Density::Compact)),
                            ("pref-normal", "标准", Choice::Density(Density::Normal)),
                            ("pref-loose", "宽松", Choice::Density(Density::Spacious)),
                        ],
                        cx,
                    ))
                    .child(self.setting(
                        p,
                        "面板和历史列",
                        &[("pref-panes", "恢复默认布局", Choice::ResetPanes)],
                        cx,
                    )),
            )
            .child(
                block(p)
                    .child(self.setting(
                        p,
                        "差异阅读方式",
                        &[
                            ("pref-split", "左右双栏", Choice::Unified(false)),
                            ("pref-unified", "单栏", Choice::Unified(true)),
                        ],
                        cx,
                    ))
                    .child(self.setting(
                        p,
                        "长行",
                        &[
                            ("pref-scroll", "横向滚动", Choice::Wrap(false)),
                            ("pref-wrap", "自动换行", Choice::Wrap(true)),
                        ],
                        cx,
                    ))
                    .child(self.setting(
                        p,
                        "代码着色",
                        &[
                            ("pref-syntax", "语法高亮", Choice::Syntax(true)),
                            ("pref-plain", "纯文本", Choice::Syntax(false)),
                        ],
                        cx,
                    ))
                    .child(self.setting(
                        p,
                        "标准补丁头",
                        &[
                            ("pref-fold", "折叠", Choice::Header(false)),
                            ("pref-expand", "显示", Choice::Header(true)),
                        ],
                        cx,
                    )),
            )
            .child(description(
                p,
                "这里的阅读设置应用到所有标签。每个标签仍可临时调整换行、着色和补丁头。",
            ))
    }
    fn repository_preferences(&self, p: Colors, cx: &Context<Self>) -> Div {
        col().gap_3().child(heading("仓库与工作空间"))
            .child(block(p).child(self.setting(p,"常规启动时显示",&[
                ("pref-restore","上次的标签",Choice::Home(false)),
                ("pref-home","仓库总览",Choice::Home(true)),
            ],cx)).child(self.setting(p,"新建工作树后",&[
                ("pref-stay","留在当前仓库",Choice::OpenAdded(false)),
                ("pref-switch","自动打开",Choice::OpenAdded(true)),
            ],cx))
            .child(self.setting(p,"总览状态检查",&[
                ("summary-auto","自动",Choice::ManualSummary(false)),
                ("summary-manual","仅手动",Choice::ManualSummary(true))
            ],cx))
            .child(description(p,"仅手动时，打开总览不会查询仓库。按 F5 检查全部，不影响已打开的标签页。")))
            .child(block(p).child(self.setting(p,"本地修改",&[
                ("pref-dual","双列表",Choice::SingleChanges(false)),
                ("pref-single","单列表",Choice::SingleChanges(true))
            ],cx)).child(description(p,"双列表可拖动文件到另一侧。确认预览前不会修改索引。")))
            .child(block(p).child(self.setting(p,"保留数据的标签数",&[
                ("pref-1","1",Choice::Budget(1)),
                ("pref-3","3",Choice::Budget(3)),
                ("pref-6","6",Choice::Budget(6)),
                ("pref-10","10",Choice::Budget(10)),
                ("pref-16","16",Choice::Budget(16)),
            ],cx))
            .child(description(p,"始终保留正在查看的标签。大型仓库或差异可能使后台标签提前释放缓存。重新激活后从磁盘读取最新状态，保留本次会话的搜索与提交草稿。")))
            .child(block(p).child("本地会话和恢复点")
                .when_some(settings::settings_path(),|d,path|{
                    let dir=path.parent().unwrap_or(&path).to_owned();
                    d.child(description(p,dir.display().to_string()))
                     .child(row().child(btn("pref-location",p,true).child(glyph(Glyph::Folder)).child("打开所在目录")
                     .on_click(cx.listener(move|s,_,_,cx|s.open_explorer_folder(dir.clone(), (), cx)))))
                })
                .child(description(p,"丢弃和应用补丁产生的恢复点保留未加密的文件原件。请按需保管或在确认不再需要时手动清理。")))
    }
    fn git_preferences(&self, p: Colors, d: &Panel, cx: &Context<Self>) -> Div {
        let field = d.git_input.clone();
        let active = runtime::git().executable();
        let configured = self
            .settings
            .choices
            .git
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "系统默认".to_owned());
        col().gap_3().child(heading("Git 程序"))
        .child(block(p).child("当前进程")
            .child(description(p,active.display().to_string()))
            .child(div().text_color(rgb(if d.failed{p.red}else{p.accent})).child(if d.testing{"正在检测版本…".to_owned()}else{d.version.clone()}))
            .child(row().child(btn("pref-verify-current",p,false).child(glyph(Glyph::Refresh)).child("检测当前 Git")
                .on_click(cx.listener(|s,_,_,cx|s.verify_git(false,cx))))))
        .child(block(p).child("下次启动使用")
            .child(description(p,configured))
            .child(row().gap_2().child(probe::instrument(row().id("pref-path").flex_1().min_w_0(),&"pref-path".into()).child(input_field(&field,p)))
                .child(btn("pref-browse",p,true).child(glyph(Glyph::Folder)).child("浏览…")
                .on_click(cx.listener(|s,_,w,cx|s.choose_git(w,cx)))))
            .child(description(p,"只选择可信的 Git for Windows 程序。验证会执行所选程序的 --version，成功后为本应用保存路径。"))
            .child(row().gap_2().when(!d.testing,|r|r.child(primary("pref-verify",p).child("验证并选用")
                .on_click(cx.listener(|s,_,_,cx|s.verify_git(true,cx))))
                .child(btn("pref-default-git",p,false).child("恢复系统默认")
                    .on_click(cx.listener(|s,_,w,cx|{
                        if let Some(d)=&mut s.preferences{
                            d.git_input.update(cx,|e,cx|e.reset(w,cx));
                            d.failed=false;
                            d.version="已恢复系统默认，重启应用后生效".into();
                            s.settings.choices.git=None;s.save();cx.notify()
                        }
                    }))))))
        .child(description(p,"凭据、SSH 和提交签名沿用所选 Git 的本地配置。本应用不会修改系统 PATH。"))
    }
    fn shortcuts(&self, p: Colors, cx: &Context<Self>) -> Div {
        if let Some(edit) = self.preferences.as_ref().and_then(|q| q.key_edit) {
            return self.function_editor(edit, p, cx);
        }
        let classic = self.settings.choices.classic_keys;
        let mut list = col().gap_3().child(heading("键盘快捷键")).child(
            block(p)
                .child(self.setting(
                    p,
                    "快捷键布局",
                    &[
                        ("keys-rust", "Rust 默认", Choice::ClassicKeys(false)),
                        (
                            "keys-sourcegit",
                            "SourceGit 兼容",
                            Choice::ClassicKeys(true),
                        ),
                    ],
                    cx,
                ))
                .child(description(
                    p,
                    if classic {
                        "F1 查看帮助。仓库内 Ctrl+P 跳过当前标签，按 Ctrl+Shift+P 可直接转到命令面板。"
                    } else {
                        "数字键直达标签。切换布局即时生效，不更改 Windows 快捷键。"
                    },
                ))
                .child(self.setting(
                    p,
                    "鼠标侧键",
                    &[
                        ("mouse-history", "提交导航", Choice::Mouse(SideButtons::History)),
                        ("mouse-tabs", "切换标签", Choice::Mouse(SideButtons::Tabs)),
                    ],
                    cx,
                ))
                .child(description(
                    p,
                    match self.settings.choices.side_buttons {
                        SideButtons::History => "在提交列表内按鼠标后退或前进键，回到当前标签内浏览过的提交。",
                        SideButtons::Tabs => "在仓库页面按鼠标后退或前进键，按标签顺序循环切换。编辑文字或打开菜单时暂停。",
                    },
                )),
        );
        list = list.child(self.function_key_list(p, cx));
        for group in [
            &[
                ("快速切换仓库与提交", "Ctrl+P"),
                (
                    "命令面板",
                    if classic {
                        "Ctrl+Shift+P"
                    } else {
                        "F1  /  Ctrl+Shift+P"
                    },
                ),
                ("选择仓库 / 克隆", "Ctrl+T  /  Ctrl+R"),
                ("资源管理器 / 终端", "Ctrl+E  /  Ctrl+`"),
                ("编辑器打开工作树目录", "Ctrl+Shift+E"),
                ("关闭此窗口", "Ctrl+Q"),
                (
                    "操作记录与通知",
                    if classic { "Ctrl+Shift+J" } else { "Ctrl+J" },
                ),
                ("多选打开本地仓库", "Ctrl+O  /  Ctrl+L"),
                ("导入目录中的仓库", "Ctrl+Shift+O"),
                (
                    "创建工作空间",
                    if classic { "Ctrl+Shift+N" } else { "Ctrl+N" },
                ),
                (
                    "在独立只读窗口打开版本",
                    if classic { "Ctrl+N" } else { "Ctrl+Shift+N" },
                ),
                ("管理工作空间", "Ctrl+Alt+P"),
                ("进入或离开总览", "Ctrl+Home"),
            ][..],
            &[
                ("切换相邻标签", "Ctrl+Tab  /  Ctrl+Shift+Tab"),
                ("切回最近访问的标签", "Ctrl+K"),
                ("向左或向右移动当前标签", "Ctrl+Alt+← / →"),
                ("按序号或名称跳到标签", "Ctrl+Shift+A"),
                if classic {
                    ("历史、修改、储藏", "Ctrl+1…3")
                } else {
                    ("直达第 1 至 9 个标签", "Ctrl+1…9")
                },
                if classic {
                    ("关闭标签 / 返回仓库", "Ctrl+W")
                } else {
                    ("关闭及重新打开标签", "Ctrl+W  /  Ctrl+Shift+T")
                },
                if classic {
                    ("按当前 HEAD 新建分支", "Ctrl+B")
                } else {
                    ("折叠侧栏或文件列表", "Ctrl+B  /  Ctrl+Alt+F")
                },
                (
                    "收起或恢复历史详情",
                    if classic { "Ctrl+J" } else { "Ctrl+Shift+J" },
                ),
                if classic {
                    (
                        "预览抓取、拉取、推送",
                        "Ctrl+↓ / Ctrl+Shift+↓ / Ctrl+Shift+↑",
                    )
                } else {
                    ("收起后展开所选提交", "Enter  /  Esc")
                },
                if classic {
                    ("从选中提交新建分支或标签", "Ctrl+Shift+B  /  Ctrl+Shift+T")
                } else {
                    ("筛选侧栏引用", "Ctrl+Shift+B")
                },
            ],
            &[
                ("切换历史、本地修改、管理器", "Alt+1…7"),
                (
                    "搜索提交历史",
                    if classic { "Ctrl+Shift+F" } else { "Ctrl+F" },
                ),
                ("提交菜单", "Shift+F10"),
                ("查找差异", if classic { "Ctrl+F" } else { "Ctrl+Shift+F" }),
                ("上一处和下一处匹配", "Shift+F3  /  F3"),
                ("跳到新行、旧行或补丁行", "Ctrl+G"),
                ("专注差异", "Ctrl+Shift+D"),
                ("快速查找仓库文件", "Ctrl+Shift+L"),
                ("快速切换中查找 HEAD 或本地变更", "/ 文件    // 变更"),
                ("刷新、全屏", "F5  /  F11"),
                ("界面文字放大、缩小、默认", "Ctrl+=  /  Ctrl+−  /  Ctrl+0"),
                ("精确变化首、前、后、末", "Ctrl+Alt+Home / ↑ / ↓ / End"),
                ("提交导航后退、前进", "Alt+←  /  Alt+→"),
                ("提交列表回到选中项", "F12"),
                ("应用设置", "Ctrl+,"),
            ],
        ] {
            let mut section = block(p).gap_2();
            for &(label, key) in group {
                section = section.child(
                    row()
                        .gap_3()
                        .child(div().flex_1().child(label))
                        .child(badge(p, key)),
                );
            }
            list = list.child(section)
        }
        list
    }
    pub fn preference_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.preferences.as_ref()?;
        let mut nav = col()
            .w(px(172.))
            .flex_shrink_0()
            .p_3()
            .gap_1()
            .bg(rgb(p.panel))
            .child(
                row()
                    .gap_2()
                    .h(px(44.))
                    .px_1()
                    .child(glyph(Glyph::Settings))
                    .child(heading("设置")),
            );
        for (page, id, name, icon) in [
            (
                Page::Appearance,
                "appearance-page",
                "外观与阅读",
                Glyph::Sun,
            ),
            (Page::Legibility, "legibility-page", "界面文字", Glyph::Edit),
            (Page::Graph, "graph-page", "提交图与详情", Glyph::Branch),
            (Page::Reading, "reading-page", "差异细节", Glyph::Split),
            (
                Page::Workspace,
                "workspace-page",
                "仓库与空间",
                Glyph::Overview,
            ),
            (Page::Git, "git-page", "Git 程序", Glyph::Branch),
            (Page::Programs, "programs-page", "外部工具", Glyph::Terminal),
            (Page::Custom, "custom-page", "自定义动作", Glyph::Command),
            (Page::Shortcuts, "shortcut-page", "快捷键", Glyph::Command),
            (Page::About, "about-page", "关于", Glyph::Repo),
        ] {
            nav = nav.child(
                btn(id, p, d.page == page)
                    .h(px(35.))
                    .child(draw(icon, 16.))
                    .child(name)
                    .on_click(cx.listener(move |s, _, w, cx| s.preferences(page, w, cx))),
            );
        }
        nav = nav.child(div().flex_1()).child(description(
            p,
            format!("RevGrove  {}", env!("CARGO_PKG_VERSION")),
        ));
        let body=match d.page{
            Page::Appearance=>self.appearance_preferences(p,cx),
            Page::Legibility=>self.legibility(p,cx),
            Page::Graph=>self.graph_preferences(p,cx),
            Page::Reading=>self.reading_preferences(p,cx),
            Page::Workspace=>self.repository_preferences(p,cx),
            Page::Git=>self.git_preferences(p,d,cx),
            Page::Custom=>self.custom_view(p,cx),
            Page::Programs=>self.program_preferences(p,d,cx),
            Page::Shortcuts=>self.shortcuts(p,cx),
            Page::About=>col().gap_3().child(heading("RevGrove")).child(
                block(p).child(format!("本地预览版  v{}",env!("CARGO_PKG_VERSION")))
                    .child("参考基准  SourceGit v2026.26")
                    .child("Rust  ·  GPUI  ·  Git CLI")
                    .child(description(p,format!("{} · {}",std::env::consts::OS,std::env::consts::ARCH)))
                    .child(description(p,if d.testing{"正在读取 Git 版本…".to_owned()}else{d.version.clone()})))
                .child(description(p,"RevGrove 独立维护，与 SourceGit 官方无隶属关系。会话存放在独立目录。第三方来源和许可见 THIRD-PARTY.md。"))
                .child(description(p,if self.actions.readonly{"当前为只读模式"}else{"仓库写操作需要明确确认"}))
        };
        let foot = bar(p)
            .h(px(48.))
            .px_4()
            .child(
                cut()
                    .text_color(rgb(p.dim))
                    .flex_1()
                    .child(if d.key_edit.is_some() {
                        "点确定或按 Enter 保存。".into()
                    } else if d.page == Page::Custom && d.custom.locked() {
                        "动作只在明确确认后运行。Esc 返回或停止。".into()
                    } else if let Some(err) = &self.settings.error {
                        err.clone()
                    } else if self.demo_only {
                        "演示模式，本次调整不写入磁盘".to_owned()
                    } else if self.transient {
                        "独立或只读窗口，本次调整不写入共享会话".into()
                    } else if self.notice.starts_with("配置保存失败") {
                        self.notice.clone()
                    } else {
                        "设置自动保存到本机".into()
                    }),
            )
            .child(
                btn("prefs-close", p, true)
                    .child(if d.custom.locked() || d.key_edit.is_some() {
                        "返回   Esc"
                    } else {
                        "完成   Esc"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.close_preferences(w, cx))),
            );
        Some(overlay(
            div()
                .flex()
                .w(relative(0.91))
                .max_w(px(820.))
                .h(relative(0.89))
                .max_h(px(630.))
                .rounded_lg()
                .shadow_lg()
                .overflow_hidden()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .child(
                    col()
                        .id("settings-pages")
                        .w(px(172.))
                        .flex_shrink_0()
                        .h_full()
                        .bg(rgb(p.panel))
                        .overflow_y_scroll()
                        .child(nav.flex_shrink_0().min_h_full()),
                )
                .child(
                    col()
                        .flex_1()
                        .child(
                            col()
                                .id((
                                    "pref-content",
                                    (d.page as usize)
                                        .wrapping_add(d.custom.slot().wrapping_mul(16))
                                        .wrapping_add(usize::from(d.key_edit.is_some()) << 28),
                                ))
                                .flex_1()
                                .overflow_y_scroll()
                                .p_5()
                                .child(body.flex_shrink_0()),
                        )
                        .child(foot),
                ),
        ))
    }
}

impl Shell {
    fn reading_preferences(&self, p: Colors, cx: &Context<Self>) -> Div {
        use crate::diff_view::ReadingStyle;
        let style = self.settings.choices.reading.normalized();
        let click = |edit: fn(&mut ReadingStyle)| {
            let owner = self.preferences.as_ref().map(|d| d.git_input.clone());
            cx.listener(move |s, _: &ClickEvent, w, cx| {
                if s.preferences.as_ref().is_some_and(|d| {
                    d.page == Page::Reading && Some(&d.git_input) == owner.as_ref()
                }) {
                    let next = s.settings.choices.reading.edited(edit);
                    s.use_choice(Choice::Style(next), w, cx);
                }
            })
        };
        let number = |label: &'static str,
                      value: u8,
                      decrease: &'static str,
                      increase: &'static str,
                      lower: fn(&mut ReadingStyle),
                      higher: fn(&mut ReadingStyle)| {
            row()
                .gap_2()
                .child(div().flex_1().child(label))
                .child(btn(decrease, p, false).child("−").on_click(click(lower)))
                .child(
                    div()
                        .text_center()
                        .font_family("Consolas")
                        .w(px(34.))
                        .child(value.to_string()),
                )
                .child(btn(increase, p, false).child("+").on_click(click(higher)))
        };
        let visibility = |label: &'static str,
                          key_on: &'static str,
                          key_off: &'static str,
                          shown: bool,
                          yes: fn(&mut ReadingStyle),
                          no: fn(&mut ReadingStyle)| {
            let mut controls = row().gap_1().flex_wrap().justify_end();
            for (id, name, active, edit) in
                [(key_on, "显示", shown, yes), (key_off, "隐藏", !shown, no)]
            {
                controls = controls.child(
                    btn(id, p, active)
                        .h(px(29.))
                        .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(name)
                        .on_click(click(edit)),
                );
            }
            row()
                .gap_2()
                .flex_shrink_0()
                .child(div().min_w(px(115.)).flex_1().child(label))
                .child(controls)
        };
        let options = block(p)
            .child(visibility(
                "行内改动",
                "pref-inline",
                "pref-no-inline",
                style.inline,
                |s| s.inline = true,
                |s| s.inline = false,
            ))
            .child(visibility(
                "空白字符",
                "pref-whitespace",
                "pref-no-whitespace",
                style.whitespace,
                |s| s.whitespace = true,
                |s| s.whitespace = false,
            ))
            .child(visibility(
                "行尾标记",
                "pref-endings",
                "pref-no-endings",
                style.endings,
                |s| s.endings = true,
                |s| s.endings = false,
            ))
            .child(visibility(
                "变化地图",
                "pref-map",
                "pref-no-map",
                style.minimap,
                |s| s.minimap = true,
                |s| s.minimap = false,
            ));
        let sample = |added: bool| {
            let (prefix, value, fg, bg) = if added {
                ("+", "new", p.green, p.add)
            } else {
                ("−", "old", p.red, p.del)
            };
            let space = if style.whitespace { "·" } else { " " };
            let indentation = if style.whitespace {
                format!("→{}", "·".repeat(usize::from(style.tab_width) - 1))
            } else {
                " ".repeat(style.tab_width.into())
            };
            row()
                .w_full()
                .px_2()
                .py_1()
                .bg(rgb(bg))
                .overflow_hidden()
                .font_family("Consolas")
                .text_size(px(style.font_size.into()))
                .child(div().text_color(rgb(fg)).child(prefix))
                .child(
                    div()
                        .whitespace_nowrap()
                        .child(format!("{indentation}return{space}")),
                )
                .child(
                    div()
                        .when(style.inline, |d| d.bg(rgba((fg << 8) | 0x44)))
                        .child(value),
                )
                .when(style.endings, |d| {
                    d.child(
                        div()
                            .px_1()
                            .text_size(px(10.))
                            .text_color(rgb(p.dim))
                            .child("CRLF"),
                    )
                })
        };
        col()
            .gap_3()
            .child(heading("差异细节"))
            .child(
                block(p)
                    .child(number(
                        "代码字号",
                        style.font_size,
                        "pref-font-minus",
                        "pref-font-plus",
                        ReadingStyle::FONT_DOWN,
                        ReadingStyle::FONT_UP,
                    ))
                    .child(number(
                        "制表符宽度",
                        style.tab_width,
                        "pref-tab-minus",
                        "pref-tab-plus",
                        ReadingStyle::TAB_DOWN,
                        ReadingStyle::TAB_UP,
                    )),
            )
            .child(options)
            .child(
                col()
                    .flex_shrink_0()
                    .rounded_md()
                    .overflow_hidden()
                    .child(sample(false))
                    .child(sample(true)),
            )
            .child(description(
                p,
                "设置只改变文本的显示方式。复制、暂存和撤销修改保留文件的原始字节。",
            ))
            .child(
                row().justify_end().child(
                    btn("pref-reading-default", p, true)
                        .child("恢复阅读默认值")
                        .on_click(click(|s| *s = ReadingStyle::default())),
                ),
            )
    }
}

impl Shell {
    pub(crate) fn configure_folder_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.preferences(Page::Programs, w, cx);
        if let Some(panel) = &mut self.preferences {
            panel.program_status = "请选择可打开目录的编辑器，保存后再从仓库工具栏打开。".into();
        }
    }

    fn choose_program(
        &mut self,
        kind: crate::programs::Kind,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self
            .preferences
            .as_mut()
            .filter(|d| d.page == Page::Programs)
        else {
            return;
        };
        // A second pick or "restore default" supersedes any pending validation
        // for this kind. Independent program fields remain independent.
        self.next += 1;
        let ticket = self.next;
        panel.program_choices.insert(kind, ticket);
        let file = rfd::AsyncFileDialog::new()
            .set_title("选择已安装的可信程序")
            .add_filter("Windows 程序", &["exe"])
            .pick_file();
        cx.spawn_in(w, async move |this, cx| {
            let Some(path) = file.await.map(|file| file.path().to_owned()) else {
                return;
            };
            let validation = cx
                .background_executor()
                .spawn(async move { crate::programs::validate(&path, kind).map(|()| path) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(d) = &mut s.preferences else { return };
                if d.page != Page::Programs || d.program_choices.get(&kind) != Some(&ticket) {
                    return;
                }
                d.program_choices.remove(&kind);
                match validation {
                    Ok(path) => {
                        let tools = &mut s.settings.choices.programs;
                        match kind {
                            crate::programs::Kind::Editor => tools.editor = Some(path),
                            crate::programs::Kind::Folder => tools.folder_editor = Some(path),
                            crate::programs::Kind::Compare => tools.compare = Some(path),
                        }
                        d.program_status = "已设置。只有手动调用时才会打开这个程序。".into();
                        s.save()
                    }
                    Err(e) => d.program_status = e,
                }
                cx.notify();
            });
        })
        .detach()
    }
    fn program_preferences(&self, p: Colors, panel: &Panel, cx: &Context<Self>) -> Div {
        use crate::programs::{Kind, Terminal};
        let tools = &self.settings.choices.programs;
        let mut shells = row().flex_wrap().gap_1();
        for (key, preset) in [
            ("term-powershell", Terminal::PowerShell),
            ("term-pwsh", Terminal::Modern),
            ("term-cmd", Terminal::Command),
            ("term-wt", Terminal::Windows),
            ("term-bash", Terminal::GitBash),
        ] {
            shells = shells.child(
                btn(key, p, tools.terminal == preset)
                    .child(preset.name())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.settings.choices.programs.terminal = preset;
                        s.save();
                        cx.notify();
                    })),
            )
        }
        let (marker, help) = if self.settings.choices.windows_explorer {
            (
                "manager-windows-selected",
                "直接请求 Windows 资源管理器。不会更改系统默认值，也不会阻止其他程序接管。",
            )
        } else {
            (
                "manager-system-selected",
                "打开目录和定位文件时跟随系统，可由已启用接管的 Arke 等文件管理器处理。",
            )
        };
        let manager = self.setting(
            p,
            "文件管理器",
            &[
                ("manager-system", "跟随系统", Choice::WindowsExplorer(false)),
                (
                    "manager-windows",
                    "Windows 资源管理器",
                    Choice::WindowsExplorer(true),
                ),
            ],
            cx,
        );
        let group = || block(p).p_2().gap_2();
        let mut list = col().gap_2().child(heading("外部工具"));
        if !panel.program_status.is_empty() {
            list = list.child(description(p, panel.program_status.clone()))
        }
        list = list.child(group().child(manager.flex_wrap()).child(probe::instrument(
            description(p, help).id(marker),
            &marker.into(),
        )));
        list = list.child(group().child("仓库终端").child(shells).child(description(
            p,
            "使用程序的常见安装位置。工作树目录会作为起始目录传给终端，程序需已安装。",
        )));
        for (name, choose, clear, kind, selected, fallback, help) in [
            (
                "工作区编辑器",
                "editor-choose",
                "editor-default",
                Kind::Editor,
                &tools.editor,
                "系统记事本",
                "支持记事本、Notepad++、VS Code、VSCodium、Cursor、Sublime Text、Zed 和 gVim。修改会直接保存到工作树。",
            ),
            (
                "工作树目录编辑器",
                "folder-editor-choose",
                "folder-editor-default",
                Kind::Folder,
                &tools.folder_editor,
                "沿用兼容的工作区编辑器",
                "Ctrl+Shift+E 打开当前工作树目录。支持 VS Code、Insiders、VSCodium、Cursor、Sublime Text 和 Zed。只在信任编辑器和仓库时使用。",
            ),
            (
                "外部差异程序",
                "diffapp-choose",
                "diffapp-clear",
                Kind::Compare,
                &tools.compare,
                "未选择",
                "支持 VS Code、VSCodium、Cursor、WinMerge、Beyond Compare、KDiff3、Meld 和 TortoiseGitMerge。仅发送两个临时副本。",
            ),
        ] {
            let display = selected
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| fallback.to_owned());
            list = list.child(
                group()
                    .child(
                        row()
                            .gap_1()
                            .child(div().flex_1().child(name))
                            .when(selected.is_some(), |d| {
                                d.child(btn(clear, p, false).child("恢复默认").on_click(
                                    cx.listener(move |s, _, _, cx| {
                                        let tools = &mut s.settings.choices.programs;
                                        match kind {
                                            Kind::Editor => tools.editor = None,
                                            Kind::Folder => tools.folder_editor = None,
                                            Kind::Compare => tools.compare = None,
                                        }
                                        if let Some(d) = &mut s.preferences {
                                            d.program_choices.remove(&kind);
                                            d.program_status.clear()
                                        }
                                        s.save();
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(btn(choose, p, false).child("选择程序…").on_click(
                                cx.listener(move |s, _, w, cx| s.choose_program(kind, w, cx)),
                            )),
                    )
                    .child(
                        cut()
                            .child(display.clone())
                            .id((choose, 1usize))
                            .tooltip(tip(display, p)),
                    )
                    .child(description(p, help)),
            )
        }
        list.child(description(
            p,
            "只选择你信任的本地程序。只读窗口中关闭工作区编辑、打开目录编辑器和外部对照。",
        ))
    }
}
