"""Reject an incomplete or mismatched release before publishing any package."""
import io
import json
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'packaging'))
import native_packages
import publish_npm


class PublisherTests(unittest.TestCase):
    def fixture(self, root, mismatch=False):
        names = [f"@ekgf/triplify-{item['key']}" for item in native_packages.PLATFORMS] + ['@ekgf/triplify']
        for name in names:
            metadata = {'name': name, 'version': native_packages.version()}
            if name == '@ekgf/triplify':
                metadata['optionalDependencies'] = {name: native_packages.version() for name in names[:-1]}
                if mismatch:
                    metadata['optionalDependencies'][names[0]] = '9.9.9'
            data = json.dumps(metadata).encode()
            path = root / f"{name[1:].replace('/', '-')}-{native_packages.version()}.tgz"
            with tarfile.open(path, 'w:gz') as archive:
                info = tarfile.TarInfo('package/package.json')
                info.size = len(data)
                archive.addfile(info, io.BytesIO(data))

    def test_publishes_wrapper_last_with_provenance(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            with patch.object(publish_npm, 'npm_command', return_value=['npm']), patch.object(publish_npm.subprocess, 'run') as run:
                publish_npm.publish(root)
            self.assertEqual(run.call_count, 6)
            last = run.call_args_list[-1].args[0]
            self.assertEqual(Path(last[-1]).name, f'ekgf-triplify-{native_packages.version()}.tgz')
            self.assertIn('--provenance', last)
            self.assertTrue(run.call_args_list[-1].kwargs['check'])

    def test_rejects_mismatched_pins_before_publishing_anything(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root, mismatch=True)
            with patch.object(publish_npm, 'npm_command', return_value=['npm']), patch.object(publish_npm.subprocess, 'run') as run:
                with self.assertRaisesRegex(ValueError, 'pin every platform'):
                    publish_npm.publish(root)
                run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
