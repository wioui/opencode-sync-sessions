"""Check the intentionally small set of CI inputs without installing packages."""

import re
import sys
import tomllib
from pathlib import Path

ALLOWED_EXPRESSIONS = {
    "github.repository",
    "github.sha",
    "github.server_url",
    "github.workflow",
    "github.event.pull_request.number || github.ref",
    "matrix.os",
}


def check_inputs(root):
    errors = []
    directory = root / ".github" / "workflows"
    if directory.is_symlink():
        return ["The workflow directory must not be a symlink."]
    paths = sorted(directory.iterdir())
    if [path.name for path in paths] != ["ci.yml"]:
        errors.append("Only .github/workflows/ci.yml is allowed.")
    workflow = directory / "ci.yml"
    if workflow.is_symlink() or not workflow.is_file():
        return errors + ["The CI workflow must be a regular file."]
    text = workflow.read_text()
    permissions = re.findall(r"(?m)^\s*permissions\s*:\s*([^\n]*)", text)
    if permissions != ["{}"]:
        errors.append("CI must declare exactly one permissions: {} block.")
    if re.search(r"""(?:["']?uses["']?)\s*:""", text):
        errors.append("This workflow must not use external or composite actions.")
    for forbidden in ("pull_request_target", "workflow_run", "self-hosted", "http://", "secrets."):
        if forbidden in text:
            errors.append(f"Unsupported workflow input: {forbidden}")
    expressions = re.findall(r"\$\{\{\s*(.*?)\s*\}\}", text, flags=re.DOTALL)
    if any(expression.strip() not in ALLOWED_EXPRESSIONS for expression in expressions):
        errors.append("Only the documented GitHub context expressions are allowed.")
    if "os: [ubuntu-24.04, macos-15]" not in text:
        errors.append("CI must use the documented GitHub-hosted runner labels.")
    if not re.search(r"(?m)^\s+timeout-minutes:\s*20\s*$", text):
        errors.append("CI must have a 20-minute job timeout.")
    toolchain = tomllib.loads((root / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", toolchain):
        errors.append("Rust must be pinned to an exact release.")
    if f'RUSTUP_TOOLCHAIN: "{toolchain}"' not in text:
        errors.append("CI and rust-toolchain.toml must use the same Rust release.")
    package = tomllib.loads((root / "Cargo.toml").read_text())["package"]
    if package.get("build") is not False:
        errors.append("Automatic package build scripts must remain disabled.")
    if package.get("rust-version") != toolchain:
        errors.append("The package and CI must declare the same Rust release.")
    if any((root / ".cargo" / name).exists() for name in ("config", "config.toml")):
        errors.append("Cargo source/configuration overrides require a separate review.")
    return errors


def main():
    try:
        errors = check_inputs(Path(__file__).resolve().parents[2])
    except (OSError, ValueError, KeyError):
        print("Cannot validate CI input files.", file=sys.stderr)
        return 1
    for error in errors:
        print(error, file=sys.stderr)
    if errors:
        return 1
    print("CI input checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
