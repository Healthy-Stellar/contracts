#!/usr/bin/env bash
set -euo pipefail

# Script to check and extend Soroban contract instance storage TTLs on Stellar.
# Run weekly (extension) and daily (--check-only) by the `Extend Contract TTLs`
# GitHub Actions workflow (.github/workflows/extend-ttls.yml); defaults live in
# scripts/ttl-defaults.sh and are shared with that workflow.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

# shellcheck source=scripts/ttl-defaults.sh
source "${SCRIPT_DIR}/ttl-defaults.sh"

NETWORK="${NETWORK:-mainnet}"
RPC_URL="${RPC_URL:-}"
IDENTITY="${STELLAR_IDENTITY:-default}"
CLI_BIN="${CLI_BIN:-stellar}"
MANIFEST_DIR="${MANIFEST_DIR:-${REPO_ROOT}/deployments}"
# ~120 days at 5s per ledger (DEFAULT_TTL_EXTEND_DAYS x LEDGERS_PER_DAY)
LEDGERS_TO_EXTEND="${LEDGERS_TO_EXTEND:-$DEFAULT_LEDGERS_TO_EXTEND}"
# Alert if TTL < ~5 days remaining (DEFAULT_CRITICAL_THRESHOLD_DAYS x LEDGERS_PER_DAY)
CRITICAL_THRESHOLD="${CRITICAL_THRESHOLD:-$DEFAULT_CRITICAL_THRESHOLD}"
DRY_RUN="${DRY_RUN:-false}"
CHECK_ONLY="${CHECK_ONLY:-false}"
MANIFEST="${MANIFEST:-}"
LIST_IDS_ONLY=false

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Check and extend instance and WASM code TTLs for all deployed contracts on Stellar.

Options:
  --network <name>               Stellar network name (default: mainnet)
  --rpc-url <url>                Soroban RPC URL (default: derived from --network)
  --identity <name>              Stellar CLI source identity (default: STELLAR_IDENTITY or default)
  --ledgers-to-extend <count>    Ledgers to extend TTL (default: ${DEFAULT_LEDGERS_TO_EXTEND}, ~${DEFAULT_TTL_EXTEND_DAYS} days)
  --critical-threshold <ledgers> Alert/fail threshold in ledgers (default: ${DEFAULT_CRITICAL_THRESHOLD}, ~${DEFAULT_CRITICAL_THRESHOLD_DAYS} days)
  --check-only                   Query and check TTLs against --critical-threshold without extending
  --dry-run                      Check TTLs and show what would be extended without submitting txs
  --manifest <path>              Path to deployment manifest JSON
  --list-ids                     Print valid contract IDs from manifest and exit
  --cli-bin <binary>             Stellar CLI binary (default: stellar)
  -h, --help                     Show this help text

Durations assume ~5s per ledger (${LEDGERS_PER_DAY} ledgers per day).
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
        --rpc-url)
            RPC_URL="$2"
            shift 2
            ;;
        --rpc-url=*)
            RPC_URL="${1#*=}"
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
        --check-only)
            CHECK_ONLY=true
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

resolve_rpc_url() {
    if [[ -n "$RPC_URL" ]]; then
        printf '%s' "$RPC_URL"
        return 0
    fi

    case "$NETWORK" in
        mainnet)
            printf 'https://mainnet.sorobanrpc.com'
            ;;
        testnet)
            printf 'https://soroban-testnet.stellar.org'
            ;;
        futurenet)
            printf 'https://rpc-futurenet.stellar.org'
            ;;
        local|standalone)
            printf 'http://localhost:8000/soroban/rpc'
            ;;
        *)
            die "No default RPC URL for network '$NETWORK'; pass --rpc-url <url>"
            ;;
    esac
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

# Encode a StrKey contract ID (C...) into the base64 XDR LedgerKey for its
# ContractData instance entry (LedgerEntryType::CONTRACT_DATA = 6,
# ScAddressType::SC_ADDRESS_TYPE_CONTRACT = 1,
# SCValType::SCV_CONTRACT_INSTANCE = 19,
# ContractDataDurability::PERSISTENT = 1).
encode_instance_ledger_key_xdr() {
    local contract_id="$1"
    python3 - "$contract_id" <<'PY'
import base64
import struct
import sys

cid = sys.argv[1]
raw = base64.b32decode(cid)
if len(raw) != 35 or raw[0] != (2 << 3):
    sys.stderr.write(f"Invalid contract StrKey: {cid}\n")
    sys.exit(1)
contract_hash = raw[1:33]

xdr = (
    struct.pack(">I", 6)      # LedgerEntryType::CONTRACT_DATA
    + struct.pack(">I", 1)    # ScAddressType::SC_ADDRESS_TYPE_CONTRACT
    + contract_hash           # 32-byte Hash
    + struct.pack(">I", 19)   # SCValType::SCV_CONTRACT_INSTANCE
    + struct.pack(">I", 1)    # ContractDataDurability::PERSISTENT
)
print(base64.b64encode(xdr).decode("ascii"))
PY
}

rpc_get_latest_ledger() {
    local rpc_url="$1"
    local payload resp err seq

    payload='{"jsonrpc":"2.0","id":1,"method":"getLatestLedger"}'
    resp="$(curl -sSfL -H "Content-Type: application/json" -d "$payload" "$rpc_url")" || return 1

    err="$(printf '%s' "$resp" | jq -r '.error.message // empty')"
    if [[ -n "$err" ]]; then
        warn "RPC getLatestLedger error: $err"
        return 1
    fi

    seq="$(printf '%s' "$resp" | jq -r '.result.sequence // empty')"
    [[ "$seq" =~ ^[0-9]+$ ]] || return 1
    printf '%s' "$seq"
}

# Print "<liveUntilLedgerSeq>" for the contract's instance entry, or "MISSING"
# if the entry is not found (e.g. archived or never initialized).
rpc_get_instance_live_until_ledger() {
    local rpc_url="$1"
    local contract_id="$2"
    local key_xdr payload resp err count live_until

    key_xdr="$(encode_instance_ledger_key_xdr "$contract_id")" || return 1
    payload="$(jq -nc --arg key "$key_xdr" '{"jsonrpc":"2.0","id":1,"method":"getLedgerEntries","params":{"keys":[$key]}}')"
    resp="$(curl -sSfL -H "Content-Type: application/json" -d "$payload" "$rpc_url")" || return 1

    err="$(printf '%s' "$resp" | jq -r '.error.message // empty')"
    if [[ -n "$err" ]]; then
        warn "RPC getLedgerEntries error for ${contract_id}: $err"
        return 1
    fi

    count="$(printf '%s' "$resp" | jq -r '(.result.entries // []) | length')"
    if [[ "$count" -eq 0 ]]; then
        printf 'MISSING'
        return 0
    fi

    live_until="$(printf '%s' "$resp" | jq -r '.result.entries[0].liveUntilLedgerSeq // empty')"
    if [[ -z "$live_until" ]]; then
        printf 'MISSING'
        return 0
    fi
    [[ "$live_until" =~ ^[0-9]+$ ]] || return 1
    printf '%s' "$live_until"
}

# Query liveUntilLedgerSeq for the contract's instance via RPC getLedgerEntries,
# compare it against latest_ledger, and compare remaining ledgers with
# CRITICAL_THRESHOLD. Returns:
#   0 = TTL healthy (>= CRITICAL_THRESHOLD)
#   1 = TTL critical (< CRITICAL_THRESHOLD) or entry missing/archived
#   2 = RPC query failed
check_ttl_threshold() {
    local contract_id="$1"
    local latest_ledger="$2"
    local rpc_url="$3"
    local live_until remaining approx_days warn_threshold

    if ! live_until="$(rpc_get_instance_live_until_ledger "$rpc_url" "$contract_id")"; then
        warn "Failed to query instance TTL via RPC for: $contract_id"
        return 2
    fi

    if [[ "$live_until" == "MISSING" ]]; then
        warn "CRITICAL: Instance ledger entry missing or archived for $contract_id (latestLedger=$latest_ledger, criticalThreshold=$CRITICAL_THRESHOLD)"
        return 1
    fi

    if (( live_until <= latest_ledger )); then
        remaining=0
    else
        remaining=$((live_until - latest_ledger))
    fi
    approx_days=$((remaining / LEDGERS_PER_DAY))
    warn_threshold=$((CRITICAL_THRESHOLD * 2))

    if (( remaining < CRITICAL_THRESHOLD )); then
        warn "CRITICAL: $contract_id instance TTL is $remaining ledgers (~${approx_days}d; liveUntilLedgerSeq=$live_until, latestLedger=$latest_ledger) < critical threshold $CRITICAL_THRESHOLD ledgers"
        return 1
    fi

    if (( remaining < warn_threshold )); then
        warn "LOW TTL: $contract_id instance TTL is $remaining ledgers (~${approx_days}d; liveUntilLedgerSeq=$live_until, latestLedger=$latest_ledger), approaching critical threshold $CRITICAL_THRESHOLD ledgers"
    else
        log "OK: $contract_id instance TTL is $remaining ledgers (~${approx_days}d; liveUntilLedgerSeq=$live_until, latestLedger=$latest_ledger, threshold=$CRITICAL_THRESHOLD)"
    fi

    return 0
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

require_cmd jq

cd "$REPO_ROOT"
MANIFEST="${MANIFEST:-${MANIFEST_DIR}/${NETWORK}.json}"

if [[ "$LIST_IDS_ONLY" == true ]]; then
    extract_contract_ids "$MANIFEST"
    exit 0
fi

[[ "$CRITICAL_THRESHOLD" =~ ^[0-9]+$ ]] || die "--critical-threshold must be a non-negative integer (got: $CRITICAL_THRESHOLD)"
[[ "$LEDGERS_TO_EXTEND" =~ ^[0-9]+$ ]] || die "--ledgers-to-extend must be a non-negative integer (got: $LEDGERS_TO_EXTEND)"

require_cmd curl
require_cmd python3

if [[ "$CHECK_ONLY" != true ]]; then
    require_cmd "$CLI_BIN"
fi

RESOLVED_RPC_URL="$(resolve_rpc_url)"

log "Mode: $( [[ "$CHECK_ONLY" == true ]] && echo "check-only" || echo "check-and-extend" )"
log "Network: $NETWORK"
log "RPC URL: $RESOLVED_RPC_URL"
if [[ "$CHECK_ONLY" != true ]]; then
    log "Identity: $IDENTITY"
    log "Ledgers to extend: $LEDGERS_TO_EXTEND"
    log "Dry run: $DRY_RUN"
fi
log "Critical threshold: $CRITICAL_THRESHOLD ledgers (~$((CRITICAL_THRESHOLD / LEDGERS_PER_DAY)) days)"

if [[ ! -f "$MANIFEST" ]]; then
    die "Manifest not found at: $MANIFEST"
fi

mapfile -t CONTRACT_IDS < <(extract_contract_ids "$MANIFEST")

if [[ ${#CONTRACT_IDS[@]} -eq 0 ]]; then
    die "No contract IDs found in manifest: $MANIFEST"
fi

LATEST_LEDGER="$(rpc_get_latest_ledger "$RESOLVED_RPC_URL")" || die "Failed to fetch latest ledger from RPC: $RESOLVED_RPC_URL"
log "Latest ledger sequence: $LATEST_LEDGER"
log "Found ${#CONTRACT_IDS[@]} contracts in manifest"

CHECKED_OK_COUNT=0
CRITICAL_COUNT=0
CHECK_ERROR_COUNT=0
EXTENDED_COUNT=0
FAILED_COUNT=0
CODE_EXTENDED_COUNT=0
CODE_FAILED_COUNT=0
# Distinct WASM hashes, each extended once even if several contracts share it.
WASM_HASHES=()

for contract_id in "${CONTRACT_IDS[@]}"; do
    # Always inspect current TTL BEFORE extending so low/archived TTLs are
    # detected and alerted on rather than masked by an extension.
    check_rc=0
    check_ttl_threshold "$contract_id" "$LATEST_LEDGER" "$RESOLVED_RPC_URL" || check_rc=$?
    case "$check_rc" in
        0)
            CHECKED_OK_COUNT=$((CHECKED_OK_COUNT + 1))
            ;;
        1)
            CRITICAL_COUNT=$((CRITICAL_COUNT + 1))
            ;;
        *)
            CHECK_ERROR_COUNT=$((CHECK_ERROR_COUNT + 1))
            ;;
    esac

    if [[ "$CHECK_ONLY" == true ]]; then
        continue
    fi

    if extend_contract_ttl "$contract_id"; then
        EXTENDED_COUNT=$((EXTENDED_COUNT + 1))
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

if [[ "$CHECK_ONLY" != true ]]; then
    for wasm_hash in "${WASM_HASHES[@]+"${WASM_HASHES[@]}"}"; do
        if extend_code_ttl "$wasm_hash"; then
            CODE_EXTENDED_COUNT=$((CODE_EXTENDED_COUNT + 1))
        else
            CODE_FAILED_COUNT=$((CODE_FAILED_COUNT + 1))
            warn "Failed to extend code TTL for WASM hash: $wasm_hash"
        fi
    done
fi

TOTAL_FAILED=$((FAILED_COUNT + CODE_FAILED_COUNT))

log
log "TTL Check & Extension Summary:"
log "  Total contracts: ${#CONTRACT_IDS[@]}"
log "  TTL healthy (>= ${CRITICAL_THRESHOLD} ledgers): $CHECKED_OK_COUNT"
log "  TTL below critical threshold / missing: $CRITICAL_COUNT"
log "  TTL RPC check errors: $CHECK_ERROR_COUNT"

if [[ "$CHECK_ONLY" == true ]]; then
    if (( CRITICAL_COUNT > 0 || CHECK_ERROR_COUNT > 0 )); then
        die "TTL check failed: ${CRITICAL_COUNT} contract(s) below critical threshold (${CRITICAL_THRESHOLD} ledgers), ${CHECK_ERROR_COUNT} RPC check error(s)."
    fi
    log "All contract instance TTLs are above the critical threshold."
    exit 0
fi

log "  Instances extended: $EXTENDED_COUNT"
log "  Instances failed: $FAILED_COUNT"
log "  Code entries extended: $CODE_EXTENDED_COUNT (distinct WASM hashes: ${#WASM_HASHES[@]})"
log "  Code entries failed: $CODE_FAILED_COUNT"
log "  Extended: $((EXTENDED_COUNT + CODE_EXTENDED_COUNT))"
log "  Failed: $TOTAL_FAILED"

if (( TOTAL_FAILED > 0 )); then
    warn "Some instance or code entries failed to extend. Please review and retry."
    exit 1
fi

if (( CRITICAL_COUNT > 0 || CHECK_ERROR_COUNT > 0 )); then
    warn "Pre-extension TTL check reported ${CRITICAL_COUNT} critical contract(s) and ${CHECK_ERROR_COUNT} check error(s)."
    exit 1
fi

log "All instance and code TTLs checked and extended successfully."