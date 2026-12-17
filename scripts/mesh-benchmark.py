#!/usr/bin/env python3
"""Measure project import, preview, export and render timings for PBRT scenes."""
import argparse
import json
import os
from pathlib import Path
import select
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
STEPS = ('viewer_open', 'import', 'open', 'preview_cold', 'preview_warm', 'export', 'render')


def tree_size(path):
    path = Path(path)
    seen = set()
    total = 0
    if not path.exists():
        return 0
    for current, dirs, files in os.walk(path, followlinks=False):
        dirs[:] = [name for name in dirs if not (Path(current) / name).is_symlink()]
        for name in files:
            item = Path(current) / name
            try:
                stat = item.stat(follow_symlinks=False)
            except OSError:
                continue
            if item.is_symlink():
                continue
            key = (stat.st_dev, stat.st_ino)
            if key not in seen:
                seen.add(key)
                total += stat.st_size
    return total


def self_test(host_path, ctl_path, temp_dir=None, renderer=None):
    with tempfile.TemporaryDirectory(prefix='pui-mesh-selftest-', dir=temp_dir) as temp:
        root = Path(temp)
        source = root / 'scene.pbrt'
        source.write_text((ROOT / 'tests/fixtures/render-preview.pbrt').read_text())
        bad = root / 'missing.pbrt'
        linked = root / 'hardlink'
        original = root / 'original'
        original.write_bytes(b'0123456789')
        os.link(original, linked)
        assert tree_size(root) == sum(p.stat().st_size for p in root.iterdir() if p.name not in ('hardlink',))
        out = root / 'self-test.json'
        argv = [sys.executable, str(Path(__file__).resolve()), '--host', str(host_path), '--ctl', str(ctl_path),
                '--scene', f'fixture={source}', '--scene', f'missing={bad}', '--runs', '2', '--warmup', '0',
                '--out', str(out)]
        if renderer:
            argv += ['--renderer', str(renderer)]
        result = subprocess.run(argv, check=True, capture_output=True, text=True)
        assert '(2 failed)' in result.stdout and '| fixture | render | null' not in result.stdout, result.stdout
        data = json.loads(out.read_text())
        assert set(data['scenes']) == {'fixture', 'missing'}
        assert len(data['scenes']['fixture']) == 2
        for run in data['scenes']['fixture']:
            assert all(isinstance(run['steps'][step], (int, float)) for step in STEPS), run
            assert not run['errors'], run['errors']
        assert isinstance(data['build'], dict)
        assert 'errors' in data['scenes']['missing'][0]
        assert any(data['scenes']['missing'][0]['errors'].values())
        assert all('run' in row and 'warmup' in row and 'disk' in row and 'vm_hwm_kib' in row
                   for rows in data['scenes'].values() for row in rows)
    print('mesh benchmark self-test passed')


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--host')
    parser.add_argument('--ctl')
    parser.add_argument('--renderer')
    parser.add_argument('--scene', action='append', default=[], metavar='NAME=PBRT')
    parser.add_argument('--runs', type=int, default=3)
    parser.add_argument('--warmup', type=int, default=1)
    parser.add_argument('--out')
    parser.add_argument('--temp-dir', help='parent directory for per-run temporary folders')
    parser.add_argument('--self-test', action='store_true')
    parser.add_argument('--build-name', default='unknown')
    parser.add_argument('--build-commit', default='unknown')
    args = parser.parse_args()
    if args.self_test:
        if not args.host or not args.ctl:
            parser.error('--self-test requires --host and --ctl')
    elif not args.host or not args.ctl or not args.scene or args.runs < 1 or args.warmup < 0:
        parser.error('--host, --ctl, at least one --scene, positive --runs and nonnegative --warmup are required')
    return args


def run_benchmark(args):
    records = {'build': {'name': args.build_name, 'commit': args.build_commit}, 'scenes': {}}
    for declaration in args.scene:
        if '=' not in declaration:
            raise ValueError(f'invalid --scene {declaration!r}; expected NAME=PBRT')
        name, source_text = declaration.split('=', 1)
        source = Path(source_text).resolve()
        scene_rows = records['scenes'].setdefault(name, [])
        for index in range(args.warmup + args.runs):
            with tempfile.TemporaryDirectory(prefix='pui-mesh-benchmark-', dir=args.temp_dir) as temporary:
                directory = Path(temporary)
                endpoint = directory / 'control.sock'
                project = directory / 'project'
                export = directory / 'export'
                host_env = dict(os.environ, XDG_CACHE_HOME=str(directory / 'cache'), XDG_CONFIG_HOME=str(directory / 'config'))
                host_cmd = [str(Path(args.host).resolve()), '--endpoint', str(endpoint)]
                renderer = args.renderer
                if renderer:
                    host_cmd += ['--renderer-path', str(Path(renderer).resolve())]
                # stderr goes to a file: an unread pipe would block a chatty host.
                host_log = open(directory / 'host.log', 'w')
                host = subprocess.Popen(host_cmd, stdout=subprocess.PIPE, stderr=host_log,
                                        text=True, env=host_env, cwd=directory)
                host_log.close()
                row = {'run': index, 'warmup': index < args.warmup, 'steps': {step: None for step in STEPS},
                       'errors': {}, 'disk': {}, 'vm_hwm_kib': None}
                try:
                    ready, _, _ = select.select([host.stdout], [], [], 30)
                    if not ready:
                        raise RuntimeError('host did not announce protocol within 30 seconds')
                    greeting = json.loads(host.stdout.readline())
                    if greeting.get('protocol') != '2':
                        raise RuntimeError(f'unexpected host greeting: {greeting}')

                    def call(*command):
                        return subprocess.run([str(Path(args.ctl).resolve()), '--endpoint', str(endpoint), *command],
                                              text=True, capture_output=True, timeout=900, cwd=directory)

                    def timed(step, *command):
                        start = time.perf_counter()
                        result = call(*command)
                        row['steps'][step] = time.perf_counter() - start
                        if result.returncode:
                            row['errors'][step] = (result.stderr or result.stdout).strip()[:2000]
                        else:
                            try:
                                response = json.loads(result.stdout)
                                if response.get('state') in ('failed', 'cancelled'):
                                    row['errors'][step] = json.dumps(response, ensure_ascii=False)[:2000]
                            except json.JSONDecodeError:
                                row['errors'][step] = result.stdout[:2000]
                        return result

                    timed('viewer_open', 'project', 'import', str(source), '--wait')
                    call('project', 'close', '--discard-unsaved')
                    if source.is_file():
                        timed('import', 'project', 'import', str(source), str(project), '--wait')
                    else:
                        row['errors']['import'] = f'scene not found: {source}'
                    call('project', 'close', '--discard-unsaved')
                    if project.exists():
                        timed('open', 'project', 'open', str(project), '--wait')
                    state_result = call('project', 'state')
                    project_ref = json.loads(state_result.stdout)['context']['project']
                    for step in ('preview_cold', 'preview_warm'):
                        destination = directory / step
                        timed(step, 'raw', 'project.preview', json.dumps(
                            {'project': project_ref, 'destination': str(destination)}), '--wait')
                    timed('export', 'project', 'export', str(export), '--wait')
                    settings = call('settings', '{"threads":8,"samples_per_pixel":1}')
                    if settings.returncode:
                        row['errors']['settings'] = settings.stderr.strip()[:2000]
                    timed('render', 'project', 'render', '--camera', 'scene', '--wait', '--timeout-ms', '900000')
                    row['disk'] = {'assets_bytes': tree_size(project / 'Assets'),
                                   'derived_bytes': tree_size(project / 'Library' / 'Derived'),
                                   'export_bytes': tree_size(export)}
                except Exception as exc:
                    row['errors']['run'] = f'{type(exc).__name__}: {exc}'
                finally:
                    try:
                        row['vm_hwm_kib'] = read_vm_hwm(host.pid)
                    except OSError:
                        pass
                    if host.poll() is None:
                        host.terminate()
                    try:
                        host.wait(timeout=15)
                    except subprocess.TimeoutExpired:
                        host.kill()
                        host.wait()
                    deadline = time.monotonic() + 5
                    while endpoint.exists() and time.monotonic() < deadline:
                        time.sleep(0.05)
                    if endpoint.exists():
                        row['errors']['socket_cleanup'] = 'host exited but control socket remains'
                scene_rows.append(row)
    return records


def read_vm_hwm(pid):
    for line in Path(f'/proc/{pid}/status').read_text().splitlines():
        if line.startswith('VmHWM:'):
            return int(line.split()[1])
    return None


def print_table(data, runs, warmup):
    print('| Scene | Step | Median (s) |')
    print('|---|---|---:|')
    for name, rows in data['scenes'].items():
        measured = [row for row in rows if not row['warmup']]
        for step in STEPS:
            # A failed step's latency is not a timing; count it as a failure instead.
            values = [row['steps'][step] for row in measured
                      if row['steps'][step] is not None and step not in row['errors'] and 'run' not in row['errors']]
            failed = sum(1 for row in measured if step in row['errors'] or 'run' in row['errors'])
            median = f'{statistics.median(values):.3f}' if values else 'null'
            if failed:
                median += f' ({failed} failed)'
            print(f'| {name} | {step} | {median} |')
        for key in ('assets_bytes', 'derived_bytes', 'export_bytes'):
            values = [row['disk'].get(key) for row in measured if key in row['disk']]
            print(f'| {name} | {key} | {statistics.median(values):.0f} |' if values else f'| {name} | {key} | null |')
        values = [row['vm_hwm_kib'] for row in measured if row['vm_hwm_kib'] is not None]
        print(f'| {name} | vm_hwm_kib | {statistics.median(values):.0f} |' if values else f'| {name} | vm_hwm_kib | null |')


def main():
    args = parse_args()
    if args.self_test:
        self_test(args.host, args.ctl, args.temp_dir, args.renderer)
        return
    data = run_benchmark(args)
    if args.out:
        Path(args.out).write_text(json.dumps(data, indent=2, ensure_ascii=False) + '\n')
    print_table(data, args.runs, args.warmup)


if __name__ == '__main__':
    main()
