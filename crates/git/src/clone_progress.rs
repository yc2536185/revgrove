//! Git reports transport progress on stderr. Keep that stream out of generic
//! command diagnostics, including successful remote messages.
use super::{CancelToken, Error, ErrorKind, Process, Result};
use crate::{CloneProgress, CloneStage, SyncProgress, SyncStage};
use std::{
    io::Read,
    process::{Command, Stdio},
};

fn parse(line: &[u8]) -> Option<CloneProgress> {
    let text = std::str::from_utf8(line).ok()?.trim();
    let text = text.strip_prefix("remote: ").unwrap_or(text);
    let (label, detail) = text.split_once(':')?;
    let stage = match label {
        "Enumerating objects" => CloneStage::Enumerating,
        "Counting objects" => CloneStage::Counting,
        "Compressing objects" => CloneStage::Compressing,
        "Receiving objects" => CloneStage::Receiving,
        "Resolving deltas" => CloneStage::Resolving,
        "Updating files" | "Checking out files" | "Filtering content" => CloneStage::Checkout,
        _ => return None,
    };
    let percent = detail
        .trim()
        .split_once('%')
        .and_then(|(n, _)| n.trim().parse::<u8>().ok())
        .filter(|p| *p <= 100);
    Some(CloneProgress { stage, percent })
}

/// A single transport pipe for clone, fetch and push. An empty slice is
/// the startup notification. Forward complete, bounded lines to a consumer
/// that is responsible for classifying them without returning private text.
fn stream(
    cmd: &mut Command,
    cancel: &CancelToken,
    mut on_line: impl FnMut(&[u8]),
) -> Result<std::process::ExitStatus> {
    cancel.check()?;
    let trace = super::Trace::begin(cmd);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if let Some(t) = &trace {
                t.event("start-failed", e.raw_os_error());
            }
            Error::new(ErrorKind::GitNotFound, "未能启动 Git 传输进程")
        })?;
    let mut stderr = child.stderr.take().unwrap();
    let process = Process::track(child, trace);
    cancel.register(&process)?;
    on_line(&[]);
    let mut buffer = [0; 4096];
    let mut line = Vec::with_capacity(512);
    let mut observed = false;
    loop {
        cancel.check()?;
        let n = match stderr.read(&mut buffer) {
            Ok(n) => n,
            Err(_) => {
                cancel.check()?;
                return Err(Error::new(ErrorKind::Io, "读取 Git 传输进度失败"));
            }
        };
        if n == 0 {
            if !line.is_empty() {
                on_line(&line);
            }
            break;
        }
        observed = true;
        for &byte in &buffer[..n] {
            if matches!(byte, b'\n' | b'\r') {
                if !line.is_empty() {
                    on_line(&line);
                    line.clear();
                }
            } else if line.len() < 512 {
                line.push(byte);
            }
        }
    }
    let status = process.wait()?;
    if !observed
        && !status.success()
        && let Some(t) = &process.trace
    {
        t.event("no-stderr", status.code());
    }
    cancel.check()?;
    Ok(status)
}

pub(crate) fn run(
    cmd: &mut Command,
    cancel: &CancelToken,
    progress: &mut impl FnMut(CloneProgress),
) -> Result<()> {
    crate::journal::observe(cmd, |cmd| clone_child(cmd, cancel, progress))
}

fn clone_child(
    cmd: &mut Command,
    cancel: &CancelToken,
    progress: &mut impl FnMut(CloneProgress),
) -> Result<()> {
    let mut last = None;
    let mut reason = "克隆失败，请检查地址、访问权限和网络";
    let status = stream(cmd, cancel, |line| {
        if line.is_empty() {
            progress(CloneProgress::new(CloneStage::Connecting));
        } else if let Some(event) = parse(line) {
            if last != Some(event) {
                progress(event);
                last = Some(event);
            }
        } else if let Ok(s) = std::str::from_utf8(line) {
            if s.contains("Authentication failed") || s.contains("Permission denied") {
                reason = "认证失败，请检查凭据和仓库访问权限";
            } else if s.contains("Remote branch ") && s.contains("not found") {
                reason = "未找到指定的远端分支，请检查分支名称";
            } else if s.contains("not empty") || s.contains("already exists") {
                reason = "目标目录已有内容";
            }
        }
    })?;
    finish(status, reason)
}

fn finish(status: std::process::ExitStatus, reason: &'static str) -> Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(Error {
            kind: ErrorKind::Git,
            message: reason.into(),
            code: status.code(),
        })
    }
}

fn sync_event(line: &[u8]) -> Option<SyncProgress> {
    if let Some(rest) = line.strip_prefix(b"Writing objects:") {
        let percent = std::str::from_utf8(rest)
            .ok()?
            .trim()
            .split_once('%')
            .and_then(|(n, _)| n.parse::<u8>().ok())
            .filter(|n| *n <= 100);
        return Some(SyncProgress {
            stage: SyncStage::Sending,
            percent,
        });
    }
    let event = parse(line)?;
    let stage = match event.stage {
        CloneStage::Enumerating => SyncStage::Enumerating,
        CloneStage::Counting => SyncStage::Counting,
        CloneStage::Compressing => SyncStage::Compressing,
        CloneStage::Receiving => SyncStage::Receiving,
        CloneStage::Resolving => SyncStage::Resolving,
        CloneStage::Checkout => SyncStage::Updating,
        _ => return None,
    };
    Some(SyncProgress {
        stage,
        percent: event.percent,
    })
}

/// Only static messages may leave the transport. Error text can contain
/// credentials, URLs, private paths, terminal escapes, or remote-provided text.
fn reason(line: &[u8]) -> Option<&'static str> {
    let text = std::str::from_utf8(line).ok()?.to_ascii_lowercase();
    let has = |patterns: &[&str]| patterns.iter().any(|pattern| text.contains(pattern));
    if has(&["filename too long", "file name too long", "path too long"]) {
        Some("本地或接收端文件路径过长。请缩短目录并检查对应 Git 的长路径支持。")
    } else if has(&[
        "host key verification failed",
        "remote host identification has changed",
        "host key is known",
    ]) {
        Some("SSH 主机指纹未验证或已变化。请先通过可信渠道核对主机密钥。")
    } else if has(&[
        "publickey",
        "sign_and_send_pubkey",
        "agent refused operation",
        "could not open a connection to your authentication agent",
    ]) {
        Some(
            "SSH 密钥认证失败。请检查 SSH Agent 是否已加载有权限的密钥，当前操作不会交互式询问口令。",
        )
    } else if has(&[
        "cannot run ssh",
        "cannot spawn ssh",
        "unable to fork",
        "ssh: not found",
    ]) {
        Some("无法启动 SSH 客户端，请检查 Git for Windows 的 OpenSSH 环境。")
    } else if has(&[
        "authentication failed",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "credential-manager",
        "user interaction has been disabled",
        "interactive prompts",
        "http 401",
        "error: 401",
    ]) {
        Some("非交互认证失败。请检查 Git Credential Manager 中此远程的登录状态，再重新尝试。")
    } else if has(&["non-fast-forward", "fetch first", "updates were rejected"]) {
        Some("远程分支存在本地未包含的提交。请先抓取并核对分叉，未执行强制推送。")
    } else if has(&[
        "pre-receive hook declined",
        "remote rejected",
        "protected branch",
    ]) {
        Some("远端拒绝更新，请检查受保护分支规则、服务器钩子和推送权限。")
    } else if has(&["couldn't find remote ref", "could not find remote branch"]) {
        Some("找不到指定的远程分支，请检查分支名或先抓取远程列表。")
    } else if has(&[
        "ssl certificate",
        "certificate verify failed",
        "certificate problem",
        "schannel:",
    ]) {
        Some("TLS 证书验证失败，请核对服务器证书和受信任的证书链。")
    } else if has(&[
        "permission denied",
        "repository not found",
        "error: 403",
        "access denied",
        "does not appear to be a git repository",
    ]) {
        Some("仓库不存在或无权访问，请检查远程配置与访问权限。")
    } else if has(&[
        "could not resolve",
        "connection refused",
        "connection reset",
        "timed out",
        "failed to connect",
        "unexpected disconnect",
        "early eof",
    ]) {
        Some("无法连接或传输中断，请检查网络、代理和远程服务状态。")
    } else {
        None
    }
}

pub(crate) fn sync(
    cmd: &mut Command,
    cancel: &CancelToken,
    pushing: bool,
    progress: &mut impl FnMut(SyncProgress),
) -> Result<()> {
    crate::journal::observe(cmd, |cmd| sync_child(cmd, cancel, pushing, progress))
}

fn sync_child(
    cmd: &mut Command,
    cancel: &CancelToken,
    pushing: bool,
    progress: &mut impl FnMut(SyncProgress),
) -> Result<()> {
    let mut failure = None;
    let mut high_water = [None; SyncStage::Complete as usize + 1];
    let status = stream(cmd, cancel, |line| {
        if line.is_empty() {
            progress(SyncProgress::new(SyncStage::Connecting));
        } else if let Some(event) = sync_event(line) {
            let seen = &mut high_water[event.stage as usize];
            if seen.is_none_or(|last| event.percent > last) {
                *seen = Some(event.percent);
                progress(event);
            }
        } else if failure.is_none() {
            failure = reason(line);
        }
    })
    .map_err(|mut e| {
        if e.kind == ErrorKind::Cancelled {
            e.message = if pushing {
                "推送已取消，对端可能已收到更新，请先核对远程状态。"
            } else {
                "抓取已取消，请刷新后检查跟踪引用。"
            }
            .into();
        }
        e
    })?;
    finish(
        status,
        failure.unwrap_or(if pushing {
            "推送失败，请核对目标分支、访问权限和网络。"
        } else {
            "抓取失败，请核对远程配置、访问权限和网络。"
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_output_never_copies_remote_text_or_credentials() {
        let update = sync_event(b"Writing objects:  77% (4/5) SECRET").unwrap();
        assert_eq!(update.stage, SyncStage::Sending);
        assert_eq!(update.percent, Some(77));
        assert_eq!(
            sync_event(b"remote: Receiving objects: 777% SECRET")
                .unwrap()
                .percent,
            None
        );
        assert!(sync_event(b"remote: account=SECRET").is_none());
        for (synthetic, expected) in [
            (
                "fatal: could not read Username for https://user:SECRET@host: terminal prompts disabled",
                "Credential Manager",
            ),
            ("ERROR: Host key verification failed for SECRET", "指纹"),
            ("SECRET: Permission denied (publickey).", "SSH"),
            (
                "fatal: Authentication failed for SECRET",
                "Credential Manager",
            ),
            (
                "fatal: unable to access https://host/SECRET: SSL certificate problem",
                "TLS",
            ),
            (
                "remote: error: unable to write file C:/SECRET: Filename too long",
                "路径过长",
            ),
            ("remote: SECRET (pre-receive hook declined)", "远端拒绝"),
            (
                "[rejected] topic -> topic (non-fast-forward) SECRET",
                "强制推送",
            ),
            ("fatal: Couldn't find remote ref SECRET", "远程分支"),
            ("fatal: could not resolve host SECRET", "网络"),
        ] {
            let public = reason(synthetic.as_bytes()).unwrap();
            assert!(public.contains(expected), "{public}");
            assert!(!public.contains("SECRET"));
        }
        assert!(reason(b"unrecognized private text SECRET").is_none());
    }

    #[test]
    fn only_whitelisted_stage_and_numeric_percentage_leave_the_parser() {
        let event = parse(b"remote: Counting objects:  51% (51/100), private").unwrap();
        assert_eq!(
            event,
            CloneProgress {
                stage: CloneStage::Counting,
                percent: Some(51)
            }
        );
        assert!(parse(b"fatal: https://alice:SECRET@host/repo").is_none());
        assert_eq!(parse(b"Receiving objects: 200%").unwrap().percent, None);
        assert_eq!(parse(b"Receiving objects: SECRET").unwrap().percent, None);
    }
}
