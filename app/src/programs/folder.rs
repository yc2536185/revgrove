//! A project editor receives exactly one absolute checkout path. The
//! selected program is a local user preference, never a repository setting.
use super::*;
use gpui::Context;
use std::sync::Arc;

pub(super) fn accepts(name: &str) -> bool {
    matches!(
        name,
        "code.exe"
            | "code - insiders.exe"
            | "vscodium.exe"
            | "cursor.exe"
            | "sublime_text.exe"
            | "zed.exe"
    )
}

impl Programs {
    // Invalid explicit choices must not silently fall back to another app.
    fn directory_editor(&self) -> Option<&Path> {
        self.folder_editor.as_deref().or_else(|| {
            self.editor
                .as_deref()
                .filter(|path| program_name(path).is_ok_and(|name| accepts(&name)))
        })
    }
}

type FolderVisit = (crate::worker::Key, u64, u64);

fn visit(t: &crate::Tab, generation: u64) -> FolderVisit {
    (t.key(Scope::Load), t.visited, generation)
}

// The same warm tab can be revisited without a fresh repository load.
// Each background request has its own token, independent of the tab loader.
#[derive(Default)]
pub(crate) struct FolderRequests {
    pending: Option<(FolderVisit, Arc<CancelToken>)>,
}

impl FolderRequests {
    pub(crate) fn waiting_for(&self, tab: &crate::Tab, generation: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(who, _)| *who == visit(tab, generation))
    }

    fn begin(&mut self, owner: FolderVisit) -> Option<Arc<CancelToken>> {
        if let Some((prior, token)) = &self.pending {
            if *prior == owner {
                return None;
            }
            token.cancel();
        }
        let fresh = Arc::new(CancelToken::new());
        self.pending = Some((owner, fresh.clone()));
        Some(fresh)
    }

    fn finish(&mut self, token: &Arc<CancelToken>) -> Option<FolderVisit> {
        let (owner, current) = self.pending.as_ref()?;
        if !Arc::ptr_eq(current, token) {
            return None;
        }
        let owner = *owner;
        self.pending = None;
        Some(owner)
    }
}

impl Drop for FolderRequests {
    fn drop(&mut self) {
        if let Some((_, token)) = self.pending.take() {
            token.cancel()
        }
    }
}

struct FolderLaunch {
    command: Command,
    program: FileIdentity,
    checkout: crate::checkout_guard::CheckoutGuard,
}

impl FolderLaunch {
    fn prepare(repo: &Repository, exe: &Path, cancel: &CancelToken) -> Result<Self, String> {
        if repo.bare || repo.checkout_stamp().is_none() {
            return Err("请在已核实身份的工作树中打开目录".into());
        }
        validate(exe, Kind::Folder)?;
        let program = FileIdentity::read(exe).map_err(|_| "无法核对目录编辑器的身份")?;
        let checkout = crate::checkout_guard::CheckoutGuard::capture(repo)?;
        let current = repo
            .git()
            .open(&repo.root, cancel)
            .map_err(|e| e.to_string())?;
        if cancel.is_cancelled() || !repo.same_checkout(&current) {
            return Err("工作树已更换或重新加载，请先刷新原标签".into());
        }
        let mut command = Command::new(exe);
        command
            .arg(&repo.root)
            .current_dir(exe.parent().ok_or("编辑器路径无效")?)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A GUI editor may use a console bootstrapper.
            command.creation_flags(0x0800_0000);
        }
        Ok(Self {
            command,
            program,
            checkout,
        })
    }

    fn check(&self) -> Result<(), String> {
        if FileIdentity::read(Path::new(self.command.get_program())).ok() != Some(self.program) {
            return Err("编辑器已更换，请核对后再试".into());
        }
        self.checkout.check()
    }

    fn launch(mut self) -> Result<(), String> {
        self.check()?;
        self.command
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("无法打开工作树目录 · {e}"))
    }
}

impl Shell {
    pub(crate) fn open_folder_editor(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy || self.overview || !self.can_open() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.demo) else {
            return;
        };
        let Some(repo) = tab.repo.clone().filter(|r| !r.bare) else {
            return;
        };
        let Some(exe) = self
            .settings
            .choices
            .programs
            .directory_editor()
            .map(Path::to_owned)
        else {
            self.configure_folder_editor(w, cx);
            trace(self.startup, "folder-editor-setup");
            cx.notify();
            return;
        };
        let owner = visit(tab, self.tool_generation());
        let Some(ticket) = self.nav.folder_requests.begin(owner) else {
            return;
        };
        let cancel = ticket.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let worker_exe = exe.clone();
            let result = cx
                .background_executor()
                .spawn(async move { FolderLaunch::prepare(&repo, &worker_exe, &cancel) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(owner) = s.nav.folder_requests.finish(&ticket) else {
                    return;
                };
                cx.notify();
                if s.actions.readonly
                    || s.actions.busy
                    || s.overview
                    || !s.can_open()
                    || s.tabs
                        .get(s.active)
                        .is_none_or(|t| visit(t, s.tool_generation()) != owner || t.repo.is_none())
                    || s.settings.choices.programs.directory_editor() != Some(exe.as_path())
                {
                    trace(s.startup, "folder-editor-stale");
                    return;
                }
                match result.and_then(FolderLaunch::launch) {
                    Ok(()) => {
                        trace(s.startup, "folder-editor-started");
                        s.notice = "已请求编辑器打开当前工作树目录".into();
                    }
                    Err(error) => {
                        trace(s.startup, "folder-editor-rejected");
                        s.notice = error;
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_location::companion_tests::{Sample, init};

    #[test]
    fn stale_launch_cannot_run_or_clear_a_more_recent_visit() {
        let mut requests = FolderRequests::default();
        let a = ((7, Scope::Load, 4), 101, 2);
        let b = ((8, Scope::Load, 1), 102, 3);
        let back = (a.0, 103, 4);
        let old = requests.begin(a).unwrap();
        assert!(requests.begin(a).is_none());
        let fresh = requests.begin(b).unwrap();
        assert!(old.is_cancelled());
        let again = requests.begin(back).unwrap();
        assert!(fresh.is_cancelled());
        assert_eq!(requests.finish(&old), None);
        assert_eq!(requests.finish(&fresh), None);
        assert_eq!(requests.finish(&again), Some(back));
        let first = requests.begin(a).unwrap();
        let after_overview = (a.0, a.1, a.2 + 2);
        assert_ne!(requests.finish(&first), Some(after_overview));
        let last = requests.begin(a).unwrap();
        assert!(requests.finish(&first).is_none());
        drop(requests);
        assert!(last.is_cancelled());
    }

    #[test]
    fn legacy_file_editor_is_used_only_if_it_understands_directories() {
        let temp = Scratch::new().unwrap();
        let code = temp.path.join("Code - Insiders.exe");
        let notepad = temp.path.join("notepad.exe");
        let old = serde_json::json!({"editor": code});
        let mut tools: Programs = serde_json::from_value(old).unwrap();
        assert_eq!(tools.directory_editor(), Some(code.as_path()));
        tools.editor = Some(notepad.clone());
        assert_eq!(tools.directory_editor(), None);
        tools.folder_editor = Some(temp.path.join("Zed.exe"));
        let saved = serde_json::to_vec(&tools).unwrap();
        let read: Programs = serde_json::from_slice(&saved).unwrap();
        assert_eq!(read.directory_editor(), tools.folder_editor.as_deref());
        assert_eq!(read.editor, Some(notepad.clone()));
        // A stale or incompatible choice cannot launch a different program.
        tools.editor = Some(code);
        tools.folder_editor = Some(notepad.clone());
        assert_eq!(tools.directory_editor(), Some(notepad.as_path()));
        assert!(!accepts("notepad.exe"));
        assert!(!accepts("cmd.exe"));
        assert!(!accepts("git.exe"));
        assert!(!accepts("code.cmd"));
        assert!(!accepts("gvim.exe"));
    }

    #[test]
    fn directory_is_one_argument_even_with_windows_shell_characters() {
        let temp = Sample::new();
        let exe = temp.0.join("Code.exe");
        fs::write(&exe, b"not executed").unwrap();
        let root = temp.0.join("源码 & (评审) [2]; %TEMP%");
        let repo = init(&root);
        let plan = FolderLaunch::prepare(&repo, &exe, &CancelToken::new()).unwrap();
        assert!(plan.check().is_ok());
        assert_eq!(plan.command.get_program(), exe.as_os_str());
        assert_eq!(plan.command.get_current_dir(), Some(temp.0.as_path()));
        assert_eq!(
            plan.command.get_args().collect::<Vec<_>>(),
            [repo.root.as_os_str()]
        );
        let other = temp.0.join("prior");
        fs::rename(&root, &other).unwrap();
        let _ = init(&root);
        assert!(plan.check().is_err());
        assert!(FolderLaunch::prepare(&repo, &exe, &CancelToken::new()).is_err());
    }

    #[test]
    fn a_rewritten_git_pointer_or_replaced_program_revokes_the_pending_open() {
        let temp = Sample::new();
        let exe = temp.0.join("VSCodium.exe");
        fs::write(&exe, b"not executed").unwrap();
        let root = temp.0.join("work");
        let _ = init(&root);
        let pointer = root.join(".git");
        fs::rename(&pointer, temp.0.join("metadata")).unwrap();
        let value = b"gitdir: ../metadata\n";
        fs::write(&pointer, value).unwrap();
        let token = CancelToken::new();
        let repo = revgrove_git::Git::default().open(&root, &token).unwrap();
        let plan = FolderLaunch::prepare(&repo, &exe, &token).unwrap();
        assert!(plan.check().is_ok());
        // A different spelling of the very same target is still a new pointer.
        let before = FileIdentity::read(&pointer).unwrap();
        fs::write(&pointer, b"gitdir: .././metadata\n").unwrap();
        assert_eq!(before, FileIdentity::read(&pointer).unwrap());
        assert!(plan.check().is_err());
        fs::write(&pointer, value).unwrap();
        assert!(plan.check().is_ok());
        for file in [&pointer, &exe] {
            let prior = temp.0.join("prior");
            fs::rename(file, &prior).unwrap();
            fs::copy(&prior, file).unwrap();
            assert!(plan.check().is_err());
            fs::remove_file(file).unwrap();
            fs::rename(&prior, file).unwrap();
            assert!(plan.check().is_ok());
        }
    }
}
