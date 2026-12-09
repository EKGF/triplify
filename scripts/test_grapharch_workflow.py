"""Verify the scheduled GraphArch website workflow."""

from pathlib import Path
import unittest


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/grapharch.yml"


class GraphArchWorkflowTests(unittest.TestCase):
    def test_website_refreshes_weekly_using_the_shared_action(self):
        workflow = WORKFLOW.read_text()
        self.assertRegex(workflow, r"(?m)^  schedule:\n    - cron: '\d+ \d+ \* \* [0-6]'$")
        self.assertIn("uses: EKGF/grapharch/.github/actions/grapharch@latest", workflow)
        self.assertNotIn("uses: EKGF/grapharch@", workflow)

    def test_new_runs_cancel_builds_while_deployments_remain_serialized(self):
        workflow = WORKFLOW.read_text()
        build, deploy = workflow.split("\n  deploy:\n", 1)
        self.assertIn("group: website-build-${{ github.ref }}\n      cancel-in-progress: true", build)
        self.assertIn("group: website-deploy\n      cancel-in-progress: false", deploy)
        self.assertIn("needs: build", deploy)


if __name__ == "__main__":
    unittest.main()
