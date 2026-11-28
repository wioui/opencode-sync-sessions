#!/usr/bin/env bash
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/validate.sh"
toolchain="${RUSTUP_TOOLCHAIN:?RUSTUP_TOOLCHAIN must name the reviewed Rust release}"
[[ "$toolchain" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
compiler="$(rustup which --toolchain "$toolchain" rustc)"
documentation="$(rustup which --toolchain "$toolchain" rustdoc)"
export PATH="$(dirname "$compiler"):$PATH"
export RUSTC="$compiler"
export RUSTDOC="$documentation"

if [[ "${1:-}" == "--inner" ]]; then
  export CARGO_NET_OFFLINE=true
  python3 - <<'PY'
import errno
import os
import re
import socket
import sys
from pathlib import Path

if sys.platform == "linux":
    status = Path("/proc/self/status").read_text()
    if os.geteuid() == 0 or not re.search(r"(?m)^NoNewPrivs:\s+1$", status):
        raise SystemExit("Validation must run unprivileged with no-new-privileges.")
try:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as connection:
        connection.sendto(b"ci-probe", ("127.0.0.1", 9))
except OSError as error:
    if error.errno not in (errno.EPERM, errno.EACCES, errno.ENETUNREACH):
        raise SystemExit("Could not verify the network sandbox.") from error
else:
    raise SystemExit("The network sandbox is not active; validation stops.")
print("Outbound network probe was blocked.")
PY
  rustup run "$toolchain" cargo fmt --all -- --check
  rustup run "$toolchain" cargo clippy --all-targets --frozen -- -D warnings
  rustup run "$toolchain" cargo test --all-targets --frozen
  exit
fi

environment=(
  "PATH=$PATH"
  "HOME=$HOME"
  "CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}"
  "RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}"
  "RUSTUP_TOOLCHAIN=$toolchain"
  "RUSTC=$compiler"
  "RUSTDOC=$documentation"
  "TMPDIR=${TMPDIR:-/tmp}"
  "CARGO_TERM_COLOR=${CARGO_TERM_COLOR:-always}"
  "CI=true"
  "GIT_CONFIG_GLOBAL=/dev/null"
  "GIT_CONFIG_NOSYSTEM=1"
  "GIT_TERMINAL_PROMPT=0"
)

case "$(uname -s)" in
  Linux)
    # A fresh network namespace, an unprivileged UID, no supplementary groups,
    # and no-new-privileges keep build scripts away from network and sudo/Docker.
    exec sudo -- unshare --net -- \
      setpriv --reuid="$(id -u)" --regid="$(id -g)" --clear-groups --no-new-privs \
      env -i "${environment[@]}" bash "$script" --inner
    ;;
  Darwin)
    # The profile is inherited by child processes. Fail rather than run without it.
    exec sandbox-exec -p '(version 1)(allow default)(deny network*)' \
      env -i "${environment[@]}" bash "$script" --inner
    ;;
  *)
    printf '%s\n' 'No validation sandbox is configured for this operating system.' >&2
    exit 1
    ;;
esac
