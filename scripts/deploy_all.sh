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
deployments/<network>.json (schema documented in DEPLOYMENT.md).

A rerun resumes from the existing manifest: contracts whose contract_id is
recorded and whose WASM hash is unchanged are skipped and keep their IDs.

Options:
  --network <name>           Stellar network name (default: testnet)
  --identity <name>          Stellar CLI source identity (default: STELLAR_IDENTITY or default)
  --admin-address <address>  Admin address for initialize calls
  --dry-run                  Print the deployment plan without building, submitting txs
                             or writing the manifest
  --force                    Ignore the existing manifest and redeploy every contract
                             (the old manifest is backed up first)
  --check-contracts          Only check CONTRACTS/EXCLUDED against cargo metadata, then exit
  --list-contracts           Print the CONTRACTS list in deployment order, then exit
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

# Workspace crates with a `cdylib` target, in dependency order. Every entry
# must be a deployable contract: library-only crates (ttl-config, shared) do
# not produce a WASM and must not be listed. validate_contract_list checks
# this list against `cargo metadata` on every run.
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
    scholarship-fund
    liquidity-pool
    nft-badges
    governance-voting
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

in_list() {
    local needle="$1"
    shift
    local item
    for item in "$@"; do
        [[ "$item" == "$needle" ]] && return 0
    done
    return 1
}

# Check CONTRACTS and EXCLUDED against the workspace's cdylib crates:
# - every CONTRACTS entry is a workspace crate with a cdylib target;
# - no crate is listed twice;
# - every workspace cdylib crate is either deployed or explicitly excluded.
validate_contract_list() {
    require_cmd cargo
    require_cmd jq

    local metadata
    metadata="$(cargo metadata --no-deps --format-version 1 --manifest-path "${REPO_ROOT}/Cargo.toml")" \
        || die "cargo metadata failed"

    local -a workspace_crates=()
    local -a cdylib_crates=()
    mapfile -t workspace_crates < <(jq -r '.packages[].name' <<<"$metadata" | sort -u)
    mapfile -t cdylib_crates < <(
        jq -r '.packages[]
            | select(any(.targets[]; any(.kind[]; . == "cdylib")))
            | .name' <<<"$metadata" | sort -u
    )

    local -a excluded_names=()
    local entry
    for entry in ${EXCLUDED[@]+"${EXCLUDED[@]}"}; do
        [[ "$entry" == *"|"?* ]] || { log "EXCLUDED entry '${entry}' has no reason (expected '<crate>|<reason>')"; return 1; }
        excluded_names+=("${entry%%|*}")
    done

    local errors=0
    local -A seen=()
    local contract
    for contract in "${CONTRACTS[@]}" ${excluded_names[@]+"${excluded_names[@]}"}; do
        if [[ -n "${seen[$contract]:-}" ]]; then
            log "'${contract}' is listed more than once in CONTRACTS/EXCLUDED"
            errors=$((errors + 1))
        fi
        seen[$contract]=1

        if ! in_list "$contract" "${workspace_crates[@]}"; then
            log "'${contract}' is not a workspace crate"
            errors=$((errors + 1))
        elif ! in_list "$contract" ${cdylib_crates[@]+"${cdylib_crates[@]}"}; then
            log "'${contract}' is not a cdylib crate (library crates produce no WASM to deploy)"
            errors=$((errors + 1))
        fi
    done

    local crate
    for crate in ${cdylib_crates[@]+"${cdylib_crates[@]}"}; do
        if [[ -z "${seen[$crate]:-}" ]]; then
            log "workspace cdylib crate '${crate}' is in neither CONTRACTS nor EXCLUDED"
            errors=$((errors + 1))
        fi
    done

    if [[ $errors -gt 0 ]]; then
        log "contract list check failed with ${errors} problem(s)"
        return 1
    fi
    log "contract list check passed: ${#CONTRACTS[@]} deployed, ${#excluded_names[@]} excluded"
}

# Load the contracts recorded in an existing manifest (a JSON object keyed by
# crate name), or an empty object if there is none.
load_existing_contracts() {
    local manifest="$1"
    if [[ ! -f "$manifest" ]]; then
        printf '{}'
        return
    fi
    jq -e 'type == "object"' "$manifest" >/dev/null 2>&1 \
        || die "existing manifest is not valid JSON: ${manifest} (rerun with --force to start over)"
    jq -c '.contracts // {} | if type == "object" then . else {} end' "$manifest"
}

recorded_field() {
    local contract="$1"
    local field="$2"
    jq -r --arg c "$contract" --arg f "$field" '.[$c][$f] // empty' <<<"$CONTRACTS_JSON"
}

record_contract() {
    local contract="$1"
    local contract_id="$2"
    local wasm_hash="$3"
    local git_sha="$4"
    CONTRACTS_JSON="$(jq -c \
        --arg c "$contract" \
        --arg id "$contract_id" \
        --arg hash "$wasm_hash" \
        --arg sha "$git_sha" \
        '.[$c] = {contract_id: $id, wasm_hash: $hash, git_sha: $sha}' <<<"$CONTRACTS_JSON")"
}

# Write the manifest atomically: render to a temporary file in the same
# directory, then mv it into place so an interrupted run never leaves a
# truncated manifest behind.
write_manifest() {
    local manifest="$1"
    local status="$2"
    local tmp
    tmp="$(mktemp "${manifest}.tmp.XXXXXX")"

    if ! jq -n \
        --arg network "$NETWORK" \
        --arg deployed_at "$DEPLOYED_AT" \
        --arg git_sha "$GIT_SHA" \
        --arg status "$status" \
        --argjson contracts "$CONTRACTS_JSON" \
        '{network: $network, deployed_at: $deployed_at, git_sha: $git_sha, status: $status, contracts: $contracts}' \
        > "$tmp"; then
        rm -f "$tmp"
        die "failed to render manifest ${manifest}"
    fi

    mv -f "$tmp" "$manifest"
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
MANIFEST_SIG="${MANIFEST_DIR}/${NETWORK}.json.sig"

if [[ "$FORCE" == true ]]; then
    CONTRACTS_JSON='{}'
    DEPLOYED_AT="$DEPLOYMENT_TIMESTAMP"
    if [[ -f "$MANIFEST" && "$DRY_RUN" == false ]]; then
        backup="${MANIFEST}.bak.$(date -u +'%Y%m%dT%H%M%SZ')"
        cp -p "$MANIFEST" "$backup"
        log "--force: backed up existing manifest to ${backup}"
    fi
else
    CONTRACTS_JSON="$(load_existing_contracts "$MANIFEST")"
    DEPLOYED_AT="$(jq -r '.deployed_at // empty' "$MANIFEST" 2>/dev/null || true)"
    if [[ -z "$DEPLOYED_AT" || "$CONTRACTS_JSON" == '{}' ]]; then
        DEPLOYED_AT="$DEPLOYMENT_TIMESTAMP"
    fi
    recorded_count="$(jq 'length' <<<"$CONTRACTS_JSON")"
    if [[ "$recorded_count" -gt 0 ]]; then
        log "resuming from ${MANIFEST} (${recorded_count} contract(s) recorded)"
    fi
fi

if [[ "$DRY_RUN" == false && "$SKIP_BUILD" == false ]]; then
    log "building workspace WASM artifacts"
    cargo build --target wasm32-unknown-unknown --release --workspace
fi

log "network=${NETWORK} identity=${IDENTITY} dry_run=${DRY_RUN} force=${FORCE}"

# The manifest is marked in_progress only once a contract is actually about to
# be deployed, so a rerun that deploys nothing (or stops on a changed WASM
# hash) leaves a complete manifest complete.
MARKED_IN_PROGRESS=false
DEPLOYED_COUNT=0
SKIPPED_COUNT=0
for contract in "${CONTRACTS[@]}"; do
    wasm_path="$(wasm_path_for "$contract")"
    wasm_hash="$(compute_wasm_hash "$wasm_path")"
    recorded_id="$(recorded_field "$contract" contract_id)"
    recorded_hash="$(recorded_field "$contract" wasm_hash)"

    if [[ -n "$recorded_id" ]]; then
        if [[ -n "$wasm_hash" && "$recorded_hash" == "$wasm_hash" ]]; then
            log "skipping ${contract}: already deployed as ${recorded_id} with unchanged WASM"
            SKIPPED_COUNT=$((SKIPPED_COUNT + 1))
            continue
        fi
        if [[ "$DRY_RUN" == true && -z "$wasm_hash" ]]; then
            log "would skip ${contract} if its built WASM matches recorded hash ${recorded_hash} (${recorded_id})"
            SKIPPED_COUNT=$((SKIPPED_COUNT + 1))
            continue
        fi
        die "${contract} is recorded as ${recorded_id} but its WASM hash changed (${recorded_hash:-none} -> ${wasm_hash:-missing}); upgrade it through upgrade-governance, or rerun with --force to redeploy everything"
    fi

    if [[ "$DRY_RUN" == true ]]; then
        log "would deploy ${contract} from ${wasm_path}"
        DEPLOYED_COUNT=$((DEPLOYED_COUNT + 1))
        continue
    fi

    if [[ "$MARKED_IN_PROGRESS" == false ]]; then
        write_manifest "$MANIFEST" "in_progress"
        MARKED_IN_PROGRESS=true
    fi

    contract_id="$(deploy_contract "$contract")"
    contract_id="$(printf '%s' "$contract_id" | tail -n 1 | tr -d '[:space:]')"
    [[ -n "$contract_id" ]] || die "deploy of ${contract} returned no contract ID"

    record_contract "$contract" "$contract_id" "$wasm_hash" "$GIT_SHA"
    write_manifest "$MANIFEST" "in_progress"
    DEPLOYED_COUNT=$((DEPLOYED_COUNT + 1))
done

# doctor-registry is consulted by provider-registry / actor_verification for
# provider authorization. rehabilitation-services now binds its admin and
# provider-registry via `__constructor(admin, provider_registry)`. Both are
# deployed above in dependency order; supply their constructor arguments via
# DEPLOY_CONSTRUCTOR_ARGS_DOCTOR_REGISTRY and
# DEPLOY_CONSTRUCTOR_ARGS_REHABILITATION_SERVICES respectively.

if [[ "$DRY_RUN" == true ]]; then
    log "dry run: would deploy ${DEPLOYED_COUNT}, skip ${SKIPPED_COUNT}; manifest not written"
    exit 0
fi

write_manifest "$MANIFEST" "complete"
log "deployment complete: ${MANIFEST} (deployed ${DEPLOYED_COUNT}, skipped ${SKIPPED_COUNT})"
