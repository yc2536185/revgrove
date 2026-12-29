//! Explorer is a native shell operation with an observable failure. Only its
//! boundary converts Git's spelling. A file never goes to an application verb.
use crate::{Shell, checkout_guard::CheckoutGuard, programs::recorder_only, trace};
use gpui::Context;
use std::path::PathBuf;

#[cfg(windows)]
mod windows;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Folder,
    File,
}

#[derive(Debug)]
struct Failure {
    stage: &'static str,
    message: &'static str,
    code: Option<u32>,
}

impl Failure {
    fn new(stage: &'static str, message: &'static str) -> Self {
        Self {
            stage,
            message,
            code: None,
        }
    }

    fn io(stage: &'static str, message: &'static str, error: std::io::Error) -> Self {
        Self {
            stage,
            message,
            code: error.raw_os_error().map(|v| v as u32),
        }
    }
}

// The actual window belongs to Explorer once navigation starts. A delayed
// failure must not replace a notice on a new tab, visit or workspace.
#[cfg(windows)]
#[derive(PartialEq, Eq)]
struct Recipient {
    request: u64,
    workspace: usize,
    name: String,
    overview: bool,
    tab: Option<(crate::worker::Key, u64)>,
}

#[cfg(windows)]
impl Recipient {
    fn read(shell: &Shell) -> Self {
        let book = &shell.settings.library;
        Self {
            request: shell.explorer_request,
            workspace: book.current,
            name: book.active().name.clone(),
            overview: shell.overview,
            tab: shell
                .tabs
                .get(shell.active)
                .map(|t| (t.key(crate::worker::Scope::Load), t.visited)),
        }
    }
}

impl Shell {
    pub(crate) fn open_explorer_folder(
        &mut self,
        path: PathBuf,
        protection: impl Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.request_explorer(Kind::Folder, path, None, protection, cx);
    }

    pub(crate) fn select_explorer_file(
        &mut self,
        path: PathBuf,
        protection: impl Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.request_explorer(Kind::File, path, None, protection, cx);
    }

    pub(crate) fn open_checkout_folder(
        &mut self,
        path: PathBuf,
        checkout: Box<CheckoutGuard>,
        cx: &mut Context<Self>,
    ) {
        self.request_explorer(Kind::Folder, path, Some(checkout), (), cx);
    }

    fn report_explorer(&mut self, result: Result<Kind, Failure>, cx: &mut Context<Self>) {
        match result {
            Ok(Kind::Folder) => trace(self.startup, "explorer-folder-accepted"),
            Ok(Kind::File) => trace(self.startup, "explorer-file-accepted"),
            Err(error) => {
                let code = error
                    .code
                    .map(|n| format!(" 0x{n:08X}"))
                    .unwrap_or_default();
                trace(
                    self.startup,
                    &format!("explorer-failed {}{code}", error.stage),
                );
                self.notice = format!("资源管理器 · {}{code}", error.message);
                cx.notify();
            }
        }
    }

    fn request_explorer(
        &mut self,
        kind: Kind,
        path: PathBuf,
        checkout: Option<Box<CheckoutGuard>>,
        protection: impl Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if recorder_only() {
            self.report_explorer(
                Err(Failure::new("blocked", "当前测试禁止调用资源管理器")),
                cx,
            );
            return;
        }
        #[cfg(not(windows))]
        {
            let _keep = (protection, checkout);
            cx.reveal_path(&path);
            self.report_explorer(Ok(kind), cx);
        }
        #[cfg(windows)]
        {
            self.explorer_request = self.explorer_request.wrapping_add(1);
            let recipient = Recipient::read(self);
            let windows_explorer = self.settings.choices.windows_explorer;
            let startup = self.startup;
            // A dedicated STA avoids changing GPUI's apartment and keeps slow
            // shell extensions or network paths off the event thread.
            let (sender, receiver) = async_channel::bounded(1);
            let started = std::thread::Builder::new()
                .name("explorer".into())
                .spawn(move || {
                    let result = windows::show(&path, kind, checkout.as_deref(), windows_explorer);
                    // Registration / target handles are owned through shell delivery.
                    drop(protection);
                    let _ = sender.try_send(result.map(|receipt| {
                        trace(startup, receipt);
                        kind
                    }));
                });
            if let Err(e) = started {
                self.report_explorer(Err(Failure::io("thread", "无法启动目录定位任务", e)), cx);
                return;
            }
            cx.spawn(async move |this, cx| {
                let outcome = receiver
                    .recv()
                    .await
                    .unwrap_or_else(|_| Err(Failure::new("worker", "目录定位任务已中断")));
                let _ = this.update(cx, |s, cx| {
                    if outcome.is_err() && Recipient::read(s) != recipient {
                        trace(s.startup, "explorer-callback-stale");
                        return;
                    }
                    s.report_explorer(outcome, cx);
                });
            })
            .detach();
        }
    }
}
