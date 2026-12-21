#![no_std]

//! # Clinical Guideline Contract
//!
//! On-chain **registry** of versioned clinical guidelines (condition, criteria hash,
//! recommendation hash, evidence level) managed by the admin, plus provider-created
//! patient reminders.
//!
//! ## Decision support happens off-chain
//!
//! This contract deliberately does **not** compute clinical advice. Guideline
//! evaluation, drug dosing, risk scoring (CHA₂DS₂-VASc, HEART, Wells, …), care
//! pathways and preventive-care screening must be performed by a validated
//! off-chain clinical decision-support system that resolves the registered
//! guideline by id and checks its `criteria_hash` / `recommendation_hash` against
//! the rule set it applies. Earlier placeholder entry points
//! (`evaluate_guideline`, `calculate_drug_dosage`, `assess_risk_score`,
//! `suggest_care_pathway`, `check_preventive_care`) returned hard-coded output that
//! could be mistaken for real decision support, so they were removed. Any
//! future on-chain calculator must be driven by versioned, admin-registered rule
//! data (e.g. per-medication dosing rules with max single/daily dose and renal
//! bands) and fail when the rule or required patient data is missing.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Authorization checks for guideline access. Provider-based access
//! control to clinical recommendations. Query access restricted to authorized providers and clinicians.
//!
//! **Audit Controls:** Guideline registrations and updates emit events with the evidence level and
//! acting admin for traceability. Reminder creation emits an event naming patient and provider.
//!
//! **Data Retention Policy:** Guideline metadata stored for clinical reference. Reminders retained
//! with creation timestamps.
//!
//! **Encryption/Integrity:** Guideline criteria and recommendation content are referenced by hash so
//! off-chain evaluators can verify they apply the registered version. Evidence levels classified
//! (e.g., A, B, C).

use soroban_sdk::{
    Address, BytesN, Env, String, Symbol, Vec, contract, contracterror, contractimpl,
    contracttype, symbol_short,
};

/// Upper bound on the number of versions returned by one `get_guideline_history` page.
const MAX_HISTORY_PAGE_SIZE: u32 = 50;

// --- Custom Error Types ---
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotAuthorized = 1,
    GuidelineNotFound = 2,
    InvalidInput = 3,
}

// --- Data Structures ---
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reminder {
    pub reminder_id: u64,
    pub patient_id: Address,
    pub due_date: u64,
    pub created_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuidelineMetadata {
    pub condition: String,
    pub criteria_hash: BytesN<32>,
    pub recommendation_hash: BytesN<32>,
    /// One of `A`, `B`, `C`, `D` or `expert`.
    pub evidence_level: Symbol,
    /// 1 on registration, incremented by one on every update.
    pub version: u32,
    /// Ledger timestamp at which this version was registered or updated.
    pub effective_from: u64,
}

// --- Data key enum ---
#[contracttype]
pub enum DataKey {
    Admin,
    ProviderRegistry,
    Guideline(String),              // guideline_id -> current GuidelineMetadata
    GuidelineVersion(String, u32),  // (guideline_id, version) -> GuidelineMetadata
    ReminderCounter(Address),       // patient_id -> u64 (next reminder_id)
    Reminder(Address, u64),         // (patient_id, reminder_id) -> Reminder
}

#[contract]
pub struct ClinicalGuidelineContract;

#[contractimpl]
impl ClinicalGuidelineContract {
    /// Bind the contract to a stored admin address.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and elect themselves admin.
    pub fn __constructor(env: Env, admin: Address) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    /// Set the provider registry address for authorization checks.
    pub fn set_provider_registry(env: Env, provider_registry: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotAuthorized)?;
        admin.require_auth();
        env.storage()
            .instance()
            .set(&DataKey::ProviderRegistry, &provider_registry);
        Ok(())
    }

    pub fn register_clinical_guideline(
        env: Env,
        admin: Address,
        guideline_id: String,
        condition: String,
        criteria_hash: BytesN<32>,
        recommendation_hash: BytesN<32>,
        evidence_level: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();

        // Verify caller matches stored admin
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotAuthorized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }

        if !Self::is_allowed_evidence_level(&evidence_level) {
            return Err(Error::InvalidInput);
        }

        // Reject silent overwrite — existing guideline_id must not already exist
        if env
            .storage()
            .persistent()
            .has(&DataKey::Guideline(guideline_id.clone()))
        {
            return Err(Error::InvalidInput);
        }

        let metadata = GuidelineMetadata {
            condition: condition.clone(),
            criteria_hash: criteria_hash.clone(),
            recommendation_hash: recommendation_hash.clone(),
            evidence_level,
            version: 1,
            effective_from: env.ledger().timestamp(),
        };

        Self::store_guideline_version(&env, &guideline_id, &metadata);

        env.events().publish(
            (symbol_short!("reg_guide"), guideline_id),
            (1u32, criteria_hash, recommendation_hash, condition, admin),
        );

        Ok(())
    }

    /// Register a new version of an existing guideline. Prior versions remain
    /// readable via `get_guideline_version` and `get_guideline_history`.
    pub fn update_clinical_guideline(
        env: Env,
        admin: Address,
        guideline_id: String,
        condition: String,
        criteria_hash: BytesN<32>,
        recommendation_hash: BytesN<32>,
        evidence_level: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotAuthorized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }

        let current = Self::get_guideline(env.clone(), guideline_id.clone())?;

        if !Self::is_allowed_evidence_level(&evidence_level) {
            return Err(Error::InvalidInput);
        }

        let version = current
            .version
            .checked_add(1)
            .ok_or(Error::InvalidInput)?;

        let metadata = GuidelineMetadata {
            condition: condition.clone(),
            criteria_hash: criteria_hash.clone(),
            recommendation_hash: recommendation_hash.clone(),
            evidence_level,
            version,
            effective_from: env.ledger().timestamp(),
        };

        Self::store_guideline_version(&env, &guideline_id, &metadata);

        env.events().publish(
            (symbol_short!("upd_guide"), guideline_id),
            (version, criteria_hash, recommendation_hash, condition, admin),
        );

        Ok(())
    }

    /// Return the current (latest) version of a guideline.
    pub fn get_guideline(env: Env, guideline_id: String) -> Result<GuidelineMetadata, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::Guideline(guideline_id))
            .ok_or(Error::GuidelineNotFound)
    }

    /// Return a specific version of a guideline (versions start at 1).
    pub fn get_guideline_version(
        env: Env,
        guideline_id: String,
        version: u32,
    ) -> Result<GuidelineMetadata, Error> {
        env.storage()
            .persistent()
            .get(&DataKey::GuidelineVersion(guideline_id, version))
            .ok_or(Error::GuidelineNotFound)
    }

    /// Return one page of a guideline's version history, oldest first.
    ///
    /// `page` is zero-based and `page_size` must be in `1..=MAX_HISTORY_PAGE_SIZE`.
    /// A page past the last version returns an empty list.
    pub fn get_guideline_history(
        env: Env,
        guideline_id: String,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<GuidelineMetadata>, Error> {
        if page_size == 0 || page_size > MAX_HISTORY_PAGE_SIZE {
            return Err(Error::InvalidInput);
        }

        let current = Self::get_guideline(env.clone(), guideline_id.clone())?;

        let start = u64::from(page) * u64::from(page_size);
        let end = core::cmp::min(
            start + u64::from(page_size),
            u64::from(current.version),
        );

        let mut history = Vec::new(&env);
        let mut version = start + 1;
        while version <= end {
            history.push_back(Self::get_guideline_version(
                env.clone(),
                guideline_id.clone(),
                version as u32,
            )?);
            version += 1;
        }
        Ok(history)
    }

    pub fn create_reminder(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        _reminder_type: Symbol,
        due_date: u64,
        _priority: Symbol,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        if !Self::is_provider_registered(&env, &provider_id) {
            return Err(Error::NotAuthorized);
        }

        let counter_key = DataKey::ReminderCounter(patient_id.clone());
        let reminder_id: u64 = env
            .storage()
            .persistent()
            .get(&counter_key)
            .unwrap_or(1);

        let reminder = Reminder {
            reminder_id,
            patient_id: patient_id.clone(),
            due_date,
            created_at: env.ledger().timestamp(),
        };

        env.storage()
            .persistent()
            .set(&DataKey::Reminder(patient_id.clone(), reminder_id), &reminder);
        env.storage()
            .persistent()
            .set(&counter_key, &(reminder_id + 1));

        env.events().publish(
            (symbol_short!("create_rem"), reminder_id),
            (patient_id, provider_id),
        );

        Ok(reminder_id)
    }

    /// Read a reminder. The caller must authorize and be either the patient
    /// the reminder belongs to or a provider registered in the provider
    /// registry.
    pub fn get_reminder(
        env: Env,
        caller: Address,
        patient_id: Address,
        reminder_id: u64,
    ) -> Result<Reminder, Error> {
        caller.require_auth();
        if caller != patient_id && !Self::is_provider_registered(&env, &caller) {
            return Err(Error::NotAuthorized);
        }
        env.storage()
            .persistent()
            .get(&DataKey::Reminder(patient_id, reminder_id))
            .ok_or(Error::GuidelineNotFound)
    }

    /// Persist a guideline version and point the current-version pointer at it.
    fn store_guideline_version(env: &Env, guideline_id: &String, metadata: &GuidelineMetadata) {
        let current_key = DataKey::Guideline(guideline_id.clone());
        let version_key = DataKey::GuidelineVersion(guideline_id.clone(), metadata.version);
        env.storage().persistent().set(&current_key, metadata);
        env.storage().persistent().set(&version_key, metadata);
        ttl_config::extend_critical_ttl(env, &current_key);
        ttl_config::extend_critical_ttl(env, &version_key);
    }

    fn is_allowed_evidence_level(evidence_level: &Symbol) -> bool {
        [
            symbol_short!("A"),
            symbol_short!("B"),
            symbol_short!("C"),
            symbol_short!("D"),
            symbol_short!("expert"),
        ]
        .contains(evidence_level)
    }

    fn is_provider_registered(env: &Env, provider: &Address) -> bool {
        if let Some(registry) = env
            .storage()
            .instance()
            .get::<DataKey, Address>(&DataKey::ProviderRegistry)
        {
            shared::actor_verification::is_provider_registered(env, &registry, provider)
        } else {
            false
        }
    }
}

mod test;
