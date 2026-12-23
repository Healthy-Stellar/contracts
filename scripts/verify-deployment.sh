#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

MANIFEST_FILE=""
NETWORK=""
CLI_BIN="${CLI_BIN:-stellar}"
# Must match the target used by scripts/deploy_all.sh.
BUILD_TARGET="wasm32-unknown-unknown"
TARGET_DIR="${TARGET_DIR:-${REPO_ROOT}/target/${BUILD_TARGET}/release}"
SKIP_BUILD=false
VERBOSE=false

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Verify deployed contracts against a deployment manifest.

For each contract in the manifest, three SHA-256 hashes are compared:
  on-chain  the code fetched from the network for its contract_id
  manifest  the wasm_hash recorded by deploy_all.sh
  local     a rebuild from source, with the same target and optimization
            settings as the deployment

A contract passes only when all three are equal.

Options:
  --manifest <path>      Path to deployment manifest JSON (required)
  --network <name>       Network to query (default: the manifest's "network")
  --target-dir <dir>     Target directory for WASM artifacts (default: ${TARGET_DIR})
  --cli-bin <binary>     Stellar CLI binary (default: stellar)
  --skip-build           Use existing WASM artifacts instead of rebuilding
  -v, --verbose          Enable verbose output
  -h, --help             Show this help text
EOF
}

log() {
    if [[ "$VERBOSE" == true ]]; then
        printf '[verify-deployment] %s\n' "$*" >&2
    fi
}

error() {
    printf '[verify-deployment] error: %s\n' "$*" >&2
}

wasm_path_for() {
    local contract="$1"
    local wasm_name="${contract//-/_}.wasm"
    printf '%s/%s' "$TARGET_DIR" "$wasm_name"
}

hash_file() {
    sha256sum "$1" | awk '{print $1}'
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --manifest)
            MANIFEST_FILE="$2"
            shift 2
            ;;
        --manifest=*)
            MANIFEST_FILE="${1#*=}"
            shift
            ;;
        --network)
            NETWORK="$2"
            shift 2
            ;;
        --network=*)
            NETWORK="${1#*=}"
            shift
            ;;
        --target-dir)
            TARGET_DIR="$2"
            shift 2
            ;;
        --target-dir=*)
            TARGET_DIR="${1#*=}"
            shift
            ;;
        --cli-bin)
            CLI_BIN="$2"
            shift 2
            ;;
        --skip-build)
            SKIP_BUILD=true
            shift
            ;;
        -v|--verbose)
            VERBOSE=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            error "unknown argument: $1"
            usage >&2
            exit 2
            ;;
    esac
done

if [[ -z "$MANIFEST_FILE" ]]; then
    error "manifest file is required"
    usage >&2
    exit 2
fi

if [[ ! -f "$MANIFEST_FILE" ]]; then
    error "manifest file not found: $MANIFEST_FILE"
    exit 1
fi

MANIFEST_FILE="$(cd -- "$(dirname -- "$MANIFEST_FILE")" && pwd)/$(basename -- "$MANIFEST_FILE")"

if [[ -z "$NETWORK" ]]; then
    NETWORK="$(jq -r '.network // empty' "$MANIFEST_FILE" 2>/dev/null || printf '')"
fi
if [[ -z "$NETWORK" ]]; then
    error "network not given and not found in manifest; pass --network"
    exit 2
fi

cd "$REPO_ROOT"

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

manifest_cli="$(jq -r '.cli_version // empty' "$MANIFEST_FILE" 2>/dev/null || printf '')"
local_cli="$("$CLI_BIN" --version 2>/dev/null | head -n1 || true)"
if [[ -n "$manifest_cli" && "$manifest_cli" != "$local_cli" ]]; then
    printf '[verify-deployment] warning: CLI version differs from deployment (deployed with "%s", using "%s"); optimized local builds may not match\n' \
        "$manifest_cli" "$local_cli" >&2
fi

log "reading manifest from: $MANIFEST_FILE"
log "network: $NETWORK"
log "target directory: $TARGET_DIR"
if [[ "$SKIP_BUILD" == false ]]; then
    log "rebuilding workspace for ${BUILD_TARGET}..."
    cargo build --locked --target "$BUILD_TARGET" --release --workspace >/dev/null 2>&1
fi

log "verifying contract hashes..."

passed=0
failed=0
missing=0

while IFS= read -r contract; do
    [[ -n "$contract" ]] || continue

    contract_id="$(jq -r --arg c "$contract" '.contracts[$c].contract_id // empty' "$MANIFEST_FILE" 2>/dev/null || printf '')"
    manifest_hash="$(jq -r --arg c "$contract" '.contracts[$c].wasm_hash // empty' "$MANIFEST_FILE" 2>/dev/null || printf '')"
    optimized="$(jq -r --arg c "$contract" '.contracts[$c].optimized // false' "$MANIFEST_FILE" 2>/dev/null || printf 'false')"

    if [[ -z "$contract_id" || -z "$manifest_hash" ]]; then
        printf '%-40s MISSING (no contract_id or wasm_hash in manifest)\n' "$contract"
        missing=$((missing + 1))
        continue
    fi

    # On-chain: fetch the code installed for this contract ID.
    onchain_hash=""
    onchain_wasm="${WORK_DIR}/${contract}.onchain.wasm"
    if "$CLI_BIN" contract fetch \
        --id "$contract_id" \
        --network "$NETWORK" \
        --out-file "$onchain_wasm" >/dev/null 2>&1 && [[ -s "$onchain_wasm" ]]; then
        onchain_hash="$(hash_file "$onchain_wasm")"
    fi

    # Local: rebuild output, optimized the same way as the deployment.
    local_hash=""
    wasm_path="$(wasm_path_for "$contract")"
    if [[ -f "$wasm_path" ]]; then
        if [[ "$optimized" == true ]]; then
            local_wasm="${WORK_DIR}/${contract}.optimized.wasm"
            if "$CLI_BIN" contract optimize --wasm "$wasm_path" --wasm-out "$local_wasm" >/dev/null 2>&1 \
                && [[ -f "$local_wasm" ]]; then
                local_hash="$(hash_file "$local_wasm")"
            fi
        else
            local_hash="$(hash_file "$wasm_path")"
        fi
    fi

    status="PASS"
    reasons=()
    if [[ -z "$onchain_hash" ]]; then
        status="FAIL"
        reasons+=("could not fetch on-chain code")
    elif [[ "$onchain_hash" != "$manifest_hash" ]]; then
        status="FAIL"
        reasons+=("on-chain differs from manifest")
    fi
    if [[ -z "$local_hash" ]]; then
        status="FAIL"
        reasons+=("no local build at ${wasm_path}")
    elif [[ "$local_hash" != "$manifest_hash" ]]; then
        status="FAIL"
        reasons+=("local build differs from manifest")
    fi

    if [[ "$status" == "PASS" ]]; then
        printf '%-40s PASS\n' "$contract"
        passed=$((passed + 1))
    else
        reason_text="$(IFS=';'; printf '%s' "${reasons[*]}")"
        printf '%-40s FAIL (%s)\n' "$contract" "${reason_text//;/; }"
        failed=$((failed + 1))
    fi
    printf '    %-10s %s\n' "on-chain:" "${onchain_hash:-<unavailable>}"
    printf '    %-10s %s\n' "manifest:" "$manifest_hash"
    printf '    %-10s %s\n' "local:" "${local_hash:-<unavailable>}"
done < <(jq -r '.contracts // {} | keys[]' "$MANIFEST_FILE" 2>/dev/null || printf '')

printf '\n%-40s %d passed, %d failed, %d missing\n' "Summary:" "$passed" "$failed" "$missing"

if [[ $failed -gt 0 || $missing -gt 0 ]]; then
    exit 1
fi

exit 0
