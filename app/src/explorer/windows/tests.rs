use super::*;

fn normalized(s: &str) -> PathBuf {
    shell_path(Path::new(s)).unwrap()
}

#[test]
fn shell_spelling_is_local_and_preserves_drive_roots_unc_and_utf16() {
    for (from, to) in [
        ("C:/", r"C:\"),
        ("d:/中文 分支/资料.txt", r"d:\中文 分支\资料.txt"),
        (r"\\?\D:\开发 根\One", r"D:\开发 根\One"),
        (r"\\?\UNC\server\share\中文", r"\\server\share\中文"),
        ("//server/share/sub dir/", r"\\server\share\sub dir"),
        (r"\\server\share", r"\\server\share"),
    ] {
        assert_eq!(normalized(from).as_os_str(), OsStr::new(to));
    }
    let odd = OsString::from_wide(&[67, 58, 47, 0xd800, 97]);
    assert_eq!(
        shell_path(Path::new(&odd))
            .unwrap()
            .as_os_str()
            .encode_wide()
            .collect::<Vec<_>>(),
        [67, 58, 92, 0xd800, 97]
    );
    let long = format!("C:/{}a", "中文目录/".repeat(90));
    assert_eq!(
        normalized(&long).as_os_str(),
        OsStr::new(&long.replace('/', r"\"))
    );
}

#[test]
fn no_devices_streams_namespace_aliases_or_unstable_trimming() {
    for s in [
        "",
        "C:",
        "C:relative",
        "/local",
        "path",
        "../file",
        "//server",
        "//?/unc/",
        r"\\.\C:\x",
        r"\\?\GLOBALROOT\Device",
        r"\\?\Volume{1234}\",
        r"C:\a\..\b",
        "c:/a/./b",
        "c:/file:stream",
        "c:/test\0.txt",
        "c:/foo//bar",
        "file:///C:/file",
        r"\\?\D:\file.",
        r"\\?\C:\a \b",
        "c:/CoM2",
        "c:/NUL.txt",
        "c:/prn .anything",
        "c:/com¹.pdf",
        "c:/CONIN$",
        "c:/bad*",
        "shell:documents",
    ] {
        assert!(shell_path(Path::new(s)).is_err(), "{s:?}");
    }
    assert_eq!(
        normalized("D:/CONTEXT/main.rs"),
        Path::new(r"D:\CONTEXT\main.rs")
    );
}

#[test]
fn real_pidl_round_trip_never_dispatches_wrong_kind_or_missing_names() {
    let parent = std::env::temp_dir().join(format!("sg-Explorer 中文 + {}", std::process::id()));
    std::fs::create_dir(&parent).unwrap();
    let file = parent.join("a & b, #1 版本.cmd");
    std::fs::write(&file, b"@exit /b 1").unwrap();
    let mut confirmed = 0;
    for (p, expected) in [(&parent, Kind::Folder), (&file, Kind::File)] {
        let git = p.to_str().unwrap().replace('\\', "/");
        for name in [PathBuf::from(git), p.canonicalize().unwrap()] {
            with_item(&name, expected, None, |item, kind| {
                assert_eq!(kind, expected);
                assert_eq!(item.path()?.as_os_str(), p.as_os_str());
                confirmed += 1;
                Ok(())
            })
            .unwrap();
        }
    }
    assert_eq!(confirmed, 4);
    let root = parent.ancestors().last().unwrap();
    with_item(root, Kind::Folder, None, |item, _| {
        assert_eq!(item.path()?, root);
        Ok(())
    })
    .unwrap();
    // Shell namespace support for long paths varies across Windows builds.
    // If it cannot round-trip, it must never dispatch a truncated name.
    let long = parent
        .join("资料目录".repeat(41))
        .join("长文件夹".repeat(28));
    std::fs::create_dir_all(&long).unwrap();
    assert!(long.as_os_str().encode_wide().count() > 260);
    let result = with_item(
        &long.canonicalize().unwrap(),
        Kind::Folder,
        None,
        |item, _| {
            assert_eq!(item.path()?, long);
            Ok(())
        },
    );
    if let Err(reason) = result {
        assert!(matches!(reason.stage, "parse" | "read-back" | "mismatch"));
        eprintln!("long path rejected by Shell: {reason:?}");
    }
    std::fs::remove_dir(&long).unwrap();
    std::fs::remove_dir(long.parent().unwrap()).unwrap();
    let wrong =
        |_: &Item, _: Kind| -> Result<(), Failure> { panic!("invalid target reached the shell") };
    assert!(with_item(&file, Kind::Folder, None, wrong).is_err());
    assert!(with_item(&parent, Kind::File, None, wrong).is_err());
    std::fs::remove_file(&file).unwrap();
    assert!(with_item(&file, Kind::File, None, wrong).is_err());
    std::fs::remove_dir(&parent).unwrap();
    assert!(with_item(&parent, Kind::Folder, None, wrong).is_err());
}
