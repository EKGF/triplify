"""Package the installed wheel executable for GitHub Releases and npm."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = [
    {'target': 'x86_64-unknown-linux-gnu', 'key': 'linux-x64', 'os': 'linux', 'cpu': 'x64'},
    {'target': 'aarch64-unknown-linux-gnu', 'key': 'linux-arm64', 'os': 'linux', 'cpu': 'arm64'},
    {'target': 'aarch64-apple-darwin', 'key': 'darwin-arm64', 'os': 'darwin', 'cpu': 'arm64'},
    {'target': 'x86_64-pc-windows-msvc', 'key': 'win32-x64', 'os': 'win32', 'cpu': 'x64'},
    {'target': 'aarch64-pc-windows-msvc', 'key': 'win32-arm64', 'os': 'win32', 'cpu': 'arm64'},
]


def version():
    return tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['version']


def build(binary, target, output):
    item = next((item for item in PLATFORMS if item['target'] == target), None)
    if item is None:
        raise ValueError(f'Unsupported target: {target}')
    binary = binary.resolve(strict=True)
    expected = 'triplify.exe' if item['os'] == 'win32' else 'triplify'
    if binary.name != expected or not binary.is_file():
        raise ValueError(f'Expected native executable {expected}: {binary}')
    output.mkdir(parents=True, exist_ok=False)
    archive = output / f'triplify-{target}.zip'
    with zipfile.ZipFile(archive, 'w', zipfile.ZIP_DEFLATED) as zipped:
        zipped.write(binary, expected)
    with archive.open('rb') as stream:
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    Path(str(archive) + '.sha256').write_text(f'{digest}  {archive.name}\n')
    package = output / 'npm' / f"triplify-{item['key']}"
    (package / 'bin').mkdir(parents=True)
    shutil.copy2(binary, package / 'bin' / expected)
    shutil.copyfile(ROOT / 'LICENSE', package / 'LICENSE')
    metadata = {
        'name': f"@ekgf/triplify-{item['key']}", 'version': version(),
        'description': f"Triplify native executable for {item['key']}",
        'license': 'MIT', 'os': [item['os']], 'cpu': [item['cpu']],
        'repository': {'type': 'git', 'url': 'git+https://github.com/EKGF/triplify.git'},
        'files': ['bin/', 'LICENSE'], 'publishConfig': {'access': 'public'},
    }
    if item['os'] == 'linux':
        metadata['libc'] = ['glibc']
    (package / 'package.json').write_text(json.dumps(metadata, indent=2) + '\n')


def build_main(output):
    output.mkdir(parents=True, exist_ok=False)
    package = output / 'npm/triplify'
    shutil.copytree(ROOT / 'npm', package, ignore=shutil.ignore_patterns('tests', 'node_modules'))
    path = package / 'package.json'
    metadata = json.loads(path.read_text())
    metadata['version'] = version()
    metadata['optionalDependencies'] = {
        f"@ekgf/triplify-{item['key']}": version() for item in PLATFORMS
    }
    path.write_text(json.dumps(metadata, indent=2) + '\n')


def npm_command():
    npm = shutil.which('npm')
    if npm is None:
        raise RuntimeError('npm is required for native package distribution')
    return ['cmd', '/d', '/s', '/c', npm] if os.name == 'nt' else [npm]


def pack(package, output):
    subprocess.run(npm_command() + ['pack', '--ignore-scripts', '--pack-destination', str(output.resolve())],
                   cwd=package, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--target', choices=[item['target'] for item in PLATFORMS])
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.binary is None and args.target is None:
        build_main(args.output)
        package = args.output / 'npm/triplify'
    elif args.binary is not None and args.target is not None:
        build(args.binary, args.target, args.output)
        item = next(item for item in PLATFORMS if item['target'] == args.target)
        package = args.output / 'npm' / f"triplify-{item['key']}"
    else:
        parser.error('--binary and --target must be supplied together')
    pack(package, args.output)


if __name__ == '__main__':
    main()
