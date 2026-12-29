//! Windows integration, plus monitor-independent restore geometry.
use gpui::{App, Bounds, Pixels, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct Placement {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    maximized: bool,
}
impl Placement {
    pub fn capture(bounds: WindowBounds) -> Option<Self> {
        let b = bounds.get_bounds();
        let to_px = |p: Pixels| f32::from(p).round() as i32;
        let (width, height) = (to_px(b.size.width), to_px(b.size.height));
        let (left, top) = (to_px(b.origin.x), to_px(b.origin.y));
        if width < 480 || height < 320 || left == -32000 || top == -32000 {
            return None;
        }
        Some(Self {
            left,
            top,
            width: width as u32,
            height: height as u32,
            maximized: matches!(bounds, WindowBounds::Maximized(_)),
        })
    }
    fn bounds(&self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.left as f32), px(self.top as f32)),
            size(px(self.width as f32), px(self.height as f32)),
        )
    }
}
pub fn restore(saved: Option<Placement>, cx: &App) -> WindowBounds {
    let screens: Vec<_> = cx.displays().iter().map(|d| d.visible_bounds()).collect();
    let primary = cx
        .primary_display()
        .map(|d| d.visible_bounds())
        .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
    place(saved, primary, &screens)
}
fn place(
    saved: Option<Placement>,
    primary: Bounds<Pixels>,
    displays: &[Bounds<Pixels>],
) -> WindowBounds {
    // Work in GPUI logical pixels. A missing display must not strand the titlebar.
    let matching = saved.and_then(|s| {
        let b = s.bounds();
        displays
            .iter()
            .copied()
            .filter_map(|area| {
                let clipped = area.intersect(&b);
                (clipped.size.width >= px(100.) && clipped.size.height >= px(60.)).then_some((
                    area,
                    f32::from(clipped.size.width) * f32::from(clipped.size.height),
                ))
            })
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(area, _)| (area, b))
    });
    let (area, restore) = matching.map_or((primary, None), |(a, b)| (a, Some(b)));
    let max_w = (area.size.width - px(16.)).max(px(480.));
    let max_h = (area.size.height - px(44.)).max(px(350.));
    let initial = restore.map_or_else(
        || {
            size(
                (area.size.width - px(48.)).min(px(1490.)),
                (area.size.height - px(60.)).min(px(940.)),
            )
        },
        |b| b.size,
    );
    let dimensions = size(
        initial.width.max(px(850.)).min(max_w),
        initial.height.max(px(520.)).min(max_h),
    );
    let origin = restore.map_or_else(
        || area.center() - point(dimensions.width, dimensions.height) * 0.5,
        |b| b.origin,
    );
    let origin = point(
        origin
            .x
            .max(area.left())
            .min((area.right() - dimensions.width).max(area.left())),
        origin
            .y
            .max(area.top() + px(31.))
            .min((area.bottom() - dimensions.height).max(area.top())),
    );
    let b = Bounds::new(origin, dimensions);
    if saved.is_some_and(|s| s.maximized) {
        WindowBounds::Maximized(b)
    } else {
        WindowBounds::Windowed(b)
    }
}

/// Query only the enabled flag. The application keeps its own syntax palette
/// and never writes Windows accessibility settings or reads the scheme name.
#[cfg(windows)]
pub fn system_contrast() -> Option<bool> {
    use windows_sys::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
    };
    let mut info = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: info points to a full HIGHCONTRASTW for the synchronous
    // SPI_GETHIGHCONTRAST call. No pointer in the result is dereferenced.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            info.cbSize,
            std::ptr::addr_of_mut!(info).cast(),
            0,
        )
    };
    (ok != 0).then_some(info.dwFlags & HCF_HIGHCONTRASTON != 0)
}
#[cfg(not(windows))]
pub fn system_contrast() -> Option<bool> {
    None
}

#[cfg(windows)]
pub fn sync_chrome(w: &Window, light: bool, bg: u32, fg: u32) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };
    let Ok(handle) = HasWindowHandle::window_handle(w) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let colorref = |rgb: u32| rgb.swap_bytes() >> 8;
    for (attr, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(!light)),
        (DWMWA_CAPTION_COLOR, colorref(bg)),
        (DWMWA_TEXT_COLOR, colorref(fg)),
    ] {
        // SAFETY: the HWND is borrowed from the current GPUI window, each
        // attribute takes a DWORD-sized value and DWM copies it synchronously.
        // Older versions that don't implement caption colors keep their defaults.
        unsafe {
            DwmSetWindowAttribute(
                handle.hwnd.get() as _,
                attr as u32,
                (&value as *const u32).cast(),
                4,
            );
        }
    }
}
#[cfg(not(windows))]
pub fn sync_chrome(_: &Window, _: bool, _: u32, _: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }
    #[cfg(windows)]
    #[test]
    fn reads_current_windows_contrast_without_changing_it() {
        assert!(system_contrast().is_some());
    }
    #[test]
    fn restores_on_secondary_and_recovers_after_unplug() {
        let a = screen(0., 0., 1920., 1040.);
        let b = screen(-1920., -130., 1920., 1080.);
        let prev = screen(-1700., -45., 1200., 710.);
        let pref = Placement::capture(WindowBounds::Maximized(prev));
        assert!(matches!(place(pref,a,&[a,b]),WindowBounds::Maximized(p) if p==prev));
        let safe = place(pref, a, &[a]).get_bounds();
        assert_eq!(safe.intersect(&a), safe);
        assert!(safe.origin.y >= px(31.));
    }
    #[test]
    fn rejects_minimized_and_clips_oversized_settings() {
        assert!(
            Placement::capture(WindowBounds::Windowed(screen(-32000., -32000., 10., 10.)))
                .is_none()
        );
        let a = screen(0., 0., 960., 600.);
        let old = Placement::capture(WindowBounds::Windowed(screen(-20., -190., 3600., 2000.)));
        let safe = place(old, a, &[a]).get_bounds();
        assert_eq!(safe.intersect(&a), safe);
        assert!(safe.origin.y >= px(31.));
    }
}
