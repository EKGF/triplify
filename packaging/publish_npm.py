"""Publish native npm tarballs before the exact-version CLI wrapper using OIDC."""
import argparse
import json
import subprocess
import tarfile
from pathlib import Path

from native_packages import PLATFORMS, npm_command, version


def publish(output):
    npm = npm_command()
    names = [f"@ekgf/triplify-{item['key']}" for item in PLATFORMS] + ['@ekgf/triplify']
    archives = []
    for name in names:
        path = output / f"{name[1:].replace('/', '-')}-{version()}.tgz"
        with tarfile.open(path, 'r:gz') as archive:
            manifest = json.load(archive.extractfile('package/package.json'))
        if manifest['name'] != name or manifest['version'] != version():
            raise ValueError(f'npm artifact identity mismatch: {path}')
        if name == '@ekgf/triplify':
            expected = {native: version() for native in names[:-1]}
            if manifest['optionalDependencies'] != expected:
                raise ValueError('CLI must pin every platform package to its exact version')
        archives.append(path)
    for path in archives:
        subprocess.run(npm + ['publish', '--access', 'public', '--provenance', str(path)], check=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    publish(args.output.resolve(strict=True))
