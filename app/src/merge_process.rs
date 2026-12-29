//! Caller-controlled, fixed argv. Only a selected local executable is opened.
//! Keep its directory chain and image locked from review through CreateProcess.
use crate::programs::program_name;
use revgrove_git::{CancelToken, FileIdentity, Repository};
use revgrove_operations::{
    Operations,
    sequence::{ConflictBlocks, MergeCopies, MergeOutput},
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    KDiff3,
    BComp,
}

impl Kind {
    fn parse(path: &Path) -> Result<Self, String> {
        let name = program_name(path)?;
        let text = path.to_str().ok_or("程序路径无法完整显示")?;
        if text.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            || path.components().any(|part| matches!(part, std::path::Component::Normal(p) if p.as_encoded_bytes().contains(&b':')))
        {
            return Err("程序路径含有不支持的字符".into());
        }
        match &*name {
            "kdiff3.exe" => Ok(Self::KDiff3),
            "bcomp.exe" => Ok(Self::BComp),
            _ => Err("请选择 KDiff3.exe 或 BComp.exe，不接受脚本和命令行参数".into()),
        }
    }

    fn arguments(self, cmd: &mut Command, [base, ours, theirs, result]: [&Path; 4]) {
        // Same side order as the original Windows ExternalMerger definitions.
        match self {
            Self::KDiff3 => cmd
                .arg(theirs)
                .arg("-b")
                .arg(base)
                .arg(ours)
                .arg("-o")
                .arg(result),
            Self::BComp => cmd.args([theirs, ours, base, result]),
        };
    }
}

pub(super) struct Executable {
    pub path: PathBuf,
    pub size: u64,
    kind: Kind,
    identity: FileIdentity,
    _held: File,
    _pins: Vec<File>,
}

fn inspect_image(file: &mut File) -> Result<u64, std::io::Error> {
    let size = file.metadata()?.len();
    let mut head = [0; 64];
    file.read_exact(&mut head)?;
    let pe = u32::from_le_bytes(head[60..].try_into().unwrap()) as u64;
    if &head[..2] != b"MZ" || pe < 64 || pe + 24 > size || size > 512 * 1024 * 1024 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    file.seek(SeekFrom::Start(pe))?;
    let mut header = [0; 24];
    file.read_exact(&mut header)?;
    let flags = u16::from_le_bytes([header[22], header[23]]);
    if &header[..4] != b"PE\0\0" || flags & 0x2002 != 2 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(size)
}

impl Executable {
    pub fn check(path: PathBuf, ops: &Operations<'_>) -> Result<Self, String> {
        let kind = Kind::parse(&path)?;
        let folder = path.parent().ok_or("请选择程序目录")?;
        let pins = FileIdentity::pin_local_directories(folder)
            .map_err(|_| "程序目录不可用或包含链接，请使用本机目录")?;
        ops.check_merge_location(folder)
            .map_err(|e| e.to_string())?;
        let (mut held, identity) = FileIdentity::lock_local_file(&path)
            .map_err(|_| "程序不存在、正在修改或不是独立的本机文件")?;
        let size =
            inspect_image(&mut held).map_err(|_| "无法核对 Windows 程序格式或程序超过 512 MiB")?;
        Ok(Self {
            path,
            kind,
            size,
            identity,
            _pins: pins,
            _held: held,
        })
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            Kind::KDiff3 => "KDiff3",
            Kind::BComp => "Beyond Compare · BComp",
        }
    }

    fn command(&self, copies: &MergeCopies) -> Command {
        let mut cmd = Command::new(&self.path);
        self.kind.arguments(&mut cmd, copies.paths());
        cmd.current_dir(copies.directory())
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for key in [
            "SystemRoot",
            "WINDIR",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "ProgramData",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "TEMP",
            "TMP",
            "USERNAME",
            "USERDOMAIN",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        cmd
    }
}

pub(super) enum Event {
    Started(u32, PathBuf),
    Finished(Result<Arc<MergeOutput>, String>),
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

/// A hung GUI process must not stall GPUI or a Git worker. If the user stops
/// listening, this thread owns the scratch handles until the child exits.
pub(super) fn launch(
    program: Executable,
    repository: Repository,
    model: Arc<ConflictBlocks>,
    cancel: CancelToken,
) -> Result<async_channel::Receiver<Event>, String> {
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return Err("还有外部合并程序未退出，请关闭上一次程序后重试".into());
    }
    let permit = Permit;
    let (tx, rx) = async_channel::bounded(2);
    std::thread::Builder::new()
        .name("merge-tool".into())
        .spawn(move || {
            let ops = Operations::new(&repository, &cancel);
            let outcome = (|| {
                let copies = ops.prepare_merge_copies(model).map_err(|e| e.to_string())?;
                ops.check_merge_location(program.path.parent().unwrap())
                    .map_err(|e| e.to_string())?;
                if cancel.is_cancelled()
                    || FileIdentity::single_file(&program.path).ok() != Some(program.identity)
                {
                    return Err("程序已变化或启动已取消".to_owned());
                }
                let mut child = program
                    .command(&copies)
                    .spawn()
                    .map_err(|e| format!("外部程序启动失败 · {e}"))?;
                drop(program);
                let _ = tx.send_blocking(Event::Started(child.id(), copies.directory().to_owned()));
                let code = child
                    .wait()
                    .map_err(|e| format!("无法确认程序退出 · {e}"))?;
                if !code.success() || cancel.is_cancelled() {
                    return Err(format!("外部工具未正常完成（{code}），未接收结果"));
                }
                ops.collect_merge_output(copies).map_err(|e| e.to_string())
            })();
            drop(permit);
            let _ = tx.send_blocking(Event::Finished(outcome));
        })
        .map_err(|e| format!("无法启动外部合并任务 · {e}"))?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_arguments_keep_each_path_distinct_and_match_original_stage_order() {
        let paths = ["a & b/base", "a & b/ours", "a & b/theirs", "a & b/result"].map(Path::new);
        for (kind, expected) in [
            (
                Kind::KDiff3,
                vec![
                    "a & b/theirs",
                    "-b",
                    "a & b/base",
                    "a & b/ours",
                    "-o",
                    "a & b/result",
                ],
            ),
            (
                Kind::BComp,
                vec!["a & b/theirs", "a & b/ours", "a & b/base", "a & b/result"],
            ),
        ] {
            let mut cmd = Command::new("not-launched");
            kind.arguments(&mut cmd, paths);
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn disallow_relative_network_and_script_commands() {
        for path in [
            r"kdiff3.exe",
            r"C:\trusted\..\kdiff3.exe",
            r"\\server\share\BComp.exe",
            r"C:\app\tool.cmd",
            r"C:\app\KDiff3.exe -x",
            r"C:\app\BCompare.exe",
            "C:\\app\\\u{202e}hidden\\KDiff3.exe",
        ] {
            assert!(Kind::parse(Path::new(path)).is_err());
        }
    }
}
