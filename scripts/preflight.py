"""Review a working tree or prospective initial index locally. No Git writes or network operations."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
PRIVATE = {".git", ".toolchain", ".local", ".upgrade", "target", "dist", "__pycache__", "node_modules"}
ASSETS = {"assets/revgrove.ico": b"\0\0\1\0", "assets/revgrove.png": b"\x89PNG\r\n\x1a\n"}
BINARY = {".zip", ".7z", ".tar", ".gz", ".exe", ".dll", ".pdb", ".log", ".bundle",
          ".pfx", ".p12", ".key", ".pem", ".kdbx", ".sqlite", ".db", ".bak", ".dmp"}
RULES = {
    "user profile path": r"(?i)(?:\b[a-z]:[/\\]+(?:users|documents and settings)[/\\]+|/(?:Users|home)/)[\w.% -]+[/\\]",
    "private IP": r"(?<![\d.])(?:10|192\.168|172\.(?:1[6-9]|2\d|3[01])|169\.254)\.(?:\d{1,3}\.){1,2}\d{1,3}(?![\d.])",
    "credential": r"(?:A(?:KIA|SIA)[A-Z0-9]{16}|gh[pousr]_[A-Za-z0-9]{32,}|github_pat_[\w]{50,}|glpat-[\w-]{18,}|xox[baprs]-[A-Za-z0-9-]{18,}|sk-(?:live-|proj-)[\w-]{24,})",
    "private key": r"(?m)^\s*-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----\s*$",
    "HTTP credentials": r"(?i)https?://[^/:\s]+:[^/@\s]+@",
    "long assigned credential": r"(?i)\b(?:auth_token|api[_-]?key|client_secret|password|passwd|access_token)\b\s*[:=]\s*[\x22\x27]?[-\w+./=]{22,}",
}
EMAIL = re.compile(r"(?i)([\w.+-]+)@([a-z0-9-]+(?:\.[a-z0-9-]+)+)")


def git(*args, optional=False, data=None):
    p = subprocess.run(["git", "--no-optional-locks", "-C", str(ROOT), *args],
                       input=data, capture_output=True, check=False)
    if p.returncode and not (optional and p.returncode == 1):
        raise RuntimeError(f"Git command failed ({args[0]})")
    return p.stdout


def inspect(name, data):
    if name in ASSETS:
        return [] if data.startswith(ASSETS[name]) else ["unexpected icon format"]
    try:
        text = data.decode("utf-8-sig")
    except UnicodeDecodeError:
        return ["non-UTF8 source"]
    # The redaction tests must contain recognizable rejected inputs. Exempt
    # only these synthetic URL fragments, never an entire test directory.
    if name.startswith("crates/") or name == "scripts/submodule-edit-smoke.ps1":
        text = re.sub(
            r"https://" r"(?:user|alice|a|private|credential):SECRET@(?:host|(?:fixture|host|example|bad)\.invalid)(?![\w.-])",
            "<test-url>", text)
    if name == "crates/git/src/remotes/hosted.rs":
        text = text.replace("https://" + "user:secret@" + "github.com/a/b", "<rejected-url>")
        text = text.replace("ssh://" + "user@" + "gitlab.com/a/b", "<rejected-url>")
    if name == "crates/git/tests/revision.rs":
        text = text.replace("https://" + "someone:example@" + "github.com/sample/reject.git", "<rejected-url>")
    if name == "scripts/submodule-edit-smoke.ps1":
        text = text.replace("https://" + "fixture:PRIVATE_TEST_ONLY@" + "unused.invalid/never.git", "<rejected-url>")
    found = [key for key, rx in RULES.items() if re.search(rx, text)]
    if "\x00" in text:
        found.append("binary payload")
    # Do not strip third-party author names or contact details from notices.
    if not name.startswith("docs/third-party/") and name != "docs/GPUI-LICENSE-APACHE":
        for prefix, domain in EMAIL.findall(text):
            if (domain.lower().endswith(".invalid") or domain.lower() in {"example.org", "example.com"}
                    or (prefix.lower() == "git" and domain.lower() in {"github.com", "gitlab.com"})):
                continue
            found.append("review contact address")
            break
    return found


def mit_text(data):
    """Check the prepared license form, without inferring who owns any rights."""
    try:
        text = data.decode("utf-8-sig").strip()
    except UnicodeDecodeError:
        return False
    header, marker, terms = text.partition("Permission is hereby granted")
    if not re.fullmatch(r"(?:The MIT License \(MIT\)|MIT License)\s+"
                        r"Copyright \(c\) [0-9]{4}(?:-[0-9]{4})? [^\r\n<>[\]]+\s*",
                        header.strip()):
        return False
    normalized = " ".join((marker + terms).split()).encode()
    return hashlib.sha256(normalized).hexdigest() == "fe2a9817987f862eaced948f0468c7f51d2fedfc48c5c505b246a49a3870e9a5"


def read_index(entries):
    raw = git("cat-file", "--batch", data=b"".join(x+b"\n" for x in entries.values()))
    pos = 0
    for name, expected in entries.items():
        end = raw.index(b"\n", pos)
        oid, kind, size = raw[pos:end].split()
        pos = end+1
        end = pos+int(size)
        if oid != expected or kind != b"blob" or raw[end:end+1] != b"\n":
            raise ValueError("Invalid index data")
        yield name, raw[pos:end]
        pos = end+1
    if pos != len(raw):
        raise ValueError("Unexpected trailing Git data")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--index", action="store_true", help="scan the exact bytes staged for a commit")
    ap.add_argument("--ready", action="store_true", help="check index, identity, MIT text and worktree consistency")
    opt = ap.parse_args()
    if any(os.environ.get(k) for k in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE")):
        raise RuntimeError("Start in an ordinary shell without Git path overrides.")
    if Path(os.fsdecode(git("rev-parse", "--show-toplevel").rstrip())).resolve() != ROOT:
        raise RuntimeError("Expected a standalone repository.")
    entries = {}
    for row in git("ls-files", "--stage", "-z").split(b"\0"):
        if row:
            fields, path = row.split(b"\t", 1)
            mode, oid, stage = fields.split()
            if mode not in (b"100644", b"100755") or stage != b"0":
                raise RuntimeError("Only ordinary unconflicted files may be exported.")
            entries[path.decode("utf8")] = oid
    staged = opt.index or opt.ready
    untracked = {n.decode("utf8") for n in git("ls-files", "--others", "--exclude-standard", "-z").split(b"\0") if n}
    proposed = set(entries) if staged else set(entries) | untracked
    if not proposed:
        raise RuntimeError("No files selected. The Git index may still be empty.")
    issues = []
    for name in sorted(proposed):
        path = Path(name)
        if (path.is_absolute() or ".." in path.parts or any(x.lower() in PRIVATE for x in path.parts)
                or path.suffix.lower() in BINARY or path.name.lower().startswith((".env", "handoff-"))
                or path.name.lower() in {"id_rsa", "id_ed25519", "credentials", "session.json"}
                or name.startswith(("docs/verification-", "docs/performance-"))):
            issues.append((name, "local artifact"))
        source = ROOT / path
        if not staged and (source.is_symlink() or not source.resolve().is_relative_to(ROOT) or not source.is_file()):
            issues.append((name, "not a regular local file"))
    for name, reason in issues:
        print(f"CHECK {name} ({reason})")
    if issues:
        return 1
    files = read_index(entries) if staged else ((n, (ROOT/n).read_bytes()) for n in sorted(proposed))
    license_ready = False
    for name, data in files:
        for reason in inspect(name, data):
            issues.append((name, reason))
        if name == "LICENSE":
            license_ready = mit_text(data)
    for required in set(ASSETS) | {"README.md", "Cargo.lock", "NOTICE.md", "docs/SourceGit-LICENSE", "docs/GPUI-LICENSE-APACHE"}:
        if required not in proposed:
            issues.append((required, "missing"))
    for name, reason in issues:
        print(f"CHECK {name} ({reason})")
    public_id = all(git("config", "--local", "--get", k, optional=True).strip()
                    for k in ("user.name", "user.email"))
    print(f"Scanned {len(proposed)} {'index' if staged else 'working tree'} files. Findings: {len(issues)}")
    print(f"Repository identity configured: {public_id}. MIT text present: {license_ready}.")
    if opt.ready and (not public_id or not license_ready or untracked or git("diff", "--name-only", "-z")):
        print("Not ready. Check identity, grant, staged content and unstaged edits.")
        return 1
    print("Local screening only. Review attribution, permissions and Git history separately.")
    return int(bool(issues))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (RuntimeError, ValueError, OSError) as exc:
        sys.exit(str(exc))
