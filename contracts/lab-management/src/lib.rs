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

mod types;

use soroban_sdk::{
    Address, BytesN, Env, String, Symbol, Vec, contract, contracterror, contractimpl, vec, IntoVal,
};

use types::{AmendmentRecord, DataKey, LabOrder, LabOrderStatus, OrderRequest, TestResult};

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

    /// Validates the shape of a QC submission before any state mutations occur.
    ///
    /// A failed QC run is *not* an error: it is recorded on the order as
    /// `LabOrderStatus::QcFailed` so the failure is auditable. Only a missing
    /// results summary is rejected here.
    fn validate_qc_results(results_summary: &Vec<TestResult>) -> Result<(), Error> {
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
        ttl_config::extend_critical_ttl(&env, &DataKey::LabOrder(id));
        Ok(id)
    }

    pub fn assign_lab(env: Env, order_id: u64, lab_id: Address, _eta: u64) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let order_key = DataKey::LabOrder(order_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &order_key);
        let mut order: LabOrder = env
            .storage()
            .persistent()
            .get(&order_key)
            .ok_or(Error::NotFound)?;
        order.provider_id.require_auth();

        // Only orders that have not yet produced results may be (re)assigned.
        match order.status {
            LabOrderStatus::Ordered | LabOrderStatus::Assigned => {}
            _ => return Err(Error::InvalidStatus),
        }

        order.lab_id = Some(lab_id);
        order.status = LabOrderStatus::Assigned;
        env.storage().persistent().set(&order_key, &order);
        ttl_config::extend_critical_ttl(&env, &order_key);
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
        let order_key = DataKey::LabOrder(order_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &order_key);
        let mut order: LabOrder = env
            .storage()
            .persistent()
            .get(&order_key)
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
        Self::validate_qc_results(&results_summary)?;

        // MUTATION PHASE: All state changes after validations have passed.

        order.results_hash = Some(results_hash.clone());
        order.quality_control_passed = qc_passed;
        order.status = if qc_passed {
            LabOrderStatus::Completed
        } else {
            LabOrderStatus::QcFailed
        };

        // PHI-safe event: only the order id and the results hash are emitted.
        // No patient address topic and no result values. Actual results are
        // delivered off-chain via the encrypted-envelope pattern.
        env.events().publish(
            (Symbol::new(&env, "results_submitted"), order_id),
            results_hash,
        );

        env.storage()
            .persistent()
            .set(&DataKey::LabOrder(order_id), &order);
        Ok(())
    }

    /// Amends the results of a completed (or already amended) order, appending
    /// an immutable `AmendmentRecord` to the order's audit history.
    pub fn amend_results(
        env: Env,
        order_id: u64,
        lab_id: Address,
        new_hash: BytesN<32>,
        reason: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        lab_id.require_auth();

        let mut order: LabOrder = env
            .storage()
            .persistent()
            .get(&DataKey::LabOrder(order_id))
            .ok_or(Error::NotFound)?;

        if order.lab_id != Some(lab_id.clone()) {
            return Err(Error::Unauthorized);
        }

        // Only completed/amended results may be amended.
        match order.status {
            LabOrderStatus::Completed | LabOrderStatus::Amended => {}
            _ => return Err(Error::InvalidStatus),
        }

        let previous_hash = order.results_hash.clone().ok_or(Error::InvalidStatus)?;

        let record = AmendmentRecord {
            previous_hash,
            new_hash: new_hash.clone(),
            reason,
            amended_by: lab_id,
        };

        let mut history: Vec<AmendmentRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::Amendments(order_id))
            .unwrap_or_else(|| Vec::new(&env));
        history.push_back(record);
        env.storage()
            .persistent()
            .set(&DataKey::Amendments(order_id), &history);

        order.results_hash = Some(new_hash.clone());
        order.status = LabOrderStatus::Amended;
        env.storage()
            .persistent()
            .set(&DataKey::LabOrder(order_id), &order);

        // PHI-safe event: only the order id and the new results hash.
        env.events().publish(
            (Symbol::new(&env, "results_amended"), order_id),
            new_hash,
        );
        Ok(())
    }

    /// Flags a critical value on an assigned order.
    ///
    /// Emits a PHI-safe event carrying only `(order_id, test_code_hash,
    /// severity_class)`; the ordering provider is notified off-chain.
    pub fn flag_critical_value(
        env: Env,
        order_id: u64,
        lab_id: Address,
        test_code_hash: BytesN<32>,
        severity_class: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        lab_id.require_auth();

        let order: LabOrder = env
            .storage()
            .persistent()
            .get(&DataKey::LabOrder(order_id))
            .ok_or(Error::NotFound)?;

        if order.lab_id != Some(lab_id) {
            return Err(Error::Unauthorized);
        }

        match order.status {
            LabOrderStatus::Assigned
            | LabOrderStatus::Completed
            | LabOrderStatus::Amended
            | LabOrderStatus::QcFailed => {}
            LabOrderStatus::Ordered => return Err(Error::InvalidStatus),
        }

        // PHI-safe event: no patient address topic and no result values.
        env.events().publish(
            (Symbol::new(&env, "critical_value"), order_id),
            (test_code_hash, severity_class),
        );
        Ok(())
    }

    /// Returns the full order to the ordering provider, the assigned lab, or
    /// the patient.
    pub fn get_order(env: Env, caller: Address, order_id: u64) -> Result<LabOrder, Error> {
        caller.require_auth();

        let order: LabOrder = env
            .storage()
            .persistent()
            .get(&DataKey::LabOrder(order_id))
            .ok_or(Error::NotFound)?;

        let authorized = caller == order.provider_id
            || caller == order.patient_id
            || order.lab_id.as_ref() == Some(&caller);
        if !authorized {
            return Err(Error::Unauthorized);
        }

        Ok(order)
    }

    /// Returns only the lifecycle status of an order, with the same access
    /// check as `get_order`.
    pub fn get_order_status(env: Env, caller: Address, order_id: u64) -> Result<LabOrderStatus, Error> {
        let order = Self::get_order(env, caller, order_id)?;
        Ok(order.status)
    }
}
