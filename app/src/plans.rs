//! Read a proposal on a worker, render the immutable Git preview, and commit
//! only that proposal. The preview owns its worktree, branch and file checks.
use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_git::{CancelToken, RefKind};
use revgrove_operations::gitflow::{
    FlowAction as GitFlowAction, FlowPlan as GitFlowPlan, FlowState as GitFlowState,
};
use revgrove_operations::{ResetMode, ResetPlan};
#[path = "branch_report.rs"]
mod branch_report;
#[path = "checkout_ui.rs"]
mod checkout_ui;
pub(crate) use checkout_ui::{CheckoutRefresh, CheckoutReply};
use checkout_ui::{CheckoutRequest, Progress};
#[path = "moved_checkout.rs"]
mod moved_checkout;
#[path = "reset.rs"]
mod reset;
#[path = "worktree_form.rs"]
mod worktree_form;
use revgrove_operations::{
    AmendPlan, BatchAction, BatchPlan, CheckoutAction, CheckoutPlan, Operations,
    ReferenceAction as Reference, ReferencePlan, StashAction, StashCreate, StashCreatePlan,
    StashPlan, StashScope, WorktreeAction as Tree, WorktreePlan, WorktreeSelection,
    WorktreeSource as Source, sequence,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start {
    New,
    Local,
    Track,
    Remote,
    Tag,
    Detached,
}
impl Start {
    fn label(self) -> &'static str {
        match self {
            Self::New => "创建新分支",
            Self::Local => "已有分支",
            Self::Track => "跟踪远程",
            Self::Remote => "远程副本",
            Self::Tag => "本地标签",
            Self::Detached => "分离 HEAD",
        }
    }
    fn id(self) -> &'static str {
        match self {
            Self::New => "source-new",
            Self::Local => "source-local",
            Self::Track => "source-track",
            Self::Remote => "source-remote",
            Self::Tag => "source-tag",
            Self::Detached => "source-detached",
        }
    }
}

#[derive(Clone)]
pub enum Intent {
    Add {
        start: String,
        source: Start,
        branch: String,
    },
    Move(PathBuf),
    Remove(PathBuf),
    Repair,
    Prune(bool),
    Lock(PathBuf),
    Unlock(PathBuf),
    CreateBranch(String),
    Checkout(CheckoutAction),
    CheckoutAdvance(String),
    Rename(String),
    DeleteBranch(String),
    DeleteBranches(Vec<(String, String)>),
    IndexFlag(revgrove_operations::FlagAction),
    CommitGraph(Arc<revgrove_git::ObjectReport>),
    GitFlow(Arc<GitFlowState>, GitFlowAction),
    Description {
        branch: String,
        target: String,
        before: Option<String>,
    },
    Tag(String),
    DeleteTag(String),
    Stash(StashAction),
    CreateStash {
        scope: StashScope,
        keep_index: bool,
    },
    RestoreStash,
    ReviewStashDrop(Arc<StashPlan>),
    Sequence(sequence::Action),
    Batch(BatchAction, Vec<Change>),
    Amend,
    Discard(recovery::Discard),
    MoveUntracked(Vec<Change>),
    Recover(PathBuf),
    Resolve(Arc<sequence::ConflictView>, sequence::Resolution),
    ResolveExternal(Arc<sequence::MergeOutput>),
    ResolveBlocks(
        Arc<sequence::ConflictBlocks>,
        Arc<[sequence::BlockChoice]>,
        Option<Arc<str>>,
    ),
    UndoResolution(PathBuf),
    Reset(String, ResetMode),
}
impl Intent {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Add { .. } => "添加工作树",
            Self::Move(_) => "移动工作树",
            Self::Remove(_) => "移除工作树",
            Self::Repair => "修复工作树",
            Self::Prune(false) => "清理过期登记",
            Self::Prune(true) => "立即清理失效登记",
            Self::Lock(_) => "锁定工作树",
            Self::Unlock(_) => "解锁工作树",
            Self::CreateBranch(_) => "创建本地分支",
            Self::Checkout(CheckoutAction::Local(_)) => "切换本地分支",
            Self::CheckoutAdvance(_) => "切换并快进",
            Self::Checkout(CheckoutAction::Track { switch: true, .. }) => "新建并切换跟踪分支",
            Self::Checkout(CheckoutAction::Track { switch: false, .. }) => "新建跟踪分支",
            Self::Checkout(CheckoutAction::Detach(_)) => "分离检出",
            Self::Rename(_) => "重命名分支",
            Self::DeleteBranch(_) => "删除本地分支",
            Self::DeleteBranches(_) => "批量删除本地分支",
            Self::IndexFlag(revgrove_operations::FlagAction::Assume(_)) => "假定文件未修改",
            Self::IndexFlag(revgrove_operations::FlagAction::Restore(_)) => "还原索引检查",
            Self::CommitGraph(_) => "创建提交图缓存",
            Self::GitFlow(_, GitFlowAction::Configure(_)) => "保存 Git Flow 设置",
            Self::GitFlow(_, GitFlowAction::Start { .. }) => "开始 Git Flow 分支",
            Self::GitFlow(_, GitFlowAction::Finish) => "快进结束 Git Flow 分支",
            Self::Description { .. } => "编辑分支说明",
            Self::Tag(_) => "创建标签",
            Self::DeleteTag(_) => "删除本地标签",
            Self::Stash(StashAction::Drop { .. }) | Self::ReviewStashDrop(_) => "删除储藏",
            Self::CreateStash { .. } => "储藏当前修改",
            Self::Stash(StashAction::Branch { .. }) => "恢复到新分支",
            Self::Stash(StashAction::ApplyThenReview { .. }) => "应用后审阅删除",
            Self::RestoreStash | Self::Stash(StashAction::Restore { .. }) => "恢复到储藏列表",
            Self::Stash(StashAction::Apply {
                restore_index: true,
                ..
            }) => "应用并恢复暂存状态",
            Self::Stash(_) => "应用储藏",
            Self::Sequence(action) => match action {
                sequence::Action::Merge(_) => "合并到当前分支",
                sequence::Action::Rebase(_) => "变基当前分支",
                sequence::Action::CherryPick(_) => "拣选提交",
                sequence::Action::Revert(_) => "还原提交",
                sequence::Action::Continue => "继续操作",
                sequence::Action::Skip => "跳过当前提交",
                sequence::Action::Abort => "中止操作",
            },
            Self::Batch(BatchAction::Stage, _) => "批量暂存",
            Self::Batch(BatchAction::Unstage, _) => "批量取消暂存",
            Self::Amend => "修改最后一次提交",
            Self::Discard(recovery::Discard::Files(_)) => "丢弃未暂存修改",
            Self::Discard(recovery::Discard::Lines(..)) => "丢弃所选行",
            Self::Discard(recovery::Discard::Hunk(..)) => "丢弃差异块",
            Self::MoveUntracked(_) => "移出未跟踪文件到本地恢复点",
            Self::Recover(point) if revgrove_operations::is_untracked_point(point) => {
                "移回未跟踪文件"
            }
            Self::Recover(_) => "恢复工作区内容",
            Self::Resolve(_, sequence::Resolution::Ours) => "采用阶段 2 并暂存",
            Self::Resolve(_, sequence::Resolution::Theirs) => "采用阶段 3 并暂存",
            Self::Resolve(_, sequence::Resolution::MarkResolved) => "标记已解决",
            Self::ResolveBlocks(_, _, Some(_)) => "写入整份编辑结果并暂存",
            Self::ResolveExternal(_) => "写入外部合并结果并暂存",
            Self::Resolve(_, sequence::Resolution::Blocks) | Self::ResolveBlocks(..) => {
                "应用逐块选择并暂存"
            }
            Self::UndoResolution(_) => "撤销冲突解决",
            Self::Reset(..) => "重置当前分支",
        }
    }
    fn destructive(&self) -> bool {
        matches!(
            self,
            Self::Remove(_)
                | Self::DeleteBranch(_)
                | Self::DeleteBranches(_)
                | Self::IndexFlag(revgrove_operations::FlagAction::Assume(_))
                | Self::GitFlow(_, GitFlowAction::Finish)
                | Self::Checkout(CheckoutAction::Detach(_))
                | Self::DeleteTag(_)
                | Self::Stash(StashAction::Drop { .. })
                | Self::ReviewStashDrop(_)
                | Self::CreateStash {
                    scope: StashScope::IncludeUntracked,
                    ..
                }
                | Self::Prune(_)
                | Self::Discard(_)
                | Self::MoveUntracked(_)
                | Self::Recover(_)
                | Self::Resolve(..)
                | Self::ResolveBlocks(..)
                | Self::ResolveExternal(_)
                | Self::UndoResolution(_)
                | Self::Reset(..)
                | Self::Amend
                | Self::Sequence(
                    sequence::Action::Rebase(_) | sequence::Action::Abort | sequence::Action::Skip
                )
        )
    }
    fn description(&self) -> Option<String> {
        match self {
            Self::Add {
                start,
                source: Start::New | Start::Detached,
                ..
            } => Some(format!("起始提交  {start}")),
            Self::Add { source: Start::Track, .. } => Some("使用现有的远程跟踪记录，新分支会设置上游。本次不抓取。".into()),
            Self::Add { source: Start::Tag | Start::Remote, .. } => Some("不设置上游。填写分支名会新建本地分支，留空则以分离 HEAD 检出。".into()),
            Self::Move(path) | Self::Lock(path) => Some(path.display().to_string()),
            Self::Rename(name) => Some(format!("当前分支名  {name}")),
            Self::Description { branch, .. } => Some(format!("本地分支  {branch}。说明由所有工作树共享，可分行，清空后保存会移除本地说明。")),
            Self::Tag(id) | Self::CreateBranch(id) => Some(format!("目标提交  {id}")),
            Self::Checkout(CheckoutAction::Local(name)) if !name.is_empty() => Some(format!("目标分支  {name}")),
            Self::Checkout(CheckoutAction::Track { remote, .. }) => Some(format!(
                "上游  {remote}。使用已有的远程跟踪记录，无需连接远程服务器。"
            )),
            Self::Stash(StashAction::Branch { entry, .. }) => Some(format!(
                "从 {} 的原始提交新建分支，恢复工作区和暂存区。保留原储藏。",
                entry.selector
            )),
            Self::ReviewStashDrop(previous) => Some(format!(
                "已应用 {} 并保留原储藏。关闭即可保留。若要从所有工作树共享的列表中移除它，请单独预览并再次确认。",
                previous.action().entry().selector
            )),
            Self::RestoreStash => Some(
                "输入完整储藏提交 ID、refs/heads/ 或 refs/tags/ 下的完整引用，或本地恢复引用。只恢复列表记录。".into(),
            ),
            Self::CreateStash { scope, keep_index } => Some(
                match scope {
                    StashScope::Tracked if *keep_index => "储藏已跟踪改动，将已暂存的内容留在工作区和暂存区。",
                    StashScope::Tracked => "储藏已暂存和未暂存的已跟踪改动。未跟踪和忽略文件保留。",
                    StashScope::StagedOnly => "只储藏已暂存的改动。同一文件的未暂存改动需先分开处理。",
                    StashScope::IncludeUntracked => "已跟踪改动和列出的未跟踪文件都会从工作区移出。忽略文件保留。",
                }.into()
            ),
            Self::Repair => {
                Some("选择移动后的实际工作目录。修复前会核对当前仓库的管理记录。".to_owned())
            }
            _ => None,
        }
    }
    fn prompts(&self) -> Vec<&'static str> {
        match self {
            Self::Add { source, .. } => {
                let mut f = vec!["目标工作目录（可用绝对路径或相对当前仓库根目录的路径）"];
                match source {
                    Start::Local => f.push("已有本地分支"),
                    Start::Track | Start::Remote => {
                        f.push("远程跟踪分支，如 origin/topic");
                        f.push(if *source == Start::Track {
                            "新本地分支名"
                        } else {
                            "新本地分支名（可选）"
                        });
                    }
                    Start::Tag => {
                        f.push("本地标签名");
                        f.push("新本地分支名（可选）");
                    }
                    Start::New => f.push("新分支名称"),
                    Start::Detached => {}
                }
                f
            }
            Self::Move(_) => vec!["新路径（父目录已存在，新目录尚未创建）"],
            Self::Lock(_) => vec!["锁定原因（可选）"],
            Self::Repair => vec!["工作树实际路径"],
            Self::Rename(_) | Self::CreateBranch(_) => vec!["新分支名称"],
            Self::Description { .. } => vec!["分支说明 · Enter 换行，Ctrl+Enter 预览"],
            Self::Checkout(CheckoutAction::Track { .. }) => vec!["新本地分支名称"],
            Self::Checkout(CheckoutAction::Local(name)) if name.is_empty() => {
                vec!["已有的本地分支名称"]
            }
            Self::Tag(_) => vec!["标签名称", "附注（留空创建轻量标签）"],
            Self::CreateStash { .. } => vec!["储藏说明（可选）"],
            Self::RestoreStash => vec!["完整储藏提交 ID 或完整引用"],
            Self::Stash(StashAction::Branch { .. }) => vec!["新分支名称"],
            _ => vec![],
        }
    }
}
pub enum Plan {
    Tree(WorktreePlan),
    DeleteBranches(
        Box<revgrove_operations::DeleteBranchesPlan>,
        std::sync::OnceLock<revgrove_operations::DeleteBranchesReport>,
    ),
    IndexFlag(Box<revgrove_operations::FlagPlan>),
    CommitGraph(Box<revgrove_git::CommitGraphPlan>),
    GitFlow(Box<GitFlowPlan>),
    Description(Box<revgrove_operations::DescriptionPlan>),
    Reference(ReferencePlan),
    Checkout(Arc<CheckoutPlan>),
    CheckoutAdvance(Box<revgrove_operations::CheckoutAdvance>),
    Stash(StashPlan),
    CreateStash(Box<StashCreatePlan>),
    Sequence(sequence::Preview),
    Resolution(Box<sequence::ResolutionPreview>),
    UndoResolution(Box<sequence::UndoPreview>),
    Batch(BatchPlan),
    Amend(AmendPlan),
    Reset(Box<ResetPlan>),
    Discard(revgrove_operations::DiscardPlan, PathBuf),
    Untracked(Box<revgrove_operations::UntrackedPlan>),
    Recovery(revgrove_operations::RecoveryPlan, PathBuf),
}
fn path(s: &str) -> revgrove_git::Result<PathBuf> {
    let value = PathBuf::from(s.trim().trim_matches('"'));
    if value.is_absolute() {
        Ok(value)
    } else {
        Err(revgrove_git::Error {
            kind: revgrove_git::ErrorKind::InvalidInput,
            code: None,
            message: "请填写包含盘符或共享路径的完整目录".to_owned(),
        })
    }
}
impl Plan {
    fn prepare(
        ops: &Operations<'_>,
        intent: Intent,
        args: [String; 3],
        selection: Option<&WorktreeSelection>,
    ) -> revgrove_git::Result<Self> {
        use Intent::*;
        let [first, second, third] = args;
        let make_tree = |action| ops.worktree_preview(action).map(Plan::Tree);
        let selected_tree = |action| {
            let shown = selection.ok_or_else(|| revgrove_git::Error {
                kind: revgrove_git::ErrorKind::InvalidInput,
                message: "未能确认选中的工作树，请按 F5 刷新。".into(),
                code: None,
            })?;
            ops.worktree_preview_selected(action, shown).map(Plan::Tree)
        };
        let make_ref = |action| ops.reference_preview(action).map(Plan::Reference);
        let recovery_root = || {
            recovery::location().ok_or_else(|| revgrove_git::Error {
                kind: revgrove_git::ErrorKind::InvalidInput,
                message: "本地恢复目录不可用".into(),
                code: None,
            })
        };
        match intent {
            Add { start, source, .. } => {
                let source = match source {
                    Start::New => Source::New {
                        branch: second,
                        start,
                    },
                    Start::Local => Source::Local(second),
                    Start::Track => Source::Track {
                        remote: second,
                        branch: third,
                    },
                    Start::Remote => Source::Remote {
                        remote: second,
                        branch: (!third.is_empty()).then_some(third),
                    },
                    Start::Tag => Source::Tag {
                        name: second,
                        branch: (!third.is_empty()).then_some(third),
                    },
                    Start::Detached => Source::Detached(start),
                };
                make_tree(Tree::Add {
                    path: worktree_form::entered(&first).to_owned(),
                    source,
                })
            }
            Move(from) => selected_tree(Tree::Move {
                from,
                to: path(&first)?,
            }),
            Remove(path) => selected_tree(Tree::Remove { path }),
            Repair => make_tree(Tree::Repair {
                path: path(&first)?,
            }),
            Prune(true) => make_tree(Tree::PruneNow),
            Prune(false) => make_tree(Tree::Prune),
            Lock(path) => selected_tree(Tree::Lock {
                path,
                reason: first,
            }),
            Unlock(path) => selected_tree(Tree::Unlock { path }),
            CheckoutAdvance(name) => ops
                .checkout_advance_preview(&name)
                .map(Box::new)
                .map(Plan::CheckoutAdvance),
            Checkout(mut action) => {
                match &mut action {
                    CheckoutAction::Local(name) if name.is_empty() => *name = first,
                    CheckoutAction::Track { branch, .. } => *branch = first,
                    _ => {}
                }
                ops.checkout_preview(action)
                    .map(Arc::new)
                    .map(Plan::Checkout)
            }
            CreateBranch(target) => make_ref(Reference::CreateBranch {
                name: first,
                target,
            }),
            Rename(from) => make_ref(Reference::RenameBranch { from, to: first }),
            DeleteBranch(name) => make_ref(Reference::DeleteBranch { name }),
            IndexFlag(action) => ops.flag_preview(action).map(Box::new).map(Plan::IndexFlag),
            CommitGraph(expected) => ops
                .commit_graph_preview(&expected)
                .map(Box::new)
                .map(Plan::CommitGraph),
            GitFlow(state, action) => ops
                .gitflow_preview(&state, action)
                .map(Box::new)
                .map(Plan::GitFlow),
            DeleteBranches(targets) => ops
                .delete_branches_preview(&targets)
                .map(|p| Plan::DeleteBranches(Box::new(p), Default::default())),
            Description {
                branch,
                target,
                before,
            } => ops
                .description_preview(&branch, &target, before.as_deref(), &first)
                .map(Box::new)
                .map(Plan::Description),
            Tag(target) => make_ref(Reference::CreateTag {
                name: first,
                target,
                message: (!second.is_empty()).then_some(second),
            }),
            DeleteTag(name) => make_ref(Reference::DeleteTag { name }),
            Stash(StashAction::Branch { entry, .. }) => ops
                .stash_preview(StashAction::Branch { entry, name: first })
                .map(Plan::Stash),
            Stash(action) => ops.stash_preview(action).map(Plan::Stash),
            CreateStash { scope, keep_index } => ops
                .stash_create_preview(StashCreate {
                    message: first,
                    scope,
                    keep_index,
                })
                .map(Box::new)
                .map(Plan::CreateStash),
            RestoreStash => ops.stash_restore_preview(&first).map(Plan::Stash),
            ReviewStashDrop(previous) => ops
                .stash_drop_after_apply_preview(&previous)
                .map(Plan::Stash),
            Sequence(action) => ops.preview_sequence(action).map(Plan::Sequence),
            Resolve(view, choice) => conflict::preview(ops, &view, choice)
                .map(Box::new)
                .map(Plan::Resolution),
            ResolveExternal(output) => ops
                .preview_external_resolution(output)
                .map(Box::new)
                .map(Plan::Resolution),
            ResolveBlocks(model, choices, edit) => match edit {
                Some(text) => ops.preview_edited_result(&model, &choices, text),
                None => ops.preview_block_resolution(&model, &choices),
            }
            .map(Box::new)
            .map(Plan::Resolution),
            UndoResolution(path) => ops
                .preview_undo_resolution(&path)
                .map(Box::new)
                .map(Plan::UndoResolution),
            Batch(action, files) => ops.batch_preview(action, &files).map(Plan::Batch),
            Discard(target) => {
                let root = recovery_root()?;
                Ok(Plan::Discard(target.prepare(ops)?, root))
            }
            MoveUntracked(files) => ops
                .untracked_preview(&files, &recovery_root()?)
                .map(Box::new)
                .map(Plan::Untracked),
            Recover(point) if revgrove_operations::is_untracked_point(&point) => ops
                .restore_untracked_preview(&point, &recovery_root()?)
                .map(Box::new)
                .map(Plan::Untracked),
            Recover(point) => Ok(Plan::Recovery(ops.recovery_preview(&point)?, point)),
            Amend => ops.amend_preview().map(Plan::Amend),
            Reset(target, mode) => ops
                .reset_preview(&target, mode)
                .map(Box::new)
                .map(Plan::Reset),
        }
    }
    fn empty(&self) -> bool {
        matches!(self,Self::Tree(plan) if plan.is_empty())
    }
    fn summary(&self) -> String {
        match self {
            Self::Tree(p) => p.summary().to_owned(),
            Self::Description(p) => p.summary().to_owned(),
            Self::DeleteBranches(p, report) => report
                .get()
                .map_or_else(|| p.summary().to_owned(), |r| r.summary()),
            Self::IndexFlag(p) => p.summary().to_owned(),
            Self::CommitGraph(p) => p.summary().to_owned(),
            Self::GitFlow(p) => p.summary().to_owned(),
            Self::Reference(p) => p.summary().to_owned(),
            Self::Checkout(p) => p.summary().to_owned(),
            Self::CheckoutAdvance(p) => p.summary().to_owned(),
            Self::Stash(p) => p.summary().to_owned(),
            Self::CreateStash(p) => p.summary().to_owned(),
            Self::Sequence(p) => format!(
                "{}\n{}  {}",
                p.summary(),
                p.target().unwrap_or_default(),
                p.subject().unwrap_or_default()
            ),
            Self::Discard(p, dir) => format!(
                "{}\n先备份再丢弃。恢复点在本机以未加密的原始字节保存。\n{}",
                p.summary(),
                dir.display()
            ),
            Self::Recovery(p, _) => p.summary().to_owned(),
            Self::Untracked(p) => p.summary().to_owned(),
            Self::Resolution(p) => format!(
                "{}\n{}\n{}\n可在本次操作完成之前尝试撤销，关闭应用会清除撤销记录。",
                p.path().display(),
                p.summary(),
                conflict::describe(p.resolved_bytes())
            ),
            Self::UndoResolution(p) => format!(
                "{}\n{}\n{}",
                p.path().display(),
                p.summary(),
                conflict::describe(p.restored_bytes())
            ),
            Self::Batch(p) => p.summary().to_owned(),
            Self::Amend(p) => p.summary().to_owned(),
            Self::Reset(p) => p.summary().to_owned(),
        }
    }
    fn affected(&self) -> &[PathBuf] {
        match self {
            Self::Tree(p) => p.affected(),
            Self::GitFlow(p) => p.affected(),
            Self::Checkout(p) => p.affected(),
            Self::CheckoutAdvance(p) => p.affected(),
            Self::Stash(p) => p.affected(),
            Self::CreateStash(p) => p.affected(),
            Self::Sequence(p) => p.files(),
            Self::Batch(p) => p.affected(),
            Self::Reset(p) => p.affected(),
            Self::Discard(p, _) => p.affected(),
            Self::Recovery(p, _) => p.affected(),
            Self::Untracked(p) => p.affected(),
            _ => &[],
        }
    }
    fn execute(
        &self,
        ops: &Operations<'_>,
        message: &str,
        repo: &Repository,
        key: worker::Key,
        tx: &async_channel::Sender<Event>,
    ) -> revgrove_git::Result<String> {
        let remember = |directory: &Path, count| {
            let record = recovery::Record {
                id: directory
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                root: repo.root.clone(),
                when: chrono::Local::now().timestamp(),
                count,
                restored: false,
            };
            let _ = tx.try_send(Event(key, Payload::Recovery(record)));
        };
        match self {
            Self::Tree(p) => ops.worktree_execute(p),
            Self::Description(p) => ops.description_execute(p),
            Self::DeleteBranches(p, report) => {
                let (result, observed) = ops.delete_branches_with_report(p);
                if let Some(observed) = observed {
                    let _ = report.set(observed);
                }
                result
            }
            Self::IndexFlag(p) => ops.flag_execute(p),
            Self::CommitGraph(p) => ops.commit_graph_execute(p),
            Self::GitFlow(p) => ops.gitflow_execute(p),
            Self::Reference(p) => ops.reference_execute(p),
            Self::Checkout(p) => ops.checkout_execute(p),
            Self::CheckoutAdvance(p) => ops.checkout_advance_execute(p),
            Self::Stash(p) => ops.stash_execute(p),
            Self::CreateStash(p) => ops.stash_create_execute(p),
            Self::Sequence(p) => ops.execute_sequence(p),
            Self::Resolution(p) => ops.resolve_checked(p),
            Self::UndoResolution(p) => ops.undo_resolution_checked(p),
            Self::Batch(p) => ops.batch_execute(p),
            Self::Amend(p) => ops.amend_execute(p, message),
            Self::Reset(p) => ops.reset_execute(p, message),
            Self::Discard(p, root) => {
                let point = ops.discard_execute(p, root)?;
                remember(point.directory(), p.affected().len());
                Ok(point.summary().to_owned())
            }
            Self::Untracked(p) => {
                let result = ops.untracked_execute(p)?;
                if !p.restoring() {
                    remember(p.directory(), p.affected().len());
                }
                Ok(result)
            }
            Self::Recovery(p, _) => ops.recovery_execute(p),
        }
    }
}
pub struct Flow {
    intent: Intent,
    selection: Option<Arc<WorktreeSelection>>,
    repo: Repository,
    tab: u64,
    // Cancellation belongs to this dialog. Approval belongs to one specific preview.
    dialog: u64,
    generation: u64,
    token: CancelToken,
    checkout: Option<Arc<Progress>>,
    fields: [Entity<TextInput>; 3],
    preview: Option<Arc<Plan>>,
    pending: bool,
    error: String,
    choices: bool,
    branch_list: UniformListScrollHandle,
    files: UniformListScrollHandle,
}
impl Flow {
    fn watch_branch_field(&self, cx: &mut Context<Shell>) {
        if !matches!(
            self.intent,
            Intent::Add {
                source: Start::Local | Start::Track | Start::Remote | Start::Tag,
                ..
            }
        ) {
            return;
        }
        cx.observe(&self.fields[1], |s, field, cx| {
            if field.read(cx).is_composing() {
                return;
            }
            if let Some(f) = &s.plan
                && f.fields[1] == field
                && f.choices
            {
                f.branch_list.scroll_to_item_strict(0, ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach()
    }
    fn ask(&mut self, cx: &Context<Shell>, jobs: &Jobs, tab: &Tab, startup: Instant) {
        let args: [String; 3] =
            std::array::from_fn(|i| self.fields[i].read(cx).content.trim().to_owned());
        self.preview = None;
        self.pending = true;
        self.error.clear();
        self.choices = false;
        if let Intent::Checkout(CheckoutAction::Local(name)) = &self.intent {
            let branch = if name.is_empty() {
                args[0].clone()
            } else {
                name.clone()
            };
            self.begin_checkout(CheckoutRequest::Preview(branch), tab, startup, jobs);
            return;
        }
        let repo = self.repo.clone();
        let generation = self.generation;
        let intent = self.intent.clone();
        let selection = self.selection.clone();
        jobs.run_as(
            (self.tab, Scope::Load, generation),
            self.token.clone(),
            revgrove_git::journal::Task::Preview,
            move |c| {
                let ops = Operations::new(&repo, c);
                let result = Plan::prepare(&ops, intent, args, selection.as_deref())
                    .map(Arc::new)
                    .map_err(|e| e.to_string());
                Ok(Payload::Plan(generation, result))
            },
        );
    }
    fn active_fields(&self) -> usize {
        if self.preview.is_none() {
            self.intent.prompts().len()
        } else {
            usize::from(matches!(
                self.intent,
                Intent::Amend | Intent::Reset(_, ResetMode::Keep)
            ))
        }
    }
    pub(crate) fn title(&self) -> &'static str {
        self.intent.title()
    }
}
impl Drop for Flow {
    fn drop(&mut self) {
        if let Some(progress) = &self.checkout {
            progress.cancel();
        }
        self.token.cancel();
    }
}

impl Shell {
    pub fn start_plan(&mut self, intent: Intent, w: &mut Window, cx: &mut Context<Self>) {
        self.start_bound_plan(intent, None, None, w, cx);
    }
    pub(crate) fn start_tree_write(
        &mut self,
        intent: Intent,
        selection: Arc<WorktreeSelection>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_bound_plan(intent, Some(selection), None, w, cx);
    }
    fn start_bound_plan(
        &mut self,
        intent: Intent,
        selection: Option<Arc<WorktreeSelection>>,
        direct_oid: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overview || self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if matches!(
            intent,
            Intent::Batch(..) | Intent::Discard(..) | Intent::MoveUntracked(_)
        ) && tab.preview_locked()
        {
            return;
        }
        let Some(repo) = tab.repo.clone() else { return };
        self.actions.page = None;
        self.menu = None;
        self.next += 1;
        let names = intent.prompts();
        let fields = std::array::from_fn(|i| {
            TextInput::with_rows(
                names.get(i).copied().unwrap_or("提交说明"),
                if i == 0 && matches!(intent, Intent::Amend) {
                    6
                } else if i == 0 && matches!(intent, Intent::Description { .. }) {
                    4
                } else {
                    1
                },
                cx,
            )
        });
        if let Intent::Add {
            branch,
            source,
            start,
        } = &intent
            && !branch.is_empty()
        {
            fields[1].update(cx, |f, cx| f.set_value(branch.clone(), w, cx));
            if *source == Start::Track
                && let Some((_, suffix)) = branch.split_once('/')
            {
                fields[2].update(cx, |f, cx| f.set_value(suffix.to_owned(), w, cx));
            }
            if let Some(path) = worktree_form::suggestion(
                &repo.root,
                repo.common_dir != repo.git_dir,
                *source,
                branch,
                start,
            ) {
                fields[0].update(cx, |f, cx| {
                    f.set_value(path.to_string_lossy().into_owned(), w, cx);
                    f.select_all(w, cx);
                });
            }
        }
        if let Intent::Description {
            before: Some(text), ..
        } = &intent
        {
            fields[0].update(cx, |f, cx| f.set_value(text.clone(), w, cx));
        }
        if let Intent::Checkout(CheckoutAction::Track { branch, .. }) = &intent {
            fields[0].update(cx, |f, cx| f.set_value(branch.clone(), w, cx));
        }
        let mut flow = Flow {
            intent,
            selection,
            repo,
            tab: tab.id,
            dialog: self.next,
            generation: self.next,
            token: CancelToken::default(),
            checkout: None,
            fields,
            preview: None,
            pending: false,
            error: String::new(),
            choices: false,
            branch_list: UniformListScrollHandle::new(),
            files: UniformListScrollHandle::new(),
        };
        flow.watch_branch_field(cx);
        flow.watch_destination(cx);
        if names.is_empty() {
            self.focus.focus(w, cx);
            if let (Some(oid), Intent::Checkout(CheckoutAction::Local(name))) =
                (direct_oid, &flow.intent)
            {
                let direct = CheckoutRequest::Direct(name.clone(), oid);
                self.actions.busy = true;
                self.actions.error.clear();
                flow.begin_checkout(direct, tab, self.startup, &self.jobs);
            } else {
                flow.ask(cx, &self.jobs, tab, self.startup)
            }
        } else {
            flow.fields[0].focus_handle(cx).focus(w, cx)
        }
        self.plan = Some(flow);
        cx.notify();
    }
    pub fn start_tree(&mut self, start: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.tabs.get(self.active).and_then(|t| t.repo.as_ref()) else {
            return;
        };
        let start = start.or_else(|| repo.head.clone()).unwrap_or_default();
        self.start_plan(
            Intent::Add {
                start,
                source: Start::New,
                branch: String::new(),
            },
            w,
            cx,
        )
    }
    fn suggest_tree_path(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(flow) = self.plan.as_ref() else {
            return;
        };
        let Intent::Add { source, start, .. } = &flow.intent else {
            return;
        };
        if flow.pending
            || flow.preview.is_some()
            || flow.fields.iter().any(|f| f.read(cx).is_composing())
        {
            return;
        }
        let repo = &flow.repo;
        let name = flow.fields[1].read(cx).content.clone();
        if let Some(path) = worktree_form::suggestion(
            &repo.root,
            repo.common_dir != repo.git_dir,
            *source,
            &name,
            start,
        ) {
            flow.fields[0].update(cx, |f, cx| {
                f.set_value(path.to_string_lossy().into_owned(), w, cx);
                f.select_all(w, cx);
            });
            flow.fields[0].focus_handle(cx).focus(w, cx);
        }
    }
    pub fn accept_plan(
        &mut self,
        id: u64,
        result: Result<Arc<Plan>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self.plan.as_mut().filter(|f| f.generation == id) else {
            return;
        };
        flow.pending = false;
        let result = result.and_then(|plan| {
            moved_checkout::check(&plan, &self.tabs, &self.settings.library)?;
            Ok(plan)
        });
        match result {
            Ok(plan) => {
                if let Plan::Amend(p) = plan.as_ref() {
                    flow.fields[0] = TextInput::prefilled("提交说明", p.original_message(), 6, cx);
                }
                if matches!(plan.as_ref(),Plan::Reset(p) if p.confirmation().is_some()) {
                    flow.fields[0] = reset::approval_field(cx);
                }
                flow.preview = Some(plan);
                trace(self.startup, "plan-ready");
            }
            Err(err) => {
                flow.error = err;
                trace(self.startup, "plan-rejected");
            }
        }
        cx.notify();
    }
    fn preview_plan(&mut self, shown: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(flow) = &mut self.plan else { return };
        if self.actions.busy
            || self.actions.readonly
            || flow.pending
            || flow.generation != shown
            || (flow.preview.is_some() && flow.error.is_empty())
            || flow.fields.iter().any(|f| f.read(cx).is_composing())
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| t.id == flow.tab) else {
            return;
        };
        self.next += 1;
        flow.generation = self.next;
        flow.ask(cx, &self.jobs, tab, self.startup);
        self.focus.focus(w, cx);
        cx.notify();
    }
    fn execute_plan(&mut self, shown: u64, cx: &mut Context<Self>) {
        let Some(flow) = self.plan.as_mut() else {
            return;
        };
        if self.actions.readonly
            || self.actions.busy
            || flow.pending
            || !flow.error.is_empty()
            || flow.generation != shown
        {
            return;
        }
        let Some(plan) = flow.preview.clone().filter(|p| !p.empty()) else {
            return;
        };
        if matches!(plan.as_ref(),Plan::DeleteBranches(_,observed) if observed.get().is_some()) {
            return;
        }
        if !reset::ready(flow, &plan, cx) {
            return;
        }
        if let Err(reason) = moved_checkout::check(&plan, &self.tabs, &self.settings.library) {
            flow.error = reason;
            trace(self.startup, "plan-rejected");
            cx.notify();
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| t.id == flow.tab && t.repo.as_ref() == Some(&flow.repo))
        else {
            flow.error = "活动仓库已变化，请关闭并刷新后重试".into();
            cx.notify();
            return;
        };
        if matches!(
            flow.intent,
            Intent::Batch(..) | Intent::Discard(..) | Intent::MoveUntracked(_)
        ) && tab.preview_locked()
        {
            flow.error = "当前文件预览不可写，请关闭后刷新".into();
            cx.notify();
            return;
        }
        if flow.fields[0].read(cx).is_composing() {
            return;
        }
        let message = flow.fields[0].read(cx).content.to_string();
        if matches!(flow.intent, Intent::Amend) && message.trim().is_empty() {
            flow.error = "请填写提交说明".into();
            cx.notify();
            return;
        }
        self.actions.busy = true;
        flow.error.clear();
        trace(self.startup, "plan-confirmed");
        if let Plan::Checkout(p) = plan.as_ref()
            && let CheckoutAction::Local(name) = p.action()
        {
            flow.begin_checkout(
                CheckoutRequest::Confirmed(name.clone(), p.clone()),
                tab,
                self.startup,
                &self.jobs,
            );
            cx.notify();
            return;
        }
        let repo = flow.repo.clone();
        let key = tab.key(Scope::Load);
        let tx = self.jobs.tx.clone();
        self.jobs.write(key, move || {
            let cancel = CancelToken::new();
            plan.execute(&Operations::new(&repo, &cancel), &message, &repo, key, &tx)
        });
        cx.notify()
    }
    pub fn plan_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(flow) = &self.plan else { return false };
        if let Some(progress) = flow.checkout.clone() {
            if e.keystroke.key == "escape" && !e.is_held {
                self.cancel_checkout(&progress, w, cx);
            }
            return true;
        }
        if self.actions.busy || flow.fields.iter().any(|f| f.read(cx).is_composing()) {
            return true;
        }
        match e.keystroke.key.as_str() {
            "escape" => {
                self.plan = None;
                self.focus.focus(w, cx);
                cx.notify()
            }
            "enter" if !e.is_held && flow.preview.is_none() => {
                self.preview_plan(flow.generation, w, cx)
            }
            "tab" if flow.active_fields() > 0 => {
                let n = flow.active_fields();
                let current = flow
                    .fields
                    .iter()
                    .position(|e| e.focus_handle(cx).is_focused(w))
                    .unwrap_or(n - 1);
                let next = (current
                    + if e.keystroke.modifiers.shift {
                        n - 1
                    } else {
                        1
                    })
                    % n;
                flow.fields[next].focus_handle(cx).focus(w, cx)
            }
            _ => {}
        }
        true
    }
    pub fn resolving_conflict(&self) -> bool {
        self.plan.as_ref().is_some_and(|flow| {
            matches!(
                flow.intent,
                Intent::Resolve(..)
                    | Intent::ResolveBlocks(..)
                    | Intent::ResolveExternal(_)
                    | Intent::UndoResolution(_)
            )
        })
    }
    pub fn finish_plan(&mut self, result: &Result<String, String>) {
        let Some(flow) = &mut self.plan else { return };
        if let Err(err) = result {
            if let Some(Plan::DeleteBranches(_, observed)) = flow.preview.as_deref()
                && observed.get().is_some()
            {
                flow.files = UniformListScrollHandle::new();
                trace(self.startup, "delete-results-ready");
            }
            flow.error = err.clone();
            return;
        }
        if let Some(Plan::Stash(applied)) = flow.preview.as_deref()
            && matches!(applied.action(), StashAction::ApplyThenReview { .. })
        {
            // Keep the original stack bound to the next preview. Only an
            // explicit user action can request or authorize that preview.
            flow.intent = Intent::ReviewStashDrop(Arc::new(applied.clone()));
            flow.preview = None;
            flow.pending = false;
            flow.error.clear();
            trace(self.startup, "stash-review-ready");
            return;
        }
        let Some(flow) = self.plan.take() else { return };
        let restored = match flow.preview.as_deref() {
            Some(Plan::Recovery(_, dir)) => Some(dir.as_path()),
            Some(Plan::Untracked(plan)) if plan.restoring() => Some(plan.directory()),
            _ => None,
        };
        if let Some(dir) = restored {
            for record in &mut self.settings.recovery {
                if record.path().as_deref() == Some(dir) {
                    record.restored = true;
                }
            }
            self.save();
        }
        if let Some(Plan::Tree(plan)) = flow.preview.as_deref() {
            match plan.action() {
                Tree::Move { .. } => self.finish_checkout_move(plan),
                Tree::Remove { path } => {
                    self.settings.library.remove_path(path);
                    self.settings.recent.retain(|p| p != path);
                    if let Some(i) = self.tabs.iter().position(|t| t.path == *path) {
                        self.close(i);
                    }
                }
                Tree::Add { path, .. } if self.settings.choices.open_added => {
                    self.settings.remember(path);
                    self.open(path.clone());
                }
                Tree::Add { path, .. } | Tree::Repair { path } => self.settings.remember(path),
                _ => {}
            }
            self.save();
        }
    }
    fn select_path(&self, w: &mut Window, cx: &Context<Self>) {
        let Some(f) = &self.plan else { return };
        let ticket = f.generation;
        let path = f.repo.root.parent().unwrap_or(&f.repo.root).to_owned();
        let moving = match &f.intent {
            Intent::Move(from) => Some(label(from)),
            _ => None,
        };
        let picker = rfd::AsyncFileDialog::new()
            .set_directory(path)
            .set_title(if moving.is_some() {
                "选择新的父目录"
            } else {
                "选择工作树目录"
            })
            .pick_folder();
        cx.spawn_in(w, async move |this, cx| {
            if let Some(dir) = picker.await {
                let _ = cx.update(|w, cx| {
                    let _ = this.update(cx, |s, cx| {
                        if let Some(current) = s.plan.as_ref().filter(|f| f.generation == ticket) {
                            let path = moving
                                .map_or_else(|| dir.path().to_path_buf(), |n| dir.path().join(n));
                            current.fields[0].update(cx, |e, cx| {
                                e.set_value(path.to_string_lossy().into_owned(), w, cx)
                            });
                            current.fields[0].focus_handle(cx).focus(w, cx);
                        }
                    });
                });
            }
        })
        .detach();
    }
}
#[path = "plan_view.rs"]
mod view;
