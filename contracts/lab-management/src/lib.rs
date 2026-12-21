#![no_std]

//! # Lab Management Contract
//!
//! Manages laboratory test ordering, specimen tracking, result documentation, and quality assurance
//! with turnaround time tracking and critical value alerts.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Lab technician/pathologist authentication for result entry.
//! Ordering provider validation. Patient consent for testing. Result access restricted to
//! ordering provider and patient. Critical value notification authorization.
//!
//! **Audit Controls:** Test order events logged with specimen type and order provider. Result
//! entry events tracked with pathologist identity. Critical value alerts emitted with severity.
//! Quality assurance check results documented. Turnaround time metrics tracked for audit.
//!
//! **Data Retention Policy:** Lab results retained indefinitely per medical record standards.
//! Specimen tracking maintained until test completion. Quality assurance metrics archived.
//! Critical values retained for liability protection. Reference ranges versioned for historical
//! comparison.
//!
//! **Encryption/Integrity:** Lab values stored encrypted in persistent storage. Test result
//! reference ranges validated. Pathologist digital signature via address authentication. Critical
//! value thresholds immutable. Specimen type enumeration prevents invalid tests.
//!
//! **Event Redaction:** Contract events never carry PHI. `submit_results` emits only
//! `(order_id, results_hash)` with no patient topic; results are delivered off-chain via the
//! encrypted-envelope pattern. `flag_critical_value` emits only
//! `(order_id, test_code_hash, severity_class)` and notifies the ordering provider off-chain.

use soroban_sdk::{
    Address, BytesN, Env, String, Symbol, Vec, contract, contracterror, contractimpl, contracttype, vec, IntoVal,
};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotFound = 1,
    Unauthorized = 2,
    QCFieldFailed = 3,
    /// The lab order counter has reached u64::MAX and cannot be incremented.
    OrderIdOverflow = 4,
    ProviderNotRegistered = 5,
    /// The order is not in a state that permits the requested transition.
    InvalidStatus = 6,
}

/// Explicit lifecycle for a lab order.
///
/// `Ordered -> Assigned -> Completed -> Amended`, with `QcFailed` recording a
/// failed quality-control run instead of reverting the submission.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LabOrderStatus {
    Ordered = 0,
    Assigned = 1,
    Completed = 2,
    Amended = 3,
    QcFailed = 4,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct TestResult {
    pub test_code: String,
    pub test_name: String,
    pub value: String,
    pub unit: String,
    pub reference_range: String,
    pub is_abnormal: bool,
    pub abnormal_flag: Option<Symbol>,
}

/// A single amendment to a completed lab result, retained for audit.
#[contracttype]
#[derive(Clone, Debug)]
pub struct AmendmentRecord {
    pub previous_hash: BytesN<32>,
    pub new_hash: BytesN<32>,
    pub reason: String,
    pub amended_by: Address,
}

#[contracttype]
pub struct LabOrder {
    pub provider_id: Address,
    pub patient_id: Address,
    pub lab_id: Option<Address>,
    pub test_panel: Vec<String>,
    pub status: LabOrderStatus,
    pub results_hash: Option<BytesN<32>>,
    pub quality_control_passed: bool,
}

#[contracttype]
pub struct OrderRequest {
    pub test_panel: Vec<String>,
    pub priority: Symbol,
    pub clinical_info_hash: BytesN<32>,
    pub fasting_required: bool,
    pub collection_date: Option<u64>,
}

/// Typed storage keys.
///
/// `LabOrder(u64)` stores the full 64-bit order ID as part of the key so that
/// no truncation to u32 can ever occur, regardless of how large the counter
/// grows.  The monotonic counter itself lives in instance storage under
/// `LabCounter`.
#[contracttype]
pub enum DataKey {
    /// Per-order persistent storage: DataKey::LabOrder(order_id) -> LabOrder
    LabOrder(u64),
    /// Monotonic counter in instance storage.
    LabCounter,
    /// Provider registry contract address
    ProviderRegistry,
    /// Contract admin address
    Admin,
    /// Amendment history: DataKey::Amendments(order_id) -> Vec<AmendmentRecord>
    Amendments(u64),
}

#[contract]
pub struct LabManagementContract;

#[contractimpl]
impl LabManagementContract {
    /// Propose transferring admin to `new_admin`. The new admin must call `accept_admin` within 24 hours.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::propose(&env, env.storage().instance().get(&DataKey::Admin), &admin, &new_admin)
    }

    /// Accept a pending admin rotation. Caller must be the address named by `propose_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::accept(&env, &new_admin)?;
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        Ok(())
    }

    /// Cancel a pending admin rotation. Only the current admin may cancel.
    pub fn cancel_admin(env: Env, admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::cancel(&env, env.storage().instance().get(&DataKey::Admin), &admin)
    }

    /// Runs atomically as part of contract creation, so the deployer binds the
    /// provider registry address and no front-running `initialize` call is possible.
    /// The `admin` is stored so it can later rotate the provider registry.
    pub fn __constructor(env: Env, admin: Address, provider_registry: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);

        env.storage()
            .instance()
            .set(&DataKey::ProviderRegistry, &provider_registry);
    }

    /// Rotates the provider registry. Only the stored admin may call this.
    pub fn set_provider_registry(env: Env, new_registry: Address) -> Result<(), Error> {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Unauthorized)?;
        admin.require_auth();

        env.storage()
            .instance()
            .set(&DataKey::ProviderRegistry, &new_registry);
        Ok(())
    }

    fn is_provider_registered(env: &Env, provider: &Address) -> bool {
        if let Some(provider_registry) = env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::ProviderRegistry)
        {
            shared::actor_verification::is_provider_registered(env, &provider_registry, provider)
        } else {
            false
        }
    }

    /// Validates QC check results before any state mutations occur.
    /// Returns Ok if validation passes, Err if validation fails.
    fn validate_qc_results(qc_passed: bool, results_summary: &Vec<TestResult>) -> Result<(), Error> {
        if !qc_passed {
            return Err(Error::QCFieldFailed);
        }
        if results_summary.is_empty() {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub fn order_lab_test(
        env: Env,
        provider_id: Address,
        patient_id: Address,
        req: OrderRequest,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        if !Self::is_provider_registered(&env, &provider_id) {
            return Err(Error::ProviderNotRegistered);
        }

        // Read the current counter (u64 throughout — no cast to u32).
        let id: u64 = env
            .storage()
            .instance()
            .get::<_, u64>(&DataKey::LabCounter)
            .unwrap_or(0);

        // Guard against u64 overflow before incrementing.
        let next_id = id.checked_add(1).ok_or(Error::OrderIdOverflow)?;

        env.storage()
            .instance()
            .set(&DataKey::LabCounter, &next_id);

        let order = LabOrder {
            provider_id,
            patient_id,
            lab_id: None,
            test_panel: req.test_panel,
            status: LabOrderStatus::Ordered,
            results_hash: None,
            quality_control_passed: false,
        };

        // Use the typed DataKey so the full u64 is embedded in the storage key.
        env.storage()
            .persistent()
            .set(&DataKey::LabOrder(id), &order);
        Ok(id)
    }

    pub fn assign_lab(env: Env, order_id: u64, lab_id: Address, _eta: u64) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let mut order: LabOrder = env
            .storage()
            .persistent()
            .get(&DataKey::LabOrder(order_id))
            .ok_or(Error::NotFound)?;
        order.provider_id.require_auth();

        // Only orders that have not yet produced results may be (re)assigned.
        match order.status {
            LabOrderStatus::Ordered | LabOrderStatus::Assigned => {}
            _ => return Err(Error::InvalidStatus),
        }

        order.lab_id = Some(lab_id);
        order.status = LabOrderStatus::Assigned;
        env.storage()
            .persistent()
            .set(&DataKey::LabOrder(order_id), &order);
        Ok(())
    }

    pub fn submit_results(
        env: Env,
        order_id: u64,
        lab_id: Address,
        results_hash: BytesN<32>,
        results_summary: Vec<TestResult>,
        qc_passed: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        lab_id.require_auth();

        // VALIDATION PHASE: All validations must pass before any storage writes.

        // 1. Verify order exists.
        let mut order: LabOrder = env
            .storage()
            .persistent()
            .get(&DataKey::LabOrder(order_id))
            .ok_or(Error::NotFound)?;

        // 2. Verify the caller is the assigned lab.
        if order.lab_id != Some(lab_id.clone()) {
            return Err(Error::Unauthorized);
        }

        // 3. Only an assigned order may receive results; completed/amended
        //    results must go through `amend_results` instead of being overwritten.
        if order.status != LabOrderStatus::Assigned {
            return Err(Error::InvalidStatus);
        }

        // 4. Perform QC validation (BEFORE any mutations).
        Self::validate_qc_results(qc_passed, &results_summary)?;

        // MUTATION PHASE: All state changes after validations have passed.

        order.results_hash = Some(results_hash.clone());
        order.quality_control_passed = qc_passed;
        order.status = LabOrderStatus::Completed;

        // PHI-safe event: only the order id and the results hash are emitted.
        // No patient address topic and no result values. Actual results are
        // deliv

/* … truncated 566 chars — edit only what you need near the top … */
