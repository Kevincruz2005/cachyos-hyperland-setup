#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""User-only native screenshot deployment with exact-file recovery."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def checked(path):
    if path.is_symlink() or any(p.is_symlink() for p in path.parents):
        raise RuntimeError('Refusing symlinked deployment path')
    if path.exists() and not path.is_file():
        raise RuntimeError('Refusing non-file helper target')


def replace(path, source, mode=0o755):
    fd, pending = tempfile.mkstemp(prefix='.screenshot-install-', dir=path.parent)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(source.read_bytes())
            stream.flush()
            os.fsync(stream.fileno())
        os.chmod(pending, mode)
        os.replace(pending, path)
    finally:
        Path(pending).unlink(missing_ok=True)


def rollback(backup):
    records = json.loads((backup / 'receipt.json').read_text())
    # Preflight every target and original before restoring anything.
    for r in records:
        path = Path(r['target'])
        checked(path)
        if not path.exists() or digest(path) != r['installed']:
            raise RuntimeError('A helper changed after deployment; preserve later edits for review')
        if r['original'] and digest(backup / r['original']) != r['before']:
            raise RuntimeError('Original backup hash mismatch')
    for r in records:
        path = Path(r['target'])
        if r['original']:
            replace(path, backup / r['original'], r['mode'])
        else:
            path.unlink()


def install(binary, bindir, state, tools=ROOT / 'tools'):
    sources = {'hypr-screenshot': tools / 'hypr-screenshot',
               'hypr-screenshot-python': tools / 'hypr-screenshot-python',
               'hypr-screenshot-rs': binary}
    for name, source in sources.items():
        checked(bindir / name)
        if not source.is_file():
            raise RuntimeError('Build or fallback source is missing')
    if any(p.is_symlink() for p in [state, *state.parents]):
        raise RuntimeError('Refusing symlinked backup directory')
    bindir.mkdir(parents=True, exist_ok=True)
    state.mkdir(parents=True, exist_ok=True, mode=0o700)
    backup = Path(tempfile.mkdtemp(prefix='screenshot-' + datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ-'), dir=state))
    records = []
    for i, (name, source) in enumerate(sources.items()):
        target = bindir / name
        original = f'{i:02d}-{name}' if target.exists() else None
        if original:
            shutil.copy2(target, backup / original)
        records.append({'target': str(target), 'original': original,
                        'before': digest(target) if original else None,
                        'mode': target.stat().st_mode & 0o777 if original else None,
                        'installed': digest(source)})
    (backup / 'receipt.json').write_text(json.dumps(records, indent=2) + '\n')
    shutil.copy2(Path(__file__), backup / 'rollback.py')
    changed = []
    try:
        for (name, source), record in zip(sources.items(), records):
            # Refuse a race with another editor since the backup was made.
            target = bindir / name
            checked(target)
            actual = digest(target) if target.exists() else None
            if actual != record['before']:
                raise RuntimeError('Helper changed during deployment')
            replace(target, source)
            changed.append(record)
    except BaseException:
        for record in reversed(changed):
            target = Path(record['target'])
            if target.exists() and digest(target) == record['installed']:
                if record['original']:
                    replace(target, backup / record['original'], record['mode'])
                else:
                    target.unlink()
        raise
    (backup / 'RECOVERY.md').write_text(
        '# Screenshot rollback\n\nClose the screenshot overlay first. Restore only these three user helpers:\n\n'
        '```sh\npython "' + str(backup / 'rollback.py') + '" --rollback "' + str(backup) + '"\n```\n\n'
        'Recovery refuses later edits and corrupt originals before changing files. '
        'No session restart, package, service or desktop configuration change is needed.\n')
    return backup


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--binary', type=Path)
    group.add_argument('--rollback', type=Path)
    args = parser.parse_args()
    if os.geteuid() == 0:
        raise SystemExit('Run as the normal desktop user')
    if args.rollback:
        rollback(args.rollback.resolve())
        print('Previous screenshot helpers restored; no restart needed.')
    else:
        home = Path.home()
        state = Path(os.environ.get('XDG_STATE_HOME') or home / '.local/state')
        backup = install(args.binary.resolve(), home / '.local/bin', state / 'cachyos-hyprland-noctalia/screenshot-backups')
        print('Rust screenshot tool installed. Recovery:', backup / 'RECOVERY.md')


if __name__ == '__main__':
    main()
