"""Query OSV using only public package names/versions from Cargo.lock."""

import json
import re
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

ENDPOINT = "https://api.osv.dev/v1/querybatch"
MAX_RESPONSE_BYTES = 2 * 1024 * 1024


def locked_packages(path):
    lock = tomllib.loads(path.read_text())
    if lock.get("version") != 4:
        raise ValueError("Unexpected Cargo.lock format.")
    packages = []
    seen = set()
    for package in lock["package"]:
        if "source" not in package:
            continue
        if package["source"] != "registry+https://github.com/rust-lang/crates.io-index":
            raise ValueError("Only the default crates.io registry is allowed.")
        name, version = package["name"], package["version"]
        if not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", name):
            raise ValueError("Invalid package name.")
        if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?(?:\+[A-Za-z0-9.-]+)?", version):
            raise ValueError("Invalid package version.")
        if not re.fullmatch(r"[a-f0-9]{64}", package.get("checksum", "")):
            raise ValueError("A registry package is missing a SHA-256 checksum.")
        if (name, version) not in seen:
            seen.add((name, version))
            packages.append({"package": {"ecosystem": "crates.io", "name": name}, "version": version})
    if not packages or len(packages) > 1000:
        raise ValueError("Unexpected dependency count.")
    return packages


def read_findings(packages, response):
    results = response.get("results")
    if not isinstance(results, list) or len(results) != len(packages):
        raise ValueError("Unexpected OSV response.")
    findings = []
    for package, result in zip(packages, results):
        if not isinstance(result, dict):
            raise ValueError("Invalid OSV result.")
        vulnerabilities = result.get("vulns", [])
        if not isinstance(vulnerabilities, list):
            raise ValueError("Invalid OSV finding list.")
        for vulnerability in vulnerabilities:
            identifier = vulnerability.get("id") if isinstance(vulnerability, dict) else None
            if not isinstance(identifier, str) or not re.fullmatch(r"[A-Za-z0-9_.-]{1,128}", identifier):
                raise ValueError("Invalid advisory identifier.")
            findings.append(f"{package['package']['name']}@{package['version']}: {identifier}")
    return findings


class NoRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise ValueError("OSV redirects are not accepted.")


def check_packages(packages):
    findings = []
    opener = urllib.request.build_opener(NoRedirects())
    for start in range(0, len(packages), 100):
        batch = packages[start:start + 100]
        request = urllib.request.Request(
            ENDPOINT,
            data=json.dumps({"queries": batch}).encode(),
            headers={"Content-Type": "application/json", "User-Agent": "opencode-sync-ci"},
            method="POST",
        )
        with opener.open(request, timeout=30) as response:
            raw = response.read(MAX_RESPONSE_BYTES + 1)
        if len(raw) > MAX_RESPONSE_BYTES:
            raise ValueError("OSV response is too large.")
        findings.extend(read_findings(batch, json.loads(raw)))
    return findings


def main():
    try:
        root = Path(__file__).resolve().parents[2]
        packages = locked_packages(root / "Cargo.lock")
        findings = check_packages(packages)
    except (OSError, ValueError, KeyError, TypeError, urllib.error.URLError):
        print("Dependency checks could not complete; validation stops.", file=sys.stderr)
        return 1
    for finding in findings:
        print(finding, file=sys.stderr)
    if findings:
        return 1
    print(f"Checked {len(packages)} locked crate versions; OSV reported no matches.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
