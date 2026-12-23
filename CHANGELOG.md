# Changelog

All notable changes to contracts in this workspace are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### shared — `emit_redacted` matches `EVENTS.md`

#### Changed
- **BREAKING:** `shared::events::emit_redacted` now takes
  `(env, topic, record_id, content_hash, actor_role, pseudonym)` with typed
  parameters, so an address or free-form payload can no longer be published
  through it, and it rejects the condition-revealing topics in
  `FORBIDDEN_TOPICS`.
- Removed `emit_redacted_short`, which ignored its `domain`/`action`
  arguments and published every event as `("evt", "redacted")`.
- `patient_pseudonym` hashes the XDR of the salt and address instead of
  converting a `Vec<Val>` to `Bytes`.

### workspace — `initialize` replaced by `__constructor` (#949)

#### Changed
- **BREAKING:** Contracts no longer expose a public `initialize`/`init` entry point.
  Initial configuration is now bound atomically at contract creation through
  `pub fn __constructor(env: Env, …)`, which runs once as part of `deploy` and
  cannot be called again. This closes the front-running hijack where an
  attacker watched a deploy transaction and called `initialize` first with an
  admin address they controlled — `admin.require_auth()` could not prevent that
  because the attacker simply signed for the address they supplied.
- Deployment commands must now pass constructor arguments after `--`, e.g.
  `stellar contract deploy --wasm … -- --admin G…`.
  `scripts/deploy_all.sh` forwards `DEPLOY_CONSTRUCTOR_ARGS` for this purpose.
- Deleted the `AlreadyInitialized` guard and the double-initialize tests that
  are now unreachable; `NotInitialized` guards remain as defensive checks.

#### Migrated in this change
`nft-badges`, `zk-eligibility-verifier`, `zk-eligibility`, `liquidity-pool`,
`governance-voting`, `scholarship-fund`, `lab-management`, `health-records`,
`mental-health`, `multisig-governance`, `upgrade-governance`,
`hospital-registry`, `healthcare-analytics`, `clinical-guideline`,
`clinical-trial`, `allergy-management`, `allergy-tracking`,
`medical-device-tracking`, `medical-claims`, `prior-authorization`,
`immunization-registry`, `prenatal-pediatric`, and the root `HealthcareRegistry`.

### prior-authorization

#### Added
- `initialize(insurer_registry_id)` stores the insurer-registry contract used for coverage validation (#526).
- `ServiceNotCovered` error when requested procedure codes are absent from all active insurer coverage plans.

#### Changed
- **BREAKING:** `submit_prior_authorization` now requires `insurer_wallet: Address` and must be called only after `initialize`.
- Authorization submission cross-checks `InsurerRegistryInterface::get_coverage_plans` before accepting a request (#526).

### medical-claims

#### Added
- `InsurerNotActive` error when submitting a claim against an insurer with expired or revoked credentials (#527).
- `initialize` now accepts `insurer_registry_id` for on-chain credential verification.

#### Changed
- **BREAKING:** `initialize` signature extended with `insurer_registry_id: Address` (#527).
- `submit_claim` calls `InsurerRegistryInterface::is_insurer_active` before creating a claim record.

### insurer-registry

#### Added
- `CoveragePlan` struct and `CoveragePlans` persistent storage key.
- `set_coverage_plans` / `get_coverage_plans` for structured benefit allowlists consumed by prior-authorization (#526).

### patient-registry

#### Changed
- TTL extension delegates to `ttl-config` critical/operational helpers based on `RetentionClass` (Clinical/Financial → critical, Administrative → operational).

### pacs-integration

#### Changed
- All persistent imaging keys use critical-class TTL bump constants from `ttl-config`.

### allergy-management

#### Changed
- All allergy and access-control persistent keys use `extend_critical_ttl` helpers from `ttl-config`.

### referral

#### Added
- `get_referral(caller, referral_id)` returns the stored `Referral`; requires `caller.require_auth()` and is restricted to the patient, the referring provider or the receiving provider (#1210).
- `get_referrals_for_provider(caller, page, page_size)` and `get_referrals_for_patient(patient, page, page_size)` expose bounded, paged per-party referral indexes written in `create_referral`, with TTL extension on the index pages (#1210).
- `consultation_summary_hash` is now stored on the `Referral` so the consult outcome is part of contract state rather than only an event (#1211).

#### Changed
- **BREAKING:** Free-text clinical content is no longer accepted or emitted in plaintext. `create_referral` takes `requested_services_hash`, `decline_referral` takes `decline_reason_hash`, `update_referral_status` takes `status_note_hash`, `complete_referral` takes `recommendations_hash`, and `request_care_summary` takes `information_needed_hash` (all `BytesN<32>`), matching the existing `reason_hash` (#1212).
- **BREAKING:** Referral events are emitted through `shared::events::emit_redacted`; event topics are `(event, EVENT_VERSION, referral_id)` and data is `(content_hash, "provider", None)`. The patient address is no longer published (#1212).
- `complete_referral` now validates the transition with `is_valid_status_transition`, so an already-`Completed` referral cannot be completed again and `completed_at` is no longer overwritten (#1211).
- `complete_referral`, `update_referral_status`, `share_care_summary` and `request_care_summary` extend the instance TTL via `ttl_config::extend_instance_ttl` (#1211).

## [2026-03-01]

### access-control

#### Added
- `check_consent` cross-contract API consumed by medical-claims for HIPAA consent verification (#300).

### medical-claims

#### Added
- Payment reconciliation with financial-records contract (#392).
- Consent gate on `submit_claim` via access-control integration (#300).
