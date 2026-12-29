"""Offline change-selection checks. The fixture repository never gets a commit."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parent


class Selection(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
        self.env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_ALLOW_PROTOCOL="file")
        (self.root/'scripts').mkdir()
        (self.root/'empty').mkdir()
        for f in ('validation-plan.py', 'sourcegit-scope.json'):
            shutil.copy2(SOURCE/f, self.root/'scripts'/f)
        subprocess.run(['git','init','--quiet','--template=empty','-b','main'],cwd=self.root,env=self.env,check=True)
        (self.root/'.gitignore').write_text('.local/\n', encoding='utf8')
        self.source = self.root/'crates/operations/src/checkout.rs'
        self.source.parent.mkdir(parents=True)
        self.source.write_text('original', encoding='utf8')
        self.snapshot = self.root/'.local'/'snapshot.json'
        self.plan('--save', str(self.snapshot))

    def call(self, *args):
        return subprocess.run([sys.executable, str(self.root/'scripts/validation-plan.py'),*args],
                              env=self.env,cwd=self.root,capture_output=True)

    def plan(self, *args):
        result=self.call(*args)
        self.assertEqual(result.returncode,0,result.stderr)
        return json.loads(result.stdout)

    def delta(self):
        return self.plan('--level','L2','--since',str(self.snapshot))

    def test_unborn_no_change(self):
        plan = self.delta()
        self.assertEqual((plan['Inventory'],plan['Changes']),('unborn',[]))
        self.assertTrue(self.plan()['Full'])

    def test_untracked_and_ignored(self):
        (self.root/'.local/cache.rs').write_text('ignored', encoding='utf8')
        (self.root/'README.md').write_text('new doc',encoding='utf8')
        self.assertEqual(self.delta()['Changes'],['README.md'])
        self.assertTrue(self.delta()['DocumentsOnly'])

    def test_checkout_includes_protections(self):
        self.source.write_text('changed',encoding='utf8')
        plan=self.delta()
        self.assertFalse(plan['Full'])
        self.assertTrue({'checkout-direct','branch-double-readonly','checkout-identity'}.issubset(plan['Windows']))
        self.assertTrue({'checkout','worktree','bin'}.issubset({r['Target'] for r in plan['Rust']}))
        self.assertNotEqual(self.call('--check',str(self.snapshot)).returncode,0)

    def test_unknown_or_removed_expands(self):
        (self.root/'unclassified').write_text('new',encoding='utf8')
        self.assertTrue(self.delta()['Full'])
        (self.root/'unclassified').unlink()
        self.source.unlink()
        self.assertTrue(self.delta()['Full'])

    def test_critical_inputs(self):
        for path in ['Cargo.lock','rust-toolchain.toml','app/build.rs','scripts/WindowProbe.cs','scripts/window-matrix.ps1']:
            f=self.root/path
            f.parent.mkdir(parents=True,exist_ok=True)
            f.write_text('change',encoding='utf8')
            self.assertTrue(self.delta()['Full'],path)
            f.unlink()

    def test_invalid_snapshot_and_formal(self):
        self.snapshot.write_text('{}',encoding='utf8')
        self.assertTrue(self.delta()['Full'])
        self.assertNotEqual(self.call('--check',str(self.snapshot)).returncode,0)
        (self.root/'README.md').write_text('doc',encoding='utf8')
        self.assertTrue(self.plan('--level','L3','--changed','README.md')['Full'])

    def test_single_smoke(self):
        (self.root/'scripts/diff-adjacent-smoke.ps1').write_text('new',encoding='utf8')
        p=self.delta()
        self.assertEqual(p['SmokeScripts'],['diff-adjacent-smoke.ps1'])
        self.assertFalse(p['Full'])

    def test_reject_outside_root(self):
        self.assertNotEqual(self.call('--changed','../outside').returncode,0)


if __name__ == '__main__':
    unittest.main()
