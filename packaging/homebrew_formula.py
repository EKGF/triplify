"""Render the Homebrew formula from the release ZIPs.

EKGF/homebrew-tap copies triplify.rb from the latest GitHub release.
"""
import argparse
import hashlib
from pathlib import Path

TARGETS = ('aarch64-apple-darwin', 'aarch64-unknown-linux-gnu', 'x86_64-unknown-linux-gnu')

FORMULA = '''class Triplify < Formula
  desc "Turn CSV, spreadsheets and Parquet into raw RDF without mapping"
  homepage "https://ekgf.org/triplify/"
  license "MIT"

  on_macos do
    depends_on arch: :arm64
    on_arm do
      url "{base}/triplify-aarch64-apple-darwin.zip"
      sha256 "{aarch64-apple-darwin}"
    end
  end

  on_linux do
    on_arm do
      url "{base}/triplify-aarch64-unknown-linux-gnu.zip"
      sha256 "{aarch64-unknown-linux-gnu}"
    end
    on_intel do
      url "{base}/triplify-x86_64-unknown-linux-gnu.zip"
      sha256 "{x86_64-unknown-linux-gnu}"
    end
  end

  def install
    bin.install "triplify"
  end

  test do
    assert_match version.to_s, shell_output("#{{bin}}/triplify --version")
  end
end
'''


def digest(assets, target):
    return hashlib.sha256((assets / f'triplify-{target}.zip').read_bytes()).hexdigest()


def render(digests, base):
    """The formula for the SHA-256 by target, downloading from `base`."""
    if set(digests) != set(TARGETS):
        raise ValueError(f'the formula needs exactly the checksums of {TARGETS}')
    return FORMULA.format_map({**digests, 'base': base.rstrip('/')})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--assets', type=Path, required=True)
    parser.add_argument('--base', required=True, help='the URL of the directory with the ZIPs')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    args.output.write_text(
        render({target: digest(args.assets, target) for target in TARGETS}, args.base),
        encoding='utf-8')
