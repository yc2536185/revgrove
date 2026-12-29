//! Optional, process-local Windows acceptance probes. No test input is accepted
//! by the app. A probe only reports where an element was actually painted.
//! Texture readback and the GPUI profiler are absent from normal releases.
use gpui::{prelude::*, *};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, sync::OnceLock};

static LAYOUT: OnceLock<Option<PathBuf>> = OnceLock::new();
type Regions = BTreeMap<String, [i32; 4]>;
thread_local! {
    static VISIBLE: RefCell<Regions> = const { RefCell::new(BTreeMap::new()) };
    static LAST: RefCell<Regions> = const { RefCell::new(BTreeMap::new()) };
}
fn layout() -> Option<&'static PathBuf> {
    LAYOUT
        .get_or_init(|| std::env::var_os("REVGROVE_UI_LAYOUT").map(PathBuf::from))
        .as_ref()
}

/// Optional, fixed labels for actual painted EOF and deleted empty rows.
/// Only line numbers and columns are exposed, never file contents.
pub(crate) fn diff_boundary(
    cell: Stateful<Div>,
    doc: &revgrove_diff::DiffDocument,
    line: &revgrove_diff::DiffLine<'_>,
    side: revgrove_diff::Side,
) -> Stateful<Div> {
    use revgrove_diff::{LineKind, Side};
    if layout().is_none() {
        return cell;
    }
    let marker = match line.kind {
        LineKind::NoNewline => line
            .index
            .checked_sub(1)
            .and_then(|i| doc.line(i))
            .and_then(|source| match side {
                Side::Unified => source
                    .new_lineno
                    .or(source.old_lineno)
                    .map(|n| ("diff-eof-unified", n)),
                Side::Left => source.old_lineno.map(|n| ("diff-eof-left", n)),
                Side::Right => source.new_lineno.map(|n| ("diff-eof-right", n)),
            }),
        LineKind::Deletion if line.text.is_empty() => match side {
            Side::Unified => line.old_lineno.map(|n| ("diff-empty-delete-unified", n)),
            Side::Left => line.old_lineno.map(|n| ("diff-empty-delete-left", n)),
            Side::Right => None,
        },
        _ => None,
    };
    if let Some((tag, n)) = marker {
        instrument(cell, &(tag, n as usize).into())
    } else {
        cell
    }
}

fn region(key: String, b: Bounds<Pixels>) {
    if b.size.width > px(2.) && b.size.height > px(2.) {
        VISIBLE.with_borrow_mut(|regions| {
            regions.insert(
                key,
                [
                    f32::from(b.center().x).round() as i32,
                    f32::from(b.center().y).round() as i32,
                    f32::from(b.size.width).round() as i32,
                    f32::from(b.size.height).round() as i32,
                ],
            );
        });
    }
}

/// Only real selected dots reach this probe. A clipped lane's chevron
/// and the surrounding graph cell cannot stand in for a visible node.
pub(crate) fn selected_node(index: usize, center: Point<Pixels>, radius: Pixels, window: &Window) {
    if layout().is_some() {
        let bounds = Bounds::new(
            center - point(radius, radius),
            size(radius * 2., radius * 2.),
        );
        region(
            format!("graph-selected-node-{index}"),
            bounds.intersect(&window.content_mask().bounds),
        );
    }
}

/// An ephemeral sequence identifies an async composition, independent of
/// theme, slider value and how quickly the background task completes.
pub(crate) fn overlay_request(dark: bool, size: [u32; 2]) -> Option<[i32; 4]> {
    use std::sync::atomic::{AtomicI32, Ordering};
    static SERIAL: AtomicI32 = AtomicI32::new(1);
    layout()?;
    Some([
        SERIAL.fetch_add(1, Ordering::Relaxed),
        i32::from(dark),
        size[0] as i32,
        size[1] as i32,
    ])
}

pub(crate) fn overlay_state(b: Bounds<Pixels>, ready: bool, info: Option<[i32; 4]>) {
    if layout().is_none() {
        return;
    }
    if let Some(info) = info {
        VISIBLE.with_borrow_mut(|v| {
            v.insert("media-overlay-async".into(), info);
        });
    }
    let name = if ready {
        "media-overlay-ready"
    } else {
        "media-overlay-pending"
    };
    region(name.into(), b);
}

/// The control can have a layout before GPUI has a handler for keyboard
/// input. Report the active handler's visible bounds, never the field text.
pub(crate) fn text_input_ready(bounds: Bounds<Pixels>, window: &Window) {
    if layout().is_some() {
        region(
            "text-input-ready".into(),
            bounds.intersect(&window.content_mask().bounds),
        );
    }
}

/// Wait for the entered line break without recording a single path.
pub(crate) fn register_lines(d: Stateful<Div>, text: &str) -> Stateful<Div> {
    if layout().is_none() {
        return d;
    }
    let lines = text.bytes().filter(|&c| c == b'\n').count() + 1;
    instrument(d, &("register-lines", lines).into())
}

pub fn instrument(d: Stateful<Div>, id: &ElementId) -> Stateful<Div> {
    if layout().is_none() {
        return d;
    }
    let key = id.to_string();
    d.child(
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let b = bounds.intersect(&w.content_mask().bounds);
                region(key, b);
            },
        )
        .absolute()
        .inset_0(),
    )
}

pub fn finish(root: Div) -> Div {
    let Some(file) = layout() else {
        return root;
    };
    root.child(
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                let regions = VISIBLE.with_borrow_mut(std::mem::take);
                LAST.with_borrow_mut(|previous| {
                    if *previous == regions {
                        return;
                    }
                    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
                    if let Ok(bytes) = serde_json::to_vec(&regions)
                        && std::fs::write(&tmp, bytes).is_ok()
                        && std::fs::rename(&tmp, file).is_ok()
                    {
                        *previous = regions;
                    }
                });
            },
        )
        .absolute()
        .inset_0(),
    )
}

#[cfg(feature = "ui-diagnostics")]
pub fn observe<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
    use std::{fs, time::Duration};
    let Some(dir) = std::env::var_os("REVGROVE_DIAGNOSTICS_DIR").map(PathBuf::from) else {
        return;
    };
    if !dir.is_dir() {
        return;
    }
    cx.spawn_in(window, async move |view, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            if view.upgrade().is_none() {
                return;
            }
            let request = dir.join("snapshot.request");
            let Ok(command) = fs::read_to_string(&request) else {
                continue;
            };
            let capture = match command.trim() {
                "image" => true,
                "metrics" => false,
                // A writer may have created the flag without finishing it.
                // Never acknowledge an incomplete image request as metrics.
                _ => continue,
            };
            if capture {
                // render_to_image reads the last scene, not pending changes.
                // GPUI 0.3 dispatches callbacks before drawing. Crossing two
                // ticks lets the first service a pending invalidation without
                // forcing a refresh that would mask a missing notify().
                let (sent, seen) = async_channel::bounded(1);
                if cx
                    .update(|window, _| {
                        window.on_next_frame(move |window, _| {
                            window.on_next_frame(move |_, _| {
                                let _ = sent.try_send(());
                            });
                        });
                    })
                    .is_err()
                    || seen.recv().await.is_err()
                {
                    return;
                }
            }
            let Ok((report, pixels)) = cx.update(|window, _| {
                let snapshot = window.frame_duration_snapshot();
                macro_rules! stats {
                    ($h:expr)=>{{
                        let h=&$h;
                        serde_json::json!({"count":h.len(),
                            "p50_ms":h.value_at_quantile(0.5) as f64/1e6,
                            "p95_ms":h.value_at_quantile(0.95) as f64/1e6,
                            "p99_ms":h.value_at_quantile(0.99) as f64/1e6,
                            "max_ms":h.max() as f64/1e6})
                    }}
                }
                let report = serde_json::json!({
                    "draw":stats!(snapshot.draw_duration_histogram),
                    "dirty_to_present":stats!(snapshot.dirty_to_present_histogram),
                    "present_interval":stats!(snapshot.present_interval_histogram),
                    "scale":window.scale_factor(),
                    "width":f32::from(window.viewport_size().width),
                    "height":f32::from(window.viewport_size().height),
                });
                (report, capture.then(|| window.render_to_image()))
            }) else {
                return;
            };
            let dir = dir.clone();
            let _ = cx
                .background_executor()
                .spawn(async move {
                    let mut report = report;
                    if let Some(pixels) = pixels {
                        let result = pixels.map_err(|e| e.to_string()).and_then(|image| {
                            image.save(dir.join("scene.png")).map_err(|e| e.to_string())
                        });
                        if let Err(e) = result {
                            report["capture_error"] = e.into();
                        }
                    }
                    let _ = fs::write(dir.join("frame.json"), report.to_string());
                    let _ = fs::remove_file(request);
                })
                .await;
        }
    })
    .detach();
}
