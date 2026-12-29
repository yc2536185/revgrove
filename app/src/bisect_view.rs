use super::*;

fn label_for(v: Verdict) -> &'static str {
    match v {
        Verdict::Good => "正常",
        Verdict::Bad => "异常",
        Verdict::Skip => "跳过",
    }
}

fn vote_color(v: Verdict, p: Colors) -> u32 {
    match v {
        Verdict::Good => p.green,
        Verdict::Bad => p.red,
        Verdict::Skip => p.dim,
    }
}

// Each slot always occupies the same rectangle. A pending slot has neither
// a click handler nor the element identity of the next actionable button.
fn trial_button(
    d: &Dialog,
    p: Colors,
    ids: (&'static str, &'static str),
    width: f32,
    enabled: bool,
    selected: bool,
) -> Stateful<Div> {
    let (id, pending) = ids;
    let button = if enabled {
        // A mouse-down from a previous trial cannot turn into a vote or
        // a replay on a different candidate after a background update.
        let keyed = btn((id, d.request.generation as usize), p, selected);
        crate::probe::instrument(keyed, &id.into())
    } else {
        crate::probe::instrument(row().id(pending), &pending.into())
            .flex_shrink_0()
            .gap_2()
            .h(px(27.))
            .px_2()
            .rounded(px(5.))
            .text_color(rgb(p.dim))
            .opacity(0.55)
            .cursor_default()
    };
    button.w(px(width)).justify_center()
}

impl Shell {
    fn bisect_landing(&self, d: &Dialog, p: Colors, cx: &Context<Self>) -> Div {
        let mut body = col().flex_1().min_h_0().gap_3().p_4();
        body=body.child(div().text_color(rgb(p.dim)).child(
            "指定已知正常的祖先与已知异常的后续提交。每轮根据文件树和差异手动判定，无法判断时选择跳过。"));
        for (good, label, field) in [(true, "正常版本", &d.good), (false, "异常版本", &d.bad)]
        {
            body = body.child(
                row()
                    .gap_3()
                    .child(
                        div()
                            .text_color(rgb(if good { p.green } else { p.red }))
                            .child(label),
                    )
                    .child(input_field(field, p))
                    .child(
                        btn(
                            if good {
                                "bisect-pick-good"
                            } else {
                                "bisect-pick-bad"
                            },
                            p,
                            d.choosing == Some(good),
                        )
                        .child("选择提交")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(d) = &mut s.bisection
                                && !d.loading
                            {
                                d.choosing = (d.choosing != Some(good)).then_some(good);
                                d.picker_scroll = UniformListScrollHandle::new();
                                cx.notify();
                            }
                        })),
                    ),
            );
        }
        body = body.child(
            row()
                .gap_2()
                .child(div().flex_1())
                .child(
                    btn("bisect-swap", p, false)
                        .child("交换端点")
                        .on_click(cx.listener(|s, _, w, cx| {
                            if let Some(d) = &s.bisection
                                && !d.loading
                            {
                                let a = d.good.read(cx).content.clone();
                                let b = d.bad.read(cx).content.clone();
                                d.good.update(cx, |input, cx| input.set_value(b, w, cx));
                                d.bad.update(cx, |input, cx| input.set_value(a, w, cx));
                                cx.notify();
                            }
                        })),
                )
                .when(!d.loading, |r| {
                    r.child(
                        primary("bisect-start", p)
                            .child("开始二分")
                            .on_click(cx.listener(|s, _, w, cx| s.bisect_begin(w, cx))),
                    )
                }),
        );
        if let Some(good) = d.choosing {
            let t = &self.tabs[self.active];
            let list = uniform_list(
                "bisect-sources",
                t.history.commits.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let t = &s.tabs[s.active];
                    range
                        .filter_map(|i| {
                            t.history.commits.get(i).map(|c| {
                                let id = c.id.clone();
                                btn(("bisect-source", i), p, false)
                                    .h(px(29.))
                                    .w_full()
                                    .child(badge(p, short(&id).to_owned()))
                                    .child(cut().flex_1().child(c.subject.clone()))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if let Some(d) = &mut s.bisection
                                            && !d.loading
                                        {
                                            let input = if good { &d.good } else { &d.bad };
                                            input.update(cx, |text, cx| {
                                                text.set_value(id.clone(), w, cx)
                                            });
                                            d.choosing = None;
                                            s.focus.focus(w, cx);
                                            cx.notify();
                                        }
                                    }))
                            })
                        })
                        .collect()
                }),
            );
            return body
                .child(
                    div()
                        .text_color(rgb(p.dim))
                        .child("从当前已加载的提交中选择"),
                )
                .child(scroll_list(
                    "bisect-source-scroll",
                    list,
                    &d.picker_scroll,
                    p,
                    cx,
                ));
        }
        let mut saved = col()
            .id("bisect-records")
            .flex_1()
            .overflow_y_scroll()
            .gap_1();
        for (i, record) in self
            .settings
            .bisections
            .iter()
            .filter(|r| r.owner == d.repo.git_dir)
            .enumerate()
        {
            let when = chrono::DateTime::from_timestamp(record.when, 0)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            let log = record.journal.clone();
            let id = if i == 0 {
                "bisect-resume".into()
            } else {
                ElementId::from(("bisect-resume", i))
            };
            saved = saved.child(
                row()
                    .gap_2()
                    .h(px(36.))
                    .flex_shrink_0()
                    .child(badge(
                        p,
                        if record.ended {
                            "已结束"
                        } else {
                            "已收起"
                        },
                    ))
                    .child(cut().flex_1().child(format!(
                        "{}   {} → {}    {} 次判定",
                        when,
                        short(&record.good),
                        short(&record.bad),
                        record.count
                    )))
                    .child(btn(id, p, true).child("重放记录").on_click(cx.listener(
                        move |s, _, w, cx| {
                            s.focus.focus(w, cx);
                            s.bisect_request(Query::Replay(log.clone()), cx);
                        },
                    ))),
            );
        }
        body.child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("本工作树的判定记录"),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(p.dim))
                .child(if self.transient {
                    "本窗口的判定只保存在内存中。关闭后不写入共享会话。"
                } else {
                    "仅在本机保存端点、提交 ID 和判定。相同范围保留最新一次，最多保留 16 个范围。"
                }),
        )
        .child(saved)
    }

    fn bisect_patch(&self, d: &Dialog, p: Colors, cx: &Context<Self>) -> Div {
        let mut panel = col().flex_1().min_w_0().bg(rgb(p.bg)).overflow_hidden();
        let Some(candidate) = &d.candidate else {
            return panel;
        };
        let mut left = col()
            .w(relative(0.31))
            .min_w(px(190.))
            .max_w(px(350.))
            .border_r_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel))
            .child(bar(p).child("变更文件").child(badge(
                p,
                if candidate.truncated {
                    "前 4,096".into()
                } else {
                    candidate.files.len().to_string()
                },
            )));
        if !candidate.files.is_empty() {
            let list = uniform_list(
                "bisect-files",
                candidate.files.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(d) = &s.bisection else {
                        return Vec::new();
                    };
                    let Some(item) = &d.candidate else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            item.files.get(i).map(|file| {
                                let path = file.path.display().to_string();
                                btn(("bisect-file", i), p, d.file == Some(i))
                                    .h(px(29.))
                                    .w_full()
                                    .child(badge(p, file.index.to_string()))
                                    .child(cut().flex_1().child(path.clone()))
                                    .tooltip(tip(path, p))
                                    .on_click(cx.listener(move |s, _, _, cx| s.bisect_file(i, cx)))
                            })
                        })
                        .collect()
                }),
            );
            left = left.child(scroll_list(
                "bisect-files-rail",
                list,
                &d.files_scroll,
                p,
                cx,
            ));
        }
        let title = if candidate.commit.parents.is_empty() {
            "相对空树"
        } else {
            "相对第一父提交"
        };
        panel = panel.child(bar(p).child(title).child(badge(p, "只读")));
        if let Some(doc) = d.patch.as_ref().filter(|doc| !doc.is_empty()) {
            let list = uniform_list(
                "bisect-lines",
                doc.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                    let Some(doc) = s.bisection.as_ref().and_then(|d| d.patch.as_ref()) else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| doc.line(i))
                        .map(|line| {
                            let (bg, fg) = match line.kind {
                                LineKind::Addition => (p.add, p.green),
                                LineKind::Deletion => (p.del, p.red),
                                LineKind::Hunk => (p.badge, p.accent),
                                LineKind::Header => (p.panel, p.dim),
                                _ => (p.bg, p.text),
                            };
                            let mut body = line.text.as_ref();
                            if let Some((i, _)) = body.char_indices().nth(2000) {
                                body = &body[..i];
                            }
                            row()
                                .h(px(22.))
                                .w_full()
                                .gap_1()
                                .bg(rgb(bg))
                                .font_family("Consolas")
                                .text_size(px(12.))
                                .child(
                                    div().w(px(54.)).text_right().text_color(rgb(p.dim)).child(
                                        line.new_lineno
                                            .or(line.old_lineno)
                                            .map(|n| n.to_string())
                                            .unwrap_or_default(),
                                    ),
                                )
                                .child(
                                    div()
                                        .w(px(14.))
                                        .text_color(rgb(fg))
                                        .child(line.kind.prefix()),
                                )
                                .child(
                                    cut()
                                        .flex_1()
                                        .text_color(rgb(fg))
                                        .child(body.replace('\t', "    ")),
                                )
                        })
                        .collect()
                }),
            );
            panel = panel.child(scroll_list(
                "bisect-patch-rail",
                list,
                &d.patch_scroll,
                p,
                cx,
            ));
        } else if !d.loading {
            panel = panel.child(
                div()
                    .p_4()
                    .text_color(rgb(p.dim))
                    .child("此处没有可显示的文本差异。可浏览候选版本的文件。"),
            );
        }
        div().flex().flex_1().min_h_0().child(left).child(panel)
    }

    fn bisect_progress(&self, d: &Dialog, session: &Session, p: Colors, cx: &Context<Self>) -> Div {
        let (title, ink) = match session.outcome() {
            Outcome::Testing { remaining, .. } => (
                format!("本轮候选 · 尚有 {remaining} 个可判定版本"),
                p.accent,
            ),
            Outcome::FirstBad(_) => ("已定位第一个异常提交".to_owned(), p.red),
            Outcome::Inconclusive(ids) => (
                format!(
                    "仍有 {} 个可能的首次异常提交，跳过的版本不足以判定",
                    ids.len()
                ),
                p.red,
            ),
        };
        let mut body = col().flex_1().overflow_hidden();
        let ready = !d.loading;
        let can_undo = ready && !session.decisions().is_empty();
        let history_token = d.request.token.clone();
        let undo_token = d.request.token.clone();
        let replay_token = d.request.token.clone();
        let actions = bar(p)
            .h(px(42.))
            .gap_2()
            .child(
                cut()
                    .flex_1()
                    .text_color(rgb(ink))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                trial_button(
                    d,
                    p,
                    ("bisect-history", "bisect-history-pending"),
                    104.,
                    ready,
                    d.history,
                )
                .child(format!("记录 {}", session.decisions().len()))
                .when(ready, |button| {
                    button.on_click(cx.listener(move |s, _, _, cx| {
                        if !history_token.is_cancelled()
                            && let Some(d) = &mut s.bisection
                            && !d.loading
                        {
                            d.history = !d.history;
                            cx.notify();
                        }
                    }))
                }),
            )
            .child(
                trial_button(
                    d,
                    p,
                    ("bisect-undo", "bisect-undo-pending"),
                    116.,
                    can_undo,
                    false,
                )
                .child(glyph(Glyph::Restore))
                .child("撤销上次")
                .when(can_undo, |button| {
                    button.on_click(cx.listener(move |s, _, _, cx| {
                        if !undo_token.is_cancelled()
                            && let Some(session) =
                                s.bisection.as_ref().and_then(|d| d.session.as_ref())
                            && !session.decisions().is_empty()
                        {
                            s.bisect_request(Query::Undo(session.clone()), cx)
                        }
                    }))
                }),
            )
            .child(
                trial_button(
                    d,
                    p,
                    ("bisect-replay", "bisect-replay-pending"),
                    72.,
                    ready,
                    false,
                )
                .child("重放")
                .when(ready, |button| {
                    button.on_click(cx.listener(move |s, _, _, cx| {
                        if !replay_token.is_cancelled()
                            && let Some(session) =
                                s.bisection.as_ref().and_then(|d| d.session.as_ref())
                        {
                            s.bisect_request(Query::Replay(session.record()), cx)
                        }
                    }))
                }),
            );
        body = body.child(actions);
        if d.history {
            let history = col()
                .id("bisect-verdicts")
                .flex_1()
                .p_4()
                .gap_1()
                .overflow_y_scroll()
                .child(div().child(format!("正常起点    {}", session.good())))
                .child(div().child(format!("异常终点    {}", session.bad())))
                .children(session.decisions().iter().enumerate().map(|(index, item)| {
                    let id = item.commit.clone();
                    row()
                        .gap_2()
                        .h(px(32.))
                        .flex_shrink_0()
                        .child(div().w(px(38.)).child((index + 1).to_string()))
                        .child(
                            div()
                                .text_color(rgb(vote_color(item.verdict, p)))
                                .child(label_for(item.verdict)),
                        )
                        .child(cut().flex_1().font_family("Consolas").child(id.clone()))
                        .child(
                            btn(("bisect-view-vote", index), p, false)
                                .child("浏览文件")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.open_revision(id.clone(), w, cx)
                                })),
                        )
                }));
            return body.child(history);
        }
        if let Outcome::Inconclusive(ids) = session.outcome() {
            body = body.child(
                row()
                    .id("bisect-possibilities")
                    .gap_1()
                    .flex_wrap()
                    .max_h(px(86.))
                    .overflow_y_scroll()
                    .children(ids.iter().enumerate().map(|(i, id)| {
                        let id = id.clone();
                        btn(
                            ("bisect-possible", i),
                            p,
                            d.inspect_id() == Some(id.as_str()),
                        )
                        .child(short(&id).to_owned())
                        .tooltip(tip(id.clone(), p))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.bisect_request(Query::Inspect(id.clone()), cx)
                        }))
                    })),
            );
        }
        if let Some(id) = d.inspect_id() {
            let browse = id.to_owned();
            let jump = browse.clone();
            let message = d
                .candidate
                .as_ref()
                .map(|item| format!("{}   ·   {}", item.commit.subject, item.commit.author))
                .unwrap_or_else(|| "读取候选版本…".into());
            body = body.child(
                bar(p)
                    .h(px(52.))
                    .gap_2()
                    .child(
                        col().flex_1().child(cut().child(message)).child(
                            cut()
                                .font_family("Consolas")
                                .text_color(rgb(p.dim))
                                .text_size(px(12.))
                                .child(id.to_owned()),
                        ),
                    )
                    .child(
                        btn("bisect-tree", p, false)
                            .child(glyph(Glyph::Folder))
                            .child("浏览文件")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.open_revision(browse.clone(), w, cx)
                            })),
                    )
                    .child(
                        btn("bisect-diff", p, false)
                            .child(glyph(Glyph::Changes))
                            .child("完整差异")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.close_bisect(false, w, cx);
                                s.jump(&jump, w, cx);
                            })),
                    ),
            );
        }
        body = body.child(self.bisect_patch(d, p, cx));
        if matches!(session.outcome(), Outcome::Testing { .. }) {
            let mut votes = bar(p)
                .h(px(45.))
                .gap_3()
                .child(cut().flex_1().child("本轮候选的表现"));
            for (ids, verdict, text) in [
                (
                    ("bisect-good", "bisect-good-pending"),
                    Verdict::Good,
                    "正常 · Good",
                ),
                (
                    ("bisect-bad", "bisect-bad-pending"),
                    Verdict::Bad,
                    "异常 · Bad",
                ),
                (
                    ("bisect-skip", "bisect-skip-pending"),
                    Verdict::Skip,
                    "跳过 · Skip",
                ),
            ] {
                let token = d.request.token.clone();
                votes = votes.child(
                    trial_button(d, p, ids, 124., ready, false)
                        .h(px(31.))
                        .px_3()
                        .border_1()
                        .border_color(rgb(vote_color(verdict, p)))
                        .text_color(rgb(vote_color(verdict, p)))
                        .child(text)
                        .when(ready, |button| {
                            button.on_click(cx.listener(move |s, _, _, cx| {
                                if !token.is_cancelled() {
                                    s.bisect_mark(verdict, cx)
                                }
                            }))
                        }),
                );
            }
            body = body.child(votes);
        }
        body
    }

    pub fn bisect_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.bisection.as_ref()?;
        if self.tabs.get(self.active)?.id != d.tab {
            return None;
        }
        let running = d.session.is_some();
        let status = if !d.error.is_empty() {
            d.error.clone()
        } else if d.loading {
            "正在读取本地提交…".into()
        } else if !d.archive_error.is_empty() {
            d.archive_error.clone()
        } else if self.settings.error.is_some() {
            "会话保存不可用，本次判定可能无法跨重启恢复。".into()
        } else if running {
            "收起后可重放记录 · Ctrl+Z 撤销判定 · Esc 收起".into()
        } else {
            "使用临时独立仓库，不切换分支、不改写索引和工作区，不运行测试命令。".into()
        };
        let body = if let Some(session) = &d.session {
            self.bisect_progress(d, session, p, cx)
        } else {
            self.bisect_landing(d, p, cx)
        };
        let panel = col()
            .w(relative(0.92))
            .max_w(px(1100.))
            .h(relative(0.85))
            .max_h(px(720.))
            .bg(rgb(p.bg))
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .overflow_hidden()
            .child(
                bar(p)
                    .h(px(50.))
                    .gap_2()
                    .child(glyph(Glyph::Search).text_color(rgb(p.accent)))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("二分定位"),
                    )
                    .child(badge(p, "不检出"))
                    .child(
                        cut()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child(d.repo.root.display().to_string()),
                    )
                    .when(running, |r| {
                        r.child(
                            btn("bisect-end", p, false)
                                .child("结束二分")
                                .on_click(cx.listener(|s, _, w, cx| s.close_bisect(true, w, cx))),
                        )
                    })
                    .child(
                        btn("bisect-close", p, false)
                            .child(if running { "收起" } else { "关闭" })
                            .on_click(cx.listener(|s, _, w, cx| s.close_bisect(false, w, cx))),
                    ),
            )
            .child(body)
            .child(
                bar(p).child(
                    cut()
                        .flex_1()
                        .text_color(rgb(if d.error.is_empty() { p.dim } else { p.red }))
                        .child(status),
                ),
            );
        Some(overlay(panel))
    }
}
