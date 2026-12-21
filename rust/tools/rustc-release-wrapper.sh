#!/usr/bin/env bash
# Packaged-build-only RUSTC_WRAPPER for Aiden desktop releases (W4-4).
#
# Injects:
#   - On macOS target units with `-C metadata=`:
#       -Zuse-sync-unwind=yes
#       -Cllvm-args=--emit-compact-unwind-non-canonical   (3.7-9.2 MiB __eh_frame savings)
#       -Zshare-generics=yes                              (non-fat-LTO units only)
#     with RUSTC_BOOTSTRAP=1 strictly scoped to the wrapped rustc invocation.
#   - On every Cargo compilation unit carrying `-C metadata=`:
#       canonical --remap-path-prefix mappings for deterministic, path-free release binaries.
#
# Every packaged binary built with this wrapper MUST pass `<binary> --unwind-check`
# (enforced automatically by `aiden-xtask` macOS packaging audit).
#
# Usage:
#   RUSTC_WRAPPER="$PWD/rust/tools/rustc-release-wrapper.sh" cargo build --release ...
#
# Testing:
#   AIDEN_WRAPPER_DRY_RUN=1 rust/tools/rustc-release-wrapper.sh rustc <args...>

set -euo pipefail

if [ "$#" -lt 1 ]; then
    echo "usage: $0 <rustc> [args...]" >&2
    exit 2
fi

RUSTC_BIN="$1"
shift

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="${AIDEN_REPO_ROOT:-$(cd "${SCRIPT_DIR}/../.." && pwd)}"
CARGO_HOME_DIR="${CARGO_HOME:-${HOME}/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-${HOME}/.rustup}"

has_metadata=0
is_proc_macro=0
is_build_script=0
is_fat_lto=0
target_triple=""

prev=""
for arg in "$@"; do
    case "${prev}" in
        -C)
            case "${arg}" in
                metadata=*) has_metadata=1 ;;
                lto|lto=fat|lto=yes|lto=true) is_fat_lto=1 ;;
            esac
            ;;
        --crate-type)
            if [ "${arg}" = "proc-macro" ]; then
                is_proc_macro=1
            fi
            ;;
        --crate-name)
            if [ "${arg}" = "build_script_build" ]; then
                is_build_script=1
            fi
            ;;
        --target)
            target_triple="${arg}"
            ;;
    esac

    case "${arg}" in
        -Cmetadata=*) has_metadata=1 ;;
        -Clto|-Clto=fat|-Clto=yes|-Clto=true) is_fat_lto=1 ;;
        --crate-type=proc-macro) is_proc_macro=1 ;;
        --crate-name=build_script_build) is_build_script=1 ;;
        --target=*) target_triple="${arg#--target=}" ;;
    esac

    prev="${arg}"
done

# Strictly scope flag injection to real Cargo compilation units (`-C metadata=`),
# leaving rustc probes (`-vV`, `--print=*`), build scripts, and proc-macros untouched.
extra_args=()
use_bootstrap=0

if [ "${has_metadata}" -eq 1 ] && [ "${is_proc_macro}" -eq 0 ] && [ "${is_build_script}" -eq 0 ]; then
    extra_args+=(
        "--remap-path-prefix=${REPO_ROOT}=/aiden"
        "--remap-path-prefix=${CARGO_HOME_DIR}=/cargo"
        "--remap-path-prefix=${RUSTUP_HOME_DIR}=/rustup"
    )

    is_macos_target=0
    if [ -n "${target_triple}" ]; then
        case "${target_triple}" in
            *apple-darwin*) is_macos_target=1 ;;
        esac
    elif [ "$(uname -s)" = "Darwin" ]; then
        is_macos_target=1
    fi

    if [ "${is_macos_target}" -eq 1 ] && [ "${AIDEN_DISABLE_COMPACT_UNWIND:-0}" != "1" ]; then
        use_bootstrap=1
        extra_args+=(
            "-Zuse-sync-unwind=yes"
            "-Cllvm-args=--emit-compact-unwind-non-canonical"
        )
        if [ "${is_fat_lto}" -eq 0 ]; then
            extra_args+=("-Zshare-generics=yes")
        fi
    fi
fi

if [ "${AIDEN_WRAPPER_DRY_RUN:-0}" = "1" ]; then
    printf 'RUSTC_BOOTSTRAP=%s\n' "${use_bootstrap}"
    printf '%s\n' "${RUSTC_BIN}" "$@" ${extra_args[@]+"${extra_args[@]}"}
    exit 0
fi

if [ "${use_bootstrap}" -eq 1 ]; then
    exec env RUSTC_BOOTSTRAP=1 "${RUSTC_BIN}" "$@" ${extra_args[@]+"${extra_args[@]}"}
else
    exec "${RUSTC_BIN}" "$@" ${extra_args[@]+"${extra_args[@]}"}
fi
