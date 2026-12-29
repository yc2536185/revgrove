//! Image comparison controls and readouts. Pixel values always come from the
//! two source buffers, never from a scaled display or the difference map.
use super::*;

impl FileView {
    pub(super) fn rgba_at(&self, (x, y): (u32, u32)) -> Option<[u8; 4]> {
        let (w, h) = self.dimensions?;
        if x >= w || y >= h {
            return None;
        }
        let bytes = self.tile.as_ref()?.image.as_bytes(0)?;
        let [b, g, r, a] = *bytes.as_chunks::<4>().0.get((y * w + x) as usize)?;
        Some([r, g, b, a])
    }
}

#[derive(Clone, Copy)]
enum Action {
    Mode(View),
    Fit,
    Native,
    Zoom(f32),
    Background,
}
impl Action {
    fn apply(self, s: &mut Shell, cx: &mut Context<Shell>) {
        let Some(media) = s.tabs.get_mut(s.active).and_then(|t| t.media.as_mut()) else {
            return;
        };
        media.drag = None;
        media.blending = false;
        media.sample = None;
        match self {
            Self::Mode(mode) if media.supports(mode) => {
                media.switch_mode(mode);
                trace(s.startup, &format!("media-view {mode:?}"));
            }
            Self::Mode(_) => return,
            Self::Fit => {
                media.state.camera = Camera::default();
                trace(s.startup, "media-fit");
            }
            Self::Native => {
                media.state.camera = media.native_camera();
                let (w, h) = media.plane();
                let [x, y] = media.state.camera.pan;
                trace(
                    s.startup,
                    &format!("media-native plane={w}x{h} pan={x},{y}"),
                );
            }
            Self::Zoom(factor) => {
                if let Some(view) = media.viewport() {
                    let center = view.area.map(|v| v * 0.5);
                    view.focus(&mut media.state.camera, center, factor);
                    media.keep_content_visible(view);
                    trace(s.startup, &format!("media-zoom {}", media.zoom_text()));
                }
            }
            Self::Background => {
                media.state.dark = !media.state.dark;
                trace(s.startup, &format!("media-dark {}", media.state.dark));
            }
        }
        cx.notify();
    }

    fn button(
        self,
        id: impl Into<ElementId>,
        label: &'static str,
        selected: bool,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        btn(id, p, selected)
            .px(px(6.))
            .child(label)
            .on_click(cx.listener(move |s, _, _, cx| self.apply(s, cx)))
    }
}

impl ImageDiff {
    fn aggregate(&self) -> bool {
        self.state.mode == View::Difference && mask_size(self.plane()) != self.plane()
    }

    /// Read at most one reduced cell from the two full-resolution buffers.
    /// No temporary image or texture readback is required.
    pub(super) fn sample_detail(&self, pos: Dimensions) -> Option<String> {
        if !self.aggregate() {
            return None;
        }
        let plane = self.plane();
        let [xs, ys] = pixels::footprint(plane, mask_size(plane), pos)?;
        let pair = |point| self.sides().map(|s| s.and_then(|f| f.rgba_at(point)));
        let status = match pair(pos) {
            [Some(a), Some(b)] if a == b => "相同",
            [Some(a), Some(b)] if a[..3] == b[..3] => "仅透明度",
            [Some(_), Some(_)] => "颜色变化",
            [None, Some(_)] => "新增",
            [Some(_), None] => "移除",
            [None, None] => return None,
        };
        let (mut changed, mut total) = (0, 0);
        for y in ys.clone() {
            for x in xs.clone() {
                let [a, b] = pair((x, y));
                if a.is_some() || b.is_some() {
                    total += 1;
                    changed += usize::from(a != b);
                }
            }
        }
        Some(format!(
            "当前点{status} · 本格 X {}–{}  Y {}–{} · {changed}/{total} 像素变化",
            xs.start,
            xs.end - 1,
            ys.start,
            ys.end - 1
        ))
    }

    fn aggregate_bar(&self, p: Colors) -> Stateful<Div> {
        let (detail, id) =
            if let Some(detail) = self.sample.and_then(|point| self.sample_detail(point)) {
                (detail, "media-cell-span")
            } else {
                (
                    "每格汇总多个原图像素，悬停可查看范围和当前点的实际变化".to_owned(),
                    "media-cell-hint",
                )
            };
        crate::probe::instrument(row().id(id), &id.into())
            .px_2()
            .gap_2()
            .h(px(24.))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .child(badge(p, "缩小汇总"))
            .child(cut().flex_1().text_size(px(12.)).child(detail.clone()))
            .tooltip(tip(detail, p))
    }

    fn viewport(&self) -> Option<Viewport> {
        *self.viewport.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn zoom_text(&self) -> String {
        let Some(zoom) = self.state.camera.zoom.or_else(|| {
            self.viewport()?
                .layout(self.state.camera)
                .map(|frame| frame.zoom)
        }) else {
            return "适应".into();
        };
        let percent = zoom * 100.;
        if percent < 1. {
            format!("{percent:.2}%")
        } else if percent < 10. {
            format!("{percent:.1}%")
        } else {
            format!("{percent:.0}%")
        }
    }

    fn camera_bar(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let camera = self.state.camera;
        let fit = camera.zoom.is_none() && camera.pan == [0., 0.];
        let mut controls = bar(p)
            .h(px(31.))
            .gap(px(3.))
            .text_size(px(12.))
            .overflow_hidden()
            .child(
                Action::Fit
                    .button("media-fit", "适应", fit, p, cx)
                    .tooltip(tip("居中并适应当前窗口", p)),
            )
            .child(
                Action::Native
                    .button("media-native", "1:1", camera.zoom == Some(1.), p, cx)
                    .tooltip(tip("原始大小 · 每个图像像素对应一个屏幕像素", p)),
            )
            .child(
                Action::Zoom(0.8)
                    .button("media-out", "−", false, p, cx)
                    .text_size(px(16.))
                    .aria_label("缩小"),
            )
            .child(cut().w(px(53.)).text_center().child(self.zoom_text()))
            .child(
                Action::Zoom(1.25)
                    .button("media-in", "＋", false, p, cx)
                    .text_size(px(14.))
                    .aria_label("放大"),
            )
            .child(
                Action::Background
                    .button(
                        "media-bg",
                        if self.state.dark { "浅底" } else { "深底" },
                        false,
                        p,
                        cx,
                    )
                    .tooltip(tip("切换透明区域的棋盘格明暗", p)),
            )
            .child(div().flex_1());
        if self.state.mode == View::Split {
            controls = controls.child(
                cut()
                    .text_color(rgb(p.dim))
                    .child(format!("左旧 · {:.0}% · 右新", self.state.divider * 100.)),
            );
        } else if self.state.mode == View::Difference
            && let Some(delta) = &self.delta
        {
            let c = delta.counts;
            let modified = c.changed - c.added - c.removed - c.alpha_only;
            let legend = format!(
                "颜色 {modified} · 仅透明度 {} · 新增 {} · 移除 {}",
                c.alpha_only, c.added, c.removed
            );
            let mut keys =
                crate::probe::instrument(row().id("media-legend"), &"media-legend".into())
                    .gap(px(6.))
                    .overflow_hidden()
                    .tooltip(tip(legend, p));
            for (color, title, count) in [
                (pixels::MODIFIED, "色", modified),
                (pixels::ALPHA, "α", c.alpha_only),
                (pixels::ADDED, "+", c.added),
                (pixels::DELETED, "−", c.removed),
            ] {
                let [r, g, b, _] = color;
                let chip = u32::from_be_bytes([0, r, g, b]);
                if count > 0 {
                    keys = keys.child(
                        row()
                            .gap(px(3.))
                            .child(div().size(px(8.)).rounded(px(2.)).bg(rgb(chip)))
                            .child(cut().child(format!("{title}{count}"))),
                    );
                }
            }
            controls = controls.child(keys);
        } else if self.old.as_ref().and_then(|f| f.dimensions)
            != self.new.as_ref().and_then(|f| f.dimensions)
            && self.supports(View::Split)
        {
            controls = controls.child(cut().text_color(rgb(p.dim)).child("异尺寸 · 左上对齐"));
        }
        controls
    }

    fn modes(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let mut modes = bar(p)
            .h(px(32.))
            .gap(px(2.))
            .text_size(px(12.))
            .overflow_hidden();
        for (mode, title) in [
            (View::Both, "并排"),
            (View::Old, "旧版"),
            (View::New, "新版"),
            (View::Overlay, "叠加"),
            (View::Split, "分割"),
            (View::Difference, "像素差异"),
        ] {
            if self.supports(mode) {
                modes = modes.child(Action::Mode(mode).button(
                    title,
                    title,
                    self.state.mode == mode,
                    p,
                    cx,
                ));
            }
        }
        modes = modes.child(div().flex_1());
        if let Some(reason) = self.limit {
            modes = modes.child(
                cut()
                    .text_color(rgb(p.accent))
                    .child(format!("{reason} · 只读前缀")),
            );
        } else if let Some(delta) = &self.delta {
            let c = delta.counts;
            let percent = c.changed as f64 * 100. / c.total as f64;
            let ratio = if percent > 0. && percent < 0.01 {
                "<0.01%".to_owned()
            } else {
                format!("{percent:.2}%")
            };
            let align = if self.old.as_ref().and_then(|f| f.dimensions)
                == self.new.as_ref().and_then(|f| f.dimensions)
            {
                "同尺寸"
            } else {
                "左上对齐 · 只统计两侧实际存在的像素"
            };
            modes = modes.child(
                cut()
                    .text_color(rgb(if c.changed == 0 { p.green } else { p.accent }))
                    .id("media-counts")
                    .child(format!("变化 {ratio} · {} / {}", c.changed, c.total))
                    .tooltip(tip(
                        format!(
                            "{align}\nRGBA 变化 {} / {} 像素 · 仅透明度 {} · 新增 {} · 移除 {}",
                            c.changed, c.total, c.alpha_only, c.added, c.removed
                        ),
                        p,
                    )),
            );
        } else if self.supports(View::Overlay) {
            modes = modes.child(cut().text_color(rgb(p.dim)).child("差异图超过内存预算"));
        }
        modes
    }

    fn readout(&self, p: Colors) -> Div {
        let mut line = row()
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .w_full()
            .h(px(22.))
            .text_size(px(11.))
            .text_color(rgb(p.dim))
            .border_t_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.panel));
        if let Some(pos) = self.sample {
            line = line.child(
                cut()
                    .text_color(rgb(p.text))
                    .child(format!("({}, {})", pos.0, pos.1)),
            );
            for (i, file) in self.sides().into_iter().enumerate() {
                let Some(file) = file else { continue };
                let label = if i == 0 { "旧" } else { "新" };
                let text = if let Some([r, g, b, a]) = file.rgba_at(pos) {
                    format!("{label} RGBA({r}, {g}, {b}, {a})")
                } else {
                    format!("{label} 无像素")
                };
                line = line.child(cut().child(text));
            }
        } else {
            let hint = match self.state.mode {
                View::Split => "拖动分割线查看两侧 · 拖动画面平移 · 滚轮缩放",
                View::Overlay => "拖动滑杆调整叠加比例 · 两端仅显示一侧 · 悬停比较原始 RGBA",
                View::Difference if self.aggregate() => "统计和取色使用原图 · 两侧按左上角对齐",
                View::Difference => "橙色为颜色变化 · 紫色仅透明度变化 · 绿色新增 · 红色移除",
                _ => "滚轮缩放 · 拖动平移 · 双击切换 1:1 · 悬停查看原始 RGBA",
            };
            line = line.child(cut().child(hint));
        }
        line
    }

    pub(crate) fn panel(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let mode = self.state.mode;
        let mut panel = col().flex_1().overflow_hidden().child(self.modes(p, cx));
        let mut labels = row().w_full().flex_shrink_0();
        let mut content = row().w_full().flex_1().min_h_0().overflow_hidden();
        let combined = matches!(mode, View::Overlay | View::Split | View::Difference);
        let mut pixels = false;
        for (i, file) in self.sides().into_iter().enumerate() {
            let Some(file) = file else { continue };
            if (mode == View::Old && i != 0) || (mode == View::New && i != 1) {
                continue;
            }
            labels = labels.child(file.heading(i, p, cx));
            pixels |= file.tile.is_some();
            if !combined {
                if file.tile.is_some() {
                    content = content.child(self.surface(i, p, cx));
                } else {
                    content = content.child(file.metadata(i, p));
                }
            }
        }
        if combined {
            content = content.child(self.surface(2, p, cx));
        }
        if pixels {
            panel = panel.child(self.camera_bar(p, cx));
        }
        if mode == View::Overlay {
            panel = panel.child(self.blend_bar(p, cx));
        }
        panel = panel.child(labels).child(content);
        if self.aggregate() {
            panel = panel.child(self.aggregate_bar(p));
        }
        if pixels {
            panel = panel.child(self.readout(p));
        }
        panel
    }
}
