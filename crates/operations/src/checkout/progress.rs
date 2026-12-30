//! Opt-in measurements for one synchronous checkout request. Do not record
//! repository names, paths, object IDs, credentials or command lines.
use super::Operations;
use revgrove_git::{ErrorKind, Result, launched_commands};
use std::{sync::Mutex, time::Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutStage {
    Waiting,
    Identity,
    References,
    Scope,
    Index,
    Attributes,
    Status,
    Paths,
    Hashing,
    Conversion,
    Recheck,
    Switching,
    Verify,
    Finished,
}

impl CheckoutStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "正在等待其他仓库操作完成",
            Self::Identity => "正在核对工作树与当前提交",
            Self::References => "正在核对目标分支和工作树占用",
            Self::Scope => "正在核对检出范围和索引",
            Self::Index => "正在核对暂存区和索引标识",
            Self::Attributes => "正在核对文件属性和转换规则",
            Self::Status => "正在检查本地修改",
            Self::Paths => "正在核对文件与父目录",
            Self::Hashing => "正在核对文件内容",
            Self::Conversion => "正在核对换行转换后的内容",
            Self::Recheck => "正在复核工作树、引用和文件",
            Self::Switching => "Git 正在执行检出",
            Self::Verify => "正在核对检出结果和工作区文件",
            Self::Finished => "检出检查已结束",
        }
    }
}

const STAGES: [&str; CheckoutStage::Finished as usize] = [
    "waiting",
    "identity",
    "references",
    "scope",
    "index",
    "attributes",
    "status",
    "paths",
    "hashing",
    "conversion",
    "recheck",
    "switching",
    "verify",
];

#[derive(Clone, Copy, Debug, Default)]
pub struct CheckoutCounts {
    pub commands: u64,
    pub affected: usize,
    pub index_entries: usize,
    pub directory_checks: usize,
    pub file_checks: usize,
    pub hashed_files: usize,
    /// Bytes in files submitted to Git for hashing, from captured metadata.
    pub hashed_bytes: u64,
    pub converted_files: usize,
    pub conversion_batches: usize,
    /// Additional worktree bytes read by the application for comparison.
    pub compared_bytes: u64,
    /// Paths verified on disk after Git, including expected removals.
    pub verified_paths: usize,
    pub verified_removals: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct CheckoutProgress {
    pub stage: CheckoutStage,
    pub done: usize,
    /// Zero when Git cannot report a meaningful total.
    pub total: usize,
    pub elapsed_ms: u64,
    pub counts: CheckoutCounts,
    mode: &'static str,
    outcome: &'static str,
    stages_us: [u64; STAGES.len()],
    elapsed_us: u64,
}

impl CheckoutProgress {
    /// Single JSON object for the optional application timing log.
    pub fn diagnostics(&self) -> String {
        let stages = STAGES
            .iter()
            .zip(self.stages_us)
            .map(|(label, time)| format!(r#""{label}":{time}"#))
            .collect::<Vec<_>>()
            .join(",");
        let c = self.counts;
        format!(
            concat!(
                r#"{{"mode":"{}","outcome":"{}","elapsed_us":{},"stages_us":{{{}}},"#,
                r#""commands":{},"affected":{},"index_entries":{},"directory_checks":{},"#,
                r#""file_checks":{},"hashed_files":{},"hashed_bytes":{},"#,
                r#""converted_files":{},"conversion_batches":{},"compared_bytes":{},"#,
                r#""verified_paths":{},"verified_removals":{}}}"#,
            ),
            self.mode,
            self.outcome,
            self.elapsed_us,
            stages,
            c.commands,
            c.affected,
            c.index_entries,
            c.directory_checks,
            c.file_checks,
            c.hashed_files,
            c.hashed_bytes,
            c.converted_files,
            c.conversion_batches,
            c.compared_bytes,
            c.verified_paths,
            c.verified_removals,
        )
    }
}

type Listener<'a> = &'a (dyn Fn(CheckoutProgress) + Sync);

pub(crate) enum Reporter<'a> {
    Off,
    Listen(Listener<'a>),
    Running(&'a Tracker<'a>),
}

pub(crate) struct Tracker<'a> {
    listener: Listener<'a>,
    start: Instant,
    launches: u64,
    state: Mutex<CheckoutProgress>,
}

impl Tracker<'_> {
    fn emit(&self, stage: CheckoutStage, done: usize, total: usize, outcome: &'static str) {
        let mut state = self.state.lock().unwrap();
        let elapsed = self.start.elapsed().as_micros() as u64;
        if state.stage == stage && total > 0 && done < total && elapsed - state.elapsed_us < 50_000
        {
            return;
        }
        let previous = state.stage as usize;
        state.stages_us[previous] += elapsed - state.elapsed_us;
        state.elapsed_us = elapsed;
        state.elapsed_ms = elapsed / 1000;
        state.counts.commands = launched_commands().wrapping_sub(self.launches);
        state.stage = stage;
        state.done = done;
        state.total = total;
        state.outcome = outcome;
        let progress = *state;
        drop(state);
        (self.listener)(progress);
    }
}

impl<'a> Operations<'a> {
    /// Called synchronously, including once just before the final cancellation
    /// check and again after releasing the repository lock.
    pub fn with_checkout_progress(mut self, listener: Listener<'a>) -> Self {
        self.checkout = Reporter::Listen(listener);
        self
    }

    pub(super) fn measured_checkout<T>(
        &self,
        mode: &'static str,
        action: impl FnOnce(&Operations<'_>) -> Result<T>,
    ) -> Result<T> {
        let Reporter::Listen(listener) = self.checkout else {
            return self.guarded_inner(true, || action(self));
        };
        let tracker = Tracker {
            listener,
            start: Instant::now(),
            launches: launched_commands(),
            state: Mutex::new(CheckoutProgress {
                stage: CheckoutStage::Waiting,
                done: 0,
                total: 0,
                elapsed_ms: 0,
                elapsed_us: 0,
                mode,
                outcome: "pending",
                stages_us: [0; STAGES.len()],
                counts: Default::default(),
            }),
        };
        let ops = Operations {
            repo: self.repo,
            cancel: self.cancel,
            checkout: Reporter::Running(&tracker),
        };
        ops.checkout_stage(CheckoutStage::Waiting);
        let result = ops.guarded_inner(true, || action(&ops));
        let outcome = match &result {
            Err(e) if e.kind == ErrorKind::Cancelled => "cancelled",
            Err(_) => "error",
            Ok(_) if mode == "auto" => "created",
            Ok(_) if tracker.state.lock().unwrap().stage == CheckoutStage::Verify => "switched",
            Ok(_) => "preview",
        };
        tracker.emit(CheckoutStage::Finished, 0, 0, outcome);
        result
    }

    pub(crate) fn checkout_stage(&self, stage: CheckoutStage) {
        self.checkout_progress(stage, 0, 0)
    }

    pub(crate) fn checkout_progress(&self, stage: CheckoutStage, done: usize, total: usize) {
        if let Reporter::Running(tracker) = self.checkout {
            tracker.emit(stage, done, total, "pending");
        }
    }

    pub(crate) fn checkout_count(&self, update: impl FnOnce(&mut CheckoutCounts)) {
        if let Reporter::Running(tracker) = self.checkout {
            update(&mut tracker.state.lock().unwrap().counts);
        }
    }
}
