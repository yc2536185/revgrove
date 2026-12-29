//! Private desktop fixture only. Built directly by the pinned rustc.
//! Validate the exact argument order and stage bytes before simulating a save.
#![windows_subsystem = "windows"]

use std::{
    env, fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

fn simulate(tool: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let dir = env::current_dir()?;
    let home = tool.parent().unwrap();
    let temp = home.parent().unwrap().join("tmp");
    if dir.parent() != Some(&temp)
        || !dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("sg-merge-")
        || env::vars_os().any(|(name, _)| {
            let key = name.to_string_lossy().to_ascii_uppercase();
            ["GIT_", "REVGROVE_", "SOURCEGIT_"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
    {
        return Err("unexpected cwd or inherited environment".into());
    }
    let [base, ours, theirs, result] =
        ["base.txt", "ours.txt", "theirs.txt", "result.txt"].map(|name| dir.join(name));
    let name = tool.file_name().unwrap().to_str().unwrap();
    let expected = match name {
        "KDiff3.exe" => vec![
            theirs.clone(),
            "-b".into(),
            base.clone(),
            ours.clone(),
            "-o".into(),
            result.clone(),
        ],
        "BComp.exe" => vec![theirs.clone(), ours.clone(), base.clone(), result.clone()],
        _ => return Err("unknown tool".into()),
    };
    if env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>()
        != expected
    {
        return Err("wrong arguments".into());
    }
    for (path, side) in [(&base, "祖先"), (&ours, "本地"), (&theirs, "对方")] {
        if fs::read(path)? != format!("\u{feff}头部\r\n{side}\r\n尾行").as_bytes()
            || fs::OpenOptions::new().write(true).open(path).is_ok()
        {
            return Err("stage content or input sharing".into());
        }
    }
    if fs::read(&result)? != fs::read(home.join("initial.bin"))? {
        return Err("wrong initial result".into());
    }
    let mode = fs::read_to_string(home.join("mode.txt"))?;
    fs::write(home.join(format!("{mode}.ready")), name)?;
    match mode.as_str() {
        "nonzero" => std::process::exit(7),
        "markers" => return Ok(()),
        "wait" => {
            let begin = Instant::now();
            while !home.join("release").exists() {
                if begin.elapsed() > Duration::from_secs(45) {
                    return Err("wait timeout".into());
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        "stale" | "save" => (),
        _ => return Err("unexpected mode".into()),
    }
    fs::write(result, "\u{feff}头部\r\n三方合并结果\r\n尾行")?;
    Ok(())
}

fn main() {
    let tool = env::current_exe().unwrap();
    if let Err(error) = simulate(&tool) {
        let _ = fs::write(
            tool.parent().unwrap().join("probe.error"),
            error.to_string(),
        );
        std::process::exit(8);
    }
}
