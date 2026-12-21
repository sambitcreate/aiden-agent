#!/usr/bin/env bash
# Cross-worktree safe fast dev wrapper for Aiden's Rust workspace (W4-4).
#
# - Pins $HOME/.cargo/bin ahead of PATH so rust-toolchain.toml resolves cleanly over Homebrew.
# - Respects user ~/.cargo/config.toml (never overwrites it) and auto-enables sccache if present
#   and no explicit RUSTC_WRAPPER / CARGO_BUILD_RUSTC_WRAPPER is already set.
# - Sets SCCACHE_BASEDIRS across both the active worktree and the git common-dir parent so
#   compilation artifacts hit sccache across sibling worktrees.
# - Appends canonical --remap-path-prefix flags to RUSTFLAGS without clobbering user RUSTFLAGS.
#
# Usage:
#   rust/tools/dev-fast.sh test --locked -p aiden-updater
#   rust/tools/dev-fast.sh --print-env

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKTREE_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
RUST_DIR="${WORKTREE_ROOT}/rust"
CARGO_HOME_DIR="${CARGO_HOME:-${HOME}/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-${HOME}/.rustup}"

export PATH="${CARGO_HOME_DIR}/bin:${PATH}"

# Compute SCCACHE_BASEDIRS covering this worktree and (if inside a git worktree) the parent repo.
basedirs="${WORKTREE_ROOT}"
if command -v git >/dev/null 2>&1; then
    if git_common="$(git -C "${WORKTREE_ROOT}" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)"; then
        common_parent="$(cd "${git_common}/.." 2>/dev/null && pwd || true)"
        if [ -n "${common_parent}" ] && [ "${common_parent}" != "${WORKTREE_ROOT}" ]; then
            basedirs="${WORKTREE_ROOT}:${common_parent}"
        fi
    fi
fi
if [ -n "${SCCACHE_BASEDIRS:-}" ]; then
    export SCCACHE_BASEDIRS="${SCCACHE_BASEDIRS}:${basedirs}"
else
    export SCCACHE_BASEDIRS="${basedirs}"
fi

# Detect user ~/.cargo/config.toml rustc-wrapper before auto-enabling sccache so we merge cleanly
# instead of overriding an explicit user wrapper.
user_cargo_config="${CARGO_HOME_DIR}/config.toml"
user_has_wrapper=0
if [ -f "${user_cargo_config}" ] && grep -Eq '^[[:space:]]*rustc-wrapper[[:space:]]*=' "${user_cargo_config}"; then
    user_has_wrapper=1
fi

if [ -z "${RUSTC_WRAPPER:-}" ] && [ -z "${CARGO_BUILD_RUSTC_WRAPPER:-}" ] && [ "${user_has_wrapper}" -eq 0 ]; then
    sccache_bin="${SCCACHE_BIN:-$(command -v sccache || true)}"
    if [ -n "${sccache_bin}" ] && [ -x "${sccache_bin}" ]; then
        export CARGO_BUILD_RUSTC_WRAPPER="${sccache_bin}"
    fi
fi

# Append canonical --remap-path-prefix flags for cross-worktree cache hits without clobbering
# existing RUSTFLAGS. Skip any path containing whitespace since Cargo splits RUSTFLAGS on spaces.
append_remap_flag() {
    local src="$1"
    local dst="$2"
    case "${src}" in
        *[[:space:]]*) return 0 ;;
    esac
    local flag="--remap-path-prefix=${src}=${dst}"
    case " ${RUSTFLAGS:-} " in
        *" ${flag} "*) ;;
        *) RUSTFLAGS="${RUSTFLAGS:+${RUSTFLAGS} }${flag}" ;;
    esac
}
append_remap_flag "${WORKTREE_ROOT}" "/aiden"
append_remap_flag "${CARGO_HOME_DIR}" "/cargo"
append_remap_flag "${RUSTUP_HOME_DIR}" "/rustup"
export RUSTFLAGS="${RUSTFLAGS:-}"

if [ "${1:-}" = "--print-env" ]; then
    printf 'WORKTREE_ROOT=%s\n' "${WORKTREE_ROOT}"
    printf 'RUST_DIR=%s\n' "${RUST_DIR}"
    printf 'SCCACHE_BASEDIRS=%s\n' "${SCCACHE_BASEDIRS}"
    printf 'CARGO_BUILD_RUSTC_WRAPPER=%s\n' "${CARGO_BUILD_RUSTC_WRAPPER:-}"
    printf 'RUSTFLAGS=%s\n' "${RUSTFLAGS}"
    exit 0
fi

cd "${RUST_DIR}"
exec cargo "$@"
