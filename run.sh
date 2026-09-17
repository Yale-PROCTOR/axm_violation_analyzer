#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 ]]; then
	echo "Usage: $(basename "$0") [OPTIONS] <PROJECT_PATH> [CARGO OPTIONS]"
	exit 1
fi

ANALYZER_LOG_FILE=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        -o|--output)
			ANALYZER_LOG_FILE="$2"
			shift 2 
            ;;
        *)
            POSITIONAL_ARGS+=("$1")
            shift
            ;;
    esac
done

if [[ -z "$ANALYZER_LOG_FILE" ]]; then
    ANALYZER_LOG_FILE="AXM_ANALYSIS.jsonl"
fi

USER_PROJECT_PATH="${POSITIONAL_ARGS[0]}"
POSITIONAL_ARGS=("${POSITIONAL_ARGS[@]:1}")

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
INSTRUMENTER_BIN_DIR="${PROJECT_DIR}/instrumenter/target/release"
RUNTIME_BIN_DIR="${PROJECT_DIR}/runtime/target/release"

build_subpackage() {
    ( cd "${PROJECT_DIR}/${1}" && cargo build --release )
}

build_subpackage instrumenter
build_subpackage runtime

INSTRUMENTER_SYSROOT="$(cd "${PROJECT_DIR}/instrumenter" && rustc --print sysroot)"
export LD_LIBRARY_PATH="${INSTRUMENTER_SYSROOT}/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

> "$ANALYZER_LOG_FILE"
export ANALYZER_LOG_FILE

RUSTFLAGS="-L ${RUNTIME_BIN_DIR}/deps --extern runtime_logger=${RUNTIME_BIN_DIR}/libruntime.rlib" \
RUSTC_WORKSPACE_WRAPPER="${INSTRUMENTER_BIN_DIR}/instrumenter" \
cargo run --manifest-path "${USER_PROJECT_PATH}/Cargo.toml" "${POSITIONAL_ARGS[@]}"
