//! Local previews only. Parse an allowlisted fetch address, discard the
//! original, and construct HTTPS links from known routes. No shell or HTTP.
use super::{Config, quiet, sanitized};
use crate::{CancelToken, Error, ErrorKind, Repository, Result, is_oid, process};
use std::{collections::BTreeSet, fmt, fmt::Write};

pub struct HostedLinks {
    pub project: String,
    pub commit: String,
    pub request: Option<String>,
    pub issues: Vec<(String, String)>,
}
impl fmt::Debug for HostedLinks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedLinks")
            .field("issues", &self.issues.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Host {
    GitHub,
    GitLab,
}

fn project(raw: &str) -> Option<(Host, String)> {
    if raw.len() > 512 || !raw.is_ascii() || raw.contains(['\\', '%', '?', '#']) {
        return None;
    }
    let (name, route) = if let Some(rest) = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("ssh://git@"))
    {
        rest.split_once('/')?
    } else {
        raw.strip_prefix("git@")?.split_once(':')?
    };
    let (host, authority) = if name.eq_ignore_ascii_case("github.com") {
        (Host::GitHub, "github.com")
    } else if name.eq_ignore_ascii_case("gitlab.com") {
        (Host::GitLab, "gitlab.com")
    } else {
        return None;
    };
    let route = route.strip_suffix('/').unwrap_or(route);
    let route = route.strip_suffix(".git").unwrap_or(route);
    let segments = route.split('/').collect::<Vec<_>>();
    if segments.len() < 2
        || (host == Host::GitHub && segments.len() != 2)
        || segments.iter().any(|s| {
            s.is_empty()
                || matches!(*s, "." | ".." | "-")
                || s.contains("..")
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        })
    {
        return None;
    }
    Some((host, format!("{authority}/{route}")))
}

fn encode_branch(branch: &str) -> Option<String> {
    if branch.is_empty()
        || branch.len() > 1024
        || branch.chars().any(char::is_control)
        || branch
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return None;
    }
    let mut out = String::new();
    for b in branch.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    Some(out)
}

// Recognize local #123 issue references and GitLab !123 merge requests.
// Reject substrings of URLs, cross-project references and mixed identifiers.
fn references(message: &str) -> Vec<(char, u32)> {
    let mut result = Vec::new();
    for (index, sigil) in message.match_indices(['#', '!']) {
        if message[..index].chars().next_back().is_some_and(|c| {
            c.is_ascii()
                && !(c.is_ascii_whitespace() || matches!(c, '(' | '[' | '{' | ',' | ';' | ':'))
        }) {
            continue;
        }
        let tail = &message[index + 1..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=10).contains(&digits)
            || tail.starts_with('0')
            || tail[digits..]
                .bytes()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            continue;
        }
        if let Ok(number) = tail[..digits].parse::<u32>() {
            let item = (if sigil == "#" { '#' } else { '!' }, number);
            if !result.contains(&item) {
                result.push(item);
            }
        }
        if result.len() == 32 {
            break;
        }
    }
    result
}

impl Host {
    fn render(
        self,
        project: String,
        id: &str,
        branch: Option<&str>,
        items: &[(char, u32)],
    ) -> HostedLinks {
        let base = format!("https://{project}");
        let prefix = if self == Self::GitLab {
            format!("{base}/-")
        } else {
            base.clone()
        };
        let request = branch.and_then(encode_branch).map(|branch| match self {
            Self::GitHub => format!("{base}/compare/{branch}?expand=1"),
            Self::GitLab => {
                format!("{prefix}/merge_requests/new?merge_request%5Bsource_branch%5D={branch}")
            }
        });
        let issues = items
            .iter()
            .filter_map(|(sigil, n)| match *sigil {
                '#' => Some((format!("议题 #{n}"), format!("{prefix}/issues/{n}"))),
                '!' if self == Self::GitLab => Some((
                    format!("合并请求 !{n}"),
                    format!("{prefix}/merge_requests/{n}"),
                )),
                _ => None,
            })
            .collect();
        HostedLinks {
            project,
            commit: format!("{prefix}/commit/{id}"),
            request,
            issues,
        }
    }
}

impl Repository {
    pub fn hosted_links(
        &self,
        oid: &str,
        message: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<HostedLinks>> {
        cancel.check()?;
        if !is_oid(oid) {
            return Err(Error::new(ErrorKind::InvalidInput, "请选择完整提交 ID"));
        }
        let config = Config::read(self, true, cancel)?;
        let mut branch = self.command("symbolic-ref");
        quiet(&mut branch);
        let raw = process::capture(branch.args(["--quiet", "HEAD"]), cancel, &[0, 1])
            .map_err(sanitized)?;
        let branch = std::str::from_utf8(&raw)
            .ok()
            .and_then(|s| s.trim_end_matches(['\r', '\n']).strip_prefix("refs/heads/"));
        let items =
            references(&message[..message.floor_char_boundary(message.len().min(32 * 1024))]);
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        let origin = config.remotes.get("origin");
        let rest = config
            .remotes
            .iter()
            .filter(|(name, _)| name.as_str() != "origin")
            .map(|(_, r)| r);
        for remote in origin.into_iter().chain(rest) {
            cancel.check()?;
            // Never parser-fallback to a redacted display address. It may
            // have concealed credentials or query parameters.
            if remote.special {
                continue;
            }
            let [url] = remote.url.as_slice() else {
                continue;
            };
            if let Some((host, route)) = project(url)
                && seen.insert(route.clone())
            {
                out.push(host.render(route, oid, branch, &items));
                if out.len() == 16 {
                    break;
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{Host, project, references};
    #[test]
    fn exact_authority_and_safe_repository_segments_only() {
        for url in [
            "https://github.com.evil.invalid/org/project",
            "https://github.com@evil.invalid/a/b",
            "https://user:secret@github.com/a/b",
            "https://gitlab.com/a/b?token=secret",
            "https://gitlab.com/a/b#extra",
            "https://github.com:8443/a/b",
            "http://github.com/a/b",
            "ssh://user@gitlab.com/a/b",
            "git@evil.invalid:a/b",
            "https://github.com/a/b/extra",
            "https://github.com/a/%2e%2e",
            "https://gitlab.com/a/../b",
            "https://gitlab.com/a/-/edit",
            "https://gitlab.com/a//b",
            "https://github.com/a/b\n",
            "https://gitlab.com/a\\group/b",
            "https://github.com/org/./",
            "file:///a/b",
            "ext::invalid",
        ] {
            assert!(project(url).is_none());
        }
        for url in [
            "https://github.com/org/repo.git",
            "git@GitHub.com:org/repo",
            "ssh://git@github.com/org/repo.git/",
        ] {
            assert!(
                matches!(project(url),Some((Host::GitHub,path)) if path=="github.com/org/repo")
            );
        }
        assert!(
            matches!(project("git@gitlab.com:a/sub/repo.git"),Some((Host::GitLab,path)) if path=="gitlab.com/a/sub/repo")
        );
    }

    #[test]
    fn only_local_numeric_references_and_encoded_branch_are_rendered() {
        let items = references(
            "修复 #42 (#42) !9 #0 #1abc owner/repo#2 https://a.invalid/#3 #99999999999 #7",
        );
        assert_eq!(items, [('#', 42), ('!', 9), ('#', 7)]);
        let gh = Host::GitHub.render(
            "github.com/org/repo".into(),
            &"a".repeat(40),
            Some("topic/中文#x&y+%"),
            &items,
        );
        assert_eq!(
            gh.request.as_deref(),
            Some(
                "https://github.com/org/repo/compare/topic%2F%E4%B8%AD%E6%96%87%23x%26y%2B%25?expand=1"
            )
        );
        assert_eq!(gh.issues.len(), 2);
        assert_eq!(gh.issues[0].1, "https://github.com/org/repo/issues/42");
        let gl = Host::GitLab.render(
            "gitlab.com/org/sub/repo".into(),
            &"a".repeat(64),
            Some("x/y"),
            &items,
        );
        assert_eq!(
            gl.request.as_deref(),
            Some(
                "https://gitlab.com/org/sub/repo/-/merge_requests/new?merge_request%5Bsource_branch%5D=x%2Fy"
            )
        );
        assert_eq!(
            gl.issues[1].1,
            "https://gitlab.com/org/sub/repo/-/merge_requests/9"
        );
        assert!(!format!("{gl:?}").contains("gitlab.com"));
        assert!(
            Host::GitHub
                .render("github.com/o/p".into(), "abc", None, &[])
                .request
                .is_none()
        );
    }
}
