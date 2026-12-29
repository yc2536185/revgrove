//! A tool is configured and explicitly trusted in the conflict inspector.
//! Returning from the program produces a read-only preview, never a write.
use super::*;
use block_tools::Text;
use revgrove_operations::sequence::{ConflictBlocks, MergeOutput};

#[path = "merge_process.rs"]
mod process;
use process::{Event, Executable};

enum Phase {
    Configure,
    Checking,
    Verify(Executable),
    Starting,
    Running(u32, PathBuf),
    Review(Arc<MergeOutput>, Arc<Text>),
    Abandoned,
}

pub(super) struct Dialog {
    model: Arc<ConflictBlocks>,
    sizes: Result<[usize; 4], String>,
    field: Entity<TextInput>,
    phase: Phase,
    problem: String,
    scroll: UniformListScrollHandle,
    shift: f32,
    cancel: CancelToken,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Dialog {
    pub(super) fn reviewing(&self) -> bool {
        matches!(self.phase, Phase::Review(..))
    }

    fn locked(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Running(..))
    }

    fn fail(&mut self, message: String) {
        self.phase = Phase::Configure;
        self.problem = message;
    }
}

impl Shell {
    pub(crate) fn external_merge_running(&self) -> bool {
        self.conflict
            .as_ref()
            .and_then(|c| c.tool.as_ref())
            .is_some_and(Dialog::locked)
    }

    pub(super) fn open_merge_tool(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy || self.plan.is_some() {
            return;
        }
        let Some(ins) = &mut self.conflict else {
            return;
        };
        let Some(Ok(blocks)) = ins.data.as_ref().map(|info| &info.blocks) else {
            return;
        };
        if ins.tool.is_some() || ins.blocks.as_ref().is_some_and(|d| d.active) {
            return;
        }
        let field = TextInput::prefilled(
            "选择 KDiff3.exe 或 BComp.exe 的本机绝对路径",
            self.settings
                .choices
                .programs
                .merge
                .as_deref()
                .and_then(Path::to_str)
                .unwrap_or_default(),
            1,
            cx,
        );
        let sizes = blocks.model.external_sizes().map_err(|e| e.to_string());
        if sizes.is_ok() {
            field.update(cx, |editor, c| editor.select_all(w, c));
            field.focus_handle(cx).focus(w, cx);
        }
        ins.tool = Some(Dialog {
            field,
            model: blocks.model.clone(),
            sizes,
            phase: Phase::Configure,
            problem: String::new(),
            scroll: UniformListScrollHandle::new(),
            shift: 0.,
            cancel: CancelToken::new(),
        });
        trace(self.startup, "merge-tool-open");
        cx.notify();
    }

    fn merge_dialog(&mut self) -> Option<&mut Dialog> {
        let i = self.conflict.as_mut()?;
        if self.tabs.get(self.active)?.id != i.tab {
            return None;
        }
        i.tool.as_mut()
    }

    fn leave_merge_tool(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.external_merge_running() || self.plan.is_some() {
            return;
        }
        if self.merge_dialog().is_some_and(|d| d.reviewing()) {
            self.ask_conflict(guard::Pending::Tool, w, cx);
            return;
        }
        self.drop_tool_result(w, cx);
    }

    pub(super) fn merge_tool_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.merge_dialog() else { return };
        if d.field.read(cx).is_composing() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.leave_merge_tool(w, cx),
            "left" if matches!(d.phase, Phase::Review(..)) => d.shift = (d.shift - 64.).max(0.),
            "right" if matches!(d.phase, Phase::Review(..)) => d.shift = (d.shift + 64.).min(1024.),
            _ => return,
        }
        cx.notify();
    }

    fn browse_merge_tool(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(owner) = self.merge_dialog().map(|d| d.field.clone()) else {
            return;
        };
        let picker = rfd::AsyncFileDialog::new()
            .set_title("选择可信的 KDiff3.exe 或 BComp.exe")
            .add_filter("Windows 程序", &["exe"])
            .pick_file();
        cx.spawn_in(w, async move |this, cx| {
            let Some(path) = picker.await.map(|file| file.path().to_owned()) else {
                return;
            };
            let _ = this.update(cx, |s, cx| {
                let Some(d) = s
                    .merge_dialog()
                    .filter(|d| d.field == owner && matches!(d.phase, Phase::Configure))
                else {
                    return;
                };
                if let Some(path) = path.to_str() {
                    d.field = TextInput::prefilled("本机合并程序", path, 1, cx);
                    d.problem.clear();
                } else {
                    d.problem = "程序路径无法完整显示，请更换位置".into();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn check_merge_tool(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(repo) = self.tabs.get(self.active).and_then(|t| t.repo.clone()) else {
            return;
        };
        let Some(d) = self.merge_dialog() else { return };
        if d.sizes.is_err()
            || !matches!(d.phase, Phase::Configure)
            || d.field.read(cx).is_composing()
        {
            return;
        }
        let owner = d.field.clone();
        let path = PathBuf::from(owner.read(cx).content.as_ref());
        let cancel = d.cancel.clone();
        d.phase = Phase::Checking;
        d.problem.clear();
        self.focus.focus(w, cx);
        let task = cx
            .background_executor()
            .spawn(async move { Executable::check(path, &Operations::new(&repo, &cancel)) });
        cx.spawn(async move |this, cx| {
            let checked = task.await;
            let _ = this.update(cx, |s, cx| {
                let Some(d) = s
                    .merge_dialog()
                    .filter(|d| d.field == owner && matches!(d.phase, Phase::Checking))
                else {
                    return;
                };
                match checked {
                    Ok(program) => {
                        d.phase = Phase::Verify(program);
                        trace(s.startup, "merge-tool-checked");
                    }
                    Err(reason) => {
                        d.fail(reason);
                        trace(s.startup, "merge-tool-rejected");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn launch_merge_tool(&mut self, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy || self.plan.is_some() {
            return;
        }
        let Some(repo) = self.tabs.get(self.active).and_then(|t| t.repo.clone()) else {
            return;
        };
        let Some(d) = self
            .merge_dialog()
            .filter(|d| matches!(d.phase, Phase::Verify(_)))
        else {
            return;
        };
        let Phase::Verify(program) = std::mem::replace(&mut d.phase, Phase::Starting) else {
            return;
        };
        let path = program.path.clone();
        let owner = d.field.clone();
        let events = match process::launch(program, repo, d.model.clone(), d.cancel.clone()) {
            Ok(events) => events,
            Err(error) => {
                d.fail(error);
                cx.notify();
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            loop {
                let event = events.recv().await.unwrap_or_else(|_| {
                    Event::Finished(Err("外部任务意外退出，未使用结果".into()))
                });
                let done = matches!(event, Event::Finished(_));
                let accepted = this.update(cx, |s, cx| {
                    let Some(d) = s.merge_dialog().filter(|d| d.field == owner && d.locked())
                    else {
                        return false;
                    };
                    match event {
                        Event::Started(id, folder) => {
                            d.phase = Phase::Running(id, folder);
                            s.settings.choices.programs.merge = Some(path.clone());
                            s.save();
                            trace(s.startup, "merge-tool-started");
                        }
                        Event::Finished(Ok(output)) => {
                            let text = std::str::from_utf8(output.bytes()).expect("verified UTF-8");
                            let preview = Arc::new(Text::new(text.to_owned(), 80));
                            d.phase = Phase::Review(output, preview);
                            trace(s.startup, "merge-tool-preview");
                        }
                        Event::Finished(Err(error)) => {
                            d.fail(error);
                            trace(s.startup, "merge-tool-failed");
                        }
                    }
                    cx.notify();
                    true
                });
                if done || !matches!(accepted, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn abandon_merge_tool(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.merge_dialog().filter(|d| d.locked()) else {
            return;
        };
        d.cancel.cancel();
        d.problem = match &d.phase {
            Phase::Running(pid, folder) => format!(
                "已放弃接收。请关闭外部程序，若无响应可在任务管理器核对 PID {pid} 后结束本次程序。若先退出 RevGrove，请等程序退出后检查并清理临时目录 {}",
                folder.display()
            ),
            _ => "已放弃接收。若程序已经启动，请将其关闭，再检查本机临时目录下的 sg-merge 副本。"
                .into(),
        };
        d.phase = Phase::Abandoned;
        trace(self.startup, "merge-tool-abandoned");
        cx.notify();
    }

    pub(super) fn merge_tool_panel(&self, d: &Dialog, p: Colors, cx: &Context<Self>) -> Div {
        let mut head = bar(p)
            .h(px(43.))
            .gap_2()
            .px_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("外部三方合并"),
            )
            .child(div().flex_1());
        if d.locked() {
            head = head.child(
                btn("merge-tool-abandon", p, false)
                    .child("放弃接收")
                    .tooltip(tip(
                        "停止接收本次结果，保留原冲突。外部程序需要自行关闭。",
                        p,
                    ))
                    .on_click(cx.listener(|s, _, _, cx| s.abandon_merge_tool(cx))),
            );
        } else {
            head = head.child(
                btn("merge-tool-back", p, false)
                    .child("返回冲突   Esc")
                    .on_click(cx.listener(|s, _, w, cx| s.leave_merge_tool(w, cx))),
            );
        }
        let panel = col().flex_1().child(head);
        if let Phase::Review(output, text) = &d.phase {
            let intent = Intent::ResolveExternal(output.clone());
            let encoding = if output.bytes().starts_with(b"\xef\xbb\xbf") {
                "UTF-8 BOM"
            } else {
                "UTF-8"
            };
            let preview = self.conflict_text_view(
                vec![("完整结果 · 只读", p.green, text.clone())],
                None,
                d.shift,
                &d.scroll,
                p,
                cx,
            );
            return panel.child(row().flex_1().min_h_0().child(preview)).child(
                row()
                    .h(px(52.))
                    .px_3()
                    .gap_3()
                    .child(badge(p, encoding))
                    .child(
                        cut()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child("← → 横移 · 包含冲突块之外的修改。下一步核对工作区和索引。"),
                    )
                    .child(
                        primary("merge-tool-review", p)
                            .child("检查并确认")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.review_alternative(intent.clone(), w, cx)
                            })),
                    ),
            );
        }
        let body = col().flex_1().p_5().gap_3();
        let [base, ours, theirs, work] = match &d.sizes {
            Ok(sizes) => *sizes,
            Err(reason) => {
                return panel.child(body.child(div().text_color(rgb(p.red)).child(reason.clone())));
            }
        };
        let mut body = body.child(div().font_weight(FontWeight::SEMIBOLD).child("仅编辑临时副本"))
            .child(div().text_color(rgb(p.dim)).child(format!(
                "共同祖先  {base} B      阶段 2  {ours} B      阶段 3  {theirs} B      初始结果  {work} B"
            )));
        match &d.phase {
            Phase::Configure => {
                let field = crate::probe::instrument(
                    div().id("merge-tool-path"),
                    &"merge-tool-path".into(),
                )
                .flex()
                .min_w_0()
                .flex_1()
                .child(input_field(&d.field, p));
                let mut tools = row().gap_2().child(field).child(
                    btn("merge-tool-browse", p, false)
                        .child(glyph(Glyph::Folder))
                        .child("浏览…")
                        .on_click(cx.listener(|s, _, w, cx| s.browse_merge_tool(w, cx))),
                );
                if self.settings.choices.programs.merge.is_some() {
                    tools = tools.child(
                        btn("merge-tool-clear", p, false)
                            .child("清除设置")
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(d) = s.merge_dialog() {
                                    d.field.update(cx, |f, c| f.set_value("", w, c));
                                    d.problem.clear();
                                    s.settings.choices.programs.merge = None;
                                    s.save();
                                    cx.notify();
                                }
                            })),
                    );
                }
                body = body.child(tools)
                    .child("支持 KDiff3.exe 和 BComp.exe。选择已核对来源的本机程序，启动后会记住路径。")
                    .child(div().text_color(rgb(p.dim)).child("每份副本最多 64 KiB。请保留 UTF-8 编码、BOM 和行尾格式。工具退出后需复核完整结果。"))
                    .child(row().child(primary("merge-tool-check",p).child("检查程序").on_click(cx.listener(|s,_,w,cx|s.check_merge_tool(w,cx)))));
            }
            Phase::Checking => body = body.child("正在核对可执行文件和本机目录…"),
            Phase::Verify(program) => {
                body = body.child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{}   ·   {} B",program.title(), program.size)))
                    .child(div().text_color(rgb(p.accent)).child(program.path.display().to_string()))
                    .child("此程序将以当前用户权限运行。应用只检查文件格式和位置，未验证发布者签名。请先确认安装来源可信。")
                    .child(row().gap_2()
                        .child(btn("merge-tool-change",p,false).child("重新选择").on_click(cx.listener(|s,_,_,cx| {
                            if let Some(d)=s.merge_dialog().filter(|d|matches!(d.phase, Phase::Verify(_))) {
                                d.phase=Phase::Configure;
                                cx.notify();
                            }
                        })))
                        .child(primary("merge-tool-launch",p).child("信任并启动").on_click(cx.listener(|s,_,_,cx|s.launch_merge_tool(cx)))));
            }
            Phase::Starting => body = body.child("正在复核冲突状态并准备临时副本…"),
            Phase::Running(pid, folder) => {
                body = body.child(div().text_color(rgb(p.accent)).child(format!("等待工具退出 · PID {pid}")))
                    .child("请在工具中将完整结果保存到 result.txt，然后关闭工具。不会自动写入工作区。")
                    .child(div().text_color(rgb(p.dim)).child(folder.display().to_string()))
                    .child("若程序无响应，可在任务管理器核对 PID 后结束本次程序，或放弃接收后关闭 RevGrove。");
            }
            Phase::Abandoned => {
                body = body.child("本次结果不会写入仓库。可返回冲突，或直接关闭 RevGrove。")
            }
            Phase::Review(..) => unreachable!(),
        }
        if !d.problem.is_empty() {
            body = body.child(
                div()
                    .text_color(rgb(if matches!(d.phase, Phase::Abandoned) {
                        p.dim
                    } else {
                        p.red
                    }))
                    .child(d.problem.clone()),
            );
        }
        panel.child(body)
    }
}
