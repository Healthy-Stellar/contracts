#!/usr/bin/env bash
set -euo pipefail

# Script to extend Soroban contract instance storage TTLs on Stellar Mainnet.
# Run weekly by the `Extend Contract TTLs` GitHub Actions workflow
# (.github/workflows/extend-ttls.yml); defaults live in scripts/ttl-defaults.sh
# and are shared with that workflow.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

# shellcheck source=scripts/ttl-defaults.sh
source "${SCRIPT_DIR}/ttl-defaults.sh"

NETWORK="${NETWORK:-mainnet}"
IDENTITY="${STELLAR_IDENTITY:-default}"
CLI_BIN="${CLI_BIN:-stellar}"
MANIFEST_DIR="${MANIFEST_DIR:-${REPO_ROOT}/deployments}"
# ~120 days at 5s per ledger (DEFAULT_TTL_EXTEND_DAYS x LEDGERS_PER_DAY)
LEDGERS_TO_EXTEND="${LEDGERS_TO_EXTEND:-$DEFAULT_LEDGERS_TO_EXTEND}"
# Alert if TTL < ~5 days remaining (DEFAULT_CRITICAL_THRESHOLD_DAYS x LEDGERS_PER_DAY)
CRITICAL_THRESHOLD="${CRITICAL_THRESHOLD:-$DEFAULT_CRITICAL_THRESHOLD}"
DRY_RUN="${DRY_RUN:-false}"
MANIFEST="${MANIFEST:-}"
LIST_IDS_ONLY=false

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Extend instance and WASM code TTLs for all deployed contracts on Stellar Mainnet.

Options:
  --network <name>              Stellar network name (default: mainnet)
  --identity <name>             Stellar CLI source identity (default: STELLAR_IDENTITY or default)
  --ledgers-to-extend <count>   Ledgers to extend TTL (default: ${DEFAULT_LEDGERS_TO_EXTEND}, ~${DEFAULT_TTL_EXTEND_DAYS} days)
  --critical-threshold <ledgers> Alert threshold (default: ${DEFAULT_CRITICAL_THRESHOLD}, ~${DEFAULT_CRITICAL_THRESHOLD_DAYS} days)

Durations assume ~5s per ledger (${LEDGERS_PER_DAY} ledgers per day).
  --dry-run                     Show what would be extended without executing
  --cli-bin <binary>            Stellar CLI binary (default: stellar)
  -h, --help                    Show this help text
EOF
}

log() {
    printf '[extend-ttls] %s\n' "$*" >&2
}

warn() {
    printf '[extend-ttls] WARNING: %s\n' "$*" >&2
}

die() {
    printf '[extend-ttls] ERROR: %s\n' "$*" >&2
    exit 1
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --network)
            NETWORK="$2"
            shift 2
            ;;
        --network=*)
            NETWORK="${1#*=}"
            shift
            ;;
        --identity)
            IDENTITY="$2"
            shift 2
            ;;
        --identity=*)
            IDENTITY="${1#*=}"
            shift
            ;;
        --ledgers-to-extend)
            LEDGERS_TO_EXTEND="$2"
            shift 2
            ;;
        --ledgers-to-extend=*)
            LEDGERS_TO_EXTEND="${1#*=}"
            shift
            ;;
        --critical-threshold)
            CRITICAL_THRESHOLD="$2"
            shift 2
            ;;
        --critical-threshold=*)
            CRITICAL_THRESHOLD="${1#*=}"
            shift
            ;;
        --manifest)
            MANIFEST="$2"
            shift 2
            ;;
        --manifest=*)
            MANIFEST="${1#*=}"
            shift
            ;;
        --list-ids)
            LIST_IDS_ONLY=true
            shift
            ;;
        --dry-run)
            DRY_RUN=true
            shift
            ;;
        --cli-bin)
            CLI_BIN="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'Unknown argument: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "Required command not found: $1"
}

# Print the contract IDs recorded in a deployment manifest, one per line.
# The manifest schema (written by deploy_all.sh, documented in DEPLOYMENT.md)
# keeps each deployed contract under .contracts.<crate>.contract_id; this is
# the single parser for it, shared by the Extend TTLs workflow and CI.
extract_contract_ids() {
    local manifest="$1"
    [[ -f "$manifest" ]] || die "Manifest not found: $manifest"

    local invalid
    invalid="$(jq -r '.contracts // {} | to_entries[]
        | select((.value.contract_id // "") != "" and ((.value.contract_id | tostring) | test("^C[A-Z2-7]{55}$") | not))
        | "\(.key)=\(.value.contract_id)"' "$manifest")" || die "Manifest is not valid JSON: $manifest"
    if [[ -n "$invalid" ]]; then
        while IFS= read -r entry; do
            warn "Skipping malformed contract ID in manifest: $entry"
        done <<< "$invalid"
    fi

    jq -r '.contracts // {} | to_entries[]
        | .value.contract_id // empty
        | tostring
        | select(test("^C[A-Z2-7]{55}$"))' "$manifest"
}

extend_contract_ttl() {
    local contract_id="$1"

    if [[ "$DRY_RUN" == true ]]; then
        log "[DRY RUN] Would extend instance TTL for: $contract_id (+$LEDGERS_TO_EXTEND ledgers)"
        return 0
    fi

    log "Extending instance TTL for: $contract_id (+$LEDGERS_TO_EXTEND ledgers)"
    "$CLI_BIN" contract extend \
        --network "$NETWORK" \
        --source "$IDENTITY" \
        --id "$contract_id" \
        --ledgers-to-extend "$LEDGERS_TO_EXTEND"
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# Print the hash of the WASM the contract instance currently points at, by
# fetching the on-chain code and hashing it (the code entry is keyed by this hash).
fetch_wasm_hash() {
    local contract_id="$1"
    local wasm_file
    wasm_file="$(mktemp)"

    if ! "$CLI_BIN" contract fetch \
        --network "$NETWORK" \
        --id "$contract_id" \
        --out-file "$wasm_file" >/dev/null; then
        rm -f "$wasm_file"
        return 1
    fi
    if [[ ! -s "$wasm_file" ]]; then
        rm -f "$wasm_file"
        return 1
    fi

    sha256_of "$wasm_file"
    rm -f "$wasm_file"
}

extend_code_ttl() {
    local wasm_hash="$1"

    if [[ "$DRY_RUN" == true ]]; then
        log "[DRY RUN] Would extend code TTL for WASM hash: $wasm_hash (+$LEDGERS_TO_EXTEND ledgers)"
        return 0
    fi

    log "Extending code TTL for WASM hash: $wasm_hash (+$LEDGERS_TO_EXTEND ledgers)"
    "$CLI_BIN" contract extend \
        --network "$NETWORK" \
        --source "$IDENTITY" \
        --wasm-hash "$wasm_hash" \
        --ledgers-to-extend "$LEDGERS_TO_EXTEND"
}

check_ttl_threshold() {
    local contract_id="$1"
    local current_ttl

    # Note: This is a placeholder. Actual TTL check would require:
    # - Stellar SDK to query ledger entry
    # - Or a separate RPC call to inspect contract TTL
    # For now, we log that manual checks are recommended

    log "Recommend manual verification of TTL for: $contract_id"
}

require_cmd jq

cd "$REPO_ROOT"
MANIFEST="${MANIFEST:-${MANIFEST_DIR}/${NETWORK}.json}"

if [[ "$LIST_IDS_ONLY" == true ]]; then
    extract_contract_ids "$MANIFEST"
    exit 0
fi

require_cmd "$CLI_BIN"

log "Extending TTLs for $NETWORK"
log "Network: $NETWORK"
log "Identity: $IDENTITY"
log "Ledgers to extend: $LEDGERS_TO_EXTEND"
log "Dry run: $DRY_RUN"

if [[ ! -f "$MANIFEST" ]]; then
    die "Manifest not found at: $MANIFEST"
fi

mapfile -t CONTRACT_IDS < <(extract_contract_ids "$MANIFEST")

if [[ ${#CONTRACT_IDS[@]} -eq 0 ]]; then
    die "No contract IDs found in manifest: $MANIFEST"
fi

log "Found ${#CONTRACT_IDS[@]} contracts to extend"

EXTENDED_COUNT=0
FAILED_COUNT=0
CODE_EXTENDED_COUNT=0
CODE_FAILED_COUNT=0
# Distinct WASM hashes, each extended once even if several contracts share it.
WASM_HASHES=()

for contract_id in "${CONTRACT_IDS[@]}"; do
    if extend_contract_ttl "$contract_id"; then
        EXTENDED_COUNT=$((EXTENDED_COUNT + 1))
        check_ttl_threshold "$contract_id"
    else
        FAILED_COUNT=$((FAILED_COUNT + 1))
        warn "Failed to extend instance TTL for: $contract_id"
    fi

    if wasm_hash="$(fetch_wasm_hash "$contract_id")" && [[ -n "$wasm_hash" ]]; then
        if [[ " ${WASM_HASHES[*]-} " != *" $wasm_hash "* ]]; then
            WASM_HASHES+=("$wasm_hash")
        fi
    else
        CODE_FAILED_COUNT=$((CODE_FAILED_COUNT + 1))
        warn "Failed to resolve on-chain WASM hash for: $contract_id (code entry not extended)"
    fi
done

for wasm_hash in "${WASM_HASHES[@]+"${WASM_HASHES[@]}"}"; do
    if extend_code_ttl "$wasm_hash"; then
        CODE_EXTENDED_COUNT=$((CODE_EXTENDED_COUNT + 1))
    else
        CODE_FAILED_COUNT=$((CODE_FAILED_COUNT + 1))
        warn "Failed to extend code TTL for WASM hash: $wasm_hash"
    fi
done

TOTAL_FAILED=$((FAILED_COUNT + CODE_FAILED_COUNT))

log
log "TTL Extension Summary:"
log "  Instances extended: $EXTENDED_COUNT"
log "  Instances failed: $FAILED_COUNT"
log "  Code entries extended: $CODE_EXTENDED_COUNT (distinct WASM hashes: ${#WASM_HASHES[@]})"
log "  Code entries failed: $CODE_FAILED_COUNT"
log "  Extended: $((EXTENDED_COUNT + CODE_EXTENDED_COUNT))"
log "  Failed: $TOTAL_FAILED"
log "  Total contracts: ${#CONTRACT_IDS[@]}"

if [[ $TOTAL_FAILED -gt 0 ]]; then
    warn "Some instance or code entries failed to extend. Please review and retry."
    exit 1
fi

log "All instance and code TTLs extended successfully."
