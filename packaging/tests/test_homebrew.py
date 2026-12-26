"""The formula that a build machine tests is the one that the release publishes."""
import re
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'packaging'))

import homebrew_formula  # noqa: E402
import homebrew_smoke  # noqa: E402
from native_packages import version  # noqa: E402

TARGETS = homebrew_formula.TARGETS
RELEASE = f'https://github.com/EKGF/triplify/releases/download/v{version()}'


class HomebrewTests(unittest.TestCase):
    def candidate(self, target, root):
        output = root / 'native'
        output.mkdir()
        (output / f'triplify-{target}.zip').write_bytes(target.encode())
        return homebrew_smoke.candidate_formula(output, target, root)

    def test_only_location_and_checksums_differ_from_the_released_formula(self):
        released = homebrew_formula.render(dict.fromkeys(TARGETS, 'b' * 64), RELEASE)
        for target in TARGETS:
            with self.subTest(target), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary).resolve()
                formula = self.candidate(target, root)
                local = homebrew_smoke.local_release(root)
                self.assertEqual((local / f'triplify-{target}.zip').read_bytes(), target.encode())
                self.assertIn(f'triplify-{target}.zip"\n      sha256 '
                              f'"{homebrew_formula.digest(local, target)}"', formula)
                self.assertEqual(
                    re.sub('[0-9a-f]{64}', 'b' * 64, formula).replace(local.as_uri(), RELEASE),
                    released)

    def test_homebrew_reads_the_version_as_from_a_github_release(self):
        # Homebrew's own rule. Without it, x86_64-unknown-linux-gnu in the
        # archive name counts as version 64-unknown-linux-gnu.
        rule = r'github\.com/.+/releases/download/(?:[rvV]_?)?(\d+(?:\.\d+)+)/'
        with tempfile.TemporaryDirectory() as temporary:
            formula = self.candidate(TARGETS[0], Path(temporary).resolve())
        self.assertEqual(re.findall(rule, formula), [version()] * len(TARGETS))

    def test_every_mac_and_linux_build_runs_it_before_the_archive_is_uploaded(self):
        workflow = (ROOT / '.github/workflows/ci.yml').read_text()
        wheels = workflow.split('\n  wheels:\n', 1)[1].split('\n  sdist:\n', 1)[0]
        before, step = wheels.split('      - name: Verify the Homebrew installation\n', 1)
        self.assertTrue(step.startswith("        if: runner.os != 'Windows'\n"))
        self.assertIn('packaging/homebrew_smoke.py --output native', step)
        self.assertNotIn('name: binary-', before)
        self.assertIn('name: binary-', step)
        release = workflow.split('\n  github-release:\n', 1)[1]
        self.assertIn('packaging/homebrew_formula.py --assets assets', release)


if __name__ == '__main__':
    unittest.main()
