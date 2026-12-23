#![no_std]

//! # Prescription Management Contract
//!
//! Manages medication prescriptions with drug-allergy interaction checking, pharmacy dispensing,
//! medication adherence tracking, and refill management.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Prescriber (MD, NP, PA) authentication for prescription creation.
//! Patient consent for prescription records. Pharmacy access to dispense authorized prescriptions.
//! Patient access to refill requests and history. DEA validation for controlled substances.
//!
//! **Audit Controls:** Prescription creation events logged with provider, medication, and dosage.
//! Drug-allergy interaction check events. Pharmacy dispensing events tracked with pharmacy ID.
//! Refill request events recorded with approval status. Medication adherence events logged.
//! Prescription cancellation/modification tracked with reason.
//!
//! **Data Retention Policy:** Prescriptions retained indefinitely per pharmacy law requirements.
//! Dispensing records archived with pharmacy and pharmacist identity. Refill history maintained.
//! Medication adherence data retained for treatment optimization. Controlled substance records
//! retained per DEA requirements.
//!
//! **Encryption/Integrity:** Medication names and dosages encrypted in persistent storage. DEA
//! number validation for controlled substances. Patient-prescription linkage encrypted. Interaction
//! checks validated against allergy registry. Dispensing pharmacy validated.

use shared::temporal;
use soroban_sdk::{
    Address, BytesN, Env, String, Symbol, Vec, contract, contractclient, contracterror,
    contractimpl, contracttype,
};
use ttl_config::extend_critical_ttl;

// ── Allergy-management client ─────────────────────────────────────────────────

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllergyInteraction {
    pub allergy_id: u64,
    pub allergen: String,
    pub severity: Symbol,
    pub reaction_type: Vec<String>,
    pub interaction_type: Symbol,
}

#[contractclient(name = "AllergyManagementClient")]
pub trait AllergyManagementInterface {
    /// Matches `allergy-management`'s real interface: the caller must pass its
    /// own address as `requester` and authorize as that address (#952).
    /// The 4-argument signature (patient, requester, drug name) is the one
    /// `allergy-management` exposes and the one `do_issue_prescription` calls.
    fn check_drug_allergy_interaction(
        env: Env,
        patient_id: Address,
        requester: Address,
        drug_name: String,
    ) -> Result<Vec<AllergyInteraction>, soroban_sdk::Error>;
}

// ── Provider-registry client ──────────────────────────────────────────────────

#[contractclient(name = "ProviderRegistryClient")]
pub trait ProviderRegistryInterface {
    fn is_provider(env: Env, provider: Address) -> bool;
}

/// Maximum number of transfer records retained per prescription.
/// Attempting to exceed this returns `Error::TransferHistoryFull`.
pub const MAX_TRANSFER_HISTORY: u32 = 100;

/// Maximum number of concurrently active prescriptions a single patient may
/// hold. "Active" means status is Issued, Active, or PartiallyDispensed
/// *and* not yet past `valid_until`. Attempting to issue prescription
/// N+1 beyond this limit returns `Error::TooManyActivePrescriptions`.
pub const MAX_ACTIVE_PRESCRIPTIONS: u32 = 50;

pub const SECONDS_PER_HOUR: u64 = 3600;
/// 30-day window used when extending a prescription's validity on refill.
pub const REFILL_WINDOW_SECS: u64 = 30 * 24 * SECONDS_PER_HOUR;
/// Divisor applied to a prescription's total quantity for schedule-2 per-dispense limits.
pub const MIN_REFILL_QUANTITY_DIVISOR: u32 = 2;
/// Default max prescriptions a provider may issue in a 24-hour window.
pub const DEFAULT_PRESCRIPTION_LIMIT: u32 = 100;
/// Duration of the per-provider rate-limit window.
pub const RATE_LIMIT_WINDOW_SECS: u64 = 24 * SECONDS_PER_HOUR;

/// Persistent-entry TTL management for prescription records, expressed in
/// ledgers (~5s per ledger) and matching the repo's `critical` retention class.
/// Entries are bumped when fewer than `PRESCRIPTION_TTL_THRESHOLD` ledgers
/// remain, extending them by `PRESCRIPTION_TTL_EXTEND`.
pub const PRESCRIPTION_TTL_THRESHOLD: u32 = 518_400;
pub const PRESCRIPTION_TTL_EXTEND: u32 = 535_680;

/// Maximum refills allowed for schedules III–V.
pub const MAX_SCHEDULE_REFILLS: u32 = 5;
/// Maximum days supply for schedules III–IV (statutory 6-month cap).
pub const MAX_SCHEDULE_DAYS_SUPPLY: u32 = 180;
pub const SECONDS_PER_DAY: u64 = 24 * SECONDS_PER_HOUR;
/// Share (percent) of `days_supply` that must elapse since the last dispense before a refill is released.
pub const REFILL_MIN_INTERVAL_PERCENT: u64 = 75;

// ── DEA number validation ─────────────────────────────────────────────────────

/// Valid DEA registrant-type letters (first character of a DEA number).
/// Source: DEA registrant type codes — A/B (practitioners), C (practitioners–military),
/// F/G (teaching practitioners), M (mid-level practitioners), P/R/S/T/U (distributors),
/// X (DATA-waivered practitioners).
const DEA_REGISTRANT_TYPES: &[u8] = b"ABCFGMPRSTUX";

/// Validate a DEA registration number.
///
/// Rules:
/// 1. Exactly 9 characters: 2 ASCII uppercase letters followed by 7 ASCII digits.
/// 2. The first letter must be a recognised DEA registrant-type code:
///    A, B, C, F, G, M, P, R, S, T, U, X (mid-level practitioners use M or other letters;
///    we accept the full set used by the DEA).
/// 3. Check-digit: let the 7 digits be d1…d7.
///    `(d1 + d3 + d5) + 2*(d2 + d4 + d6)` — the units digit of this sum must equal d7.
///
/// Returns `true` only when all three conditions hold.
fn validate_dea_number(dea: &[u8]) -> bool {
    // Must be exactly 9 bytes
    if dea.len() != 9 {
        return false;
    }

    // First two bytes must be uppercase ASCII letters
    let (b0, b1) = (dea[0], dea[1]);
    if !b0.is_ascii_uppercase() || !b1.is_ascii_uppercase() {
        return false;
    }

    // First letter must be a known registrant-type code
    if !DEA_REGISTRANT_TYPES.contains(&b0) {
        return false;
    }

    // Bytes 2-8 must all be ASCII digits; collect as u32 values
    let mut digits = [0u32; 7];
    for i in 0..7 {
        let byte = dea[2 + i];
        if !byte.is_ascii_digit() {
            return false;
        }
        digits[i] = (byte - b'0') as u32;
    }

    // Check-digit validation
    let odd_sum = digits[0] + digits[2] + digits[4];   // d1 + d3 + d5
    let even_sum = digits[1] + digits[3] + digits[5];  // d2 + d4 + d6
    let check = (odd_sum + 2 * even_sum) % 10;
    check == digits[6]
}

/// Validate the controlled-substance fields of an issuance request.
///
/// Enforced rules:
/// 1. `schedule` must be present and within `1..=5`.
/// 2. `dea_number` must be a checksum-valid DEA number **and** must match the
///    DEA number recorded for `provider` via `set_provider_dea`. A provider
///    with no recorded DEA number returns `ProviderNotRegistered`; a
///    mismatch (or a missing/malformed number) returns
///    `ControlledSubstanceViolation`. This binds the DEA number to the
///    prescriber instead of accepting any checksum-valid string.
/// 3. Refill / days-supply caps: Schedule II may not carry refills;
///    schedules III–V are capped at `MAX_SCHEDULE_REFILLS` refills; schedules
///    III–IV are capped at `MAX_SCHEDULE_DAYS_SUPPLY` days supply.
fn validate_controlled_substance(
    env: &Env,
    provider: &Address,
    schedule: Option<u32>,
    refills_allowed: u32,
    days_supply: u32,
    dea_number: &Option<String>,
) -> Result<(), Error> {
    // (1) The schedule must be an actual DEA schedule — `Some(0)`, `Some(6)`
    // and `Some(255)` are all invalid and must not be stored.
    let schedule = schedule.ok_or(Error::ControlledSubstanceViolation)?;
    if !(1..=5).contains(&schedule) {
        return Err(Error::ControlledSubstanceViolation);
    }

    // (2) The DEA number must be well-formed and belong to the prescriber.
    let dea = dea_number
        .clone()
        .ok_or(Error::ControlledSubstanceViolation)?;
    if dea.len() != 9u32 {
        return Err(Error::ControlledSubstanceViolation);
    }
    let mut buf = [0u8; 9];
    dea.copy_into_slice(&mut buf);
    if !validate_dea_number(&buf) {
        return Err(Error::ControlledSubstanceViolation);
    }

    let registered: String = env
        .storage()
        .persistent()
        .get(&DataKey::ProviderDea(provider.clone()))
        .ok_or(Error::ProviderNotRegistered)?;
    if registered != dea {
        return Err(Error::ControlledSubstanceViolation);
    }

    // (3) Schedule-specific refill and days-supply caps.
    match schedule {
        // Schedule I (research only) has no additional request-level caps here.
        1 => {}
        // Schedule II prescriptions may not be refilled.
        2 => {
            if refills_allowed != 0 {
                return Err(Error::ControlledSubstanceViolation);
            }
        }
        // Schedules III–IV: max 5 refills and a 6-month (180 day) supply cap.
        3 | 4 => {
            if refills_allowed > MAX_SCHEDULE_REFILLS || days_supply > MAX_SCHEDULE_DAYS_SUPPLY {
                return Err(Error::ControlledSubstanceViolation);
            }
        }
        // Schedule V: max 5 refills.
        5 => {
            if refills_allowed > MAX_SCHEDULE_REFILLS {
                return Err(Error::ControlledSubstanceViolation);
            }
        }
        _ => return Err(Error::ControlledSubstanceViolation),
    }

    Ok(())
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    Expired = 1,
    Unauthorized = 2,
    InvalidPrescription = 3,
    AlreadyExists = 4,
    NotFound = 5,
    InvalidSeverity = 6,
    InteractionNotFound = 7,
    MissingOverrideReason = 8,
    InvalidStatusTransition = 9,
    InvalidTransfer = 10,
    QuantityExceeded = 11,
    RefillExceeded = 12,
    PharmacyNotAuthorized = 13,
    TransferChainBroken = 14,
    MissingTransferReason = 15,
    ControlledSubstanceViolation = 16,
    RegistryGoverned = 17,
    HighImpactRequiresProposal = 18,
    ProposalNotFound = 19,
    ProposalAlreadyFinalized = 20,
    /// valid_until must be in the future and within MAX_VALIDITY_WINDOW_SECS of issue time
    InvalidValidityWindow = 21,
    /// Timestamp arithmetic would overflow u64
    TimestampOverflow = 22,
    /// Provider is not registered or active in the provider-registry
    ProviderNotRegistered = 23,
    /// Transfer history has reached the maximum allowed entries
    TransferHistoryFull = 24,
    /// Allergy interaction detected and strict mode is enabled
    AllergyInteractionDetected = 25,
    /// bypass_allergy_check requires admin role
    AllergyBypassRequiresAdmin = 26,
    /// Prescription has already been dispensed or transferred, cannot be recalled
    CannotRecallDispensed = 27,
    /// Recall reason is required for documentation
    MissingRecallReason = 28,
    /// Patient already has MAX_ACTIVE_PRESCRIPTIONS active prescriptions
    TooManyActivePrescriptions = 29,
    /// Provider has exceeded their per-window prescription issuance limit
    RateLimitExceeded = 30,
    StaleNonce = 31,
    /// The allergy-management cross-contract check could not be completed;
    /// the prescription is refused rather than issued unchecked (#952)
    AllergyCheckUnavailable = 32,
    /// Refill requested before the minimum interval since the last dispense has elapsed
    RefillTooSoon = 33,
    /// Required contract configuration (e.g. the provider-registry address) has
    /// not been set up yet; operations that depend on it fail closed (#954)
    NotInitialized = 34,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Medication {
    pub ndc_code: String,
    pub generic_name: String,
    pub brand_names: Vec<String>,
    pub drug_class: Symbol,
    pub interaction_profile_hash: BytesN<32>,
}

/// A patient allergy or condition entry (#1245). Only the SHA-256 of the
/// canonical code is persisted; the plaintext never touches contract state.
/// Entries are attributed to `recorded_by` and cannot be silently removed by
/// anyone other than the party that recorded them.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClinicalEntry {
    pub code_hash: BytesN<32>,
    pub recorded_by: Address,
    pub recorded_at: u64,
    pub disputed: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Interaction {
    pub id: u64,
    pub drug1_ndc: String,
    pub drug2_ndc: String,
    pub severity: Symbol,
    pub interaction_type: Symbol,
    pub clinical_effects: String,
    pub management_strategy: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractionWarning {
    pub drug1: String,
    pub drug2: String,
    pub severity: Symbol,
    pub interaction_type: Symbol,
    pub clinical_effects: String,
    pub management: String,
    pub documentation_required: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractionOverride {
    pub provider_id: Address,
    pub patient_id: Address,
    pub medication: String,
    pub interaction_id: u64,
    pub override_reason: String,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryProposalAction {
    Medication(Medication),
    Interaction(Interaction),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryProposal {
    pub id: u64,
    pub proposer: Address,
    pub action: RegistryProposalAction,
    pub created_at: u64,
    pub approved: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogSnapshot {
    pub version: u64,
    pub created_by: Address,
    pub created_at: u64,
    pub medication_count: u32,
    pub interaction_count: u32,
}

#[contracttype]
pub enum DataKey {
    Medication(String),
    MedicationCatalog,
    InteractionCounter,
    InteractionById(u64),
    InteractionPair(String, String),
    InteractionCatalog,
    /// patient -> Vec<ClinicalEntry> of hashed allergen codes (#1245).
    PatientAllergies(Address),
    /// patient -> Vec<ClinicalEntry> of hashed condition codes (#1245).
    PatientConditions(Address),
    /// (patient, grantee) -> true while the patient grants `grantee` PHI read access (#1245).
    PhiConsent(Address, Address),
    /// patient -> Vec<Address> index of PHI grantees, maintained by `shared::access_grant`.
    PhiConsentIndex(Address),
    MedicationContraindications(String),
    InteractionOverride(u64, Address),
    RegistryAdmin,
    RegistryWriter(Address),
    RegistryProposalCounter,
    RegistryProposal(u64),
    SnapshotCounter,
    CatalogSnapshot(u64),
    /// Address of the provider-registry contract used for cross-contract verification.
    ProviderRegistry,
    /// Address of the allergy-management contract for cross-contract allergy checks.
    AllergyRegistry,
    /// Admin address for elevated operations (e.g. allergy bypass).
    Admin,
    /// If true, allergy interactions block prescription issuance; if false, only alert.
    AllergyStrictMode,
    RecallCounter,
    RecallRecord(u64),
    PrescriptionRecall(u64),
    /// patient -> Vec<u64> of prescription ids issued to them, used to
    /// enforce MAX_ACTIVE_PRESCRIPTIONS. Pruned of no-longer-active ids
    /// every time a new prescription is issued (see
    /// `count_and_prune_active_prescriptions`), so it stays close to the
    /// patient's actual active count rather than growing unboundedly.
    PatientPrescriptions(Address),
    /// Contract allow-listed to read a patient's active medication names
    /// (set by admin via `set_active_medication_reader`).
    ActiveMedicationReader,
    /// Per-caller nonce for replay attack protection: (caller) -> u64
    CallerNonce(Address),
    /// Prescription template storage: (template_id) -> StoredTemplate
    Template(u64),
    /// Auto-incrementing counter for template IDs.
    TemplateCounter,
    /// Per-provider sliding-window prescription issuance limit override.
    ProviderPrescriptionLimit(Address),
    /// Per-provider sliding-window state (rate limiting).
    ProviderPrescriptionWindow(Address),
    /// Prescription record keyed by its namespaced prescription id.
    Prescription(u64),
    /// Auto-incrementing counter holding the last assigned prescription id.
    PrescriptionCounter,
    /// Verified DEA registration number for a provider (set by the admin).
    ProviderDea(Address),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PrescriptionStatus {
    Issued,
    Active,
    Dispensed,
    PartiallyDispensed,
    Expired,
    Transferred,
    Cancelled,
    Suspended,
    Recalled,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct Prescription {
    pub provider_id: Address,
    pub patient_id: Address,
    pub medication_name: String,
    pub quantity: u32,
    pub quantity_dispensed: u32,
    pub days_supply: u32,
    pub refills_allowed: u32,
    pub refills_remaining: u32,
    pub refills_used: u32,
    pub is_controlled: bool,
    pub schedule: Option<u32>, // Controlled substance schedule
    pub current_pharmacy: Option<Address>,
    pub issuing_pharmacy: Option<Address>,
    pub status: PrescriptionStatus,
    pub issued_at: u64,
    pub valid_until: u64,
    pub last_dispensed: Option<u64>,
    pub transfer_count: u32,
    pub transfer_history: Vec<TransferRecord>,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct TransferRecord {
    pub from_pharmacy: Address,
    pub to_pharmacy: Address,
    pub transfer_reason: String,
    pub transferred_at: u64,
    pub transferred_by: Address,
}

// Struct to bypass the 10-parameter limit
#[contracttype]
pub struct IssueRequest {
    pub medication_name: String,
    pub ndc_code: String,
    pub dosage: String,
    pub quantity: u32,
    pub days_supply: u32,
    pub refills_allowed: u32,
    pub instructions_hash: BytesN<32>,
    pub is_controlled: bool,
    pub schedule: Option<u32>,
    pub valid_until: u64,
    pub substitution_allowed: bool,
    pub pharmacy_id: Option<Address>,
    /// When true, skip allergy check. Requires caller to be the configured admin.
    pub bypass_allergy_check: bool,
    /// DEA registration number of the prescribing provider.
    /// Required when `is_controlled == true` and a `schedule` is present.
    /// Format: 2 uppercase letters followed by 7 digits (e.g. "AB1234563").
    pub dea_number: Option<String>,
    /// Required (non-None) when `bypass_allergy_check == true`.
    /// Hash of the documented clinical justification for the override.
    pub bypass_reason_hash: Option<BytesN<32>>,
}

/// Template storing all IssueRequest fields except patient and valid_until.
/// Used by `create_template` / `issue_from_template`.
#[contracttype]
pub struct PrescriptionTemplate {
    pub medication_name: String,
    pub ndc_code: String,
    pub dosage: String,
    pub quantity: u32,
    pub days_supply: u32,
    pub refills_allowed: u32,
    pub instructions_hash: BytesN<32>,
    pub is_controlled: bool,
    pub schedule: Option<u32>,
    pub substitution_allowed: bool,
    pub pharmacy_id: Option<Address>,
    pub bypass_allergy_check: bool,
    pub dea_number: Option<String>,
    pub bypass_reason_hash: Option<BytesN<32>>,
}

/// Persisted template record with ownership metadata.
#[contracttype]
pub struct StoredTemplate {
    pub template_id: u64,
    pub provider: Address,
    pub medication_name: String,
    pub ndc_code: String,
    pub dosage: String,
    pub quantity: u32,
    pub days_supply: u32,
    pub refills_allowed: u32,
    pub instructions_hash: BytesN<32>,
    pub is_controlled: bool,
    pub schedule: Option<u32>,
    pub substitution_allowed: bool,
    pub pharmacy_id: Option<Address>,
    pub bypass_allergy_check: bool,
    pub dea_number: Option<String>,
    pub bypass_reason_hash: Option<BytesN<32>>,
}

/// Sliding-window counter for per-provider prescription rate limiting.
#[contracttype]
pub struct PrescriptionWindow {
    pub count: u32,
    pub window_start: u64,
}

#[contracttype]
pub struct TransferRequest {
    pub prescription_id: u64,
    pub to_pharmacy: Address,
    pub transfer_reason: String,
    pub urgency: Symbol,
}

#[contracttype]
pub struct DispenseRequest {
    pub prescription_id: u64,
    pub quantity: u32,
    pub lot: String,
    pub expires_at: u64,
    pub ndc_code: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecallRecord {
    pub recall_id: u64,
    pub prescription_id: u64,
    pub recalled_by: Address,
    pub recall_reason: String,
    pub recall_timestamp: u64,
    pub clinical_justification: String,
}

/// Whether a prescription still counts as "active" toward
/// `MAX_ACTIVE_PRESCRIPTIONS`: its status is still actionable (not
/// dispensed/cancelled/recalled/transferred-away) *and* it hasn't passed
/// its `valid_until` timestamp. Expiry in this contract is passive (no
/// stored state transition marks a prescription `Expired`), so it must be
/// checked against the current ledger time here rather than by status alone.
fn is_prescription_active(prescription: &Prescription, now: u64) -> bool {
    matches!(
        prescription.status,
        PrescriptionStatus::Issued | PrescriptionStatus::Active | PrescriptionStatus::PartiallyDispensed
    ) && prescription.valid_until > now
}

/// Returns the patient's current active-prescription count, and rewrites
/// `DataKey::PatientPrescriptions(patient)` to drop ids that are no longer
/// active (dispensed, cancelled, recalled, transferred away, or expired) --
/// so the index stays close to bounded rather than growing for the
/// patient's entire history. Called from `issue_prescription` before
/// enforcing `MAX_ACTIVE_PRESCRIPTIONS`.
fn count_and_prune_active_prescriptions(env: &Env, patient: &Address) -> u32 {
    let key = DataKey::PatientPrescriptions(patient.clone());
    let ids: Vec<u64> = env.storage().persistent().get(&key).unwrap_or(Vec::new(env));
    let now = env.ledger().timestamp();

    let mut still_active: Vec<u64> = Vec::new(env);
    for id in ids.iter() {
        if let Some(prescription) = get_prescription(env, id) {
            if is_prescription_active(&prescription, now) {
                still_active.push_back(id);
            }
        }
    }

    let count = still_active.len();
    env.storage().persistent().set(&key, &still_active);
    extend_persistent_ttl(env, &key);
    count
}

/// Read a prescription record by its namespaced id.
fn get_prescription(env: &Env, prescription_id: u64) -> Option<Prescription> {
    env.storage()
        .persistent()
        .get(&DataKey::Prescription(prescription_id))
}

/// Persist a prescription record under `DataKey::Prescription(id)` and bump its
/// persistent TTL so long-lived records do not silently expire.
fn put_prescription(env: &Env, prescription_id: u64, prescription: &Prescription) {
    let key = DataKey::Prescription(prescription_id);
    env.storage().persistent().set(&key, prescription);
    extend_persistent_ttl(env, &key);
}

/// Bump the TTL of a persistent entry when it drops below the standard threshold.
fn extend_persistent_ttl(env: &Env, key: &DataKey) {
    env.storage()
        .persistent()
        .extend_ttl(key, PRESCRIPTION_TTL_THRESHOLD, PRESCRIPTION_TTL_EXTEND);
}

/// Records `prescription_id` as belonging to `patient` in the
/// `PatientPrescriptions` index, used by `count_and_prune_active_prescriptions`.
fn add_patient_prescription(env: &Env, patient: &Address, prescription_id: u64) {
    let key = DataKey::PatientPrescriptions(patient.clone());
    let mut ids: Vec<u64> = env.storage().persistent().get(&key).unwrap_or(Vec::new(env));
    ids.push_back(prescription_id);
    env.storage().persistent().set(&key, &ids);
    extend_persistent_ttl(env, &key);
}

#[contract]
pub struct PrescriptionContract;

#[contractimpl]
impl PrescriptionContract {
    /// Propose transferring admin to `new_admin`. The new admin must call `accept_admin` within 24 hours.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::propose(&env, env.storage().persistent().get(&DataKey::Admin), &admin, &new_admin)
    }

    /// Accept a pending admin rotation. Caller must be the address named by `propose_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::accept(&env, &new_admin)?;
        env.storage().persistent().set(&DataKey::Admin, &new_admin);
        Ok(())
    }

    /// Cancel a pending admin rotation. Only the current admin may cancel.
    pub fn cancel_admin(env: Env, admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::cancel(&env, env.storage().persistent().get(&DataKey::Admin), &admin)
    }

    /// Set the admin and the provider-registry contract used for cross-contract
    /// provider verification, and make the admin the registry governor.
    ///
    /// Runs atomically at deployment, so no one can front-run it and point
    /// `provider_registry` at a contract whose `is_provider` always returns `true`.
    pub fn __constructor(env: Env, admin: Address, provider_registry: Address) {
        env.storage().persistent().set(&DataKey::Admin, &admin);
        set_provider_registry_addr(&env, &provider_registry);
        env.storage()
            .persistent()
            .set(&DataKey::RegistryAdmin, &admin);
        env.storage()
            .persistent()
            .set(&DataKey::RegistryWriter(admin.clone()), &true);
    }

    /// Replace the configured provider-registry contract (admin only).
    ///
    /// This is the corrective path for a registry that was configured
    /// incorrectly, without requiring a contract upgrade.
    pub fn set_provider_registry(
        env: Env,
        admin: Address,
        provider_registry: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_admin(&env, &admin)?;
        set_provider_registry_addr(&env, &provider_registry);
        Ok(())
    }

    /// Configure the allergy-management contract and admin for allergy checks.
    /// `strict_mode`: if true, detected interactions block issuance; if false, only emit alert.
    pub fn configure_allergy_check(
        env: Env,
        admin: Address,
        allergy_registry: Address,
        strict_mode: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        // Once an admin is set, only that admin may reconfigure (#887).
        let configured: Option<Address> = env.storage().persistent().get(&DataKey::Admin);
        if configured.as_ref().map_or(false, |a| *a != admin) {
            return Err(Error::Unauthorized);
        }
        env.storage()
            .persistent()
            .set(&DataKey::AllergyRegistry, &allergy_registry);
        env.storage().persistent().set(&DataKey::Admin, &admin);
        env.storage()
            .persistent()
            .set(&DataKey::AllergyStrictMode, &strict_mode);
        Ok(())
    }

    pub fn issue_prescription(
        env: Env,
        provider_id: Address,
        patient_id: Address,
        req: IssueRequest,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        do_issue_prescription(&env, provider_id, patient_id, req)
    }

    /// Adjust the rate-limit cap for a specific provider (admin only).
    pub fn set_provider_limit(
        env: Env,
        admin: Address,
        provider: Address,
        limit: u32,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let configured: Option<Address> = env.storage().persistent().get(&DataKey::Admin);
        if configured.as_ref().map_or(true, |a| *a != admin) {
            return Err(Error::Unauthorized);
        }
        env.storage()
            .persistent()
            .set(&DataKey::ProviderPrescriptionLimit(provider), &limit);
        Ok(())
    }

    /// Register the verified DEA number for `provider` (admin only).
    ///
    /// The recorded number is the one `issue_prescription` requires for
    /// controlled substances, binding the DEA registration to the prescriber
    /// instead of accepting any checksum-valid string (#955).
    pub fn set_provider_dea(
        env: Env,
        admin: Address,
        provider: Address,
        dea_number: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_admin(&env, &admin)?;

        if dea_number.len() != 9u32 {
            return Err(Error::ControlledSubstanceViolation);
        }
        let mut buf = [0u8; 9];
        dea_number.copy_into_slice(&mut buf);
        if !validate_dea_number(&buf) {
            return Err(Error::ControlledSubstanceViolation);
        }

        env.storage()
            .persistent()
            .set(&DataKey::ProviderDea(provider), &dea_number);
        Ok(())
    }

    /// Remove the DEA number recorded for `provider` (admin only), e.g. after
    /// the registration lapses. Controlled-substance issuance for that provider
    /// then fails with `ProviderNotRegistered`.
    pub fn clear_provider_dea(
        env: Env,
        admin: Address,
        provider: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .remove(&DataKey::ProviderDea(provider));
        Ok(())
    }

    /// Return the verified DEA number recorded for `provider`, if any.
    pub fn get_provider_dea(env: Env, provider: Address) -> Option<String> {
        env.storage().persistent().get(&DataKey::ProviderDea(provider))
    }

    /// One-off migration for prescriptions stored under the legacy, unnamespaced
    /// `u64` keyspace.
    ///
    /// Records written before `DataKey::Prescription(id)` was introduced live
    /// under raw `u64` keys `0..legacy_counter`, with the counter itself under
    /// the raw `"RxCounter"` symbol. This rewrites every such record to
    /// `DataKey::Prescription(id + 1)` (ids start at 1), rebuilds the
    /// per-patient index from each migrated record, stores the new
    /// `PrescriptionCounter`, removes the legacy keys, and returns the number of
    /// records migrated.
    ///
    /// Admin only. A no-op returning `0` once the namespaced counter exists.
    pub fn migrate_prescription_keys(env: Env, admin: Address) -> Result<u32, Error> {
        ttl_config::extend_instance_ttl(&env);
        require_admin(&env, &admin)?;

        if env.storage().instance().has(&DataKey::PrescriptionCounter) {
            return Ok(0);
        }

        let legacy_symbol = Symbol::new(&env, "RxCounter");
        let legacy_count: u64 = env
            .storage()
            .instance()
            .get(&legacy_symbol)
            .unwrap_or(0);

        let mut migrated: u32 = 0;
        let mut id: u64 = 0;
        while id < legacy_count {
            if let Some(record) = env.storage().persistent().get::<u64, Prescription>(&id) {
                let new_id = id + 1;

                // Rebuild the patient -> prescription index for this record.
                let index_key = DataKey::PatientPrescriptions(record.patient_id.clone());
                let mut ids: Vec<u64> = env
                    .storage()
                    .persistent()
                    .get(&index_key)
                    .unwrap_or(Vec::new(&env));
                ids.push_back(new_id);
                env.storage().persistent().set(&index_key, &ids);
                extend_persistent_ttl(&env, &index_key);

                put_prescription(&env, new_id, &record);
                env.storage().persistent().remove(&id);
                migrated += 1;
            }
            id += 1;
        }

        env.storage()
            .instance()
            .set(&DataKey::PrescriptionCounter, &legacy_count);
        env.storage().instance().remove(&legacy_symbol);

        Ok(migrated)
    }

    /// Create a reusable prescription template owned by the calling provider.
    /// Returns the new template_id.
    ///
    /// Fails closed: the provider-registry must be configured (see
    /// `initialize`) and must recognize `provider`, otherwise
    /// `NotInitialized` / `ProviderNotRegistered` is returned.
    pub fn create_template(
        env: Env,
        provider: Address,
        template: PrescriptionTemplate,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider.require_auth();

        // #953: a template must not persist an allergy bypass — it would silently
        // wave through every future issue without any per-issue admin approval.
        if template.bypass_allergy_check {
            return Err(Error::AllergyBypassRequiresAdmin);
        }

        if let Some(registry_addr) = get_provider_registry_addr(&env) {
            let client = ProviderRegistryClient::new(&env, &registry_addr);
            if !client.is_provider(&provider) {
                return Err(Error::ProviderNotRegistered);
            }
        }

        let template_id = env
            .storage()
            .instance()
            .get::<_, u64>(&DataKey::TemplateCounter)
            .unwrap_or(0);

        let stored = StoredTemplate {
            template_id,
            provider: provider.clone(),
            medication_name: template.medication_name,
            ndc_code: template.ndc_code,
            dosage: template.dosage,
            quantity: template.quantity,
            days_supply: template.days_supply,
            refills_allowed: template.refills_allowed,
            instructions_hash: template.instructions_hash,
            is_controlled: template.is_controlled,
            schedule: template.schedule,
            substitution_allowed: template.substitution_allowed,
            pharmacy_id: template.pharmacy_id,
            // #953: never persist a bypass on a template.
            bypass_allergy_check: false,
            dea_number: template.dea_number,
            bypass_reason_hash: None,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Template(template_id), &stored);
        env.storage()
            .instance()
            .set(&DataKey::TemplateCounter, &(template_id + 1));

        Ok(template_id)
    }

    /// Issue a prescription from a reusable template created by the same provider.
    /// Loads the template, constructs an IssueRequest from its fields, and delegates
    /// to `do_issue_prescription`.
    pub fn issue_from_template(
        env: Env,
        provider: Address,
        patient: Address,
        template_id: u64,
        valid_until: u64,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider.require_auth();

        let template: StoredTemplate = env
            .storage()
            .persistent()
            .get(&DataKey::Template(template_id))
            .ok_or(Error::NotFound)?;

        if template.provider != provider {
            return Err(Error::Unauthorized);
        }

        let req = IssueRequest {
            medication_name: template.medication_name,
            ndc_code: template.ndc_code,
            dosage: template.dosage,
            quantity: template.quantity,
            days_supply: template.days_supply,
            refills_allowed: template.refills_allowed,
            instructions_hash: template.instructions_hash,
            is_controlled: template.is_controlled,
            schedule: template.schedule,
            valid_until,
            substitution_allowed: template.substitution_allowed,
            pharmacy_id: template.pharmacy_id,
            // #953: a stored template can never carry an allergy bypass; each
            // issue must request admin approval explicitly.
            bypass_allergy_check: false,
            dea_number: template.dea_number,
            bypass_reason_hash: None,
        };

        do_issue_prescription(&env, provider, patient, req)
    }

    pub fn dispense_prescription(
        env: Env,
        req: DispenseRequest,
        pharmacy_id: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        pharmacy_id.require_auth();

        let mut p: Prescription =
            get_prescription(&env, req.prescription_id).ok_or(Error::NotFound)?;

        // Validate prescription is in dispensible state
        if !matches!(
            p.status,
            PrescriptionStatus::Issued
                | PrescriptionStatus::Active
                | PrescriptionStatus::PartiallyDispensed
        ) {
            return Err(Error::InvalidStatusTransition);
        }

        // Check expiration.
        // Semantics: valid_until is an EXCLUSIVE upper bound — a prescription
        // is considered expired when ledger timestamp >= valid_until.
        // This ensures consistent behaviour at UTC midnight boundaries
        // regardless of sub-second ledger close timing.
        if env.ledger().timestamp() >= p.valid_until {
            return Err(Error::Expired);
        }

        // Zero-quantity dispenses would let any pharmacy claim a prescription for free.
        if req.quantity == 0 {
            return Err(Error::InvalidPrescription);
        }

        // Validate pharmacy authorization
        if let Some(ref current_pharmacy) = p.current_pharmacy {
            if current_pharmacy != &pharmacy_id {
                return Err(Error::PharmacyNotAuthorized);
            }
        } else {
            // First dispense sets the pharmacy, so the patient must consent to it.
            p.patient_id.require_auth();
            p.current_pharmacy = Some(pharmacy_id.clone());
        }

        // Validate quantity constraints
        if p.quantity_dispensed + req.quantity > p.quantity {
            return Err(Error::QuantityExceeded);
        }

        // Controlled substance checks
        if p.is_controlled {
            if let Some(schedule) = p.schedule {
                if schedule == 2 && req.quantity > p.quantity / MIN_REFILL_QUANTITY_DIVISOR {
                    return Err(Error::ControlledSubstanceViolation);
                }
            }
        }

        // Update prescription state
        p.quantity_dispensed += req.quantity;
        p.last_dispensed = Some(env.ledger().timestamp());

        // Update status based on remaining quantity
        if p.quantity_dispensed >= p.quantity {
            p.status = PrescriptionStatus::Dispensed;
        } else {
            p.status = PrescriptionStatus::PartiallyDispensed;
        }

        put_prescription(&env, req.prescription_id, &p);

        // Emit dispense event — quantity omitted to prevent clinical PII exposure on-chain (#227)
        env.events().publish(
            (Symbol::new(&env, "prescription_dispensed"),),
            (req.prescription_id, pharmacy_id),
        );

        Ok(())
    }

    pub fn transfer_prescription(
        env: Env,
        req: TransferRequest,
        from_pharmacy: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        from_pharmacy.require_auth();

        let mut p: Prescription =
            get_prescription(&env, req.prescription_id).ok_or(Error::NotFound)?;

        // Validate transfer reason
        if is_blank(&req.transfer_reason) {
            return Err(Error::MissingTransferReason);
        }

        // Verify current pharmacy ownership
        if let Some(current_pharmacy) = p.current_pharmacy {
            if current_pharmacy != from_pharmacy {
                return Err(Error::PharmacyNotAuthorized);
            }
        } else {
            return Err(Error::TransferChainBroken);
        }

        // Validate prescription is transferable
        if !matches!(
            p.status,
            PrescriptionStatus::Issued
                | PrescriptionStatus::Active
                | PrescriptionStatus::PartiallyDispensed
        ) {
            return Err(Error::InvalidStatusTransition);
        }

        // Check expiration.
        // Semantics: valid_until is an EXCLUSIVE upper bound — a prescription
        // is considered expired when ledger timestamp >= valid_until.
        // This ensures consistent behaviour at UTC midnight boundaries
        // regardless of sub-second ledger close timing.
        if env.ledger().timestamp() >= p.valid_until {
            return Err(Error::Expired);
        }

        // Transfer limits for controlled substances
        if p.is_controlled && p.transfer_count >= 1 {
            return Err(Error::ControlledSubstanceViolation);
        }

        // Enforce the transfer-history storage cap before appending.
        if p.transfer_history.len() >= MAX_TRANSFER_HISTORY {
            return Err(Error::TransferHistoryFull);
        }

        // Create transfer record
        let transfer_record = TransferRecord {
            from_pharmacy: from_pharmacy.clone(),
            to_pharmacy: req.to_pharmacy.clone(),
            transfer_reason: req.transfer_reason.clone(),
            transferred_at: env.ledger().timestamp(),
            transferred_by: from_pharmacy.clone(),
        };

        // Update prescription
        p.transfer_history.push_back(transfer_record);
        p.transfer_count += 1;
        p.current_pharmacy = Some(req.to_pharmacy.clone());
        p.status = PrescriptionStatus::Transferred;

        put_prescription(&env, req.prescription_id, &p);

        // Emit transfer event — transfer_reason omitted to avoid free-text PII on-chain (#227)
        env.events().publish(
            (Symbol::new(&env, "prescription_transferred"),),
            (req.prescription_id, from_pharmacy, req.to_pharmacy),
        );

        Ok(())
    }

    pub fn accept_transfer(
        env: Env,
        prescription_id: u64,
        pharmacy_id: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        pharmacy_id.require_auth();

        let mut p: Prescription =
            get_prescription(&env, prescription_id).ok_or(Error::NotFound)?;

        // Verify pharmacy is the destination
        if let Some(ref current_pharmacy) = p.current_pharmacy {
            if current_pharmacy != &pharmacy_id {
                return Err(Error::PharmacyNotAuthorized);
            }
        } else {
            return Err(Error::TransferChainBroken);
        }

        // Validate status
        if !matches!(p.status, PrescriptionStatus::Transferred) {
            return Err(Error::InvalidStatusTransition);
        }

        // Accept transfer and activate prescription
        p.status = PrescriptionStatus::Active;
        put_prescription(&env, prescription_id, &p);

        // Emit acceptance event
        env.events().publish(
            (Symbol::new(&env, "transfer_accepted"),),
            (prescription_id, pharmacy_id),
        );

        Ok(())
    }

    pub fn register_medication(
        env: Env,
        ndc_code: String,
        generic_name: String,
        brand_names: Vec<String>,
        drug_class: Symbol,
        interaction_profile_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        if is_registry_governed(&env) {
            return Err(Error::RegistryGoverned);
        }
        put_medication(
            &env,
            Medication {
                ndc_code,
                generic_name,
                brand_names,
                drug_class,
                interaction_profile_hash,
            },
        )
    }

    pub fn add_registry_writer(env: Env, admin: Address, writer: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .set(&DataKey::RegistryWriter(writer), &true);
        Ok(())
    }

    pub fn register_medication_by(
        env: Env,
        writer: Address,
        ndc_code: String,
        generic_name: String,
        brand_names: Vec<String>,
        drug_class: Symbol,
        interaction_profile_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_writer(&env, &writer)?;
        put_medication(
            &env,
            Medication {
                ndc_code,
                generic_name,
                brand_names,
                drug_class,
                interaction_profile_hash,
            },
        )
    }

    pub fn add_interaction(
        env: Env,
        drug1_ndc: String,
        drug2_ndc: String,
        severity: Symbol,
        interaction_type: Symbol,
        clinical_effects: String,
        management_strategy: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        if is_registry_governed(&env) {
            return Err(Error::RegistryGoverned);
        }
        put_interaction(
            &env,
            drug1_ndc,
            drug2_ndc,
            severity,
            interaction_type,
            clinical_effects,
            management_strategy,
        )
    }

    pub fn add_interaction_by(
        env: Env,
        writer: Address,
        drug1_ndc: String,
        drug2_ndc: String,
        severity: Symbol,
        interaction_type: Symbol,
        clinical_effects: String,
        management_strategy: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_writer(&env, &writer)?;
        if requires_documentation(&env, &severity) {
            return Err(Error::HighImpactRequiresProposal);
        }
        put_interaction(
            &env,
            drug1_ndc,
            drug2_ndc,
            severity,
            interaction_type,
            clinical_effects,
            management_strategy,
        )
    }

    pub fn propose_interaction_update(
        env: Env,
        writer: Address,
        drug1_ndc: String,
        drug2_ndc: String,
        severity: Symbol,
        interaction_type: Symbol,
        clinical_effects: String,
        management_strategy: String,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_writer(&env, &writer)?;
        if !is_valid_severity(&env, &severity) {
            return Err(Error::InvalidSeverity);
        }
        if !medications_exist(&env, &drug1_ndc, &drug2_ndc) {
            return Err(Error::NotFound);
        }
        if env.storage().persistent().has(&DataKey::InteractionPair(
            drug1_ndc.clone(),
            drug2_ndc.clone(),
        )) {
            return Err(Error::AlreadyExists);
        }

        create_registry_proposal(
            &env,
            writer,
            RegistryProposalAction::Interaction(Interaction {
                id: 0,
                drug1_ndc: drug1_ndc.clone(),
                drug2_ndc: drug2_ndc.clone(),
                severity,
                interaction_type,
                clinical_effects,
                management_strategy,
            }),
        )
    }

    pub fn propose_medication_update(
        env: Env,
        writer: Address,
        ndc_code: String,
        generic_name: String,
        brand_names: Vec<String>,
        drug_class: Symbol,
        interaction_profile_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_writer(&env, &writer)?;
        let key = DataKey::Medication(ndc_code.clone());
        if env.storage().persistent().has(&key) {
            return Err(Error::AlreadyExists);
        }
        create_registry_proposal(
            &env,
            writer,
            RegistryProposalAction::Medication(Medication {
                ndc_code,
                generic_name,
                brand_names,
                drug_class,
                interaction_profile_hash,
            }),
        )
    }

    pub fn approve_registry_proposal(
        env: Env,
        admin: Address,
        proposal_id: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_admin(&env, &admin)?;
        let mut proposal: RegistryProposal = env
            .storage()
            .persistent()
            .get(&DataKey::RegistryProposal(proposal_id))
            .ok_or(Error::ProposalNotFound)?;
        if proposal.approved {
            return Err(Error::ProposalAlreadyFinalized);
        }
        match proposal.action.clone() {
            RegistryProposalAction::Medication(medication) => put_medication(&env, medication)?,
            RegistryProposalAction::Interaction(interaction) => put_interaction(
                &env,
                interaction.drug1_ndc,
                interaction.drug2_ndc,
                interaction.severity,
                interaction.interaction_type,
                interaction.clinical_effects,
                interaction.management_strategy,
            )?,
        }
        proposal.approved = true;
        env.storage()
            .persistent()
            .set(&DataKey::RegistryProposal(proposal_id), &proposal);
        Ok(())
    }

    pub fn create_catalog_snapshot(env: Env, admin: Address) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_admin(&env, &admin)?;
        let version = env
            .storage()
            .instance()
            .get::<_, u64>(&DataKey::SnapshotCounter)
            .unwrap_or(0)
            + 1;
        let medication_count = medication_catalog_len(&env);
        let interaction_count = interaction_catalog_len(&env);
        let snapshot = CatalogSnapshot {
            version,
            created_by: admin,
            created_at: env.ledger().timestamp(),
            medication_count,
            interaction_count,
        };
        env.storage()
            .persistent()
            .set(&DataKey::CatalogSnapshot(version), &snapshot);
        env.storage()
            .instance()
            .set(&DataKey::SnapshotCounter, &version);
        Ok(version)
    }

    pub fn get_catalog_snapshot(env: Env, version: u64) -> Result<CatalogSnapshot, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::CatalogSnapshot(version))
            .ok_or(Error::NotFound)
    }

    pub fn check_interactions(
        env: Env,
        _patient_id: Address,
        new_medication: String,
        current_medications: Vec<String>,
    ) -> Result<Vec<InteractionWarning>, Error> {
        ttl_config::extend_instance_ttl(&env);
        if !env
            .storage()
            .persistent()
            .has(&DataKey::Medication(new_medication.clone()))
        {
            return Err(Error::NotFound);
        }

        let mut warnings = Vec::new(&env);
        for current in current_medications {
            let pair_key = DataKey::InteractionPair(new_medication.clone(), current.clone());
            if let Some(interaction_id) = env.storage().persistent().get::<_, u64>(&pair_key) {
                let interaction: Interaction = env
                    .storage()
                    .persistent()
                    .get(&DataKey::InteractionById(interaction_id))
                    .ok_or(Error::InteractionNotFound)?;

                // #302: Validate severity against the explicit allowlist.
                // Silently-invalid severities would bypass requires_documentation(),
                // which always returns false for unrecognised symbols.
                if !is_valid_severity(&env, &interaction.severity) {
                    return Err(Error::InvalidSeverity);
                }

                warnings.push_back(InteractionWarning {
                    drug1: interaction.drug1_ndc,
                    drug2: interaction.drug2_ndc,
                    severity: interaction.severity.clone(),
                    interaction_type: interaction.interaction_type,
                    clinical_effects: interaction.clinical_effects,
                    management: interaction.management_strategy,
                    documentation_required: requires_documentation(&env, &interaction.severity),
                });
            }
        }

        Ok(warnings)
    }

    /// #737: PHI read — reveals whether `patient_id` has an allergy to `medication`.
    /// Requires `requester` to authenticate, and to be either the patient themself
    /// or a caller registered in the provider-registry (see `require_phi_access`).
    pub fn check_allergy_interaction(
        env: Env,
        requester: Address,
        patient_id: Address,
        medication: String,
    ) -> Result<Vec<InteractionWarning>, Error> {
        ttl_config::extend_instance_ttl(&env);
        requester.require_auth();
        require_phi_access(&env, &requester, &patient_id)?;

        let med: Medication = env
            .storage()
            .persistent()
            .get(&DataKey::Medication(medication.clone()))
            .ok_or(Error::NotFound)?;

        let allergies: Vec<ClinicalEntry> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientAllergies(patient_id))
            .unwrap_or(Vec::new(&env));

        let med_hashes = medication_identity_hashes(&env, &med);
        let mut warnings = Vec::new(&env);
        for allergy in allergies.iter() {
            if contains_hash(&med_hashes, &allergy.code_hash) {
                warnings.push_back(InteractionWarning {
                    drug1: med.ndc_code.clone(),
                    drug2: medication.clone(),
                    severity: Symbol::new(&env, "contraindicated"),
                    interaction_type: Symbol::new(&env, "allergy"),
                    clinical_effects: String::from_str(
                        &env,
                        "Potential hypersensitivity or allergic reaction.",
                    ),
                    management: String::from_str(
                        &env,
                        "Avoid medication and prescribe a non-cross-reactive alternative.",
                    ),
                    documentation_required: true,
                });
            }
        }

        Ok(warnings)
    }

    /// #737: PHI read — reveals whether `patient_id` has a condition contraindicated
    /// with `medication`. Requires `requester` to authenticate, and to be either the
    /// patient themself or a caller registered in the provider-registry (see
    /// `require_phi_access`).
    pub fn get_contraindications(
        env: Env,
        requester: Address,
        patient_id: Address,
        medication: String,
        conditions: Vec<String>,
    ) -> Result<Vec<String>, Error> {
        requester.require_auth();
        require_phi_access(&env, &requester, &patient_id)?;

        if !env
            .storage()
            .persistent()
            .has(&DataKey::Medication(medication.clone()))
        {
            return Err(Error::NotFound);
        }

        // Compare by hash: the caller's conditions and the patient's recorded
        // conditions are both reduced to code hashes before matching.
        let mut all_hashes = Vec::new(&env);
        for condition in conditions.iter() {
            all_hashes.push_back(hash_code(&env, &condition));
        }
        let patient_conditions: Vec<ClinicalEntry> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientConditions(patient_id))
            .unwrap_or(Vec::new(&env));

        for condition in patient_conditions.iter() {
            if !contains_hash(&all_hashes, &condition.code_hash) {
                all_hashes.push_back(condition.code_hash);
            }
        }

        let contraindications: Vec<String> = env
            .storage()
            .persistent()
            .get(&DataKey::MedicationContraindications(medication))
            .unwrap_or(Vec::new(&env));

        let mut matched = Vec::new(&env);
        for contraindication in contraindications.iter() {
            if contains_hash(&all_hashes, &hash_code(&env, &contraindication)) {
                matched.push_back(contraindication);
            }
        }

        Ok(matched)
    }

    /// Allow-list a single caller contract to read patient active medications
    /// (admin only). Replaces any previously configured reader.
    pub fn set_active_medication_reader(
        env: Env,
        admin: Address,
        reader: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .set(&DataKey::ActiveMedicationReader, &reader);
        Ok(())
    }

    /// PHI read: medication names of `patient`'s currently active prescriptions.
    /// `caller` must authenticate and must be the allow-listed reader contract
    /// (see `set_active_medication_reader`). Fails closed if no reader is configured.
    pub fn get_patient_active_prescriptions(
        env: Env,
        caller: Address,
        patient: Address,
    ) -> Result<Vec<String>, Error> {
        caller.require_auth();
        let reader: Address = env
            .storage()
            .persistent()
            .get(&DataKey::ActiveMedicationReader)
            .ok_or(Error::Unauthorized)?;
        if caller != reader {
            return Err(Error::Unauthorized);
        }

        let ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientPrescriptions(patient))
            .unwrap_or(Vec::new(&env));
        let now = env.ledger().timestamp();

        let mut names: Vec<String> = Vec::new(&env);
        for id in ids.iter() {
            if let Some(prescription) = get_prescription(&env, id) {
                if is_prescription_active(&prescription, now) {
                    names.push_back(prescription.medication_name);
                }
            }
        }
        Ok(names)
    }

    pub fn override_interaction_warning(
        env: Env,
        provider_id: Address,
        patient_id: Address,
        medication: String,
        interaction_id: u64,
        override_reason: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        if is_blank(&override_reason) {
            return Err(Error::MissingOverrideReason);
        }

        if !env
            .storage()
            .persistent()
            .has(&DataKey::InteractionById(interaction_id))
        {
            return Err(Error::InteractionNotFound);
        }

        let override_record = InteractionOverride {
            provider_id,
            patient_id: patient_id.clone(),
            medication,
            interaction_id,
            override_reason,
            timestamp: env.ledger().timestamp(),
        };

        env.storage().persistent().set(
            &DataKey::InteractionOverride(interaction_id, patient_id),
            &override_record,
        );

        Ok(())
    }

    /// #1245: record a documented allergy. Only the code hash is stored. The
    /// registered provider is attributed as the recorder. Duplicates are rejected.
    pub fn record_patient_allergy(
        env: Env,
        provider_id: Address,
        patient_id: Address,
        code_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        require_registered_provider(&env, &provider_id)?;
        append_clinical_entry(
            &env,
            DataKey::PatientAllergies(patient_id.clone()),
            &patient_id,
            &provider_id,
            code_hash,
            "allergy_recorded",
        )
    }

    /// #1245: remove an allergy. Only the party that recorded the entry may
    /// remove it, so a patient cannot silently delete a clinician's entry.
    /// Emits `allergy_removed` naming the actor.
    pub fn remove_patient_allergy(
        env: Env,
        actor: Address,
        patient_id: Address,
        code_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        actor.require_auth();
        remove_clinical_entry(
            &env,
            DataKey::PatientAllergies(patient_id.clone()),
            &patient_id,
            &actor,
            code_hash,
            "allergy_removed",
        )
    }

    /// #1245: the patient disputes an entry without removing it. Emits `allergy_disputed`.
    pub fn dispute_patient_allergy(
        env: Env,
        patient_id: Address,
        code_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();
        dispute_clinical_entry(
            &env,
            DataKey::PatientAllergies(patient_id.clone()),
            &patient_id,
            code_hash,
            "allergy_disputed",
        )
    }

    /// #1245: record a documented condition. Same rules as `record_patient_allergy`.
    pub fn record_patient_condition(
        env: Env,
        provider_id: Address,
        patient_id: Address,
        code_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        require_registered_provider(&env, &provider_id)?;
        append_clinical_entry(
            &env,
            DataKey::PatientConditions(patient_id.clone()),
            &patient_id,
            &provider_id,
            code_hash,
            "condition_recorded",
        )
    }

    /// #1245: remove a condition. Only the recording party may remove it. Emits `condition_removed`.
    pub fn remove_patient_condition(
        env: Env,
        actor: Address,
        patient_id: Address,
        code_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        actor.require_auth();
        remove_clinical_entry(
            &env,
            DataKey::PatientConditions(patient_id.clone()),
            &patient_id,
            &actor,
            code_hash,
            "condition_removed",
        )
    }

    /// #1245: the patient disputes a condition without removing it. Emits `condition_disputed`.
    pub fn dispute_patient_condition(
        env: Env,
        patient_id: Address,
        code_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();
        dispute_clinical_entry(
            &env,
            DataKey::PatientConditions(patient_id.clone()),
            &patient_id,
            code_hash,
            "condition_disputed",
        )
    }

    /// #1245: patient grants `grantee` PHI read access (allergies/conditions).
    /// A registered provider still needs this grant to pass `require_phi_access`.
    pub fn grant_phi_access(env: Env, patient_id: Address, grantee: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();
        shared::access_grant::grant_access(
            &env,
            &DataKey::PhiConsent(patient_id.clone(), grantee.clone()),
            &DataKey::PhiConsentIndex(patient_id.clone()),
            &grantee,
        );
        env.events().publish(
            (Symbol::new(&env, "phi_access_granted"),),
            (patient_id, grantee),
        );
        Ok(())
    }

    /// #1245: patient revokes a previously granted PHI read access.
    pub fn revoke_phi_access(env: Env, patient_id: Address, grantee: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();
        shared::access_grant::revoke_access(
            &env,
            &DataKey::PhiConsent(patient_id.clone(), grantee.clone()),
            &DataKey::PhiConsentIndex(patient_id.clone()),
            &grantee,
        );
        env.events().publish(
            (Symbol::new(&env, "phi_access_revoked"),),
            (patient_id, grantee),
        );
        Ok(())
    }

    /// Replace the contraindication list for a registered medication.
    /// Restricted to registry writers (#888).
    pub fn set_medication_contraindications(
        env: Env,
        writer: Address,
        medication: String,
        contraindications: Vec<String>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        require_registry_writer(&env, &writer)?;
        if !env
            .storage()
            .persistent()
            .has(&DataKey::Medication(medication.clone()))
        {
            return Err(Error::NotFound);
        }

        env.storage().persistent().set(
            &DataKey::MedicationContraindications(medication),
            &contraindications,
        );
        Ok(())
    }

    pub fn refill_prescription(
        env: Env,
        prescription_id: u64,
        pharmacy_id: Address,
        provider_id: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        pharmacy_id.require_auth();
        provider_id.require_auth();

        let mut p: Prescription =
            get_prescription(&env, prescription_id).ok_or(Error::NotFound)?;

        // Schedule II may never be refilled (21 CFR 1306.12).
        if p.schedule == Some(2) {
            return Err(Error::ControlledSubstanceViolation);
        }

        // Validate prescription allows refills
        if p.refills_allowed == 0 {
            return Err(Error::RefillExceeded);
        }

        // Check remaining refills
        if p.refills_remaining == 0 {
            return Err(Error::RefillExceeded);
        }

        // Schedules III–V: at most MAX_SCHEDULE_REFILLS refills.
        if matches!(p.schedule, Some(3..=5)) && p.refills_used >= MAX_SCHEDULE_REFILLS {
            return Err(Error::RefillExceeded);
        }

        // Validate prescription is in refillable state
        if !matches!(
            p.status,
            PrescriptionStatus::Active
                | PrescriptionStatus::PartiallyDispensed
                | PrescriptionStatus::Dispensed
        ) {
            return Err(Error::InvalidStatusTransition);
        }

        // Check expiration.
        // Semantics: valid_until is an EXCLUSIVE upper bound — a prescription
        // is considered expired when ledger timestamp >= valid_until.
        // This ensures consistent behaviour at UTC midnight boundaries
        // regardless of sub-second ledger close timing.
        // Expiry is anchored to issue time: refills never run past
        // issued_at + max_validity (180 days for schedules III–V, 1 year otherwise).
        let now = env.ledger().timestamp();
        let max_validity = if matches!(p.schedule, Some(3..=5)) {
            MAX_SCHEDULE_DAYS_SUPPLY as u64 * SECONDS_PER_DAY
        } else {
            temporal::MAX_VALIDITY_WINDOW_SECS
        };
        let validity_cap = p
            .issued_at
            .checked_add(max_validity)
            .ok_or(Error::TimestampOverflow)?;
        if now >= p.valid_until || now >= validity_cap {
            return Err(Error::Expired);
        }

        // Minimum interval: the next fill may not be released until most of the
        // previous supply should have been consumed.
        if let Some(last) = p.last_dispensed {
            let min_interval =
                p.days_supply as u64 * SECONDS_PER_DAY * REFILL_MIN_INTERVAL_PERCENT / 100;
            if now < last.saturating_add(min_interval) {
                return Err(Error::RefillTooSoon);
            }
        }

        // Validate pharmacy authorization
        if let Some(ref current_pharmacy) = p.current_pharmacy {
            if current_pharmacy != &pharmacy_id {
                return Err(Error::PharmacyNotAuthorized);
            }
        } else {
            return Err(Error::PharmacyNotAuthorized);
        }

        // Validate provider authorization
        if p.provider_id != provider_id {
            return Err(Error::Unauthorized);
        }

        // Unfilled remainder is discarded by the reset below; record it in the event.
        let forfeited = p.quantity.saturating_sub(p.quantity_dispensed);

        // Decrement refills and reset quantity for new fill.
        // last_dispensed is kept so the minimum-interval check anchors on the last real dispense.
        p.refills_remaining -= 1;
        p.refills_used += 1;
        p.quantity_dispensed = 0;
        p.status = PrescriptionStatus::Active;

        // Extend validity by the refill window, capped at the issue-anchored limit.
        // checked_add guards against overflow when ledger timestamp is near u64::MAX.
        let new_valid_until = now
            .checked_add(REFILL_WINDOW_SECS)
            .ok_or(Error::InvalidValidityWindow)?
            .min(validity_cap);
        if new_valid_until > p.valid_until {
            p.valid_until = new_valid_until;
        }

        put_prescription(&env, prescription_id, &p);

        // Emit refill event — refills_remaining omitted to avoid clinical detail on-chain (#227)
        env.events().publish(
            (Symbol::new(&env, "prescription_refilled"),),
            (prescription_id, pharmacy_id, provider_id, forfeited),
        );

        Ok(())
    }

    pub fn cancel_prescription(
        env: Env,
        prescription_id: u64,
        provider_id: Address,
        reason: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        let mut p: Prescription =
            get_prescription(&env, prescription_id).ok_or(Error::NotFound)?;

        // Validate provider authorization
        if p.provider_id != provider_id {
            return Err(Error::Unauthorized);
        }

        // Only active or issued prescriptions can be cancelled
        if !matches!(
            p.status,
            PrescriptionStatus::Issued
                | PrescriptionStatus::Active
                | PrescriptionStatus::PartiallyDispensed
        ) {
            return Err(Error::InvalidStatusTransition);
        }

        // Cannot cancel if already partially dispensed (unless for safety reasons)
        if matches!(p.status, PrescriptionStatus::PartiallyDispensed) && p.quantity_dispensed > 0 {
            if reason != String::from_str(&env, "safety_concern")
                && reason != String::from_str(&env, "adverse_reaction")
            {
                return Err(Error::InvalidStatusTransition);
            }
        }

        p.status = PrescriptionStatus::Cancelled;
        put_prescription(&env, prescription_id, &p);

        // Emit cancellation event — reason omitted to avoid free-text PII on-chain (#227)
        env.events().publish(
            (Symbol::new(&env, "prescription_cancelled"),),
            (prescription_id, provider_id),
        );

        Ok(())
    }

    /// Recall a prescription before it is dispensed.
    /// This is used when a provider discovers a dosage error, drug interaction, or other safety issue.
    pub fn recall_prescription(
        env: Env,
        prescription_id: u64,
        provider_id: Address,
        recall_reason: String,
        clinical_justification: String,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        if is_blank(&recall_reason) {
            return Err(Error::MissingRecallReason);
        }

        let mut p: Prescription =
            get_prescription(&env, prescription_id).ok_or(Error::NotFound)?;

        // Validate provider authorization
        if p.provider_id != provider_id {
            return Err(Error::Unauthorized);
        }

        // Can only recall prescriptions that haven't been dispensed
        if matches!(
            p.status,
            PrescriptionStatus::Dispensed | PrescriptionStatus::PartiallyDispensed
        ) {
            if p.quantity_dispensed > 0 {
                return Err(Error::CannotRecallDispensed);
            }
        }

        // Cannot recall if already cancelled, expired, or recalled
        if matches!(
            p.status,
            PrescriptionStatus::Cancelled
                | PrescriptionStatus::Expired
                | PrescriptionStatus::Recalled
        ) {
            return Err(Error::InvalidStatusTransition);
        }

        // Generate recall record
        let recall_id = env
            .storage()
            .instance()
            .get::<_, u64>(&DataKey::RecallCounter)
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::RecallCounter, &recall_id);

        let recall = RecallRecord {
            recall_id,
            prescription_id,
            recalled_by: provider_id.clone(),
            recall_reason: recall_reason.clone(),
            recall_timestamp: env.ledger().timestamp(),
            clinical_justification,
        };

        // Store the recall record
        env.storage()
            .persistent()
            .set(&DataKey::RecallRecord(recall_id), &recall);

        // Link recall to prescription
        env.storage()
            .persistent()
            .set(&DataKey::PrescriptionRecall(prescription_id), &recall_id);

        // Update prescription status to Recalled
        p.status = PrescriptionStatus::Recalled;
        put_prescription(&env, prescription_id, &p);

        // Emit recall event — clinical_justification omitted to avoid PII on-chain (#227)
        env.events().publish(
            (Symbol::new(&env, "prescription_recalled"),),
            (prescription_id, provider_id, recall_reason),
        );

        Ok(recall_id)
    }

    /// Retrieve recall information for a prescription.
    pub fn get_prescription_recall(env: Env, prescription_id: u64) -> Result<RecallRecord, Error> {
        let recall_id = env
            .storage()
            .persistent()
            .get::<_, u64>(&DataKey::PrescriptionRecall(prescription_id))
            .ok_or(Error::NotFound)?;

        env.storage()
            .persistent()
            .get(&DataKey::RecallRecord(recall_id))
            .ok_or(Error::NotFound)
    }

    /// Check if a prescription has been recalled.
    pub fn is_prescription_recalled(env: Env, prescription_id: u64) -> bool {
        if let Some(recall_id) = env
            .storage()
            .persistent()
            .get::<_, u64>(&DataKey::PrescriptionRecall(prescription_id))
        {
            return env
                .storage()
                .persistent()
                .has(&DataKey::RecallRecord(recall_id));
        }
        false
    }

    /// Verify and increment caller's nonce for cross-contract call protection.
    /// Returns an error if the provided nonce is <= the last successful nonce.
    fn verify_and_increment_nonce(
        env: &Env,
        caller: &Address,
        provided_nonce: u64,
    ) -> Result<(), Error> {
        let nonce_key = DataKey::CallerNonce(caller.clone());
        let last_nonce: u64 = env
            .storage()
            .persistent()
            .get(&nonce_key)
            .unwrap_or(0);

        // Reject if provided nonce is not strictly greater than last successful nonce
        if provided_nonce <= last_nonce {
            return Err(Error::StaleNonce);
        }

        // Update nonce to prevent replay
        env.storage().persistent().set(&nonce_key, &provided_nonce);
        Ok(())
    }

    /// Get the current nonce for a caller.
    pub fn get_caller_nonce(env: Env, caller: Address) -> u64 {
        let nonce_key = DataKey::CallerNonce(caller);
        env.storage().persistent().get(&nonce_key).unwrap_or(0)
    }

    /// One-off migration: re-key existing prescription records from the legacy
    /// raw `u64` key (`0, 1, 2, …`) to the namespaced `DataKey::Prescription(id)`
    /// key introduced by issue #956.
    ///
    /// Call this once after upgrading the contract WASM. Pass the first legacy
    /// ID (inclusive) and the exclusive upper bound (the value the old `RxCounter`
    /// held before the upgrade — i.e., the next ID that *would* have been issued).
    ///
    /// Safe to call multiple times: IDs that are already stored under the new
    /// key, or that have no record under the old key, are silently skipped.
    /// Requires admin authorization.
    pub fn migrate_rx_keys(
        env: Env,
        admin: Address,
        from_id: u64,
        exclusive_upper: u64,
    ) -> Result<u32, Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let configured: Option<Address> = env.storage().persistent().get(&DataKey::Admin);
        if configured.as_ref().map_or(true, |a| *a != admin) {
            return Err(Error::Unauthorized);
        }

        let mut migrated: u32 = 0;
        let mut id = from_id;
        while id < exclusive_upper {
            // Skip if already under the new key
            let new_key = DataKey::Prescription(id);
            if !env.storage().persistent().has(&new_key) {
                // Try to read from the legacy raw-u64 key
                if let Some(prescription) = env
                    .storage()
                    .persistent()
                    .get::<u64, Prescription>(&id)
                {
                    env.storage().persistent().set(&new_key, &prescription);
                    extend_critical_ttl(&env, &new_key);
                    migrated += 1;
                }
            }
            id += 1;
        }

        Ok(migrated)
    }
}

/// Inner implementation shared by `issue_prescription` and `issue_from_template`.
/// Handles: validity window checks, DEA validation, allergy bypass audit (#481),
/// rate-limit enforcement (#480), prescription storage and event emission.
fn do_issue_prescription(
    env: &Env,
    provider_id: Address,
    patient_id: Address,
    req: IssueRequest,
) -> Result<u64, Error> {
    // ── #481/#953: bypass_allergy_check requires a non-zero reason hash and a
    // second admin authorization ─────────────────────────────────────────────
    if req.bypass_allergy_check {
        let reason_hash = match req.bypass_reason_hash.clone() {
            Some(hash) => hash,
            None => return Err(Error::MissingOverrideReason),
        };
        if reason_hash == BytesN::from_array(env, &[0u8; 32]) {
            return Err(Error::MissingOverrideReason);
        }
        // The prescriber cannot unilaterally waive a documented allergy: the
        // configured admin must co-sign the transaction (#953).
        let admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(Error::AllergyBypassRequiresAdmin)?;
        admin.require_auth();
    }

    // ── Provider registration check (fail-closed) ─────────────────────────────
    require_registered_provider(env, &provider_id)?;

    // ── Validity window ───────────────────────────────────────────────────────
    temporal::must_be_future(env, req.valid_until)
        .map_err(|_| Error::InvalidValidityWindow)?;
    temporal::within_validity_window(
        env.ledger().timestamp(),
        req.valid_until,
        temporal::MAX_VALIDITY_WINDOW_SECS,
    )
    .map_err(|_| Error::InvalidValidityWindow)?;

    // ── DEA validation for scheduled controlled substances ────────────────────
    if req.is_controlled {
        validate_controlled_substance(
            env,
            &provider_id,
            req.schedule,
            req.refills_allowed,
            req.days_supply,
            &req.dea_number,
        )?;
    }

    // ── #478: cap concurrent active prescriptions per patient ─────────────────
    if count_and_prune_active_prescriptions(env, &patient_id) >= MAX_ACTIVE_PRESCRIPTIONS {
        return Err(Error::TooManyActivePrescriptions);
    }

    // ── #480: rate-limit enforcement ──────────────────────────────────────────
    let limit: u32 = env
        .storage()
        .persistent()
        .get(&DataKey::ProviderPrescriptionLimit(provider_id.clone()))
        .unwrap_or(DEFAULT_PRESCRIPTION_LIMIT);

    let now = env.ledger().timestamp();
    let window_key = DataKey::ProviderPrescriptionWindow(provider_id.clone());
    let mut pw: PrescriptionWindow = env
        .storage()
        .persistent()
        .get(&window_key)
        .unwrap_or(PrescriptionWindow { count: 0, window_start: now });

    if now.saturating_sub(pw.window_start) >= RATE_LIMIT_WINDOW_SECS {
        pw.count = 0;
        pw.window_start = now;
    }

    if pw.count >= limit {
        return Err(Error::RateLimitExceeded);
    }
    pw.count += 1;
    env.storage().persistent().set(&window_key, &pw);

    // ── Allergy check (cross-contract) ────────────────────────────────────────
    if let Some(allergy_addr) = env
        .storage()
        .persistent()
        .get::<_, Address>(&DataKey::AllergyRegistry)
    {
        let strict: bool = env
            .storage()
            .persistent()
            .get(&DataKey::AllergyStrictMode)
            .unwrap_or(false);

        let allergy_client = AllergyManagementClient::new(env, &allergy_addr);
        // The prescription contract authorizes as itself: `allergy-management`
        // requires `requester.require_auth()` and the address must hold a read
        // grant for the patient (#952). The call site passes all four
        // arguments (patient, requester, drug name) to match the trait above.
        let requester = env.current_contract_address();
        let interactions = match allergy_client.try_check_drug_allergy_interaction(
            &patient_id,
            &requester,
            &req.medication_name,
        ) {
            Ok(Ok(interactions)) => interactions,
            // Fail closed: a missing, archived or incompatible allergy registry
            // must never let an unchecked prescription through (#952).
            _ => return Err(Error::AllergyCheckUnavailable),
        };

        if !interactions.is_empty() {
            if req.bypass_allergy_check {
                // ── #481: emit AllergyBypassApproved audit event ──────────────
                let allergen = interactions.get(0).unwrap().allergen.clone();
                let justification_hash = req.bypass_reason_hash.clone().unwrap();
                env.events().publish(
                    (Symbol::new(env, "AllergyBypassApproved"),),
                    (
                        provider_id.clone(),
                        patient_id.clone(),
                        allergen,
                        justification_hash,
                        now,
                    ),
                );
            } else if strict {
                return Err(Error::AllergyInteractionDetected);
            }
        }
    }

    // ── #1245: enforce the patient's recorded allergies (fail-closed) ─────────
    // Recorded allergies block issuance regardless of strict mode. Only the
    // admin-co-signed bypass (#953) can waive one, and it is audited the same way.
    let recorded_allergies: Vec<ClinicalEntry> = env
        .storage()
        .persistent()
        .get(&DataKey::PatientAllergies(patient_id.clone()))
        .unwrap_or(Vec::new(env));
    let prescribed = prescribed_medication_hashes(env, &req.medication_name);
    let has_recorded_allergy = recorded_allergies
        .iter()
        .any(|entry| contains_hash(&prescribed, &entry.code_hash));
    if has_recorded_allergy {
        if !req.bypass_allergy_check {
            return Err(Error::AllergyInteractionDetected);
        }
        let justification_hash = req.bypass_reason_hash.clone().unwrap();
        env.events().publish(
            (Symbol::new(env, "AllergyBypassApproved"),),
            (
                provider_id.clone(),
                patient_id.clone(),
                req.medication_name.clone(),
                justification_hash,
                now,
            ),
        );
    }

    // ── Assign prescription ID and store ─────────────────────────────────────
    // Prescription ids start at 1: the counter holds the last assigned id (0
    // when unset), so `0` keeps meaning "no prescription" for callers.
    let last_id: u64 = env
        .storage()
        .instance()
        .get(&DataKey::PrescriptionCounter)
        .unwrap_or(0);
    let prescription_id = last_id.checked_add(1).ok_or(Error::TimestampOverflow)?;
    env.storage()
        .instance()
        .set(&DataKey::PrescriptionCounter, &prescription_id);

    let prescription = Prescription {
        provider_id: provider_id.clone(),
        patient_id: patient_id.clone(),
        medication_name: req.medication_name.clone(),
        quantity: req.quantity,
        quantity_dispensed: 0,
        days_supply: req.days_supply,
        refills_allowed: req.refills_allowed,
        refills_remaining: req.refills_allowed,
        refills_used: 0,
        is_controlled: req.is_controlled,
        schedule: req.schedule,
        current_pharmacy: req.pharmacy_id.clone(),
        issuing_pharmacy: req.pharmacy_id,
        status: PrescriptionStatus::Issued,
        issued_at: now,
        valid_until: req.valid_until,
        last_dispensed: None,
        transfer_count: 0,
        transfer_history: Vec::new(env),
    };

    put_prescription(env, prescription_id, &prescription);
    add_patient_prescription(env, &patient_id, prescription_id);

    env.events().publish(
        (Symbol::new(env, "prescription_issued"),),
        (prescription_id, provider_id, patient_id),
    );

    Ok(prescription_id)
}

/// Authorization gate for PHI reads that expose patient allergy/condition data
/// (`check_allergy_interaction`, `get_contraindications` — see #737, #1245).
/// A caller is authorized if they *are* the patient, or if they are a provider
/// registered in the provider-registry AND hold a patient-granted consent
/// (`grant_phi_access`). Provider registration alone is not enough (#1245).
///
/// The patient reading their own PHI needs no registry, so an unconfigured
/// registry never reopens the leak for anyone else.
fn require_phi_access(env: &Env, requester: &Address, patient_id: &Address) -> Result<(), Error> {
    if requester == patient_id {
        return Ok(());
    }

    if let Some(registry_addr) = get_provider_registry_addr(env) {
        let client = ProviderRegistryClient::new(env, &registry_addr);
        if client.is_provider(requester)
            && shared::access_grant::has_access(
                env,
                &DataKey::PhiConsent(patient_id.clone(), requester.clone()),
            )
        {
            return Ok(());
        }
    }

    Err(Error::Unauthorized)
}

/// SHA-256 of a canonical allergen/condition code, as persisted in `ClinicalEntry`.
fn hash_code(env: &Env, code: &String) -> BytesN<32> {
    env.crypto().sha256(&code.to_bytes()).into()
}

/// Code hashes that identify a medication for allergy matching: its generic
/// name, NDC and brand names (the same fields the plaintext check compared).
fn medication_identity_hashes(env: &Env, med: &Medication) -> Vec<BytesN<32>> {
    let mut hashes = Vec::new(env);
    hashes.push_back(hash_code(env, &med.generic_name));
    hashes.push_back(hash_code(env, &med.ndc_code));
    for brand in med.brand_names.iter() {
        hashes.push_back(hash_code(env, &brand));
    }
    hashes
}

/// Like `medication_identity_hashes`, but also matches the requested
/// medication name itself, and falls back to that name alone when the
/// medication is not in the local catalog.
fn prescribed_medication_hashes(env: &Env, medication_name: &String) -> Vec<BytesN<32>> {
    let mut hashes = Vec::new(env);
    hashes.push_back(hash_code(env, medication_name));
    if let Some(med) = env
        .storage()
        .persistent()
        .get::<_, Medication>(&DataKey::Medication(medication_name.clone()))
    {
        for hash in medication_identity_hashes(env, &med).iter() {
            hashes.push_back(hash);
        }
    }
    hashes
}

/// Append a clinician- or patient-recorded entry. Duplicates are rejected.
fn append_clinical_entry(
    env: &Env,
    key: DataKey,
    patient_id: &Address,
    recorder: &Address,
    code_hash: BytesN<32>,
    event: &str,
) -> Result<(), Error> {
    let mut entries: Vec<ClinicalEntry> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    if entries.iter().any(|e| e.code_hash == code_hash) {
        return Err(Error::AlreadyExists);
    }

    entries.push_back(ClinicalEntry {
        code_hash: code_hash.clone(),
        recorded_by: recorder.clone(),
        recorded_at: env.ledger().timestamp(),
        disputed: false,
    });
    env.storage().persistent().set(&key, &entries);

    env.events().publish(
        (Symbol::new(env, event),),
        (patient_id.clone(), recorder.clone(), code_hash),
    );
    Ok(())
}

/// Remove an entry. Only the party that recorded it may do so; anyone else
/// gets `Unauthorized`, which prevents silent patient-side wiping of
/// clinician-documented entries. Emits an event naming the actor.
fn remove_clinical_entry(
    env: &Env,
    key: DataKey,
    patient_id: &Address,
    actor: &Address,
    code_hash: BytesN<32>,
    event: &str,
) -> Result<(), Error> {
    let entries: Vec<ClinicalEntry> = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(Error::NotFound)?;

    let mut kept = Vec::new(env);
    let mut found = false;
    for entry in entries.iter() {
        if entry.code_hash == code_hash {
            if entry.recorded_by != *actor {
                return Err(Error::Unauthorized);
            }
            found = true;
        } else {
            kept.push_back(entry);
        }
    }
    if !found {
        return Err(Error::NotFound);
    }

    env.storage().persistent().set(&key, &kept);
    env.events().publish(
        (Symbol::new(env, event),),
        (patient_id.clone(), actor.clone(), code_hash),
    );
    Ok(())
}

/// Mark an entry as disputed by the patient. The entry stays in place and
/// still counts for safety checks.
fn dispute_clinical_entry(
    env: &Env,
    key: DataKey,
    patient_id: &Address,
    code_hash: BytesN<32>,
    event: &str,
) -> Result<(), Error> {
    let entries: Vec<ClinicalEntry> = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(Error::NotFound)?;

    let mut updated = Vec::new(env);
    let mut found = false;
    for mut entry in entries.iter() {
        if entry.code_hash == code_hash {
            entry.disputed = true;
            found = true;
        }
        updated.push_back(entry);
    }
    if !found {
        return Err(Error::NotFound);
    }

    env.storage().persistent().set(&key, &updated);
    env.events().publish(
        (Symbol::new(env, event),),
        (patient_id.clone(), code_hash),
    );
    Ok(())
}

/// Fail-closed provider-registry check: the provider-registry must be
/// configured *and* must recognize `provider` as a registered provider.
/// An unconfigured registry is an error (`Error::NotInitialized`) rather than
/// a free pass, so nobody can prescribe before the registry is set up (#954).
fn require_registered_provider(env: &Env, provider: &Address) -> Result<(), Error> {
    let registry_addr: Address = get_provider_registry_addr(env).ok_or(Error::NotInitialized)?;
    let client = ProviderRegistryClient::new(env, &registry_addr);
    if !client.is_provider(provider) {
        return Err(Error::ProviderNotRegistered);
    }
    Ok(())
}

/// Require `admin` to have authorized this call and to match the admin recorded
/// by `initialize`.
fn require_admin(env: &Env, admin: &Address) -> Result<(), Error> {
    admin.require_auth();
    let configured: Address = env
        .storage()
        .persistent()
        .get(&DataKey::Admin)
        .ok_or(Error::NotInitialized)?;
    if configured != *admin {
        return Err(Error::Unauthorized);
    }
    Ok(())
}

fn is_registry_governed(env: &Env) -> bool {
    env.storage().persistent().has(&DataKey::RegistryAdmin)
}

fn require_registry_admin(env: &Env, admin: &Address) -> Result<(), Error> {
    admin.require_auth();
    let configured_admin: Address = env
        .storage()
        .persistent()
        .get(&DataKey::RegistryAdmin)
        .ok_or(Error::Unauthorized)?;
    if configured_admin != *admin {
        return Err(Error::Unauthorized);
    }
    Ok(())
}

fn require_registry_writer(env: &Env, writer: &Address) -> Result<(), Error> {
    writer.require_auth();
    if !is_registry_governed(env) {
        return Err(Error::Unauthorized);
    }
    let authorized = env
        .storage()
        .persistent()
        .get::<_, bool>(&DataKey::RegistryWriter(writer.clone()))
        .unwrap_or(false);
    if !authorized {
        return Err(Error::Unauthorized);
    }
    Ok(())
}

fn put_medication(env: &Env, medication: Medication) -> Result<(), Error> {
    let key = DataKey::Medication(medication.ndc_code.clone());
    if env.storage().persistent().has(&key) {
        return Err(Error::AlreadyExists);
    }

    let mut catalog: Vec<String> = env
        .storage()
        .persistent()
        .get(&DataKey::MedicationCatalog)
        .unwrap_or(Vec::new(env));
    catalog.push_back(medication.ndc_code.clone());

    env.storage().persistent().set(&key, &medication);
    env.storage()
        .persistent()
        .set(&DataKey::MedicationCatalog, &catalog);
    Ok(())
}

fn put_interaction(
    env: &Env,
    drug1_ndc: String,
    drug2_ndc: String,
    severity: Symbol,
    interaction_type: Symbol,
    clinical_effects: String,
    management_strategy: String,
) -> Result<(), Error> {
    if !is_valid_severity(env, &severity) {
        return Err(Error::InvalidSeverity);
    }

    if !medications_exist(env, &drug1_ndc, &drug2_ndc) {
        return Err(Error::NotFound);
    }

    let pair_key = DataKey::InteractionPair(drug1_ndc.clone(), drug2_ndc.clone());
    if env.storage().persistent().has(&pair_key) {
        return Err(Error::AlreadyExists);
    }

    let interaction_id = env
        .storage()
        .instance()
        .get::<_, u64>(&DataKey::InteractionCounter)
        .unwrap_or(0)
        + 1;

    let interaction = Interaction {
        id: interaction_id,
        drug1_ndc: drug1_ndc.clone(),
        drug2_ndc: drug2_ndc.clone(),
        severity,
        interaction_type,
        clinical_effects,
        management_strategy,
    };

    let mut catalog: Vec<u64> = env
        .storage()
        .persistent()
        .get(&DataKey::InteractionCatalog)
        .unwrap_or(Vec::new(env));
    catalog.push_back(interaction_id);

    env.storage()
        .persistent()
        .set(&DataKey::InteractionById(interaction_id), &interaction);
    env.storage().persistent().set(
        &DataKey::InteractionPair(drug1_ndc.clone(), drug2_ndc.clone()),
        &interaction_id,
    );
    env.storage().persistent().set(
        &DataKey::InteractionPair(drug2_ndc, drug1_ndc),
        &interaction_id,
    );
    env.storage()
        .persistent()
        .set(&DataKey::InteractionCatalog, &catalog);
    env.storage()
        .instance()
        .set(&DataKey::InteractionCounter, &interaction_id);

    Ok(())
}

fn medications_exist(env: &Env, drug1_ndc: &String, drug2_ndc: &String) -> bool {
    env.storage()
        .persistent()
        .has(&DataKey::Medication(drug1_ndc.clone()))
        && env
            .storage()
            .persistent()
            .has(&DataKey::Medication(drug2_ndc.clone()))
}

fn create_registry_proposal(
    env: &Env,
    proposer: Address,
    action: RegistryProposalAction,
) -> Result<u64, Error> {
    let id = env
        .storage()
        .instance()
        .get::<_, u64>(&DataKey::RegistryProposalCounter)
        .unwrap_or(0)
        + 1;
    let proposal = RegistryProposal {
        id,
        proposer,
        action,
        created_at: env.ledger().timestamp(),
        approved: false,
    };
    env.storage()
        .persistent()
        .set(&DataKey::RegistryProposal(id), &proposal);
    env.storage()
        .instance()
        .set(&DataKey::RegistryProposalCounter, &id);
    Ok(id)
}

fn medication_catalog_len(env: &Env) -> u32 {
    let catalog: Vec<String> = env
        .storage()
        .persistent()
        .get(&DataKey::MedicationCatalog)
        .unwrap_or(Vec::new(env));
    catalog.len()
}

fn interaction_catalog_len(env: &Env) -> u32 {
    let catalog: Vec<u64> = env
        .storage()
        .persistent()
        .get(&DataKey::InteractionCatalog)
        .unwrap_or(Vec::new(env));
    catalog.len()
}

fn is_valid_severity(env: &Env, severity: &Symbol) -> bool {
    *severity == Symbol::new(env, "minor")
        || *severity == Symbol::new(env, "moderate")
        || *severity == Symbol::new(env, "major")
        || *severity == Symbol::new(env, "contraindicated")
}

fn requires_documentation(env: &Env, severity: &Symbol) -> bool {
    *severity == Symbol::new(env, "major") || *severity == Symbol::new(env, "contraindicated")
}

fn is_blank(s: &String) -> bool {
    s.is_empty()
        || s.to_bytes()
            .iter()
            .all(|b| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r')
}

fn contains_hash(values: &Vec<BytesN<32>>, needle: &BytesN<32>) -> bool {
    for value in values.iter() {
        if value == *needle {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod test;
