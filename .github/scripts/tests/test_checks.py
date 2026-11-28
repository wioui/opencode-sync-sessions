import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPTS = ROOT / ".github" / "scripts"


def load_module(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


inputs = load_module("check_inputs")
dependencies = load_module("check_dependencies")


class InputTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / ".github" / "workflows").mkdir(parents=True)
        for name in ("Cargo.toml", "rust-toolchain.toml"):
            (self.root / name).write_bytes((ROOT / name).read_bytes())
        self.workflow = self.root / ".github" / "workflows" / "ci.yml"
        self.workflow.write_bytes((ROOT / ".github" / "workflows" / "ci.yml").read_bytes())

    def test_current_inputs(self):
        self.assertEqual(inputs.check_inputs(self.root), [])

    def test_extra_workflow(self):
        (self.workflow.parent / "extra.yml").write_text("name: extra")
        self.assertIn("Only .github/workflows/ci.yml is allowed.", inputs.check_inputs(self.root))

    def test_action_and_credentials_contexts(self):
        for addition in ("- uses: example/action@main", "run: echo ${{ github.token }}"):
            with self.subTest(addition=addition):
                self.workflow.write_text((ROOT / ".github/workflows/ci.yml").read_text() + "\n" + addition)
                self.assertTrue(inputs.check_inputs(self.root))

    def test_unpinned_toolchain(self):
        (self.root / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "stable"\n')
        self.assertTrue(inputs.check_inputs(self.root))

    def test_nonempty_or_duplicate_permissions(self):
        original = self.workflow.read_text()
        for text in (original.replace("permissions: {}", "permissions: write-all"), original + "\npermissions: {}"):
            with self.subTest(text=text):
                self.workflow.write_text(text)
                self.assertTrue(inputs.check_inputs(self.root))

    def test_configuration_override(self):
        (self.root / ".cargo").mkdir()
        (self.root / ".cargo" / "config.toml").write_text("[source.crates-io]\n")
        self.assertTrue(inputs.check_inputs(self.root))


class DependencyTests(unittest.TestCase):
    def setUp(self):
        self.packages = [{"package": {"ecosystem": "crates.io", "name": "example"}, "version": "1.0.0"}]

    def test_current_lockfile(self):
        packages = dependencies.locked_packages(ROOT / "Cargo.lock")
        self.assertTrue(packages)
        self.assertNotIn("chrono", [package["package"]["name"] for package in packages])

    def test_empty_results(self):
        self.assertEqual(dependencies.read_findings(self.packages, {"results": [{}]}), [])

    def test_advisory_is_reported(self):
        result = {"results": [{"vulns": [{"id": "RUSTSEC-2026-0001"}]}]}
        self.assertEqual(dependencies.read_findings(self.packages, result), ["example@1.0.0: RUSTSEC-2026-0001"])

    def test_invalid_responses_fail_closed(self):
        for response in ({}, {"results": []}, {"results": [None]}, {"results": [{"vulns": "invalid"}]}):
            with self.subTest(response=response), self.assertRaises(ValueError):
                dependencies.read_findings(self.packages, response)

    def test_advisory_output_cannot_inject_log_commands(self):
        with self.assertRaises(ValueError):
            dependencies.read_findings(self.packages, {"results": [{"vulns": [{"id": "::error::injected\n"}]}]})

    def test_registry_and_checksum_validation(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "Cargo.lock"
            for source, checksum in (("git+https://git.example.org/repo", "a" * 64), ("registry+https://github.com/rust-lang/crates.io-index", "invalid")):
                path.write_text(
                    f'version = 4\n[[package]]\nname = "example"\nversion = "1.0.0"\n'
                    f'source = {json.dumps(source)}\nchecksum = {json.dumps(checksum)}\n'
                )
                with self.subTest(source=source, checksum=checksum), self.assertRaises(ValueError):
                    dependencies.locked_packages(path)


if __name__ == "__main__":
    unittest.main()
