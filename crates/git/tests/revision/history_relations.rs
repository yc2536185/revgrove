use super::Sample;
use revgrove_git::{
    CancelToken, ErrorKind, HistoryOrder, HistoryQuery, HistoryScope, HistorySearch, RefKind,
};
use std::fs;

#[test]
fn unique_disconnected_and_multiple_best_bases_are_not_interchangeable() {
    let s = Sample::new();
    let root = s.commit("seed", b"root", "root");
    s.git(&["switch", "-qc", "topic"]);
    let left = s.commit("left", b"l", "left");
    s.git(&["switch", "-q", "main"]);
    let right = s.commit("right", b"r", "right");
    let newer = s.commit("more", b"r2", "second");
    let tree = s.git(&["rev-parse", "HEAD^{tree}"]);
    let x = s.git(&[
        "commit-tree",
        &tree,
        "-p",
        &left,
        "-p",
        &right,
        "-m",
        "one merge",
    ]);
    let y = s.git(&[
        "commit-tree",
        &tree,
        "-p",
        &right,
        "-p",
        &left,
        "-m",
        "other merge",
    ]);
    let orphan = s.git(&["commit-tree", &tree, "-m", "unrelated"]);
    let repo = s.open();
    let check = |a: &str, b: &str| repo.comparison_bases(a, b, &s.token);
    let fork = check(&left.to_uppercase(), &newer).unwrap();
    assert_eq!(fork.bases, std::slice::from_ref(&root));
    assert_eq!((fork.left_only, fork.right_only), (1, 2));
    let reverse = check(&newer, &left).unwrap();
    assert_eq!((reverse.left_only, reverse.right_only), (2, 1));
    assert_eq!(reverse.bases, fork.bases);
    assert_eq!(
        check(&left, &root).unwrap().bases,
        std::slice::from_ref(&root)
    );
    assert_eq!(check(&root, &root).unwrap().left_only, 0);
    assert!(check(&orphan, &newer).unwrap().bases.is_empty());
    let candidates = |a: &str, b: &str| repo.comparison_candidates(a, b, &s.token);
    let [a, b] = candidates(&orphan, &newer).unwrap();
    assert_eq!((a.commits.len(), b.commits.len()), (1, 3));
    assert_eq!(a.commits[0].id, orphan);
    let [a, b] = candidates(&x, &y).unwrap();
    assert_eq!((a.total, b.total), (1, 1));
    assert!(a.commits.is_empty() && b.commits.is_empty());
    let mut expected = vec![left.clone(), right.clone()];
    expected.sort();
    assert_eq!(check(&x, &y).unwrap().bases, expected);
    let blob = s.git(&["rev-parse", "HEAD:seed"]);
    for bad in ["HEAD", "--all", &left[..10], &tree, &blob, &"0".repeat(40)] {
        assert!(check(&left, bad).is_err());
        assert!(candidates(&left, bad).is_err());
    }
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        repo.comparison_candidates(&left, &right, &token)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert_eq!(
        repo.comparison_bases(&left, &right, &token)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    fs::create_dir_all(s.root.join(".git/info")).unwrap();
    for marker in [".git/shallow", ".git/info/grafts"] {
        let path = s.root.join(marker);
        fs::write(&path, format!("{left}\n")).unwrap();
        assert_eq!(
            check(&left, &right).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
        assert_eq!(
            candidates(&left, &right).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
        fs::remove_file(&path).unwrap();
    }
    s.git(&["update-ref", &format!("refs/replace/{left}"), &right]);
    assert!(check(&left, &right).is_err());
    assert!(candidates(&left, &right).is_err());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), newer);
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn comparison_candidates_keep_raw_counts_and_match_both_upstream_walks() {
    let s = Sample::new();
    let root = s.commit("seed", b"root", "root");
    s.git(&["switch", "-qc", "topic"]);
    let left = s.commit("left", b"first", "左侧第一条");
    let left2 = s.commit("left2", b"second", "同名不同补丁");
    let a = s.commit("equivalent", b"shared", "different subject A");
    s.git(&["switch", "-q", "main"]);
    let equivalent = s.commit("equivalent", b"shared", "different subject B");
    let right = s.commit("right", b"other", "同名不同补丁");
    let right2 = s.commit("right2", b"tip", "右侧第二条");
    let b = s.git(&[
        "commit-tree",
        "HEAD^{tree}",
        "-p",
        &right2,
        "-p",
        &root,
        "-m",
        "merge",
    ]);
    let repo = s.open();
    let index = fs::read(s.root.join(".git/index")).unwrap();
    let refs = s.git(&["show-ref"]);
    fs::write(s.root.join("seed"), b"uncommitted").unwrap();

    let [l, r] = repo
        .comparison_candidates(&a.to_uppercase(), &b, &s.token)
        .unwrap();
    assert_ne!(a, equivalent);
    assert_eq!((l.total, r.total), (3, 4));
    assert!(!l.truncated && !r.truncated);
    let ids = |side: &revgrove_git::ComparisonSide| {
        side.commits
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&l), [left2, left]);
    assert_eq!(ids(&r), [right2.clone(), right]);
    assert_eq!(l.commits[0].subject, r.commits[1].subject);
    let upstream = |from: &str, tip: &str| {
        s.git(&[
            "log",
            "--topo-order",
            "--cherry-pick",
            "--right-only",
            "--no-merges",
            "--format=%H",
            &format!("{from}...{tip}"),
            "--",
        ])
    };
    assert_eq!(ids(&l).join("\n"), upstream(&b, &a));
    assert_eq!(ids(&r).join("\n"), upstream(&a, &b));
    assert_eq!(
        repo.comparison_candidates(&b, &a, &s.token).unwrap(),
        [r, l]
    );
    assert!(
        repo.comparison_candidates(&a, &a, &s.token)
            .unwrap()
            .iter()
            .all(|s| s.total == 0 && s.commits.is_empty() && !s.truncated)
    );
    assert_eq!(s.git(&["rev-parse", "HEAD"]), right2);
    assert_eq!(s.git(&["show-ref"]), refs);
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(s.root.join("seed")).unwrap(), b"uncommitted");
}

#[test]
fn comparison_pages_keep_the_entire_filtered_walk_in_both_directions() {
    use revgrove_git::{HISTORY_LINK_LIMIT as LIMIT, run_operation};
    use std::fmt::Write;

    let s = Sample::new();
    let root = s.commit("seed", b"base", "foundation");
    let repo = s.open();
    let mut input = String::new();
    let author = "committer Fixture <fixture@example.invalid> 1700000000 +0000";
    let mut mark = 0;
    for (branch, count) in [("left", 2 * LIMIT + 1), ("right", LIMIT + 1)] {
        let mut parent = root.clone();
        for i in 0..=count {
            // Same author/time/subject, one shared patch on different parents.
            let (file, body) = if i == 2 {
                ("both", "equivalent".to_owned())
            } else {
                (branch, format!("{branch}-{i}"))
            };
            mark += 1;
            writeln!(input, "commit refs/heads/{branch}\nmark :{mark}\n{author}\ndata 4\nsame\nfrom {parent}\nM 100644 inline {file}\ndata {}\n{body}\n", body.len()).unwrap();
            parent = format!(":{mark}");
        }
    }
    writeln!(
        input,
        "commit refs/heads/right\n{author}\ndata 5\nmerge\nfrom :{mark}\nmerge {root}\n\ndone"
    )
    .unwrap();
    let mut import = repo.command("fast-import");
    import
        .args(["--quiet", "--done"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", s.dir.join("none"));
    run_operation(&mut import, Some(input.as_bytes()), &s.token).unwrap();
    let a = s.git(&["rev-parse", "refs/heads/left"]);
    let b = s.git(&["rev-parse", "refs/heads/right"]);
    let index = fs::read(s.root.join(".git/index")).unwrap();
    let refs = s.git(&["show-ref"]);
    let first = repo.comparison_candidates(&a, &b, &s.token).unwrap();
    assert_eq!([first[0].total, first[1].total], [1026, 515]);
    let second = repo
        .comparison_candidates_at(&a, &b, [LIMIT, LIMIT], &s.token)
        .unwrap();
    for (side, other, tip, count) in [(0, &b, &a, 1025), (1, &a, &b, 513)] {
        let all = s.git(&[
            "log",
            "--topo-order",
            "--cherry-pick",
            "--right-only",
            "--no-merges",
            "--format=%H",
            &format!("{other}...{tip}"),
            "--",
        ]);
        let ids: Vec<_> = all.lines().collect();
        assert_eq!(ids.len(), count);
        for offset in (0..count).step_by(LIMIT).rev() {
            let page = repo
                .comparison_candidate_page(other, tip, offset, &s.token)
                .unwrap();
            assert_eq!(page.offset, offset);
            assert_eq!(page.total, first[side].total);
            assert_eq!(page.next.as_deref(), ids.get(offset + LIMIT).copied());
            assert_eq!(page.truncated, page.next.is_some());
            assert_eq!(
                page.commits
                    .iter()
                    .map(|c| c.id.as_str())
                    .collect::<Vec<_>>(),
                ids[offset..(offset + LIMIT).min(count)]
            );
            if offset == 0 {
                assert_eq!(page, first[side]);
            }
            if offset == LIMIT {
                assert_eq!(page, second[side]);
            }
        }
    }
    let [again, other] = repo
        .comparison_candidates_at(&b, &a, [0, LIMIT], &s.token)
        .unwrap();
    assert_eq!(again, first[1]);
    assert_eq!(other, second[0]);
    for n in [LIMIT - 1, LIMIT, LIMIT + 1] {
        let tip = s.git(&["rev-parse", &format!("{a}~{}", 1026 - n)]);
        let page = repo
            .comparison_candidate_page(&root, &tip, 0, &s.token)
            .unwrap();
        assert_eq!(page.total, n);
        assert_eq!(page.commits.len(), n.min(LIMIT));
        assert_eq!(page.next.is_some(), n > LIMIT);
    }
    // The raw total still includes the shared patch. It cannot authorize
    // a second page when exactly 512 candidates survived filtering.
    let exactly = s.git(&["rev-parse", &format!("{a}~513")]);
    let page = repo
        .comparison_candidate_page(&b, &exactly, 0, &s.token)
        .unwrap();
    assert_eq!((page.total, page.commits.len()), (LIMIT + 1, LIMIT));
    assert!(!page.truncated && page.next.is_none());
    assert!(
        repo.comparison_candidate_page(&b, &exactly, LIMIT, &s.token)
            .is_err()
    );
    for offset in [1, LIMIT - 1, LIMIT * 2, usize::MAX] {
        assert_eq!(
            repo.comparison_candidate_page(&a, &b, offset, &s.token)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        repo.comparison_candidate_page(&a, &b, LIMIT, &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    assert_eq!(s.git(&["show-ref"]), refs);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), root);
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), index);
}

#[test]
fn changed_lines_regex_uses_git_ere_with_exact_arguments_and_filtered_pages() {
    use HistorySearch::{ChangedLines, ChangedLinesRegex, Changes};
    let s = Sample::new();
    let root = s.commit("版本 [1].txt", b"keep = 12\n--all --ext-diff\n", "first");
    let second = s.commit("版本 [1].txt", b"keep = 23\n--all --ext-diff\n", "second");
    let third = s.commit("版本 [1].txt", b"keep = abc\n--all --ext-diff\n", "third");
    s.git(&["switch", "-qc", "side", &root]);
    let side = s.commit("side", b"keep = 42\n", "other branch");
    s.git(&["switch", "-q", "main"]);
    let repo = s.open();
    let snapshot = fs::read(s.root.join(".git/index")).unwrap();
    let expression = r"^keep = ([[:digit:]]+|abc)$";
    let read = |search, scope, offset, limit, cancel: &CancelToken| {
        let mut ids = Vec::new();
        let query = HistoryQuery {
            search: Some(search),
            scope,
            order: HistoryOrder::Topo,
            first_parent: true,
        };
        repo.history_page(&query, offset, limit, cancel, |c| ids.push(c.id))
            .map(|page| (ids, page.next))
    };
    let walk = |search| {
        read(search, HistoryScope::Current, 0, 10, &s.token)
            .unwrap()
            .0
    };
    let regex = || ChangedLinesRegex(expression.into());
    let expected = vec![third.clone(), second.clone(), root.clone()];
    assert_eq!(walk(regex()), expected);
    assert_eq!(
        s.git(&[
            "log",
            "--topo-order",
            "--first-parent",
            "--no-textconv",
            "--no-ext-diff",
            &format!("-G{expression}"),
            "--format=%H",
            "HEAD",
            "--"
        ]),
        expected.join("\n")
    );
    assert!(walk(ChangedLines(expression.into())).is_empty());
    assert_eq!(walk(Changes("keep = ".into())), std::slice::from_ref(&root));
    assert_eq!(
        walk(ChangedLinesRegex("--all --ext-diff".into())),
        std::slice::from_ref(&root)
    );
    assert!(walk(ChangedLinesRegex(" --all --ext-diff ".into())).is_empty());
    assert!(walk(ChangedLinesRegex("^KEEP".into())).is_empty());
    assert_eq!(
        read(regex(), HistoryScope::Tip(side.clone()), 0, 10, &s.token)
            .unwrap()
            .0,
        [side, root]
    );
    for i in 0..expected.len() {
        let (ids, next) = read(regex(), HistoryScope::Current, i, 1, &s.token).unwrap();
        assert_eq!(ids, expected[i..=i]);
        assert_eq!(next, expected.get(i + 1).cloned());
    }
    assert!(
        read(regex(), HistoryScope::Current, expected.len(), 1, &s.token)
            .unwrap()
            .0
            .is_empty()
    );
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        read(regex(), HistoryScope::Current, 0, 1, &cancel)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    for bad in ["", "  ", "\0", "x\n--all", "x\r--all", &"字".repeat(1366)] {
        let invalid = ChangedLinesRegex(bad.into());
        assert_eq!(
            read(invalid, HistoryScope::Current, 0, 1, &s.token)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
    }
    for pattern in ["[", "(unclosed"] {
        let mut emitted = 0;
        let query = HistoryQuery {
            search: Some(ChangedLinesRegex(pattern.into())),
            ..Default::default()
        };
        let failure = repo
            .history_page(&query, 0, 4, &s.token, |_| emitted += 1)
            .unwrap_err();
        assert!(failure.code.is_some() && !failure.message.is_empty());
        assert_eq!(emitted, 0);
    }
    assert_eq!(walk(regex()), expected);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), third);
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), snapshot);
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn history_keeps_both_git_times_across_pages_and_statistics_keep_author_days() {
    let s = Sample::new();
    let root = s.commit("seed", b"untouched", "earlier");
    let tree = s.git(&["rev-parse", "HEAD^{tree}"]);
    let repo = s.open();
    // The new tip is intentionally unreferenced. The explicit walk and
    // object lookup must agree without changing HEAD or its worktree.
    let mut command = repo.command("commit-tree");
    command
        .args([
            tree.as_str(),
            "-p",
            root.as_str(),
            "-m",
            "newer\n\nmulti-line\nbody",
        ])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", s.dir.join("none"))
        .env("GIT_AUTHOR_DATE", "@4102444800 +0000")
        .env("GIT_COMMITTER_DATE", "@4294967401 +0000");
    let tip = String::from_utf8(revgrove_git::run_operation(&mut command, None, &s.token).unwrap())
        .unwrap()
        .trim()
        .to_owned();
    assert_eq!(
        s.git(&["show", "-s", "--format=%at %ct", &tip]),
        "4102444800 4294967401"
    );
    let scope = HistoryScope::Tip(tip.clone());
    let mut query = HistoryQuery {
        scope: scope.clone(),
        ..Default::default()
    };
    let read = |query: &HistoryQuery, offset: usize| {
        let mut row = None;
        let page = repo
            .history_page(query, offset, 1, &s.token, |c| {
                assert!(row.replace(c).is_none());
            })
            .unwrap();
        (row.unwrap(), page.next)
    };
    let (newer, next) = read(&query, 0);
    assert_eq!(next.as_ref(), Some(&root));
    assert_eq!(newer.id, tip);
    assert_eq!(newer.timestamp, 4_102_444_800);
    assert_eq!(newer.committer_timestamp, 4_294_967_401);
    assert_eq!(newer.subject, "newer");
    assert_eq!(newer.body.trim_end(), "multi-line\nbody");
    let (older, end) = read(&query, 1);
    assert!(end.is_none());
    assert_eq!(older.id, root);
    assert_eq!(
        s.git(&["show", "-s", "--format=%at %ct", &root]),
        format!("{} {}", older.timestamp, older.committer_timestamp)
    );
    query.search = Some(HistorySearch::Id(tip.clone()));
    assert_eq!(read(&query, 0).0, newer);
    let activity = repo.history_activity(&scope, None, 5, &s.token).unwrap();
    assert_eq!(activity.latest, Some(newer.timestamp));
    assert_eq!(activity.records[0].timestamp, newer.timestamp);
    assert!(
        activity
            .days
            .iter()
            .any(|day| day.utc_day == newer.timestamp.div_euclid(86400))
    );
    assert!(
        !activity
            .days
            .iter()
            .any(|day| day.utc_day == newer.committer_timestamp.div_euclid(86400))
    );
    assert_eq!(s.git(&["rev-parse", "HEAD"]), root);
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn sparse_pickaxe_pages_count_only_matching_commits_and_keep_the_first_unseen_id() {
    use HistorySearch::{ChangedLines, ChangedLinesRegex, Changes};
    let s = Sample::new();
    let first = s.commit("query", b"needle [x] 1\n", "first");
    let middle = s.commit("noise", b"unrelated\n", "unrelated");
    let second = s.commit("query", b"gone\n", "second");
    s.commit("noise", b"other\n", "unrelated");
    let third = s.commit("query", b"needle [x] 3\n", "third\n\nbody\n\nmore");
    let head = s.commit("noise", b"latest\n", "unrelated");
    let repo = s.open();
    let expected = [third, second, first];
    for (search, option) in [
        (Changes("needle [x]".into()), "-Sneedle [x]"),
        (ChangedLines("needle [x]".into()), r"-Gneedle \[x\]"),
        (
            ChangedLinesRegex(r"^needle \[x\] [13]$".into()),
            r"-G^needle \[x\] [13]$",
        ),
    ] {
        assert_eq!(
            s.git(&[
                "log",
                "--format=%H",
                "--first-parent",
                "--topo-order",
                option,
                "HEAD",
                "--"
            ]),
            expected.join("\n")
        );
        let query = HistoryQuery {
            scope: HistoryScope::Current,
            order: HistoryOrder::Topo,
            first_parent: true,
            search: Some(search),
        };
        for width in [1, 2] {
            let mut joined = Vec::new();
            for offset in (0..expected.len()).step_by(width) {
                let end = expected.len().min(offset + width);
                let page = repo
                    .history_page(&query, offset, width, &s.token, |c| {
                        if c.id == expected[1] {
                            assert_eq!(c.parents, std::slice::from_ref(&middle));
                        }
                        joined.push(c.id);
                    })
                    .unwrap();
                assert_eq!(page.emitted, end - offset);
                assert_eq!(page.next.as_ref(), expected.get(end));
                assert_eq!(joined, expected[..end]);
            }
        }
        let empty = repo
            .history_page(&query, expected.len(), 1, &s.token, |_| panic!("past end"))
            .unwrap();
        assert_eq!((empty.emitted, empty.next), (0, None));
        let cancel = CancelToken::new();
        let error = repo
            .history_page(&query, 1, 2, &cancel, |c| {
                assert_eq!(c.id, expected[1]);
                cancel.cancel();
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Cancelled);
        for (offset, limit) in [(1, i32::MAX as usize - 1), (usize::MAX, 1), (1, usize::MAX)] {
            let error = repo
                .history_page(&query, offset, limit, &s.token, |_| unreachable!())
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::InvalidInput);
        }
    }
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn message_words_and_changed_lines_are_literal_bounded_and_distinct() {
    use HistorySearch::*;
    let s = Sample::new();
    let needle = r"--all [x].* +?{}()^$|\ 项目";
    let first = s.commit(
        "file",
        format!("before {needle}\n").as_bytes(),
        "Alpha [x]\n\n--all 第二项",
    );
    let second = s.commit(
        "file",
        format!("after {needle}\n").as_bytes(),
        "Second Alpha",
    );
    s.commit(
        "file",
        format!("after {needle}\nnot a literal --all xabcdef\n").as_bytes(),
        "--all",
    );
    let repo = s.open();
    let run = |search| {
        let mut ids = Vec::new();
        repo.history_page(
            &HistoryQuery {
                search: Some(search),
                ..Default::default()
            },
            0,
            12,
            &s.token,
            |c| ids.push(c.id),
        )?;
        Ok::<_, revgrove_git::Error>(ids)
    };
    assert_eq!(
        run(MessageWords("第二项 [x]\t--all  ALPHA".into())).unwrap(),
        std::slice::from_ref(&first)
    );
    assert!(run(Message("第二项 [x]".into())).unwrap().is_empty());
    assert!(
        run(MessageWords("Second 第二项".into()))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        run(Changes(needle.into())).unwrap(),
        std::slice::from_ref(&first)
    );
    assert_eq!(run(ChangedLines(needle.into())).unwrap(), [second, first]);
    assert_eq!(run(ChangedLines("--all [x].*".into())).unwrap().len(), 2);
    assert!(run(ChangedLines("AFTER".into())).unwrap().is_empty());
    for bad in [
        MessageWords(" \t ".into()),
        MessageWords("x ".repeat(33)),
        MessageWords("a".repeat(4097)),
        MessageWords("bad\nterm".into()),
        ChangedLines("x".repeat(4097)),
        ChangedLines("\0".into()),
        ChangedLines("".into()),
    ] {
        assert_eq!(run(bad).unwrap_err().kind, ErrorKind::InvalidInput);
    }
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[test]
fn recursive_catalog_keeps_literal_paths_and_binds_preview_to_the_selected_tree() {
    use revgrove_git::TreeKind;
    let s = Sample::new();
    s.commit("目录/一/-得到 [x].txt", b"one", "one");
    let chosen = s.commit("目录/二/-得到 [x].txt", b"two", "two");
    s.commit("目录/一/-得到 [x].txt", b"changed", "later");
    fs::write(s.root.join("local-only"), b"outside").unwrap();
    let repo = s.open();
    let tree = repo.tree_catalog(&chosen, &s.token).unwrap();
    assert_eq!(tree.commit, chosen);
    let head = repo.head_tree_catalog(&s.token).unwrap();
    assert_ne!(head.commit, chosen);
    let one = head.matching_files("一 得 xT", 8, &s.token).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(
        head.entries[one[0]].path,
        std::path::Path::new("目录/一/-得到 [x].txt")
    );
    assert_eq!(head.matching_files("得到", 1, &s.token).unwrap().len(), 1);
    assert_eq!(head.matching_files("", 10, &s.token).unwrap().len(), 2);
    assert!(
        head.matching_files("no-match", 10, &s.token)
            .unwrap()
            .is_empty()
    );
    assert_eq!(head.matching_files(r"目录\一", 3, &s.token).unwrap(), one);
    assert!(!tree.truncated);
    assert_eq!(tree.entries.len(), 5);
    assert_eq!(
        tree.entries
            .iter()
            .filter(|e| e.kind == TreeKind::Directory)
            .count(),
        3
    );
    for (path, bytes) in [
        ("目录/一/-得到 [x].txt", b"one"),
        ("目录/二/-得到 [x].txt", b"two"),
    ] {
        let e = tree
            .entries
            .iter()
            .find(|e| e.path == std::path::Path::new(path))
            .unwrap();
        assert_eq!(e.kind, TreeKind::File);
        assert_eq!(e.size, None);
        assert_eq!(repo.revision_file(e, &s.token).unwrap().bytes, bytes);
    }
    for bad in ["HEAD", "--help", &chosen[..8]] {
        assert_eq!(
            repo.tree_catalog(bad, &s.token).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
    }
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        head.matching_files("x", 1, &cancel).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(
        repo.tree_catalog(&chosen, &cancel).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(s.git(&["status", "--porcelain"]), "?? local-only");
}

#[test]
fn branch_distances_follow_both_tracking_kinds_and_recheck_cached_tips() {
    use revgrove_git::{BRANCH_DISTANCE_BATCH, BranchDistance::*, BranchDistanceCache};
    let s = Sample::new();
    let base = s.commit("base", b"base", "base");
    s.git(&["switch", "-qc", "topic"]);
    let topic_id = s.commit("topic", b"one", "other");
    s.git(&["switch", "-q", "main"]);
    s.commit("main", b"one", "first");
    let main_id = s.commit("main", b"two", "second");
    s.git(&["tag", "topic", &main_id]);
    s.git(&["branch", "synced", &main_id]);
    s.git(&["config", "remote.demo.url", "./never-contact"]);
    s.git(&[
        "config",
        "remote.demo.fetch",
        "+refs/heads/*:refs/remotes/demo/mapped/*",
    ]);
    for (name, remote, target) in [
        ("main", ".", "topic"),
        ("topic", "demo", "team"),
        ("synced", "demo", "team"),
    ] {
        s.git(&["config", &format!("branch.{name}.remote"), remote]);
        s.git(&[
            "config",
            &format!("branch.{name}.merge"),
            &format!("refs/heads/{target}"),
        ]);
    }
    let remote_name = "refs/remotes/demo/mapped/team";
    s.git(&["update-ref", remote_name, &main_id]);
    s.git(&["update-ref", "refs/remotes/demo/mapped/alias", &main_id]);
    let repo = s.open();
    let refs = repo.refs(&s.token).unwrap();
    let find = |full: &str| refs.iter().find(|r| r.full_name == full).unwrap();
    let main = find("refs/heads/main");
    let topic = find("refs/heads/topic");
    let synced = find("refs/heads/synced");
    let remote = find(remote_name);
    let tag = find("refs/tags/topic");
    let pairs = [
        (main, topic),
        (topic, remote),
        (synced, remote),
        (topic, tag),
    ];
    let cache = BranchDistanceCache::default();
    let read = || cache.read(&repo, &pairs, &s.token).unwrap();
    let expected = [
        Counts {
            ahead: 2,
            behind: 1,
        },
        Counts {
            ahead: 1,
            behind: 2,
        },
        Counts {
            ahead: 0,
            behind: 0,
        },
        Changed,
    ];
    assert_eq!(read(), expected);
    assert_eq!(read(), expected);
    let cancelled = CancelToken::new();
    cancelled.cancel();
    assert_eq!(
        cache.read(&repo, &pairs, &cancelled).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert!(
        cache
            .read(&repo, &[(main, topic); BRANCH_DISTANCE_BATCH + 1], &s.token)
            .is_err()
    );
    // A config-only remap to the same object must invalidate just that row.
    s.git(&["config", "branch.topic.merge", "refs/heads/alias"]);
    assert_eq!(read(), [expected[0], Changed, expected[2], Changed]);
    s.git(&["config", "branch.topic.merge", "refs/heads/team"]);
    let shallow = repo.common_dir.join("shallow");
    fs::write(&shallow, format!("{base}\n")).unwrap();
    assert_eq!(read(), [Shallow; 4]);
    fs::remove_file(shallow).unwrap();
    s.git(&["update-ref", &format!("refs/replace/{topic_id}"), &base]);
    assert_eq!(read(), [Rewritten; 4]);
    s.git(&["update-ref", "-d", &format!("refs/replace/{topic_id}")]);
    assert_eq!(read(), expected);
    s.git(&["update-ref", "-d", remote_name]);
    assert_eq!(read(), [expected[0], Changed, Changed, Changed]);
    s.git(&["update-ref", "refs/heads/topic", &base]);
    assert_eq!(read(), [Changed; 4]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), main_id);
}

#[test]
fn branch_upstream_checks_exact_tips_and_mapping_for_any_local_branch() {
    let s = Sample::new();
    let base = s.commit("base", b"base", "common");
    let head = s.commit("main", b"head", "current");
    s.git(&["branch", "topic", &base]);
    s.git(&["tag", "topic", &head]);
    s.git(&["tag", "demo/follow", &head]);
    s.git(&["config", "remote.demo.url", "./uncontacted"]);
    s.git(&[
        "config",
        "remote.demo.fetch",
        "+refs/heads/*:refs/remotes/demo/*",
    ]);
    s.git(&["config", "branch.topic.remote", "demo"]);
    s.git(&["config", "branch.topic.merge", "refs/heads/follow"]);
    s.git(&["config", "branch.main.remote", "."]);
    s.git(&["config", "branch.main.merge", "refs/heads/topic"]);
    let remote = "refs/remotes/demo/follow";
    s.git(&["update-ref", remote, &head]);
    s.git(&["update-ref", "refs/remotes/demo/other", &head]);
    let repo = s.open();
    let read = |full: &str| {
        repo.refs(&s.token)
            .unwrap()
            .into_iter()
            .find(|r| r.full_name == full)
            .unwrap()
    };
    let main = read("refs/heads/main");
    let topic = read("refs/heads/topic");
    let follow = read(remote);
    let check = |a: &revgrove_git::Ref, b: &revgrove_git::Ref| {
        repo.matches_branch_upstream(a, b, &s.token).unwrap()
    };
    assert!(main.current && !topic.current);
    assert!(check(&main, &topic));
    assert!(check(&topic, &follow));
    assert!(!check(&topic, &read("refs/tags/demo/follow")));
    assert!(!check(&read("refs/tags/topic"), &follow));
    assert!(!check(&follow, &topic));
    assert!(!check(&topic, &topic));
    // The alternative upstream even has the same OID as the original.
    s.git(&["config", "branch.topic.merge", "refs/heads/other"]);
    assert!(!check(&topic, &follow));
    assert!(check(&topic, &read("refs/remotes/demo/other")));
    s.git(&["config", "branch.topic.merge", "refs/heads/follow"]);
    s.git(&["update-ref", remote, &base]);
    assert!(!check(&topic, &follow));
    let equal = read(remote);
    assert_eq!(equal.id, topic.id);
    assert!(check(&topic, &equal));
    s.git(&["update-ref", "refs/heads/topic", &head]);
    assert!(!check(&topic, &equal));
    assert!(!check(&main, &topic));
    let moved = read("refs/heads/topic");
    assert!(check(&moved, &equal));
    s.git(&["update-ref", "-d", remote]);
    assert!(!check(&moved, &equal));
    s.git(&["update-ref", "-d", "refs/heads/topic"]);
    assert!(!check(&main, &moved));
    assert_eq!(s.git(&["symbolic-ref", "HEAD"]), main.full_name);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
}

#[test]
fn current_and_upstream_follows_configured_heads_without_unrelated_refs() {
    let s = Sample::new();
    let root = s.commit("root", b"one", "root");
    s.git(&["switch", "-qc", "topic"]);
    let upstream = s.commit("source", b"upstream", "only on upstream");
    s.git(&["switch", "-qc", "other", &root]);
    let unrelated = s.commit("outside", b"unrelated", "unrelated");
    s.git(&["switch", "-q", "main"]);
    let local = s.commit("local", b"main", "only on current");
    let repo = s.open();
    let run = |scope, search, offset, limit| {
        let mut ids = Vec::new();
        let page = repo.history_page(
            &HistoryQuery {
                scope,
                search,
                ..Default::default()
            },
            offset,
            limit,
            &s.token,
            |c| ids.push(c.id),
        )?;
        Ok::<_, revgrove_git::Error>((ids, page))
    };
    let pair = || run(HistoryScope::CurrentWithUpstream, None, 0, 20);
    assert!(pair().unwrap_err().message.contains("未设置上游"));
    assert_eq!(
        run(HistoryScope::Current, None, 0, 20).unwrap().0,
        vec![local.clone(), root.clone()]
    );
    s.git(&["config", "branch.main.remote", "."]);
    s.git(&["config", "branch.main.merge", "refs/heads/topic"]);
    let (ids, local_pair) = pair().unwrap();
    assert_eq!(local_pair.upstream.unwrap().name, "refs/heads/topic");
    assert_eq!(ids.len(), 3);
    assert!(
        ids.contains(&local)
            && ids.contains(&upstream)
            && ids.contains(&root)
            && !ids.contains(&unrelated)
    );
    s.git(&["config", "branch.main.remote", "origin"]);
    s.git(&["config", "branch.main.merge", "refs/heads/开发"]);
    s.git(&["config", "remote.origin.url", "./uncontacted"]);
    s.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/mapped/*",
    ]);
    let full = "refs/remotes/origin/mapped/开发";
    s.git(&["update-ref", "refs/remotes/origin/开发", &unrelated]);
    s.git(&["update-ref", full, &upstream]);
    let (all, page) = pair().unwrap();
    assert_eq!(all, ids);
    let ends = page.upstream.unwrap();
    assert_eq!(ends.name, full);
    assert_eq!(ends.head, local);
    assert_eq!(ends.id, upstream);
    let (found, meta) = run(
        HistoryScope::CurrentWithUpstream,
        Some(HistorySearch::Message("on upstream".into())),
        0,
        5,
    )
    .unwrap();
    assert_eq!(found, std::slice::from_ref(&upstream));
    assert_eq!(meta.upstream.as_ref(), Some(&ends));
    let (next, part) = run(HistoryScope::CurrentWithUpstream, None, 1, 1).unwrap();
    assert_eq!(next, all[1..2]);
    assert_eq!(part.upstream.as_ref(), Some(&ends));
    s.git(&["update-ref", full, &local]);
    let (same, meta) = pair().unwrap();
    assert_eq!(same.len(), 2);
    assert_eq!(meta.upstream.unwrap().id, local);
    s.git(&["update-ref", "-d", full]);
    assert!(pair().unwrap_err().message.contains("不存在"));
    s.git(&["switch", "-q", "--detach"]);
    assert!(pair().is_err());
    let inactive = s.open();
    let detached = inactive
        .history_page(
            &HistoryQuery {
                scope: HistoryScope::CurrentWithUpstream,
                ..Default::default()
            },
            0,
            5,
            &s.token,
            |_| {},
        )
        .unwrap_err();
    assert!(detached.message.contains("分离"));
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

fn refs(exclude: bool, names: &[&str]) -> HistoryScope {
    HistoryScope::References {
        exclude,
        names: names
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into(),
    }
}

#[test]
fn ref_filter_preserves_shared_ancestors_exact_labels_and_empty_walks() {
    let s = Sample::new();
    let root = s.commit("seed", b"root", "root");
    s.git(&["switch", "-qc", "开发/一"]);
    let topic = s.commit("目录/-测试 [x]", b"topic", "topic");
    s.git(&["update-ref", "refs/remotes/origin/开发/一", &topic]);
    s.git(&["switch", "-q", "main"]);
    let main = s.commit("other", b"main", "main");
    s.git(&["tag", "-a", "开发/一", "-m", "annotated", &main]);
    let repo = s.open();
    let run = |scope, search, offset, limit| {
        let mut result = Vec::new();
        let page = repo.history_page(
            &HistoryQuery {
                scope,
                search,
                ..Default::default()
            },
            offset,
            limit,
            &s.token,
            |c| result.push(c),
        )?;
        Ok::<_, revgrove_git::Error>((page, result))
    };
    let all = [
        "refs/heads/main",
        "refs/heads/开发/一",
        "refs/remotes/origin/开发/一",
        "refs/tags/开发/一",
    ];
    let topic_only = refs(false, &[all[1]]);
    let (page, first) = run(topic_only.clone(), None, 0, 1).unwrap();
    assert_eq!(first[0].id, topic);
    assert_eq!(first[0].decorations, ["开发/一"]);
    assert_eq!(page.next.as_ref(), Some(&root));
    assert_eq!(run(topic_only.clone(), None, 1, 1).unwrap().1[0].id, root);
    let pair = refs(false, &[all[1], all[3]]);
    let (_, both) = run(pair.clone(), None, 0, 20).unwrap();
    assert_eq!(both.len(), 3);
    assert_eq!(both[2].id, root);
    assert_eq!(
        both.iter().find(|r| r.id == main).unwrap().decorations,
        ["tag: 开发/一"]
    );
    assert_eq!(repo.history_stats(&pair, 10, &s.token).unwrap().commits, 3);
    let (_, left) = run(refs(true, &[all[1], all[2]]), None, 0, 20).unwrap();
    assert_eq!(
        left.iter().map(|c| &c.id).collect::<Vec<_>>(),
        [&main, &root]
    );
    assert!(run(refs(true, &all), None, 0, 20).unwrap().1.is_empty());
    assert!(
        run(refs(false, &["refs/heads/gone"]), None, 0, 20)
            .unwrap()
            .1
            .is_empty()
    );
    assert_eq!(
        run(refs(false, &["--all"]), None, 0, 1).unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    let (_, paths) = run(
        topic_only.clone(),
        Some(HistorySearch::Path("目录/-测试 [x]".into())),
        0,
        10,
    )
    .unwrap();
    assert_eq!(paths[0].id, topic);
    s.git(&["update-ref", all[1], &root]);
    assert_eq!(run(topic_only, None, 0, 10).unwrap().1[0].id, root);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), main);
}

#[test]
fn detached_tip_survives_reference_exclusion_and_large_inputs_are_not_command_arguments() {
    let s = Sample::new();
    let root = s.commit("seed", b"root", "root");
    s.git(&["switch", "-q", "--detach"]);
    let head = s.commit("other", b"other", "detached");
    let repo = s.open();
    let mut input = String::new();
    let mut names = Vec::new();
    for i in 0..820 {
        use std::fmt::Write;
        let name = format!("refs/heads/test/topic-{i:04}");
        writeln!(input,"commit {name}\ncommitter User <u@example.invalid> {} +0000\ndata 4\nitem\nfrom {root}\n",1700000000+i).unwrap();
        names.push(name);
    }
    input.push_str("done\n");
    revgrove_git::run_operation(
        repo.command("fast-import").args(["--quiet", "--done"]),
        Some(input.as_bytes()),
        &s.token,
    )
    .unwrap();
    let included = HistoryScope::References {
        exclude: false,
        names: names.clone().into(),
    };
    let mut ids = Vec::new();
    repo.history_page(
        &HistoryQuery {
            scope: included,
            ..Default::default()
        },
        0,
        1000,
        &s.token,
        |c| ids.push(c.id),
    )
    .unwrap();
    assert_eq!(ids.len(), 821);
    assert_eq!(ids.last(), Some(&root));
    assert!(!ids.contains(&head));
    names.push("refs/heads/main".to_owned());
    let excluded = HistoryScope::References {
        exclude: true,
        names: names.into(),
    };
    let mut ids = Vec::new();
    repo.history_page(
        &HistoryQuery {
            scope: excluded,
            ..Default::default()
        },
        0,
        10,
        &s.token,
        |c| ids.push(c.id),
    )
    .unwrap();
    assert_eq!(ids, [head, root]);
}

#[test]
fn wide_merge_preserves_parent_order_and_reports_partial_columns() {
    use revgrove_git::{HISTORY_LINK_LIMIT as LIMIT, run_operation};
    use std::{collections::HashSet, fmt::Write};

    let s = Sample::new();
    let root = s.commit("seed", b"seed", "root");
    let index = fs::read(s.root.join(".git/index")).unwrap();
    let repo = s.open();
    // All siblings share a tree. Unique messages and ordered marks let us
    // check the actual metadata on both sides of each 160-OID batch boundary.
    let mut input = String::new();
    let author = "committer Fixture <fixture@example.invalid> 1700000000 +0000";
    for i in 1..=LIMIT + 1 {
        let subject = format!("peer-{i:04}");
        writeln!(
            input,
            "commit refs/heads/{subject}\nmark :{i}\n{author}\ndata {}\n{subject}\nfrom {root}\n",
            subject.len()
        )
        .unwrap();
    }
    writeln!(
        input,
        "commit refs/heads/wide\n{author}\ndata 4\nwide\nfrom :1"
    )
    .unwrap();
    for i in 2..=LIMIT + 1 {
        writeln!(input, "merge :{i}").unwrap();
    }
    input.push_str("\ndone\n");
    let mut import = repo.command("fast-import");
    import
        .args(["--quiet", "--done"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", s.dir.join("none"));
    run_operation(&mut import, Some(input.as_bytes()), &s.token).unwrap();

    let base = repo.history_relations(&root, &s.token).unwrap();
    assert!(base.children_truncated && base.refs_truncated && !base.parents_truncated);
    let (items, partial) = repo.history_neighbours(&root, true, &s.token).unwrap();
    assert!(partial);
    assert_eq!(items, base.children);
    assert_eq!(base.refs.len(), LIMIT);
    let children: HashSet<_> = base.children.iter().map(|c| &c.id).collect();
    assert_eq!(children.len(), LIMIT);
    assert!(base.children.iter().all(|c| c.subject.starts_with("peer-")));
    let tip = s.git(&["rev-parse", "refs/heads/wide"]);
    let [left, right] = repo.comparison_candidates(&root, &tip, &s.token).unwrap();
    assert_eq!(left.total, 0);
    assert!(left.commits.is_empty() && !left.truncated);
    assert_eq!(right.total, LIMIT + 2);
    assert!(right.truncated);
    assert_eq!(right.commits.len(), LIMIT);
    assert!(right.commits.iter().all(|c| c.subject.starts_with("peer-")));
    let tail = repo
        .comparison_candidate_page(&root, &tip, LIMIT, &s.token)
        .unwrap();
    assert_eq!(tail.commits.len(), 1);
    assert_eq!(right.next.as_ref(), Some(&tail.commits[0].id));
    assert!(!tail.truncated && tail.next.is_none());
    assert!(!right.commits.iter().any(|c| c.id == tail.commits[0].id));
    let merge = repo.history_relations(&tip, &s.token).unwrap();
    assert!(merge.parents_truncated && !merge.children_truncated && !merge.refs_truncated);
    let (items, partial) = repo.history_neighbours(&tip, false, &s.token).unwrap();
    assert!(partial);
    assert_eq!(items, merge.parents);
    assert_eq!(merge.parents.len(), LIMIT);
    for (i, parent) in merge.parents.iter().enumerate() {
        assert_eq!(parent.subject, format!("peer-{:04}", i + 1));
    }
    assert_eq!(s.git(&["rev-parse", "HEAD"]), root);
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), index);
}

#[test]
fn all_direct_neighbours_annotated_tags_and_tips_without_touching_edits() {
    let s = Sample::new();
    let root = s.commit("说明.txt", b"base", "共同祖先");
    s.git(&["switch", "-qc", "主题"]);
    let topic = s.commit("主题.txt", b"side", "侧线");
    s.git(&["tag", "-a", "中文-v1", "-m", "里程碑"]);
    s.git(&["update-ref", "refs/remotes/origin/主题", &topic]);
    s.git(&["switch", "-q", "main"]);
    let main = s.commit("main", b"main", "主线");
    s.git(&["merge", "--no-ff", "--no-gpg-sign", "-qm", "合并", "主题"]);
    let merge = s.git(&["rev-parse", "HEAD"]);
    let after = s.commit("after", b"after", "合并之后");
    // Independent edits and staging must survive every lookup.
    fs::write(s.root.join("main"), b"stage me").unwrap();
    s.git(&["add", "main"]);
    fs::write(s.root.join("main"), b"manual edit").unwrap();
    let index = fs::read(s.root.join(".git/index")).unwrap();

    let repo = s.open();
    let selected = repo.history_relations(&merge, &s.token).unwrap();
    assert_eq!(selected.commit.subject, "合并");
    assert_eq!(selected.parents.len(), 2);
    assert_eq!(selected.parents[0].id, main);
    assert_eq!(selected.parents[1].id, topic);
    assert_eq!(selected.children[0].id, after);
    for (children, expected) in [(false, &selected.parents), (true, &selected.children)] {
        let (items, partial) = repo.history_neighbours(&merge, children, &s.token).unwrap();
        assert!(!partial);
        assert_eq!(&items, expected);
    }
    assert!(
        repo.history_neighbours(&root, false, &s.token)
            .unwrap()
            .0
            .is_empty()
    );
    assert!(!selected.children_truncated && !selected.parents_truncated);
    let base = repo.history_relations(&root, &s.token).unwrap();
    assert_eq!(base.children.len(), 2);
    assert!(base.children.iter().any(|c| c.id == topic));
    assert!(base.children.iter().any(|c| c.id == main));
    assert!(base.parents.is_empty());
    let branch = repo
        .history_relations(&topic.to_uppercase(), &s.token)
        .unwrap();
    assert_eq!(branch.children.len(), 1);
    assert_eq!(branch.children[0].id, merge);
    assert_eq!(branch.parents[0].id, root);
    assert_eq!(branch.refs.len(), 4);
    assert!(
        branch
            .refs
            .iter()
            .any(|r| r.id == topic && r.name == "中文-v1" && r.kind == RefKind::Tag)
    );
    assert!(
        branch
            .refs
            .iter()
            .any(|r| r.id == topic && r.kind == RefKind::Remote)
    );
    assert!(
        branch
            .refs
            .last()
            .is_some_and(|r| r.id == after && r.current)
    );
    assert!(!branch.refs_truncated);
    let head = repo.history_relations(&after, &s.token).unwrap();
    assert!(head.children.is_empty());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), after);
    assert_eq!(fs::read(s.root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(s.root.join("main")).unwrap(), b"manual edit");
}

#[test]
fn id_lookup_handles_unique_abbreviations_literal_changes_and_filtered_walks() {
    let s = Sample::new();
    let first = s.commit("目录/-x", b"first", "plain");
    let changed = s.commit("目录/-x", "first\n--text [x].* 特征".as_bytes(), "changed");
    let same = s.commit(
        "目录/-x",
        "--text [x].* 特征\nsecond".as_bytes(),
        "moved only",
    );
    let last = s.commit("目录/-x", b"last", "removed");
    s.git(&["branch", &changed[..10], &same]);
    s.git(&["tag", "-a", "pointer", "-m", "annotated", &changed]);
    let tag_object = s.git(&["rev-parse", "pointer"]);
    let repo = s.open();
    let run = |search, offset| {
        let mut ids = Vec::new();
        let page = repo.history_page(
            &HistoryQuery {
                search: Some(search),
                scope: HistoryScope::Tip(first.clone()),
                order: HistoryOrder::Topo,
                ..Default::default()
            },
            offset,
            1,
            &s.token,
            |c| ids.push(c.id),
        )?;
        assert!(page.next.is_none());
        Ok::<_, revgrove_git::Error>(ids)
    };
    for id in [&changed[..10], &changed, &changed.to_uppercase()] {
        assert_eq!(
            run(HistorySearch::Id(id.into()), 0).unwrap(),
            std::slice::from_ref(&changed)
        );
        assert!(run(HistorySearch::Id(id.into()), 1).unwrap().is_empty());
    }
    assert!(run(HistorySearch::Id(tag_object), 0).unwrap().is_empty());
    assert!(
        run(HistorySearch::Id("0000000000".into()), 0)
            .unwrap()
            .is_empty()
    );
    assert!(
        run(HistorySearch::Changes("--text [x].* 特征".into()), 0)
            .unwrap()
            .is_empty()
    );
    let query = HistoryQuery {
        search: Some(HistorySearch::Changes("--text [x].* 特征".into())),
        ..Default::default()
    };
    let mut result = Vec::new();
    let page = repo
        .history_page(&query, 0, 1, &s.token, |c| result.push(c.id))
        .unwrap();
    assert_eq!(page.next.as_deref(), Some(changed.as_str()));
    repo.history_page(&query, 1, 1, &s.token, |c| result.push(c.id))
        .unwrap();
    assert_eq!(result, [last, changed]);
    for bad in [
        HistorySearch::Changes("".into()),
        HistorySearch::Changes("x\n--ext-diff".into()),
        HistorySearch::Changes("x".repeat(4097)),
        HistorySearch::Id("--all".into()),
        HistorySearch::Id("abc123".into()),
        HistorySearch::Id("head^{commit}".into()),
    ] {
        assert_eq!(run(bad, 0).unwrap_err().kind, ErrorKind::InvalidInput);
    }
}

#[test]
fn detached_history_works_and_lookup_stops_on_bad_id_or_cancellation() {
    let s = Sample::new();
    let tip = s.commit("seed", b"t", "root");
    s.git(&["switch", "-q", "--detach"]);
    let child = s.commit("seed", b"new", "detached");
    let repo = s.open();
    let refs = repo.history_relations(&tip, &s.token).unwrap();
    assert_eq!(refs.children.len(), 1);
    assert_eq!(
        repo.history_neighbours(&tip, true, &s.token).unwrap().0,
        refs.children
    );
    assert_eq!(refs.children[0].id, child);
    for id in ["HEAD", "--all", &tip[..7]] {
        assert_eq!(
            repo.history_neighbours(id, false, &s.token)
                .unwrap_err()
                .kind,
            ErrorKind::InvalidInput
        );
        assert_eq!(
            repo.history_relations(id, &s.token).unwrap_err().kind,
            ErrorKind::InvalidInput
        );
    }
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(
        repo.history_relations(&tip, &token).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(
        repo.history_neighbours(&tip, true, &token)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}
