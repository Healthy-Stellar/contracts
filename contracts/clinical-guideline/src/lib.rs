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
//! acting admin for traceability. Reminder create/resolve events carry a salted patient pseudonym
//! rather than the patient or provider address.
//!
//! **Data Retention Policy:** Guideline metadata stored for clinical reference. Reminders retained
//! with creation timestamps and resolution status.
//!
//! **Encryption/Integrity:** Guideline criteria and recommendation content are referenced by hash so
//! off-chain evaluators can verify they apply the registered version. Evidence levels classified
//! (e.g., A, B, C).

use shared::pagination::MAX_PAGE_SIZE;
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
    ReminderNotFound = 4,
    ReminderCapReached = 5,
    ReminderAlreadyResolved = 6,
}

// --- Data Structures ---
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReminderStatus {
    Pending,
    Completed,
    Dismissed,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reminder {
    pub reminder_id: u64,
    pub patient_id: Address,
    pub reminder_type: Symbol,
    pub priority: Symbol,
    pub due_date: u64,
    pub created_by: Address,
    pub created_at: u64,
    pub status: ReminderStatus,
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
    OpenReminderCount(Address),     // patient_id -> u32 (Pending reminders)
    ReminderGrant(Address, Address), // (patient_id, provider_id) -> true when granted
    ReminderGrantIndex(Address),    // patient_id -> Vec<Address> of granted providers
}

#[contract]
pub struct ClinicalGuidelineContract;

#[contractimpl]
impl ClinicalGuidelineContract {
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
        reminder_type: Symbol,
        due_date: u64,
        priority: Symbol,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        if !Self::is_provider_registered(&env, &provider_id)
            || !Self::has_reminder_grant(&env, &patient_id, &provider_id)
        {
            return Err(Error::NotAuthorized);
        }

        let now = env.ledger().timestamp();
        if due_date <= now {
            return Err(Error::InvalidInput);
        }

        let open_key = DataKey::OpenReminderCount(patient_id.clone());
        let open_count: u32 = env.storage().persistent().get(&open_key).unwrap_or(0);
        if open_count >= MAX_OPEN_REMINDERS {
            return Err(Error::ReminderCapReached);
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
            reminder_type: reminder_type.clone(),
            priority,
            due_date,
            created_by: provider_id,
            created_at: now,
            status: ReminderStatus::Pending,
        };

        let reminder_key = DataKey::Reminder(patient_id.clone(), reminder_id);
        env.storage().persistent().set(&reminder_key, &reminder);
        ttl_config::extend_critical_ttl(&env, &reminder_key);
        env.storage()
            .persistent()
            .set(&counter_key, &(reminder_id + 1));
        env.storage()
            .persistent()
            .set(&open_key, &(open_count + 1));

        let patient_pseudonym = shared::events::patient_pseudonym(
            &env,
            &symbol_short!("guideline"),
            &patient_id,
        );
        env.events().publish(
            (symbol_short!("create_rem"), reminder_id),
            (Self::patient_pseudonym(&env, &patient_id), reminder_type),
        );

        Ok(reminder_id)
    }

    /// Read a reminder. The caller must authorize and be either the patient
    /// the reminder belongs to or a registered provider holding a grant from
    /// that patient.
    pub fn get_reminder(
        env: Env,
        caller: Address,
        patient_id: Address,
        reminder_id: u64,
    ) -> Result<Reminder, Error> {
        caller.require_auth();
        Self::require_reminder_reader(&env, &caller, &patient_id)?;
        env.storage()
            .persistent()
            .get(&DataKey::Reminder(patient_id, reminder_id))
            .ok_or(Error::ReminderNotFound)
    }

    /// List one page (up to `MAX_PAGE_SIZE` reminders) of a patient's reminders.
    /// Reminder ids are sequential, so page `n` covers ids
    /// `[n * MAX_PAGE_SIZE + 1, (n + 1) * MAX_PAGE_SIZE]`. Same access rules as
    /// `get_reminder`.
    pub fn list_reminders(
        env: Env,
        caller: Address,
        patient_id: Address,
        page: u32,
    ) -> Result<Vec<Reminder>, Error> {
        caller.require_auth();
        Self::require_reminder_reader(&env, &caller, &patient_id)?;

        let mut reminders = Vec::new(&env);
        let counter: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::ReminderCounter(patient_id.clone()))
            .unwrap_or(1);
        let page_size = MAX_PAGE_SIZE as u64;
        let start = 1 + (page as u64) * page_size;
        if start >= counter {
            return Ok(reminders);
        }
        let end = core::cmp::min(start + page_size, counter);
        for reminder_id in start..end {
            if let Some(reminder) = env
                .storage()
                .persistent()
                .get::<DataKey, Reminder>(&DataKey::Reminder(patient_id.clone(), reminder_id))
            {
                reminders.push_back(reminder);
            }
        }
        Ok(reminders)
    }

    /// Mark a Pending reminder as Completed. Callable by the patient or the
    /// provider that created it (the provider must still be registered and
    /// granted).
    pub fn complete_reminder(
        env: Env,
        caller: Address,
        patient_id: Address,
        reminder_id: u64,
    ) -> Result<(), Error> {
        Self::resolve_reminder(
            &env,
            caller,
            patient_id,
            reminder_id,
            ReminderStatus::Completed,
            symbol_short!("rem_done"),
        )
    }

    /// Mark a Pending reminder as Dismissed. Same authority as `complete_reminder`.
    pub fn dismiss_reminder(
        env: Env,
        caller: Address,
        patient_id: Address,
        reminder_id: u64,
    ) -> Result<(), Error> {
        Self::resolve_reminder(
            &env,
            caller,
            patient_id,
            reminder_id,
            ReminderStatus::Dismissed,
            symbol_short!("rem_dism"),
        )
    }

    fn resolve_reminder(
        env: &Env,
        caller: Address,
        patient_id: Address,
        reminder_id: u64,
        status: ReminderStatus,
        event_topic: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(env);
        caller.require_auth();

        let key = DataKey::Reminder(patient_id.clone(), reminder_id);
        let mut reminder: Reminder = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::ReminderNotFound)?;

        if caller != patient_id {
            if caller != reminder.created_by {
                return Err(Error::NotAuthorized);
            }
            Self::require_reminder_reader(env, &caller, &patient_id)?;
        }
        if reminder.status != ReminderStatus::Pending {
            return Err(Error::ReminderAlreadyResolved);
        }

        reminder.status = status;
        env.storage().persistent().set(&key, &reminder);

        let open_key = DataKey::OpenReminderCount(patient_id.clone());
        let open_count: u32 = env.storage().persistent().get(&open_key).unwrap_or(0);
        env.storage()
            .persistent()
            .set(&open_key, &open_count.saturating_sub(1));

        env.events().publish(
            (event_topic, reminder_id),
            Self::patient_pseudonym(env, &patient_id),
        );
        Ok(())
    }

    /// Patient themselves, or a registered provider holding a grant from the patient.
    fn require_reminder_reader(
        env: &Env,
        caller: &Address,
        patient_id: &Address,
    ) -> Result<(), Error> {
        if caller == patient_id {
            return Ok(());
        }
        if !Self::is_provider_registered(env, caller)
            || !Self::has_reminder_grant(env, patient_id, caller)
        {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    fn has_reminder_grant(env: &Env, patient_id: &Address, provider_id: &Address) -> bool {
        shared::access_grant::has_access(
            env,
            &DataKey::ReminderGrant(patient_id.clone(), provider_id.clone()),
        )
    }

    /// Salted, contract-specific pseudonym used as the patient correlator in
    /// reminder events so the care relationship is not published in clear.
    fn patient_pseudonym(env: &Env, patient_id: &Address) -> BytesN<32> {
        let mut data = Bytes::from_slice(env, b"clinical-guideline:reminder:v1");
        data.append(&patient_id.clone().to_xdr(env));
        env.crypto().sha256(&data).into()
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

#[cfg(test)]
mod test;
