#!/usr/bin/env python3
"""Measure glTF import and project save time using an already running host."""
import argparse
import json
from pathlib import Path
import subprocess
import time


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--endpoint', required=True, help='control endpoint of a running pbrt-ui-host')
    parser.add_argument('--project-dir', required=True, type=Path,
                        help='new project folder on the disk to measure')
    parser.add_argument('--gltf', required=True, type=Path,
                        help='glTF file or directory containing the model to import')
    parser.add_argument('--ctl', type=Path, default=Path('target/release/pbrt-ui-ctl'),
                        help='path to pbrt-ui-ctl (default: target/release/pbrt-ui-ctl)')
    return parser.parse_args()


def run_step(ctl, endpoint, name, *command):
    started = time.perf_counter()
    result = subprocess.run(
        [str(ctl), '--endpoint', endpoint, '--wait', *command],
        check=False, capture_output=True, text=True,
    )
    elapsed = time.perf_counter() - started
    if result.returncode:
        raise RuntimeError(f'{name} failed: {(result.stderr or result.stdout).strip()}')
    try:
        response = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise RuntimeError(f'{name} returned invalid JSON: {result.stdout!r}') from error
    if response.get('state') in ('failed', 'cancelled'):
        raise RuntimeError(f'{name} failed: {json.dumps(response, ensure_ascii=False)}')
    return elapsed


def main():
    args = parse_args()
    ctl = args.ctl.resolve()
    project_dir = args.project_dir.resolve()
    gltf = args.gltf.resolve()
    if not ctl.is_file():
        raise SystemExit(f'CLI executable not found: {ctl}')
    if not gltf.exists():
        raise SystemExit(f'glTF input not found: {gltf}')
    if project_dir.exists() and any(project_dir.iterdir()):
        raise SystemExit(f'project directory must be new or empty: {project_dir}')

    timings = {
        'project_new_seconds': run_step(
            ctl, args.endpoint, 'project new', 'project', 'new', str(project_dir),
        ),
        'import_gltf_seconds': run_step(
            ctl, args.endpoint, 'import-gltf', 'project', 'import-gltf', str(gltf),
        ),
        'project_save_seconds': run_step(
            ctl, args.endpoint, 'project save', 'project', 'save',
        ),
    }
    print(json.dumps({
        'endpoint': args.endpoint,
        'project_dir': str(project_dir),
        'gltf': str(gltf),
        'timings': timings,
        'total_seconds': sum(timings.values()),
    }, indent=2))


if __name__ == '__main__':
    main()
