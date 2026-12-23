#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"

NETWORK="testnet"
IDENTITY="${STELLAR_IDENTITY:-default}"
DRY_RUN=false
SKIP_BUILD=false
SKIP_OPTIMIZE=false
SKIP_INIT=false
FORCE=false
CHECK_CONTRACTS_ONLY=false
LIST_CONTRACTS_ONLY=false
CLI_BIN="${CLI_BIN:-stellar}"
TARGET_DIR="${TARGET_DIR:-${REPO_ROOT}/target/wasm32v1-none/release}"
MANIFEST_DIR="${MANIFEST_DIR:-${REPO_ROOT}/deployments}"
CONTRACTS_FILTER="${DEPLOY_CONTRACTS:-}"
CONSTRUCTOR_CONFIG="${CONSTRUCTOR_CONFIG:-}"
SUMMARY_FILE="${SUMMARY_FILE:-}"
GIT_SHA="$(cd "$REPO_ROOT" && git rev-parse --short HEAD 2>/dev/null || printf 'unknown')"
DEPLOYMENT_TIMESTAMP="$(date -u +'%Y-%m-%dT%H:%M:%SZ')"
CLI_VERSION=""

# Set by deploy_contract (it runs in the current shell, not a subshell).
DEPLOYED_ID=""
DEPLOYED_WASM=""
DEPLOYED_OPTIMIZED=false

# A Stellar contract address: "C" followed by 55 base32 characters.
CONTRACT_ID_REGEX='^C[A-Z2-7]{55}$'

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Deploy Healthy Stellar contracts in dependency order and write
deployments/<network>.json.

Options:
  --network <name>              Stellar network name (default: testnet)
  --identity <name>             Stellar CLI source identity (default: STELLAR_IDENTITY or default)
  --admin-address <address>     Admin address for constructor arguments
                                (default: the address of --identity)
  --contracts <a,b,...>         Deploy only these contracts (default: all)
  --constructor-config <file>   JSON file with per-contract constructor arguments
                                (default: deployments/<network>.constructor-args.json, if present)
  --summary-file <file>         Write a markdown deployment summary to this file
  --dry-run                     Print the deployment plan without building or submitting txs
  --skip-build                  Use existing WASM artifacts
  --skip-optimize               Skip WASM optimization step
  --skip-init                   Deprecated no-op: contracts configure themselves in __constructor
  --cli-bin <binary>            Stellar CLI binary (default: stellar)
  -h, --help                    Show this help text

Constructor arguments are checked for every selected contract before anything
is built or submitted. The script exits non-zero if any contract fails to
build or deploy.
EOF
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
        --admin-address)
            ADMIN_ADDRESS="$2"
            shift 2
            ;;
        --admin-address=*)
            ADMIN_ADDRESS="${1#*=}"
            shift
            ;;
        --contracts)
            CONTRACTS_FILTER="$2"
            shift 2
            ;;
        --contracts=*)
            CONTRACTS_FILTER="${1#*=}"
            shift
            ;;
        --constructor-config)
            CONSTRUCTOR_CONFIG="$2"
            shift 2
            ;;
        --constructor-config=*)
            CONSTRUCTOR_CONFIG="${1#*=}"
            shift
            ;;
        --summary-file)
            SUMMARY_FILE="$2"
            shift 2
            ;;
        --summary-file=*)
            SUMMARY_FILE="${1#*=}"
            shift
            ;;
        --dry-run)
            DRY_RUN=true
            shift
            ;;
        --force)
            FORCE=true
            shift
            ;;
        --check-contracts)
            CHECK_CONTRACTS_ONLY=true
            shift
            ;;
        --list-contracts)
            LIST_CONTRACTS_ONLY=true
            shift
            ;;
        --skip-build)
            SKIP_BUILD=true
            shift
            ;;
        --skip-optimize)
            SKIP_OPTIMIZE=true
            shift
            ;;
        --skip-init)
            SKIP_INIT=true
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

# Deployment order: every contract comes after the contracts whose IDs its
# constructor takes (see deployments/<network>.constructor-args.json).
CONTRACTS=(
    access-control
    provider-registry
    doctor-registry
    hospital-registry
    Contracts
    insurer-registry
    prior-authorization
    patient-registry
    health-records
    zk-eligibility
    zk-eligibility-verifier
    prescription-management
    emergency-medical-info
    financial-records
    medical-claims
    referral
    lab-management
    allergy-tracking
    allergy-management
    immunization-registry
    imaging-radiology
    clinical-guideline
    clinical-trial
    hospital-discharge-management
    care-plan
    pacs-integration
    healthcare-analytics
    healthcare-credentialing
    nutrition-care-management
    dental-records
    mental-health
    rehabilitation-services
    prenatal-pediatric
    hai-tracking
    medical-device-tracking
    telemedicine
    multisig-governance
    upgrade-governance
)

# Workspace `cdylib` crates that are deliberately not deployed, as
# "<crate>|<reason>" entries. A cdylib crate that is in neither CONTRACTS nor
# EXCLUDED fails validate_contract_list.
EXCLUDED=(
)

log() {
    printf '[deploy-all] %s\n' "$*" >&2
}

die() {
    printf '[deploy-all] error: %s\n' "$*" >&2
    exit 1
}

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

wasm_path_for() {
    local contract="$1"
    local wasm_name="${contract//-/_}.wasm"
    printf '%s/%s' "$TARGET_DIR" "$wasm_name"
}

compute_wasm_hash() {
    local wasm_path="$1"
    if [[ -f "$wasm_path" ]]; then
        sha256sum "$wasm_path" | awk '{print $1}'
    else
        printf ''
    fi
}

contains() {
    local needle="$1"
    shift
    local item
    for item in "$@"; do
        [[ "$item" == "$needle" ]] && return 0
    done
    return 1
}

# A crate that builds a contract WASM (library crates such as `shared` and
# `ttl-config` have nothing to deploy).
is_contract_crate() {
    local cargo_toml="${REPO_ROOT}/contracts/$1/Cargo.toml"
    [[ -f "$cargo_toml" ]] && grep -q 'cdylib' "$cargo_toml"
}

# True when the contract's `__constructor` takes arguments besides `env`.
requires_constructor_args() {
    local src="${REPO_ROOT}/contracts/$1/src"
    grep -rqs 'fn __constructor' "$src" || return 1
    ! grep -rqsE 'fn __constructor\([[:space:]]*_?env: Env[[:space:]]*\)' "$src"
}

# Update deployments/<network>.json in place: keep the contracts recorded by
# earlier runs and add or replace the one given.
#   update_manifest <status> [<contract> <contract_id> <wasm_hash>]
update_manifest() {
    python3 - "$MANIFEST" "$NETWORK" "$DEPLOYMENT_TIMESTAMP" "$GIT_SHA" "$@" <<'PY'
import json
import sys

path, network, deployed_at, git_sha, status, *entry = sys.argv[1:]
try:
    with open(path) as f:
        existing = json.load(f)
except (OSError, ValueError):
    existing = {}
contracts = existing.get("contracts")
if not isinstance(contracts, dict):
    contracts = {}
if entry:
    name, contract_id, wasm_hash = entry
    contracts[name] = {"contract_id": contract_id, "wasm_hash": wasm_hash, "git_sha": git_sha}
manifest = {
    "network": network,
    "deployed_at": deployed_at,
    "git_sha": git_sha,
    "status": status,
    "contracts": contracts,
}
with open(path, "w") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
PY
}

# Resolve a contract's entry in the constructor config into CLI arguments,
# written NUL-separated to stdout.
#   resolve_config_args <contract> <check|resolve> [<contract deployed earlier in this run>...]
# Exit status: 0 resolved, 1 missing values (reported on stderr), 3 no entry.
resolve_config_args() {
    local contract="$1"
    local mode="$2"
    shift 2
    python3 - "$CONSTRUCTOR_CONFIG" "$MANIFEST" "$contract" "$mode" "$@" <<'PY'
import json
import os
import re
import sys

config_path, manifest_path, contract, mode, *planned = sys.argv[1:]
with open(config_path) as f:
    config = json.load(f)
if contract not in config:
    sys.exit(3)

deployed = {}
try:
    with open(manifest_path) as f:
        manifest = json.load(f)
    for name, entry in (manifest.get("contracts") or {}).items():
        contract_id = entry.get("contract_id", "") if isinstance(entry, dict) else ""
        if re.fullmatch(r"C[A-Z2-7]{55}", contract_id or ""):
            deployed[name] = contract_id
except (OSError, ValueError):
    pass

errors = []

def resolve(value, param):
    if isinstance(value, str):
        if value.startswith("@"):
            ref = value[1:]
            if ref in deployed:
                return deployed[ref]
            if mode == "check" and ref in planned:
                return value
            errors.append(
                f"--{param} needs the {ref} contract ID, but {ref} is not in {manifest_path}"
                + (" and is not deployed earlier in this run" if mode == "check" else "")
            )
            return value

        def from_env(match):
            name = match.group(1)
            if not os.environ.get(name):
                errors.append(f"--{param} needs environment variable {name}, which is not set")
                return ""
            return os.environ[name]

        return re.sub(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}", from_env, value)
    if isinstance(value, list):
        return [resolve(item, param) for item in value]
    return value

args = []
for param, value in config[contract].items():
    resolved = resolve(value, param)
    args += [f"--{param}", resolved if isinstance(resolved, str) else json.dumps(resolved)]

if errors:
    for error in errors:
        print(f"[deploy-all] error: {contract}: {error}", file=sys.stderr)
    sys.exit(1)
if mode == "resolve":
    sys.stdout.write("".join(arg + "\0" for arg in args))
PY
}

# Write a contract's constructor arguments, NUL-separated, to <out>.
#   constructor_args <contract> <check|resolve> <out> [<contract deployed earlier in this run>...]
#
# Sources, in order of precedence:
#   1. DEPLOY_CONSTRUCTOR_ARGS_<CONTRACT> (contract name upper-cased with `-`
#      replaced by `_`), e.g.
#        DEPLOY_CONSTRUCTOR_ARGS_REHABILITATION_SERVICES="--admin G... --provider_registry C..."
#   2. The contract's entry in the constructor config
#      (deployments/<network>.constructor-args.json by default).
#   3. DEPLOY_CONSTRUCTOR_ARGS, applied to any contract without one of the above.
# A contract whose `__constructor` takes arguments but has none of these is an error.
constructor_args() {
    local contract="$1"
    local mode="$2"
    local out="$3"
    shift 3

    local contract_ctor_var
    contract_ctor_var="DEPLOY_CONSTRUCTOR_ARGS_${contract//-/_}"
    contract_ctor_var="$(printf '%s' "$contract_ctor_var" | tr '[:lower:]' '[:upper:]')"
    local -a words=()

    if [[ -n "${!contract_ctor_var:-}" ]]; then
        # shellcheck disable=SC2206
        words=(${!contract_ctor_var})
        printf '%s\0' "${words[@]}" > "$out"
        return 0
    fi

    if [[ -n "$CONSTRUCTOR_CONFIG" ]]; then
        local status=0
        resolve_config_args "$contract" "$mode" "$@" > "$out" || status=$?
        if [[ $status -ne 3 ]]; then
            return "$status"
        fi
    fi

    : > "$out"
    if [[ -n "${DEPLOY_CONSTRUCTOR_ARGS:-}" ]]; then
        # shellcheck disable=SC2206
        words=(${DEPLOY_CONSTRUCTOR_ARGS})
        printf '%s\0' "${words[@]}" > "$out"
        return 0
    fi

    if requires_constructor_args "$contract"; then
        log "error: ${contract}: __constructor takes arguments, but none are configured." \
            "Add \"${contract}\" to ${CONSTRUCTOR_CONFIG:-a constructor config (--constructor-config)} or set ${contract_ctor_var}."
        return 1
    fi
}

# Produce an up-to-date <name>.optimized.wasm next to <name>.wasm.
# Returns 0 when the optimized file exists and is not older than the source
# WASM, 1 otherwise. An optimized file older than the source is never reused:
# it is regenerated, or removed if optimization fails, so a rebuild can never
# ship a previously optimized binary.
optimize_wasm() {
    local wasm_path="$1"
    local optimized_path="${wasm_path%.wasm}.optimized.wasm"

    if [[ -f "$optimized_path" && ! "$wasm_path" -nt "$optimized_path" ]]; then
        log "optimized WASM is up to date: $(basename "$optimized_path")"
        return 0
    fi

    if [[ ! -f "$optimized_path" || "$wasm_path" -nt "$optimized_path" ]]; then
        log "optimizing WASM: $(basename "$wasm_path")"
        # stdout goes to stderr: deploy_contract's stdout is reserved for the contract ID.
        "$CLI_BIN" contract optimize --wasm "$wasm_path" --wasm-out "$optimized_path" >&2 || {
            log "warning: optimization failed, using unoptimized WASM"
            rm -f "$optimized_path"
            return 0
        }
    fi

    [[ -f "$optimized_path" ]]
}

# Deploy one contract and print its validated contract ID on stdout. The CLI's
# own output and errors go to stderr and are never taken as the ID.
# Exit status: 0 deployed, 1 deploy failed, 2 WASM missing, 3 constructor arguments missing.
deploy_contract() {
    local contract="$1"
    local wasm_path
    wasm_path="$(wasm_path_for "$contract")"

    if [[ "$DRY_RUN" == true ]]; then
        log "would deploy ${contract} from ${wasm_path}"
        printf 'DRY_RUN_%s\n' "${contract//-/_}"
        return 0
    fi

    if [[ ! -f "$wasm_path" ]]; then
        log "error: missing WASM for ${contract}: ${wasm_path}"
        return 2
    fi

    # Deploy the optimized WASM only when it was (re)built from the current
    # source; with --skip-optimize always deploy the unoptimized WASM.
    local deploy_wasm="$wasm_path"
    if [[ "$SKIP_OPTIMIZE" == false ]] && optimize_wasm "$wasm_path"; then
        deploy_wasm="${wasm_path%.wasm}.optimized.wasm"
        DEPLOYED_OPTIMIZED=true
    fi
    DEPLOYED_WASM="$deploy_wasm"

    # Contracts migrated to `__constructor` bind their configuration atomically
    # as part of contract creation (they no longer expose `initialize`); their
    # arguments are passed after `--`.
    local args_file
    args_file="$(mktemp)"
    if ! constructor_args "$contract" resolve "$args_file"; then
        rm -f "$args_file"
        return 3
    fi
    local -a ctor_args=()
    local arg
    while IFS= read -r -d '' arg; do
        ctor_args+=("$arg")
    done < "$args_file"
    rm -f "$args_file"

    local -a deploy_cmd=(
        "$CLI_BIN" contract deploy
        --network "$NETWORK"
        --source "$IDENTITY"
        --wasm "$deploy_wasm"
    )
    if [[ ${#ctor_args[@]} -gt 0 ]]; then
        deploy_cmd+=(-- "${ctor_args[@]}")
    fi

    log "deploying ${contract}"
    local output
    if ! output="$("${deploy_cmd[@]}")"; then
        log "error: deployment of ${contract} failed"
        return 1
    fi

    local contract_id
    contract_id="$(printf '%s\n' "$output" | awk 'NF { line = $0 } END { print line }' | tr -d '[:space:]')"
    if [[ ! "$contract_id" =~ $CONTRACT_ID_REGEX ]]; then
        log "error: deployment of ${contract} did not return a valid contract ID (got: ${contract_id:-<empty>})"
        return 1
    fi

    printf '%s\n' "$contract_id"
}

SUMMARY_ROWS=()
SUCCEEDED=0
FAILED=0

record() {
    SUMMARY_ROWS+=("| $1 | $2 | $3 |")
}

record_failure() {
    record "$1" "$2" "-"
    FAILED=$((FAILED + 1))
}

write_summary() {
    [[ -n "$SUMMARY_FILE" ]] || return 0
    {
        printf '## Deployment Summary (%s)\n\n' "$NETWORK"
        printf '**Deployed at:** %s\n' "$(date -u '+%Y-%m-%d %H:%M:%S UTC')"
        printf '**Commit:** %s\n\n' "$GIT_SHA"
        printf '| Contract | Status | Contract ID |\n'
        printf '|----------|--------|-------------|\n'
        if [[ ${#SUMMARY_ROWS[@]} -gt 0 ]]; then
            printf '%s\n' "${SUMMARY_ROWS[@]}"
        fi
        printf '\n**Succeeded:** %d, **Failed:** %d\n' "$SUCCEEDED" "$FAILED"
    } > "$SUMMARY_FILE"
}

cd "$REPO_ROOT"

if [[ "$LIST_CONTRACTS_ONLY" == true ]]; then
    printf '%s\n' "${CONTRACTS[@]}"
    exit 0
fi

# Always check the list, including in --dry-run, so library crates or
# forgotten cdylib crates are reported before anything is built or submitted.
validate_contract_list || die "CONTRACTS does not match the workspace cdylib crates"

if [[ "$CHECK_CONTRACTS_ONLY" == true ]]; then
    exit 0
fi

mkdir -p "$MANIFEST_DIR"
MANIFEST="${MANIFEST_DIR}/${NETWORK}.json"

if [[ -z "$CONSTRUCTOR_CONFIG" && -f "${MANIFEST_DIR}/${NETWORK}.constructor-args.json" ]]; then
    CONSTRUCTOR_CONFIG="${MANIFEST_DIR}/${NETWORK}.constructor-args.json"
fi
if [[ -n "$CONSTRUCTOR_CONFIG" && ! -f "$CONSTRUCTOR_CONFIG" ]]; then
    die "constructor config not found: ${CONSTRUCTOR_CONFIG}"
fi

# Values the constructor config may reference as ${VAR}.
if [[ -z "${ADMIN_ADDRESS:-}" ]] && command -v "$CLI_BIN" >/dev/null 2>&1; then
    ADMIN_ADDRESS="$("$CLI_BIN" keys address "$IDENTITY" 2>/dev/null || true)"
fi
export ADMIN_ADDRESS="${ADMIN_ADDRESS:-}"
export TREASURY_ADDRESS="${TREASURY_ADDRESS:-$ADMIN_ADDRESS}"
if [[ -z "${FEE_TOKEN_ADDRESS:-}" ]] && command -v "$CLI_BIN" >/dev/null 2>&1; then
    # Default fee token: the network's native XLM asset contract.
    FEE_TOKEN_ADDRESS="$("$CLI_BIN" contract id asset --asset native --network "$NETWORK" 2>/dev/null || true)"
fi
export FEE_TOKEN_ADDRESS="${FEE_TOKEN_ADDRESS:-}"

# Pick the contracts to deploy, keeping dependency order.
SELECTED=()
if [[ -z "$CONTRACTS_FILTER" ]]; then
    SELECTED=("${CONTRACTS[@]}")
else
    REQUESTED=()
    IFS=',' read -ra requested_raw <<< "$CONTRACTS_FILTER"
    for name in "${requested_raw[@]}"; do
        name="$(printf '%s' "$name" | xargs)" # trim whitespace
        [[ -n "$name" ]] && REQUESTED+=("$name")
    done
    if [[ ${#REQUESTED[@]} -eq 0 ]]; then
        die "--contracts was given but names no contracts"
    fi
    for contract in "${CONTRACTS[@]}"; do
        if contains "$contract" "${REQUESTED[@]}"; then
            SELECTED+=("$contract")
        fi
    done
    for name in "${REQUESTED[@]}"; do
        if [[ ${#SELECTED[@]} -gt 0 ]] && contains "$name" "${SELECTED[@]}"; then
            continue
        fi
        if is_contract_crate "$name"; then
            SELECTED+=("$name")
        else
            log "warning: ${name} is not a deployable contract crate, skipping"
            record "$name" "⚠️ Not a contract" "-"
        fi
    done
fi

log "network=${NETWORK} identity=${IDENTITY} dry_run=${DRY_RUN}"
log "contracts: ${SELECTED[*]:-<none>}"
log "constructor config: ${CONSTRUCTOR_CONFIG:-<none>}"

if [[ ${#SELECTED[@]} -eq 0 ]]; then
    log "nothing to deploy"
    write_summary
    exit 0
fi

# Preflight: check every contract's constructor arguments before anything is
# built or submitted, so a missing value fails fast with the contract's name.
PLANNED=()
PREFLIGHT_ERRORS=0
for contract in "${SELECTED[@]}"; do
    if ! constructor_args "$contract" check /dev/null ${PLANNED[@]+"${PLANNED[@]}"}; then
        PREFLIGHT_ERRORS=$((PREFLIGHT_ERRORS + 1))
        record "$contract" "❌ Missing constructor arguments" "-"
    fi
    PLANNED+=("$contract")
done
if [[ $PREFLIGHT_ERRORS -gt 0 ]]; then
    FAILED=$PREFLIGHT_ERRORS
    write_summary
    die "constructor arguments are missing for ${PREFLIGHT_ERRORS} contract(s); nothing was built or deployed"
fi

if [[ "$DRY_RUN" == false ]]; then
    update_manifest "in_progress"
fi

for contract in "${SELECTED[@]}"; do
    if [[ "$DRY_RUN" == false && "$SKIP_BUILD" == false ]]; then
        log "building ${contract}"
        if ! cargo build --locked --target wasm32-unknown-unknown --release --package "$contract"; then
            log "error: build failed for ${contract}"
            record_failure "$contract" "❌ Build Failed"
            continue
        fi
    fi

    status=0
    contract_id="$(deploy_contract "$contract")" || status=$?
    case "$status" in
        0)
            SUCCEEDED=$((SUCCEEDED + 1))
            record "$contract" "✅ Success" "\`${contract_id}\`"
            if [[ "$DRY_RUN" == false ]]; then
                update_manifest "in_progress" "$contract" "$contract_id" \
                    "$(compute_wasm_hash "$(wasm_path_for "$contract")")"
                printf '%s\n' "$contract_id" > "${MANIFEST_DIR}/${contract}_${NETWORK}.txt"
            fi
            ;;
        2) record_failure "$contract" "❌ WASM Not Found" ;;
        3) record_failure "$contract" "❌ Missing constructor arguments" ;;
        *) record_failure "$contract" "❌ Deploy Failed" ;;
    esac
done

if [[ "$DRY_RUN" == false ]]; then
    if [[ $FAILED -gt 0 ]]; then
        update_manifest "INCOMPLETE"
    else
        update_manifest "COMPLETE"
    fi
fi
write_summary

log "succeeded: ${SUCCEEDED}, failed: ${FAILED}"
if [[ $FAILED -gt 0 ]]; then
    die "${FAILED} contract(s) failed to build or deploy"
fi
log "deployment complete: ${MANIFEST}"
