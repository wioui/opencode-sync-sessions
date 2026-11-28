# Maintaining the project

## CI

The single workflow, `.github/workflows/ci.yml`, validates synthetic data only.

- No repository permissions, backup credentials, publishing credentials, or third-party actions.
- An anonymous, depth-one Git fetch checks out the exact event commit, without stored credentials, hooks, LFS, or submodules.
- Rust is pinned in `rust-toolchain.toml` and CI. Update both deliberately after reviewing the release.
- The committed lockfile has checksums. A standard-library Python script checks all locked registry packages against OSV before compiling; an unavailable or malformed response stops validation.
- After downloading the locked dependencies, compilation and tests run with `--frozen`, a minimal environment, and no network. Linux uses a network namespace with an unprivileged UID, cleared supplementary groups and no-new-privileges; macOS uses an inherited sandbox profile.
- Jobs have time limits and superseded runs are cancelled. There is no shared build cache, artifact upload, publishing job, or self-hosted runner.

These controls reduce exposure. A lockfile or clean advisory result does **not** prove that a dependency is trustworthy, and a passing CI is not proof of the absence of vulnerabilities. Runner images and Rust's distribution infrastructure remain trusted inputs. Bootstrap/dependency download steps need network access.

For local checks (Python 3.11+):

```sh
python3 .github/scripts/check_inputs.py
python3 -m unittest discover -s .github/scripts/tests -v
python3 .github/scripts/check_dependencies.py
```

## Repository controls

Keep these settings in the repository's GitHub administration—not just in YAML, which a contributor can change:

1. Protect `main`: require pull requests and CI, disallow force pushes and deletion. Require an independent trusted review of workflow, toolchain and dependency changes when there is a second maintainer. `CODEOWNERS` sends review requests but does not enforce approval by itself.
2. Require approval of runs from **all external contributors**. Review every change to `.github/` before approving a run.
3. Limit execution to the CI workflow and its `push`, `pull_request`, and `workflow_dispatch` events using Actions policies. Block execution of other workflow paths.
4. Disable external actions, keep default workflow token permissions read-only, and prevent workflows from approving pull requests. The CI itself requests no permissions.
5. Enable secret scanning and push protection where available. Do not add secrets to this public project's Actions settings.
6. Review Dependabot pull requests manually; there is no automatic merge. Routine dependency updates have a seven-day cooldown.

Repository settings are **not inherited** when someone forks or clones the project. Apply these controls to your own fork too.

## Personal backups and account access

GitHub Actions is unnecessary in the private session backup repository. Disable it there: the local CLI and macOS LaunchAgent use Git directly and do not need it.

Use a fine-grained, expiring Git credential limited to the backup repository's contents. Do not grant it workflow modification or administration permissions. Protect your GitHub account with a passkey or hardware security key, review active tokens/sessions, and keep machine credentials outside conversations and Git.

An administrator account or sufficiently privileged token can change repository policies. These controls cannot make a compromised account safe. A credential with read access to a private backup can also read its plaintext transcripts **without** running Actions.

If an unexpected workflow appears, disable Actions, preserve the relevant commits and run records, review every branch/fork and workflow run, revoke the access credential that enabled the change, and rotate credentials that the workflow or repository history exposed. Removing the workflow alone does not revoke stolen credentials.
