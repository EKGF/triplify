"""Install the built ZIP with Homebrew, from a formula like the one of the release.

The formula comes from the script that renders the released one. It differs
only in where it downloads from, a local copy of the release, and in the
checksums of the ZIPs that other machines build.
"""
import argparse
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from homebrew_formula import TARGETS, digest, render
from native_packages import version

TAP = 'triplify/release-candidate'
FORMULA = f'{TAP}/triplify'
ENVIRONMENT = {
    'HOMEBREW_NO_AUTO_UPDATE': '1',
    'HOMEBREW_NO_INSTALL_CLEANUP': '1',
    'HOMEBREW_NO_ANALYTICS': '1',
    'HOMEBREW_NO_ENV_HINTS': '1',
}


def brew(*arguments):
    subprocess.run(['brew', *arguments], env=os.environ | ENVIRONMENT, check=True)


def local_release(root):
    """Where `root` holds the release. Homebrew reads the version from the
    address, by a rule for GitHub releases, so the path includes the host."""
    return root / 'github.com/EKGF/triplify/releases/download' / f'v{version()}'


def candidate_formula(output, target, root):
    """Copy this platform's ZIP to a local release below `root`, and return
    the formula that downloads it from there."""
    if target not in TARGETS:
        raise ValueError(f'Homebrew does not support {target}')
    release = local_release(root)
    release.mkdir(parents=True)
    shutil.copy2(output / f'triplify-{target}.zip', release)
    digests = dict.fromkeys(TARGETS, '0' * 64)
    digests[target] = digest(output, target)
    return render(digests, release.as_uri())


def smoke(output, target):
    with tempfile.TemporaryDirectory(prefix='triplify-homebrew-smoke-') as temporary:
        formula = candidate_formula(output, target, Path(temporary).resolve())
        repository = subprocess.check_output(['brew', '--repository'], text=True).strip()
        user, name = TAP.split('/')
        tap = Path(repository) / 'Library/Taps' / user / f'homebrew-{name}'
        # Fails when the tap exists: this must never replace somebody's tap.
        (tap / 'Formula').mkdir(parents=True)
        try:
            (tap / 'Formula/triplify.rb').write_text(formula, encoding='utf-8')
            brew('trust', TAP)
            brew('style', FORMULA)
            brew('install', FORMULA)
            try:
                brew('test', FORMULA)
            finally:
                brew('uninstall', FORMULA)
        finally:
            shutil.rmtree(tap)
    print(f'Homebrew install test passed: {target}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--target', choices=TARGETS, required=True)
    args = parser.parse_args()
    smoke(args.output.resolve(), args.target)
