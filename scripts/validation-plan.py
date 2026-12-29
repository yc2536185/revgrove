"""Content-based change planning for a working tree, including an unborn main."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
IGNORED = {'.git', '.local', '.toolchain', '.upgrade', 'target', 'dist', '__pycache__'}
CRATES = {'app': 'revgrove', **{f'crates/{name}': f'revgrove-{name}'
                                  for name in ('operations', 'git', 'diff', 'graph')}}
CRITICAL = {'app/src/main.rs', 'app/src/worker.rs', 'app/src/ui.rs', 'app/build.rs',
            'scripts/validation-plan.py', 'scripts/validate.ps1', 'scripts/acceptance-proof.ps1',
            'scripts/verify-acceptance.ps1', 'scripts/acceptance-child.ps1', 'scripts/WindowProbe.cs',
            'scripts/windows-acceptance.ps1', 'scripts/AcceptanceWorker.cs', 'scripts/env.ps1',
            'scripts/build.ps1', 'scripts/window-matrix.ps1', 'scripts/window-inputs.ps1',
            'scripts/sourcegit-scope.json', 'scripts/verify-release.ps1', 'crates/operations/src/lib.rs',
            'crates/git/src/lib.rs', 'crates/git/src/process.rs', 'crates/git/src/process_trace.rs',
            'crates/git/src/identity.rs', 'crates/operations/src/protected_path.rs',
            'crates/operations/tests/support/fixture.rs'}
# Boundaries are intentionally conservative. One matching integration target
# runs completely: individual test filters must not silently select zero tests.
OPERATIONS = {
    'checkout': ('checkout', 'checkout checkout-advance checkout-identity checkout-restart checkout-direct branch-double branch-double-readonly sidebar-gestures'),
    'worktree': ('worktree', 'worktree worktree-filters worktree-sort worktree-parity linked-open checkout-identity worktree-move-draft'),
    'stash': ('stash', 'stash recovery'),
    'stashes': ('stash', 'stash recovery'),
    'reset': ('reset', 'reset checkout-direct'),
    'references': ('refs', 'reference-review ref-browser branch-results checkout-identity'),
    'gitflow': ('refs', 'gitflow'),
    'repository_settings': ('refs', 'repository-settings'),
    'maintenance': ('refs', 'object-cache'),
    'sync': ('network', 'connect sync'),
    'submodules': ('network', 'modules submodule-edit'),
    'lfs': ('network', 'modules modules-lfs lfs-object'),
    'sequence': ('sequence', 'sequence recovery'),
    'conflict': ('sequence', 'sequence recovery'),
    'interactive': ('interactive', 'interactive recovery'),
    'group_replay': ('group_replay', 'group-replay'),
    'mail_import': ('mail_import', 'diff-MailImport'),
    'network': ('network', 'modules modules-lfs lfs-object sync connect'),
    'refs': ('refs', 'reference-review repository-settings gitflow object-cache'),
    'local': ('local', 'stage-file commit-composer index-flags untracked-restore'),
    **{name: ('local','stage-file commit-composer index-flags untracked-restore')
       for name in ('batch','discard','amend','index_flags','patch','untracked')},
}


def digest(obj):
    return hashlib.sha256(json.dumps(obj, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def name(path):
    rel = Path(path.replace('\\','/'))
    if rel.is_absolute() or '..' in rel.parts or not rel.parts or rel.parts[0] in IGNORED:
        raise ValueError("Expected a repository-relative source path")
    return rel.as_posix()


def git(*args):
    return subprocess.check_output(['git', '--no-optional-locks', '-C', str(ROOT), *args])


def inventory():
    changes, mode = set(), 'unversioned'
    if (ROOT/'.git').exists():
        if any(os.environ.get(k) for k in ('GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE')):
            raise ValueError("Remove Git path overrides for planning")
        names = {name(n.decode()) for n in git('ls-files','--cached','--others','--exclude-standard','-z').split(b'\0') if n}
        mode = 'git' if git('for-each-ref','--format=%(refname)','refs/heads') else 'unborn'
        for record in git('status','--porcelain=v1','--no-renames','--untracked-files=all','-z').split(b'\0'):
            if record:
                changes.add(name(record[3:].decode('utf8')))
    else:
        names = {p.relative_to(ROOT).as_posix() for p in ROOT.rglob('*')
                 if not IGNORED.intersection(p.relative_to(ROOT).parts) and p.is_file()}
        changes.update(names)
    files = {}
    for rel in sorted(names):
        f=ROOT/rel
        if f.is_symlink() or not f.resolve().is_relative_to(ROOT):
            raise ValueError(f"Linked input {rel}")
        if not f.exists():
            changes.add(rel)
            continue
        if not f.is_file():
            raise ValueError(f"Non-file input {rel}")
        files[rel]=hashlib.sha256(f.read_bytes()).hexdigest()
    return files, changes, mode


def plan(level, files, changes, fallback=False):
    groups=json.loads((ROOT/'scripts/sourcegit-scope.json').read_text(encoding='utf8'))
    full=level=='L3' or fallback
    windows,smokes,cargo,areas=set(),set(),set(),set()
    why=['formal candidate' if level=='L3' else 'unverified baseline'] if full else []
    for f in sorted(changes):
        if f.lower().endswith('.md') or f in ('NOTICE','LICENSE') or f.startswith('docs/third-party/'):
            continue
        if f not in files:
            full=True
            why.append('missing or removed: '+f)
            continue
        if f in CRITICAL or f.endswith(('.toml','.lock','.lock.json','/build.rs')):
            full=True
            why.append('shared input: '+f)
            continue
        if f.startswith('scripts/') and f.endswith('-smoke.ps1'):
            smokes.add(f.split('/')[-1])
            continue
        if f in ('assets/revgrove.ico','assets/revgrove.png','app/src/brand_icon.rs'):
            cargo.add(('revgrove','bin'))
            windows.update(('welcome','preferences','instance'))
            continue
        owner=next((k for k in CRATES if f.startswith(k+'/')),None)
        if not owner or not f.endswith('.rs'):
            full=True
            why.append('unknown mapping: '+f)
            continue
        rel=f[len(owner)+1:]
        module=rel.split('/')[1].removesuffix('.rs') if '/' in rel else ''
        category=next((k for k in OPERATIONS if module==k or module.startswith(k+'_')),None)
        match=[g for g in groups if f in g['rust'].split() or (category and
               any(p.startswith(owner+'/src/'+category+'/') or p==owner+'/src/'+category+'.rs' for p in g['rust'].split()))]
        for area in match:
            areas.add(area['id'])
            windows.update(area['checks'])
        package=CRATES[owner]
        if owner=='app':
            cargo.add((package,'bin'))
        elif owner=='crates/operations':
            if category:
                cargo.add((package,OPERATIONS[category][0]))
            else:
                cargo.add((package,'all'))
        elif owner=='crates/git' and rel.startswith('tests/') and (ROOT/owner/'tests'/(module+'.rs')).is_file():
            cargo.add((package,module))
        else:
            cargo.add((package,'lib' if level=='L1' else 'all'))
        if category and owner in ('app','crates/operations','crates/git'):
            target,probes=OPERATIONS[category]
            cargo.add(('revgrove-operations',target))
            windows.update(probes.split())
            if category in ('reset','checkout','worktree','references'):
                cargo.add(('revgrove-operations','checkout'))
                windows.update(('branch-double','branch-double-readonly','checkout-identity','checkout-direct'))
            if category in ('checkout','worktree'):
                cargo.add(('revgrove-operations','worktree'))
            if category=='reset':
                cargo.add(('revgrove-operations','local'))
        elif owner=='crates/graph':
            windows.update(('history','history-wide','history-marks','history-marks-readonly','history-double'))
        elif owner=='crates/diff':
            if level!='L1':
                cargo.add(('revgrove-operations','local'))
            windows.update(('diff-selection','diff-selection-readonly','diff-adjacent','diff-adjacent-readonly'))
        elif not match:
            full=True
            why.append('unclassified source: '+f)
        if level!='L1':
            cargo.add(('revgrove','bin'))
            if owner=='crates/git':
                cargo.add(('revgrove-operations','all'))
    if full:
        cargo={('workspace','all')}
        windows.clear()
        smokes.clear()
    else:
        cargo={pair for pair in cargo if pair[1]=='all' or (pair[0],'all') not in cargo}
    return dict(Level=level,Full=full,Reasons=why,Changes=sorted(changes),Areas=sorted(areas),
                Rust=[dict(Package=p,Target=t) for p,t in sorted(cargo)],
                Windows=sorted(windows),SmokeScripts=sorted(smokes),DocumentsOnly=bool(changes) and not (cargo or windows or smokes))


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--level', choices=['L1','L2','L3'],default='L1')
    p.add_argument('--changed',action='append',default=[])
    p.add_argument('--since',type=Path)
    p.add_argument('--save',type=Path)
    p.add_argument('--check',type=Path)
    args=p.parse_args()
    files,working,mode=inventory()
    bad=False
    delta=set()
    if args.since or args.check:
        try:
            record=json.loads((args.since or args.check).read_text(encoding='utf8'))
            old=record['Files']
            if record['Schema']!=1 or digest(old)!=record['Digest']:
                raise ValueError('baseline digest mismatch')
            delta={f for f in files.keys() | old.keys() if files.get(f)!=old.get(f)}
        except (OSError,ValueError,KeyError,TypeError):
            bad=True
        if args.check and (bad or delta):
            raise SystemExit("Frozen candidate inputs differ; create a fresh candidate.")
    elif not args.changed:
        delta=working
    delta.update(name(f) for f in args.changed)
    snapshot=dict(Schema=1,Digest=digest(files),Files=files)
    if args.save:
        args.save.parent.mkdir(exist_ok=True,parents=True)
        with args.save.open('x',encoding='utf8',newline='\n') as out:
            json.dump(snapshot,out,indent=1,sort_keys=True)
            out.write('\n')
    data=plan(args.level,files,delta,bad)
    data.update(Inventory=mode,FileCount=len(files),Digest=snapshot['Digest'],
                Method='snapshot' if args.since or args.check else ('explicit' if args.changed else mode))
    print(json.dumps(data,ensure_ascii=True))


if __name__=='__main__':
    main()
