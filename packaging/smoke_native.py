"""Install the ZIP and npm tarballs offline and exercise the native CLI."""
import argparse
import json
import subprocess
import tempfile
import zipfile
from pathlib import Path

from native_packages import PLATFORMS, npm_command, version


def smoke(output, target, main):
    item = next(item for item in PLATFORMS if item['target'] == target)
    exe = 'triplify.exe' if item['os'] == 'win32' else 'triplify'
    expected = f'triplify {version()}'
    npm = npm_command()
    with tempfile.TemporaryDirectory(prefix='triplify native smoke ') as directory:
        root = Path(directory)
        with zipfile.ZipFile(output / f'triplify-{target}.zip') as archive:
            binary = root / exe
            binary.write_bytes(archive.read(exe))
            binary.chmod(0o755)
        actual = subprocess.check_output([str(binary), '--version'], text=True).strip()
        if actual != expected:
            raise ValueError(f'ZIP executable version mismatch: {actual}')
        (root / 'package.json').write_text(json.dumps({
            'private': True, 'scripts': {'triplify': 'triplify'},
        }))
        subprocess.run(npm + ['install', '--offline', '--ignore-scripts', '--no-audit',
                        '--no-fund', '--package-lock=false',
                        str(output / f"ekgf-triplify-{item['key']}-{version()}.tgz"),
                        str(main / f'ekgf-triplify-{version()}.tgz')], cwd=root, check=True)
        actual = subprocess.check_output(npm + ['run', '--silent', 'triplify', '--', '--version'],
                                         cwd=root, text=True).strip()
        if actual != expected:
            raise ValueError(f'npm executable version mismatch: {actual}')
        source = root / 'source.csv'
        source.write_text('a,b\n1,00123\n')
        destination = root / 'capture.nq'
        subprocess.run(npm + ['run', '--silent', 'triplify', '--', str(source),
                        '-o', str(destination)], cwd=root, check=True)
        if '"00123"' not in destination.read_text():
            raise ValueError('npm capture did not preserve the original CSV string')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--target', choices=[item['target'] for item in PLATFORMS], required=True)
    parser.add_argument('--main', type=Path, required=True)
    args = parser.parse_args()
    smoke(args.output.resolve(), args.target, args.main.resolve())
