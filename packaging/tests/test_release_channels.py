"""Release channels must publish the same tested native artifacts."""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class ReleaseChannelsTests(unittest.TestCase):
    def test_binstall_does_not_silently_compile(self):
        import tomllib
        metadata = tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['metadata']['binstall']
        self.assertEqual(metadata['disabled-strategies'], ['quick-install', 'compile'])

    def test_npm_requires_native_smoke_and_oidc(self):
        workflow = (ROOT / '.github/workflows/ci.yml').read_text()
        self.assertIn('python packaging/smoke_native.py', workflow)
        self.assertIn('publish-npm:', workflow)
        publish = workflow.split('  publish-npm:', 1)[1].split('\n  publish-crates:', 1)[0]
        self.assertIn('needs: [wheels, npm-main]', publish)
        self.assertIn('environment: npm', publish)
        self.assertIn('id-token: write', publish)
        self.assertIn('python packaging/publish_npm.py', publish)
        self.assertIn('assets/*.sha256', workflow)


if __name__ == '__main__':
    unittest.main()
