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
CLI_BIN="${CLI_BIN:-stellar}"
TARGET_DIR="${TARGET_DIR:-${REPO_ROOT}/target/wasm32-unknown-unknown/release}"
MANIFEST_DIR="${MANIFEST_DIR:-${REPO_ROOT}/deployments}"
GIT_SHA="$(cd "$REPO_ROOT" && git rev-parse --short HEAD 2>/dev/null || printf 'unknown')"
DEPLOYMENT_TIMESTAMP="$(date -u +'%Y-%m-%dT%H:%M:%SZ')"
CLI_VERSION=""

# Set by deploy_contract (it runs in the current shell, not a subshell).
DEPLOYED_ID=""
DEPLOYED_WASM=""
DEPLOYED_OPTIMIZED=false

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Deploy all Healthy Stellar contracts in dependency order and write
deployments/<network>.json.

Options:
  --network <name>           Stellar network name (default: testnet)
  --identity <name>          Stellar CLI source identity (default: STELLAR_IDENTITY or default)
  --admin-address <address>  Admin address for initialize calls
  --dry-run                  Print the deployment plan without building or submitting txs
  --skip-build               Use existing WASM artifacts
  --skip-optimize            Skip WASM optimization step
  --skip-init                Deprecated no-op: contracts configure themselves in __constructor
  --cli-bin <binary>         Stellar CLI binary (default: stellar)
  -h, --help                 Show this help text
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
        --dry-run)
            DRY_RUN=true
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

CONTRACTS=(
    ttl-config
    shared
    access-control
    provider-registry
    doctor-registry
    hospital-registry
    insurer-registry
    patient-registry
    health-records
    zk-eligibility
    zk-eligibility-verifier
    prescription-management
    emergency-medical-info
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
    financial-records
    multisig-governance
    upgrade-governance
)

log() {
    printf '[deploy-all] %s\n' "$*" >&2
}

die() {
    printf '[deploy-all] error: %s\n' "$*" >&2
    exit 1
}

wasm_path_for() {
    local contract="$1"
    local wasm_name="${contract//-/_}.wasm"
    printf '%s/%s' "$TARGET_DIR" "$wasm_name"
}

json_escape() {
    printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'
}

compute_wasm_hash() {
    local wasm_path="$1"
    if [[ -f "$wasm_path" ]]; then
        sha256sum "$wasm_path" | awk '{print $1}'
    else
        printf ''
    fi
}

# Each manifest entry is a group of four values:
#   <contract> <contract_id> <deployed_wasm_path> <optimized:true|false>
# wasm_hash is computed from the file that was actually uploaded, so it
# matches the code hash on the ledger.
write_manifest() {
    local manifest="$1"
    local status="$2"
    shift 2
    local -a contracts=("$@")

    {
        printf '{\n'
        printf '  "network": "%s",\n' "$(json_escape "$NETWORK")"
        printf '  "deployed_at": "%s",\n' "$(json_escape "$DEPLOYMENT_TIMESTAMP")"
        printf '  "git_sha": "%s",\n' "$(json_escape "$GIT_SHA")"
        printf '  "status": "%s",\n' "$(json_escape "$status")"
        printf '  "cli_version": "%s",\n' "$(json_escape "$CLI_VERSION")"
        printf '  "contracts": {\n'

        local first=true
        local i=0
        while [[ $i -lt ${#contracts[@]} ]]; do
            local contract="${contracts[$i]}"
            local contract_id="${contracts[$((i+1))]}"
            local wasm_path="${contracts[$((i+2))]}"
            local optimized="${contracts[$((i+3))]}"
            local wasm_hash
            wasm_hash="$(compute_wasm_hash "$wasm_path")"

            if [[ "$first" == true ]]; then
                first=false
            else
                printf ',\n'
            fi

            printf '    "%s": {\n' "$(json_escape "$contract")"
            printf '      "contract_id": "%s",\n' "$(json_escape "$contract_id")"
            printf '      "wasm_hash": "%s",\n' "$(json_escape "$wasm_hash")"
            printf '      "wasm_file": "%s",\n' "$(json_escape "$(basename "$wasm_path")")"
            printf '      "optimized": %s,\n' "$optimized"
            printf '      "git_sha": "%s"\n' "$(json_escape "$GIT_SHA")"
            printf '    }'

            i=$((i + 4))
        done

        printf '\n  }\n'
        printf '}\n'
    } > "$manifest"
}

contract_already_deployed() {
    local contract="$1"
    local manifest="$2"

    # Check if contract ID exists in manifest
    grep -q "\"${contract}\"" "$manifest" 2>/dev/null && \
    grep -q '^[A-Z][A-Z0-9]*' "$manifest" 2>/dev/null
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

    log "optimizing WASM: $(basename "$wasm_path")"
    rm -f "$optimized_path"
    if ! "$CLI_BIN" contract optimize --wasm "$wasm_path" --wasm-out "$optimized_path" >&2; then
        rm -f "$optimized_path"
        log "warning: optimization failed, using unoptimized WASM"
        return 1
    fi

    [[ -f "$optimized_path" ]]
}

# Deploy one contract. Sets DEPLOYED_ID, DEPLOYED_WASM (the file that was
# uploaded) and DEPLOYED_OPTIMIZED. Call it directly, not in $(...), so those
# variables reach the caller.
deploy_contract() {
    local contract="$1"
    local wasm_path
    wasm_path="$(wasm_path_for "$contract")"

    DEPLOYED_ID=""
    DEPLOYED_WASM="$wasm_path"
    DEPLOYED_OPTIMIZED=false

    if [[ "$DRY_RUN" == true ]]; then
        if [[ "$SKIP_OPTIMIZE" == false ]]; then
            DEPLOYED_WASM="${wasm_path%.wasm}.optimized.wasm"
            DEPLOYED_OPTIMIZED=true
        fi
        log "would deploy ${contract} from ${DEPLOYED_WASM}"
        DEPLOYED_ID="DRY_RUN_${contract//-/_}"
        return
    fi

    [[ -f "$wasm_path" ]] || die "missing WASM for ${contract}: ${wasm_path}"

    # Deploy the optimized WASM only when it was (re)built from the current
    # source; with --skip-optimize always deploy the unoptimized WASM.
    local deploy_wasm="$wasm_path"
    if [[ "$SKIP_OPTIMIZE" == false ]] && optimize_wasm "$wasm_path"; then
        deploy_wasm="${wasm_path%.wasm}.optimized.wasm"
        DEPLOYED_OPTIMIZED=true
    fi
    DEPLOYED_WASM="$deploy_wasm"

    log "deploying ${contract} from $(basename "$deploy_wasm")"

    # Contracts migrated to `__constructor` bind their configuration atomically
    # as part of contract creation (they no longer expose `initialize`). Pass
    # their constructor arguments after `--`, e.g.:
    #   DEPLOY_CONSTRUCTOR_ARGS="--admin G..." ./scripts/deploy_all.sh
    #
    # Per-contract constructor arguments can be supplied via
    # DEPLOY_CONSTRUCTOR_ARGS_<CONTRACT> (contract name upper-cased with `-`
    # replaced by `_`), e.g.:
    #   DEPLOY_CONSTRUCTOR_ARGS_REHABILITATION_SERVICES="--admin G... --provider_registry C..."
    # These take precedence over the global DEPLOY_CONSTRUCTOR_ARGS.
    local -a ctor_args=()
    local contract_ctor_var
    contract_ctor_var="DEPLOY_CONSTRUCTOR_ARGS_${contract//-/_}"
    contract_ctor_var="${contract_ctor_var^^}"
    local contract_ctor_args="${!contract_ctor_var:-}"
    if [[ -z "$contract_ctor_args" ]]; then
        contract_ctor_args="${DEPLOY_CONSTRUCTOR_ARGS:-}"
    fi
    if [[ -n "$contract_ctor_args" ]]; then
        # shellcheck disable=SC2206
        ctor_args=(${contract_ctor_args})
    fi

    DEPLOYED_ID="$("$CLI_BIN" contract deploy \
        --network "$NETWORK" \
        --source "$IDENTITY" \
        --wasm "$deploy_wasm" \
        ${ctor_args:+-- "${ctor_args[@]}"})"
}

cd "$REPO_ROOT"
mkdir -p "$MANIFEST_DIR"
MANIFEST="${MANIFEST_DIR}/${NETWORK}.json"
MANIFEST_SIG="${MANIFEST_DIR}/${NETWORK}.json.sig"

if [[ "$DRY_RUN" == false && "$SKIP_BUILD" == false ]]; then
    log "building workspace WASM artifacts"
    cargo build --target wasm32-unknown-unknown --release --workspace
fi

CLI_VERSION="$("$CLI_BIN" --version 2>/dev/null | head -n1 || true)"
[[ -n "$CLI_VERSION" ]] || CLI_VERSION="unknown"

log "network=${NETWORK} identity=${IDENTITY} dry_run=${DRY_RUN} cli=${CLI_VERSION}"
write_manifest "$MANIFEST" "in_progress"

RESULTS=()
for contract in "${CONTRACTS[@]}"; do
    deploy_contract "$contract"
    RESULTS+=("$contract" "$DEPLOYED_ID" "$DEPLOYED_WASM" "$DEPLOYED_OPTIMIZED")
    write_manifest "$MANIFEST" "in_progress" "${RESULTS[@]}"
done

# doctor-registry is consulted by provider-registry / actor_verification for
# provider authorization. rehabilitation-services now binds its admin and
# provider-registry via `__constructor(admin, provider_registry)`. Both are
# deployed above in dependency order; supply their constructor arguments via
# DEPLOY_CONSTRUCTOR_ARGS_DOCTOR_REGISTRY and
# DEPLOY_CONSTRUCTOR_ARGS_REHABILITATION_SERVICES respectively.

write_manifest "$MANIFEST" "COMPLETE" "${RESULTS[@]}"
log "deployment complete: ${MANIFEST}"
