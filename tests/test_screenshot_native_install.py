# SPDX-License-Identifier: MIT
"""Exercise launcher selection and native recovery in disposable user directories."""
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('native_screenshot_install', ROOT / 'tools/install_screenshot.py')
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class NativeInstall(unittest.TestCase):
    def fixture(self, root):
        tools = root / 'tools'
        tools.mkdir()
        for name in ('hypr-screenshot', 'hypr-screenshot-python'):
            (tools / name).write_text(name)
        binary = root / 'build'
        binary.write_bytes(b'compiled fixture')
        bindir = root / 'home/.local/bin'
        bindir.mkdir(parents=True)
        target = bindir / 'hypr-screenshot'
        target.write_bytes(b'original helper')
        target.chmod(0o750)
        return tools, binary, bindir, root / 'private-state'

    def test_deployment_and_full_rollback(self):
        with tempfile.TemporaryDirectory() as directory:
            tools, binary, bindir, state = self.fixture(Path(directory))
            backup = module.install(binary, bindir, state, tools)
            self.assertEqual((bindir / 'hypr-screenshot-rs').read_bytes(), binary.read_bytes())
            self.assertEqual(backup.stat().st_mode & 0o777, 0o700)
            module.rollback(backup)
            self.assertEqual((bindir / 'hypr-screenshot').read_bytes(), b'original helper')
            self.assertEqual((bindir / 'hypr-screenshot').stat().st_mode & 0o777, 0o750)
            self.assertFalse((bindir / 'hypr-screenshot-rs').exists())
            self.assertFalse((bindir / 'hypr-screenshot-python').exists())

    def test_changed_file_prevents_any_rollback_mutation(self):
        with tempfile.TemporaryDirectory() as directory:
            tools, binary, bindir, state = self.fixture(Path(directory))
            backup = module.install(binary, bindir, state, tools)
            (bindir / 'hypr-screenshot-rs').write_bytes(b'later edit')
            before = {p.name: p.read_bytes() for p in bindir.iterdir()}
            with self.assertRaises(RuntimeError):
                module.rollback(backup)
            self.assertEqual({p.name: p.read_bytes() for p in bindir.iterdir()}, before)

    def test_partial_install_failure_restores_completed_files(self):
        with tempfile.TemporaryDirectory() as directory:
            tools, binary, bindir, state = self.fixture(Path(directory))
            replace = module.replace
            def fail(path, source, mode=0o755):
                if path.name == 'hypr-screenshot-python':
                    raise OSError('Fixture write failure')
                replace(path, source, mode)
            with patch.object(module, 'replace', side_effect=fail):
                with self.assertRaises(OSError):
                    module.install(binary, bindir, state, tools)
            self.assertEqual((bindir / 'hypr-screenshot').read_bytes(), b'original helper')
            self.assertFalse((bindir / 'hypr-screenshot-rs').exists())

    def test_symlink_target_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools, binary, bindir, state = self.fixture(root)
            outside = root / 'outside'
            outside.write_bytes(b'untouched')
            (bindir / 'hypr-screenshot-rs').symlink_to(outside)
            with self.assertRaises(RuntimeError):
                module.install(binary, bindir, state, tools)
            self.assertEqual(outside.read_bytes(), b'untouched')
            self.assertFalse(state.exists())


class NativeLauncher(unittest.TestCase):
    def helper(self, path, text):
        path.write_text('#!/bin/sh\nprintf "%s\\n" "' + text + '"\n')
        path.chmod(0o755)

    def test_fallback_then_rust_preferred_without_running_both(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            launcher = root / 'hypr-screenshot'
            shutil.copy2(ROOT / 'tools/hypr-screenshot', launcher)
            self.helper(root / 'hypr-screenshot-python', 'python fixture')
            result = subprocess.run([str(launcher)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stdout.strip(), 'python fixture')
            self.helper(root / 'hypr-screenshot-rs', 'rust fixture')
            result = subprocess.run([str(launcher)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stdout.strip(), 'rust fixture')

    def test_missing_helpers_fail_cleanly(self):
        with tempfile.TemporaryDirectory() as directory:
            launcher = Path(directory) / 'hypr-screenshot'
            shutil.copy2(ROOT / 'tools/hypr-screenshot', launcher)
            result = subprocess.run([str(launcher)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn('helpers are missing', result.stderr)


if __name__ == '__main__':
    unittest.main()
