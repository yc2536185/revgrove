//! File history has its own pair of paths and immutable blob identities.
//! The ordinary change list and reader's display filters are never exported.
use super::*;
use revgrove_git::{FilePairEndpoint, FilePairPatch};

const PROMPT: &str = "输入仓库外新文件的本地绝对路径，扩展名 .patch";

pub(super) struct Draft {
    visit: history::HistoryVisit,
    request: worker::Key,
    ends: Arc<[FilePairEndpoint; 2]>,
    pub(super) plan: Option<Arc<FilePairPatch>>,
    pub(super) saved: Option<PathBuf>,
}

impl Draft {
    fn new(tab: &Tab) -> Option<Self> {
        Some(Self {
            visit: tab.history_visit(),
            request: tab.key(worker::Scope::File),
            ends: Arc::new(tab.file_pair_endpoints()?),
            plan: None,
            saved: None,
        })
    }

    pub(super) fn current(&self, tab: &Tab) -> bool {
        self.visit == tab.history_visit()
            && self.request == tab.key(worker::Scope::File)
            && tab.file_pair_endpoints().as_ref() == Some(self.ends.as_ref())
    }

    pub(super) fn accepts(&self, plan: &FilePairPatch, input: &str) -> bool {
        plan.endpoints() == self.ends.as_ref()
            && plan.destination().as_os_str() == std::ffi::OsStr::new(input)
    }

    fn description(&self) -> &'static str {
        let [a, b] = self.ends.as_ref();
        if a.revision.deleted && b.revision.deleted {
            "两端均无文件，无法导出"
        } else if a.revision.deleted {
            "新增文件"
        } else if b.revision.deleted {
            "删除文件"
        } else if a.revision.path != b.revision.path {
            "改名 · 删除旧路径并新增新路径"
        } else if a.mode != b.mode {
            "文件模式已变化"
        } else {
            "单文件改动"
        }
    }

    fn card(&self, i: usize, p: Colors) -> Stateful<Div> {
        let endpoint = &self.ends[i];
        let tag = if i == 0 {
            "A · 原版本"
        } else {
            "B · 目标版本"
        };
        let path = endpoint.revision.path.display().to_string();
        let object = if let (Some(mode), Some(oid)) = (&endpoint.mode, &endpoint.oid) {
            format!(
                "文件对象  {oid}    模式 {mode}    {} 字节{}",
                endpoint.size,
                if endpoint.lfs { " · LFS 指针" } else { "" }
            )
        } else {
            "该版本已删除此文件，没有文件对象和模式".to_string()
        };
        let commit = format!("提交  {}", endpoint.revision.commit);
        let details = format!("{tag}\n{path}\n{commit}\n{object}");
        let key: ElementId = ("file-pair-side", i).into();
        crate::probe::instrument(col().id(key.clone()), &key)
            .flex_shrink_0()
            .rounded_md()
            .bg(rgb(p.bg))
            .p_2()
            .gap_1()
            .child(
                row()
                    .gap_2()
                    .child(badge(p, tag))
                    .child(cut().flex_1().child(path)),
            )
            .child(
                cut()
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .child(commit),
            )
            .child(
                cut()
                    .font_family("Consolas")
                    .text_size(px(12.))
                    .child(object),
            )
            .tooltip(tip(details, p))
    }

    pub(super) fn view(&self, d: &PatchDialog, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let field = d.path.entity_id();
        let busy = d.pending.is_some();
        let writing = d.pending.as_ref().is_some_and(|task| task.writing);
        let mut panel = col()
            .id(("file-pair-panel", field))
            .w(px(814.)).max_w(relative(0.94)).max_h(relative(0.92))
            .overflow_y_scroll().p_4().gap_2().rounded_lg().shadow_lg()
            .border_1().border_color(rgb(p.line)).bg(rgb(p.panel)).text_color(rgb(p.text))
            .child(row().flex_shrink_0().gap_2().child(glyph(Glyph::File))
                .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(17.)).child("导出文件补丁 · A → B"))
                .child(cut().flex_1().child(self.description())))
            .child(self.card(0, p))
            .child(self.card(1, p))
            .child(div().flex_shrink_0().text_color(rgb(p.dim))
                .child("仅导出这两个历史版本。保留原始空白、行尾和文件模式，忽略阅读筛选。每端最多 16 MiB。"));
        if let Some(path) = self
            .saved
            .as_deref()
            .or_else(|| self.plan.as_ref().map(|plan| plan.destination()))
        {
            let full = path.display().to_string();
            let key = if self.saved.is_some() {
                "file-pair-saved"
            } else {
                "file-pair-destination"
            };
            panel = panel.child(
                crate::probe::instrument(cut().id(key), &key.into())
                    .flex_shrink_0()
                    .tooltip(tip(full.clone(), p))
                    .child(format!(
                        "{}  {full}",
                        if self.saved.is_some() {
                            "已保存"
                        } else {
                            "目标"
                        }
                    )),
            );
        } else if !busy {
            panel = panel.child(
                row()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        crate::probe::instrument(
                            div().id("file-pair-path"),
                            &"file-pair-path".into(),
                        )
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .child(input_field(&d.path, p)),
                    )
                    .child(
                        btn("file-pair-browse", p, false)
                            .child("选择路径")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.pair_form(field) {
                                    s.patch_pick(w, cx);
                                }
                            })),
                    ),
            );
        }
        if let Some(plan) = &self.plan {
            let format = if plan.binary() {
                "含二进制数据"
            } else {
                "Git 补丁"
            };
            panel = panel
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(p.green))
                        .child(format!(
                            "{format} · {} 字节 · 已在独立临时库回放并核对目标文件树",
                            plan.bytes().len()
                        )),
                )
                .child(patch_fragment(plan.bytes(), p));
        }
        if !d.problem.is_empty() {
            panel = panel.child(
                crate::probe::instrument(div().id("file-pair-error"), &"file-pair-error".into())
                    .flex_shrink_0()
                    .text_color(rgb(p.red))
                    .bg(rgb(p.del))
                    .p_2()
                    .child(d.problem.clone()),
            );
        }
        let status = if writing {
            "正在复核目标并保存…"
        } else if busy {
            "正在生成并回放补丁…"
        } else if self.saved.is_some() {
            "未改动工作区和索引。"
        } else {
            "只保存到仓库外的新文件。不会覆盖现有文件。"
        };
        let mut buttons = row()
            .flex_shrink_0()
            .gap_2()
            .child(cut().flex_1().text_color(rgb(p.dim)).child(status));
        if !writing {
            buttons = buttons.child(
                btn("file-pair-close", p, false)
                    .child(if self.saved.is_some() {
                        "关闭"
                    } else {
                        "取消"
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.pair_field(field) {
                            s.close_patch(w, cx);
                        }
                    })),
            );
        }
        if !busy && self.saved.is_none() {
            let review = self.plan.is_some();
            let painted = d.button(false);
            buttons = buttons.child(
                primary(
                    if review {
                        "file-pair-confirm"
                    } else {
                        "file-pair-preview"
                    },
                    p,
                )
                .child(if review {
                    "确认保存"
                } else {
                    "预览补丁"
                })
                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                    if e.click_count() == 1
                        && let Some(button) = &painted
                    {
                        s.patch_submit(button, w, cx);
                    }
                })),
            );
            // Move confirmation away from the preview button's old position.
            if review {
                buttons =
                    buttons.child(btn("file-pair-edit", p, false).child("返回修改").on_click(
                        cx.listener(move |s, e: &ClickEvent, w, cx| {
                            if e.click_count() == 1 && s.pair_field(field) {
                                s.edit_pair(w, cx);
                            }
                        }),
                    ));
            }
        }
        overlay(panel.child(buttons))
    }
}

impl Shell {
    pub(crate) fn open_file_pair_patch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview || !self.can_open() || self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| !t.history_popup_open())
        else {
            return;
        };
        let (Some(repo), Some(pair)) = (tab.repo.clone(), Draft::new(tab)) else {
            return;
        };
        let path = TextInput::create(PROMPT, cx);
        self.patch_dialog = Some(PatchDialog {
            tab: tab.id,
            repo,
            page: Page::Export,
            scope: Scope::File,
            target: PatchTarget::Worktree,
            source: None,
            mail: None,
            import: None,
            pair: Some(pair),
            path: path.clone(),
            exported: None,
            can_copy: false,
            checked: None,
            pending: None,
            problem: String::new(),
            message: String::new(),
        });
        path.focus_handle(cx).focus(w, cx);
        trace(self.startup, "file-pair-patch-open");
        cx.notify();
    }

    fn pair_field(&self, field: EntityId) -> bool {
        self.patch_dialog
            .as_ref()
            .is_some_and(|d| d.path.entity_id() == field && d.pair.is_some())
    }

    fn pair_form(&self, field: EntityId) -> bool {
        self.pair_field(field)
            && self.patch_dialog.as_ref().is_some_and(|d| {
                d.pending.is_none()
                    && d.pair
                        .as_ref()
                        .is_some_and(|m| m.saved.is_none() && m.plan.is_none())
            })
    }

    pub(super) fn submit_pair(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        let Some(pair) = &d.pair else { return };
        if self.actions.readonly || self.actions.busy || d.pending.is_some() || pair.saved.is_some()
        {
            return;
        }
        if !self.tabs.get(self.active).is_some_and(|t| pair.current(t)) {
            d.problem = "当前文件或版本已变化，请关闭后重新选择 A 和 B".into();
            trace(self.startup, "file-pair-patch-failed");
            cx.notify();
            return;
        }
        let path = d.path.read(cx).content.clone();
        let task = if let Some(plan) = &pair.plan {
            if !pair.accepts(plan, &path) {
                self.edit_pair(w, cx);
                return;
            }
            Task::PairPublish(plan.clone())
        } else {
            Task::PairPreview(pair.ends.clone(), PathBuf::from(path.as_ref()))
        };
        self.patch_task(task, w, cx);
    }

    fn edit_pair(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        let Some(pair) = &mut d.pair else { return };
        if d.pending.is_some() || pair.plan.take().is_none() {
            return;
        }
        d.problem.clear();
        let path = d.path.read(cx).content.clone();
        d.path = TextInput::prefilled(PROMPT, &path, 1, cx);
        d.path.update(cx, |field, c| field.select_all(w, c));
        d.path.focus_handle(cx).focus(w, cx);
        trace(self.startup, "file-pair-patch-edit");
        cx.notify();
    }

    pub(super) fn pair_patch_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.is_held || event.prefer_character_input || event.keystroke.modifiers.alt {
            return;
        }
        let reviewing = self
            .patch_dialog
            .as_ref()
            .and_then(|d| d.pair.as_ref())
            .is_some_and(|m| m.plan.is_some());
        match event.keystroke.key.as_str() {
            "escape" if reviewing => self.edit_pair(w, cx),
            "escape" => self.close_patch(w, cx),
            "enter" if !reviewing => self.patch_enter(w, cx),
            _ => {}
        }
    }
}
