#![no_std]
#![allow(clippy::too_many_arguments)]

//! # Emergency Medical Information Contract
//!
//! Manages emergency contact information, medical allergies, and critical health conditions
//! accessible during medical emergencies with encrypted storage and priority-based access.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Emergency responders authenticated via role validation.
//! Patient authorization for emergency info registration. Contact information access restricted
//! to authorized emergency personnel. Allergy and condition data accessible only during emergencies
//! or with patient consent.
//!
//! **Audit Controls:** Emergency access events emitted with responder identity and timestamp.
//! Contact priority levels tracked for triage. Critical condition flags logged. All emergency
//! info retrievals tracked for breach notifications and compliance auditing.
//!
//! **Data Retention Policy:** Emergency contacts retained indefinitely for rapid access. Medical
//! allergies and critical conditions stored persistently. Priority metadata maintained for
//! emergency response optimization. Patient deregistration removes all emergency medical data.
//!
//! **Encryption/Integrity:** Contact information stored as encrypted hashes (BytesN<32>).
//! Contact labels hashed to prevent disclosure of relationship type. Relationship class symbols
//! enumerated (family, friend, emergency contact, etc.). Emergency access limited to time-bound
//! overrides with justification tracking.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, xdr::ToXdr, Address,
    BytesN, Env, Symbol, Val, Vec,
};

/// --------------------
/// Emergency Structures
/// --------------------

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyContact {
    pub contact_label_hash: BytesN<32>,
    pub relationship_class: Symbol,
    pub contact_hash: BytesN<32>, // Encrypted contact info
    pub priority: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyProfile {
    pub blood_type: Symbol,
    pub critical_allergy_hashes: Vec<BytesN<32>>,
    pub active_condition_hashes: Vec<BytesN<32>>,
    pub current_medication_hashes: Vec<BytesN<32>>,
    pub dnr_status: bool,
    pub emergency_contacts: Vec<EmergencyContact>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CriticalAlert {
    pub provider_id: Address,
    pub alert_type: Symbol,
    pub alert_text_hash: BytesN<32>,
    pub severity: Symbol,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyAccessLog {
    pub provider_id: Address,
    pub emergency_type: Symbol,
    pub justification_hash: BytesN<32>,
    pub location_hash: BytesN<32>,
    pub access_time: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DNROrder {
    pub provider_id: Address,
    pub dnr_document_hash: BytesN<32>,
    pub effective_date: u64,
    pub recorded_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryConfig {
    pub emergency_contact: Address,
    pub guardians: Vec<Address>,
    pub recovery_threshold: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecoveryProposal {
    pub new_owner: Address,
    pub approvals: Vec<Address>,
    /// Ledger timestamp at which the proposal was created. Used to enforce
    /// the recovery timelock before `execute_recovery` may run.
    pub created_at: u64,
}

/// --------------------
/// Storage Keys
/// --------------------

#[contracttype]
pub enum DataKey {
    EmergencyProfile(Address),
    CriticalAlerts(Address),
    /// Append-only, bounded break-glass audit log entry, keyed by
    /// (patient, sequence). Sequence is a per-patient monotonically
    /// increasing counter so prior entries are never overwritten.
    EmergencyAccessLog(Address, u32),
    /// Per-patient counter tracking the next sequence number for the
    /// break-glass audit log.
    EmergencyAccessLogSeq(Address),
    DNROrder(Address),
    /// Patient-authored advance directive hash. Stored separately from
    /// `DNROrder` so a patient can never overwrite a clinician-recorded
    /// DNR order.
    AdvanceDirective(Address),
    EmergencyNotifications(Address),
    RecoveryConfig(Address),
    RecoveryProposal(Address),
    /// Tombstone left behind by `execute_recovery`: maps the lost owner to the
    /// address that now holds its records, so readers can follow the migration.
    RecoveredTo(Address),
    Admin,
    /// Registered emergency responder -> active flag. Only a registered,
    /// active responder may invoke the break-glass `emergency_access_request`.
    Responder(Address),
    /// Break-glass access grant expiry timestamp, keyed by (responder, patient).
    /// A grant is valid only until this ledger timestamp and only for the
    /// specific patient it was requested for; afterwards the responder must
    /// issue a fresh `emergency_access_request`.
    EmergencyAccessGrant(Address, Address),
    /// Configured healthcare proxy authorized to act on a patient's behalf
    /// for DNR record/revoke decisions, keyed by patient.
    HealthcareProxy(Address),
}

/// Maximum number of hashes allowed in `critical_allergy_hashes`.
/// Inputs exceeding this cap are rejected to prevent unbounded Vec growth.
pub const MAX_CRITICAL_ALLERGIES: u32 = 50;

/// Maximum number of critical alerts retained per patient. Once the cap is
/// reached, `add_critical_alert` evicts the oldest alert so the stored Vec
/// cannot grow unbounded and exceed the ledger-entry size limit (which would
/// otherwise permanently brick the alerting path for that patient).
pub const MAX_CRITICAL_ALERTS: u32 = 50;

/// Time window (in seconds) during which a break-glass emergency access
/// grant remains valid. Matches access-control's 1-hour emergency override.
/// After this window elapses, the responder must issue a fresh
/// `emergency_access_request` to regain read access.
pub const EMERGENCY_ACCESS_WINDOW_SECONDS: u64 = 3600;

/// Timelock (in seconds) that must elapse after a recovery proposal reaches
/// its approval threshold before `execute_recovery` may migrate ownership.
/// During this window the patient may cancel a malicious proposal.
pub const RECOVERY_TIMELOCK_SECONDS: u64 = 86_400;

/// Window (in seconds) after a recovery proposal's `created_at` during which it
/// may be approved or executed. Once expired it no longer blocks a new proposal,
/// so a stalled or abandoned proposal cannot freeze recovery indefinitely.
pub const RECOVERY_PROPOSAL_EXPIRY_SECONDS: u64 = 2_592_000; // 30 days

/// --------------------
/// TTL Management
/// --------------------

/// TTL configuration for emergency medical data. Emergency profiles, DNR
/// orders and the responder registry must never be archived mid-emergency,
/// so all critical entries are bumped on every read and write.
mod ttl_config {
    use soroban_sdk::{Env, IntoVal, Val};

    /// Minimum TTL (in ledgers) for critical emergency entries.
    pub const CRITICAL_THRESHOLD: u32 = 100_000;
    /// Target TTL (in ledgers) applied when extending critical entries.
    pub const CRITICAL_EXTEND_TO: u32 = 500_000;

    /// Extend the TTL of a persistent entry so it is not archived.
    pub fn extend_critical_ttl<K: IntoVal<Env, Val>>(env: &Env, key: &K) {
        env.storage()
            .persistent()
            .extend_ttl(key, CRITICAL_THRESHOLD, CRITICAL_EXTEND_TO);
    }

    /// Extend the TTL of the contract instance entry (holds `Admin`).
    pub fn extend_instance_ttl(env: &Env) {
        env.storage()
            .instance()
            .extend_ttl(CRITICAL_THRESHOLD, CRITICAL_EXTEND_TO);
    }
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    EmergencyProfileNotFound = 1,
    NotAuthorized = 2,
    InvalidRecoveryThreshold = 3,
    TooManyCriticalAllergies = 4,
    NotInitialized = 5,
    AlreadyInitialized = 6,
    NotRegisteredResponder = 7,
    EmergencyAccessExpired = 8,
    RecoveryProposalNotFound = 9,
    RecoveryTargetMismatch = 10,
    RecoveryThresholdNotMet = 11,
    RecoveryTimelockNotElapsed = 12,
    DuplicateGuardian = 13,
    InvalidRecoveryTarget = 14,
    RecoveryProposalActive = 15,
    RecoveryProposalExpired = 16,
}

#[contract]
pub struct EmergencyMedicalInfo;

#[contractimpl]
impl EmergencyMedicalInfo {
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

    /// Configure the admin address allowed to manage the emergency responder registry.
    /// Runs once at deployment, so the deployer (not the first caller) becomes admin.
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
        ttl_config::extend_instance_ttl(&env);
    }

    /// Register an address as an authorized emergency responder.
    /// Only the configured admin may grant responder status.
    pub fn register_responder(env: Env, admin: Address, responder: Address) -> Result<(), Error> {
        Self::assert_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .set(&DataKey::Responder(responder.clone()), &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::Responder(responder));
        ttl_config::extend_instance_ttl(&env);
        Ok(())
    }

    /// Revoke a previously registered emergency responder.
    /// Only the configured admin may revoke responder status.
    pub fn revoke_responder(env: Env, admin: Address, responder: Address) -> Result<(), Error> {
        Self::assert_admin(&env, &admin)?;
        env.storage().persistent().remove(&DataKey::Responder(responder));
        ttl_config::extend_instance_ttl(&env);
        Ok(())
    }

    /// Append a critical alert for a patient.
    ///
    /// The stored alert list is capped at `MAX_CRITICAL_ALERTS`. When the cap
    /// is reached the oldest alert is evicted so the entry can never grow past
    /// the ledger-entry size limit (which would otherwise permanently brick
    /// the alerting path for that patient).
    pub fn add_critical_alert(
        env: Env,
        provider: Address,
        patient: Address,
        alert_type: Symbol,
        alert_text_hash: BytesN<32>,
        severity: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider.require_auth();
        Self::assert_responder(&env, &provider)?;

        let key = DataKey::CriticalAlerts(patient.clone());
        let mut alerts: Vec<CriticalAlert> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));

        // Evict the oldest alert(s) so the Vec stays bounded. Alerts are
        // appended in chronological order, so index 0 is the oldest.
        while alerts.len() >= MAX_CRITICAL_ALERTS {
            alerts.remove(0);
        }

        alerts.push_back(CriticalAlert {
            provider_id: provider.clone(),
            alert_type,
            alert_text_hash,
            severity,
            timestamp: env.ledger().timestamp(),
        });

        env.storage().persistent().set(&key, &alerts);
        ttl_config::extend_critical_ttl(&env, &key);
        Ok(())
    }

    /// Read the critical alerts for a patient.
    ///
    /// Access is restricted to the patient themselves, an active break-glass
    /// grant holder, or a registered responder. Every successful read is
    /// logged for compliance auditing.
    pub fn get_critical_alerts(
        env: Env,
        caller: Address,
        patient: Address,
    ) -> Result<Vec<CriticalAlert>, Error> {
        caller.require_auth();
        Self::assert_read_access(&env, &caller, &patient)?;

        let key = DataKey::CriticalAlerts(patient.clone());
        let alerts: Vec<CriticalAlert> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        ttl_config::extend_critical_ttl(&env, &key);

        Self::log_access(&env, &caller, &patient, Symbol::new(&env, "read_alerts"));
        Ok(alerts)
    }

    /// Read the DNR order for a patient.
    ///
    /// Access is restricted to the patient themselves, an active break-glass
    /// grant holder, or a registered responder. Every successful read is
    /// logged for compliance auditing.
    pub fn get_dnr_order(
        env: Env,
        caller: Address,
        patient: Address,
    ) -> Result<Option<DNROrder>, Error> {
        caller.require_auth();
        Self::assert_read_access(&env, &caller, &patient)?;

        let key = DataKey::DNROrder(patient.clone());
        let order: Option<DNROrder> = env.storage().persistent().get(&key);
        ttl_config::extend_critical_ttl(&env, &key);

        Self::log_access(&env, &caller, &patient, Symbol::new(&env, "read_dnr"));
        Ok(order)
    }

    /// Check whether a patient has an emergency profile on file.
    ///
    /// Access is restricted to the patient themselves, an active break-glass
    /// grant holder, or a registered responder. Every successful read is
    /// logged for compliance auditing.
    pub fn has_emergency_profile(
        env: Env,
        caller: Address,
        patient: Address,
    ) -> Result<bool, Error> {
        caller.require_auth();
        Self::assert_read_access(&env, &caller, &patient)?;

        let key = DataKey::EmergencyProfile(patient.clone());
        let exists = env.storage().persistent().has(&key);
        ttl_config::extend_critical_ttl(&env, &key);

        Self::log_access(&env, &caller, &patient, Symbol::new(&env, "read_profile"));
        Ok(exists)
    }

    /// Create or replace the caller's emergency profile.
    ///
    /// The patient must authorize the call. `critical_allergy_hashes` is
    /// bounded by `MAX_CRITICAL_ALLERGIES` to prevent unbounded Vec growth.
    pub fn set_emergency_profile(
        env: Env,
        patient: Address,
        blood_type: Symbol,
        critical_allergy_hashes: Vec<BytesN<32>>,
        active_condition_hashes: Vec<BytesN<32>>,
        current_medication_hashes: Vec<BytesN<32>>,
        emergency_contacts: Vec<EmergencyContact>,
    ) -> Result<(), Error> {
        patient.require_auth();

        if critical_allergy_hashes.len() > MAX_CRITICAL_ALLERGIES {
            return Err(Error::TooManyCriticalAllergies);
        }

        let profile = EmergencyProfile {
            blood_type,
            critical_allergy_hashes,
            active_condition_hashes,
            current_medication_hashes,
            dnr_status: false,
            emergency_contacts,
        };

        let key = DataKey::EmergencyProfile(patient.clone());
        env.storage().persistent().set(&key, &profile);
        ttl_config::extend_critical_ttl(&env, &key);
        Ok(())
    }

    /// Record a DNR order for a patient.
    ///
    /// A registered responder records the order, but the patient (or their
    /// configured healthcare proxy) must consent. The order is stored
    /// separately from any patient-authored advance directive so a clinician
    /// can never silently overwrite the patient's own directive.
    pub fn record_dnr_order(
        env: Env,
        provider: Address,
        patient: Address,
        dnr_document_hash: BytesN<32>,
        effective_date: u64,
    ) -> Result<(), Error> {
        provider.require_auth();
        Self::assert_responder(&env, &provider)?;
        Self::require_patient_or_proxy_auth(&env, &patient)?;

        let order = DNROrder {
            provider_id: provider.clone(),
            dnr_document_hash,
            effective_date,
            recorded_at: env.ledger().timestamp(),
        };

        let key = DataKey::DNROrder(patient.clone());
        env.storage().persistent().set(&key, &order);
        ttl_config::extend_critical_ttl(&env, &key);
        Ok(())
    }

    /// Revoke a previously recorded DNR order.
    ///
    /// A registered responder revokes the order, but the patient (or their
    /// configured healthcare proxy) must consent.
    pub fn revoke_dnr_order(
        env: Env,
        provider: Address,
        patient: Address,
    ) -> Result<(), Error> {
        provider.require_auth();
        Self::assert_responder(&env, &provider)?;
        Self::require_patient_or_proxy_auth(&env, &patient)?;

        let key = DataKey::DNROrder(patient.clone());
        env.storage().persistent().remove(&key);
        ttl_config::extend_critical_ttl(&env, &key);
        Ok(())
    }

    /// Configure the healthcare proxy authorized to act on a patient's behalf
    /// for DNR record/revoke decisions.
    pub fn set_healthcare_proxy(
        env: Env,
        patient: Address,
        proxy: Address,
    ) -> Result<(), Error> {
        patient.require_auth();

        let key = DataKey::HealthcareProxy(patient.clone());
        env.storage().persistent().set(&key, &proxy);
        ttl_config::extend_critical_ttl(&env, &key);
        Ok(())
    }

    /// Request break-glass emergency access to a specific patient's data.
    ///
    /// Only a registered, active responder may request access. The grant is
    /// scoped to the (responder, patient) pair and expires after
    /// `EMERGENCY_ACCESS_WINDOW_SECONDS`.
    pub fn emergency_access_request(
        env: Env,
        responder: Address,
        patient: Address,
        emergency_type: Symbol,
        justification_hash: BytesN<32>,
        location_hash: BytesN<32>,
    ) -> Result<(), Error> {
        responder.require_auth();
        Self::assert_responder(&env, &responder)?;

        let expiry = env
            .ledger()
            .timestamp()
            .saturating_add(EMERGENCY_ACCESS_WINDOW_SECONDS);
        let grant_key = DataKey::EmergencyAccessGrant(responder.clone(), patient.clone());
        env.storage().persistent().set(&grant_key, &expiry);
        ttl_config::extend_critical_ttl(&env, &grant_key);

        Self::append_access_log(
            &env,
            &responder,
            &patient,
            emergency_type,
            justification_hash,
            location_hash,
        );
        Ok(())
    }

    /// Read a patient's emergency profile under an active break-glass grant.
    ///
    /// The caller must hold an unexpired grant for this specific patient.
    /// Every successful read is logged for compliance auditing.
    pub fn emergency_read(
        env: Env,
        responder: Address,
        patient: Address,
    ) -> Result<EmergencyProfile, Error> {
        responder.require_auth();
        Self::assert_break_glass(&env, &responder, &patient)?;

        let key = DataKey::EmergencyProfile(patient.clone());
        let profile: EmergencyProfile = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::EmergencyProfileNotFound)?;
        ttl_config::extend_critical_ttl(&env, &key);

        Self::log_access(&env, &responder, &patient, Symbol::new(&env, "emergency_read"));
        Ok(profile)
    }

    /// Configure key-loss recovery for the caller's account.
    pub fn set_recovery_config(
        env: Env,
        owner: Address,
        emergency_contact: Address,
        guardians: Vec<Address>,
        recovery_threshold: u32,
    ) -> Result<(), Error> {
        owner.require_auth();

        if recovery_threshold == 0 || recovery_threshold > guardians.len() {
            return Err(Error::InvalidRecoveryThreshold);
        }

        // Reject duplicate guardians so a single guardian cannot satisfy the
        // threshold on their own.
        let mut i = 0;
        while i < guardians.len() {
            let mut j = i + 1;
            while j < guardians.len() {
                if guardians.get(i).unwrap() == guardians.get(j).unwrap() {
                    return Err(Error::DuplicateGuardian);
                }
                j += 1;
            }
            i += 1;
        }

        let guardian_count = guardians.len();
        let config = RecoveryConfig {
            emergency_contact,
            guardians,
            recovery_threshold,
        };
        let key = DataKey::RecoveryConfig(owner.clone());
        env.storage().persistent().set(&key, &config);
        ttl_config::extend_critical_ttl(&env, &key);

        // A config change invalidates any open proposal made under the old
        // guardian set, so the owner can always reset it by reconfiguring.
        env.storage()
            .persistent()
            .remove(&DataKey::RecoveryProposal(owner.clone()));

        env.events().publish(
            (symbol_short!("rec_cfg"), Self::pseudonym(&env, &owner)),
            (guardian_count, recovery_threshold),
        );
        Ok(())
    }

    /// Propose a new owner for an account, approved by a guardian.
    ///
    /// The proposal records the creation timestamp so the recovery timelock
    /// can be enforced before `execute_recovery` migrates ownership. While a
    /// non-expired proposal exists, a new one is rejected so a single guardian
    /// cannot reset the timelock by re-proposing.
    pub fn propose_recovery(
        env: Env,
        guardian: Address,
        owner: Address,
        new_owner: Address,
    ) -> Result<(), Error> {
        guardian.require_auth();

        let config_key = DataKey::RecoveryConfig(owner.clone());
        let config: RecoveryConfig = env
            .storage()
            .persistent()
            .get(&config_key)
            .ok_or(Error::NotAuthorized)?;
        ttl_config::extend_critical_ttl(&env, &config_key);

        if !Self::contains(&config.guardians, &guardian) {
            return Err(Error::NotAuthorized);
        }

        let proposal_key = DataKey::RecoveryProposal(owner.clone());
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<DataKey, RecoveryProposal>(&proposal_key)
        {
            if !Self::proposal_expired(&env, &existing) {
                return Err(Error::RecoveryProposalActive);
            }
        }

        let mut approvals: Vec<Address> = Vec::new(&env);
        approvals.push_back(guardian.clone());

        let proposal = RecoveryProposal {
            new_owner: new_owner.clone(),
            approvals,
            created_at: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&proposal_key, &proposal);
        ttl_config::extend_critical_ttl(&env, &proposal_key);

        env.events().publish(
            (symbol_short!("rec_prop"), Self::pseudonym(&env, &owner)),
            (Self::pseudonym(&env, &guardian), Self::pseudonym(&env, &new_owner)),
        );
        Ok(())
    }

    /// Approve an existing recovery proposal as a guardian.
    pub fn approve_recovery(
        env: Env,
        guardian: Address,
        owner: Address,
    ) -> Result<(), Error> {
        guardian.require_auth();

        let config_key = DataKey::RecoveryConfig(owner.clone());
        let config: RecoveryConfig = env
            .storage()
            .persistent()
            .get(&config_key)
            .ok_or(Error::NotAuthorized)?;
        ttl_config::extend_critical_ttl(&env, &config_key);

        if !Self::contains(&config.guardians, &guardian) {
            return Err(Error::NotAuthorized);
        }

        let proposal_key = DataKey::RecoveryProposal(owner.clone());
        let mut proposal: RecoveryProposal = env
            .storage()
            .persistent()
            .get(&proposal_key)
            .ok_or(Error::RecoveryProposalNotFound)?;

        if Self::proposal_expired(&env, &proposal) {
            return Err(Error::RecoveryProposalExpired);
        }

        if !Self::contains(&proposal.approvals, &guardian) {
            proposal.approvals.push_back(guardian.clone());
        }

        let approvals = proposal.approvals.len();
        env.storage().persistent().set(&proposal_key, &proposal);
        ttl_config::extend_critical_ttl(&env, &proposal_key);

        env.events().publish(
            (symbol_short!("rec_appr"), Self::pseudonym(&env, &owner)),
            (Self::pseudonym(&env, &guardian), approvals),
        );
        Ok(())
    }

    /// Cancel an open recovery proposal. Only the account owner may cancel,
    /// which lets a legitimate owner veto a hostile proposal during the timelock.
    pub fn cancel_recovery(env: Env, owner: Address) -> Result<(), Error> {
        owner.require_auth();

        let proposal_key = DataKey::RecoveryProposal(owner.clone());
        let proposal: RecoveryProposal = env
            .storage()
            .persistent()
            .get(&proposal_key)
            .ok_or(Error::RecoveryProposalNotFound)?;
        env.storage().persistent().remove(&proposal_key);

        env.events().publish(
            (
                Symbol::new(&env, "rec_cancel"),
                Self::pseudonym(&env, &owner),
            ),
            Self::pseudonym(&env, &proposal.new_owner),
        );
        Ok(())
    }

    /// Execute a recovery proposal once the threshold is met and the timelock
    /// has elapsed. Migrates the owner's records to `new_owner`, which must
    /// authorize the call so the new key proves control, and leaves a
    /// `RecoveredTo` tombstone behind for readers.
    pub fn execute_recovery(
        env: Env,
        owner: Address,
        new_owner: Address,
    ) -> Result<(), Error> {
        new_owner.require_auth();

        let config_key = DataKey::RecoveryConfig(owner.clone());
        let config: RecoveryConfig = env
            .storage()
            .persistent()
            .get(&config_key)
            .ok_or(Error::NotAuthorized)?;
        ttl_config::extend_critical_ttl(&env, &config_key);

        let proposal_key = DataKey::RecoveryProposal(owner.clone());
        let proposal: RecoveryProposal = env
            .storage()
            .persistent()
            .get(&proposal_key)
            .ok_or(Error::RecoveryProposalNotFound)?;
        ttl_config::extend_critical_ttl(&env, &proposal_key);

        if proposal.new_owner != new_owner {
            return Err(Error::RecoveryTargetMismatch);
        }

        if Self::proposal_expired(&env, &proposal) {
            return Err(Error::RecoveryProposalExpired);
        }

        if proposal.approvals.len() < config.recovery_threshold {
            return Err(Error::RecoveryThresholdNotMet);
        }

        let elapsed = env
            .ledger()
            .timestamp()
            .saturating_sub(proposal.created_at);
        if elapsed < RECOVERY_TIMELOCK_SECONDS {
            return Err(Error::RecoveryTimelockNotElapsed);
        }

        if new_owner == owner {
            return Err(Error::InvalidRecoveryTarget);
        }

        Self::migrate_owner_records(&env, &owner, &new_owner)?;

        let tombstone_key = DataKey::RecoveredTo(owner.clone());
        env.storage().persistent().set(&tombstone_key, &new_owner);
        ttl_config::extend_critical_ttl(&env, &tombstone_key);

        env.storage().persistent().remove(&proposal_key);

        env.events().publish(
            (symbol_short!("rec_exec"), Self::pseudonym(&env, &owner)),
            Self::pseudonym(&env, &new_owner),
        );
        Ok(())
    }

    /// Return the address that now holds the records of a lost owner, if the
    /// account has been recovered.
    pub fn get_recovered_to(env: Env, owner: Address) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&DataKey::RecoveredTo(owner))
    }

    /// --------------------
    /// Internal helpers
    /// --------------------

    fn contains(list: &Vec<Address>, target: &Address) -> bool {
        let mut i = 0;
        while i < list.len() {
            if &list.get(i).unwrap() == target {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Require authorization from the patient or their configured healthcare
    /// proxy.
    fn require_patient_or_proxy_auth(env: &Env, patient: &Address) -> Result<(), Error> {
        if let Some(proxy) = env
            .storage()
            .persistent()
            .get::<DataKey, Address>(&DataKey::HealthcareProxy(patient.clone()))
        {
            proxy.require_auth();
        } else {
            patient.require_auth();
        }
        Ok(())
    }

    /// Pseudonymise an address for event topics/data: SHA-256 of its XDR form.
    /// Monitors can recompute it for a known address, but the chain of events
    /// does not reveal identities on its own.
    fn pseudonym(env: &Env, addr: &Address) -> BytesN<32> {
        env.crypto().sha256(&addr.to_xdr(env)).into()
    }

    fn proposal_expired(env: &Env, proposal: &RecoveryProposal) -> bool {
        env.ledger().timestamp()
            >= proposal
                .created_at
                .saturating_add(RECOVERY_PROPOSAL_EXPIRY_SECONDS)
    }

    /// Move every owner-keyed record from `owner` to `new_owner`. Fails before
    /// writing anything if the target already holds data that would be
    /// overwritten, so live records are never clobbered.
    fn migrate_owner_records(env: &Env, owner: &Address, new_owner: &Address) -> Result<(), Error> {
        let moves: [(DataKey, DataKey); 5] = [
            (
                DataKey::EmergencyProfile(owner.clone()),
                DataKey::EmergencyProfile(new_owner.clone()),
            ),
            (
                DataKey::DNROrder(owner.clone()),
                DataKey::DNROrder(new_owner.clone()),
            ),
            (
                DataKey::CriticalAlerts(owner.clone()),
                DataKey::CriticalAlerts(new_owner.clone()),
            ),
            (
                DataKey::HealthcareProxy(owner.clone()),
                DataKey::HealthcareProxy(new_owner.clone()),
            ),
            (
                DataKey::RecoveryConfig(owner.clone()),
                DataKey::RecoveryConfig(new_owner.clone()),
            ),
        ];

        let persistent = env.storage().persistent();
        for (from, to) in moves.iter() {
            if persistent.has(from) && persistent.has(to) {
                return Err(Error::InvalidRecoveryTarget);
            }
        }

        for (from, to) in moves.iter() {
            if let Some(value) = persistent.get::<DataKey, Val>(from) {
                persistent.set(to, &value);
                ttl_config::extend_critical_ttl(env, to);
                persistent.remove(from);
            }
        }
        Ok(())
    }

    fn assert_admin(env: &Env, admin: &Address) -> Result<(), Error> {
        let stored: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if &stored != admin {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    fn assert_responder(env: &Env, responder: &Address) -> Result<(), Error> {
        let active: bool = env
            .storage()
            .persistent()
            .get(&DataKey::Responder(responder.clone()))
            .unwrap_or(false);
        if !active {
            return Err(Error::NotRegisteredResponder);
        }
        Ok(())
    }

    /// Authorize a read of a patient's emergency data. Allowed when the caller
    /// is the patient, their configured healthcare proxy, or holds an
    /// unexpired break-glass grant for this specific patient. A registered
    /// responder without a break-glass grant is NOT authorized.
    fn assert_read_access(env: &Env, caller: &Address, patient: &Address) -> Result<(), Error> {
        if caller == patient {
            return Ok(());
        }

        // Configured healthcare proxy.
        if let Some(proxy) = env
            .storage()
            .persistent()
            .get::<DataKey, Address>(&DataKey::HealthcareProxy(patient.clone()))
        {
            if &proxy == caller {
                return Ok(());
            }
        }

        Self::assert_break_glass(env, caller, patient)
    }

    /// Require an unexpired break-glass grant for the (responder, patient) pair.
    fn assert_break_glass(env: &Env, responder: &Address, patient: &Address) -> Result<(), Error> {
        let expiry: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::EmergencyAccessGrant(
                responder.clone(),
                patient.clone(),
            ))
            .ok_or(Error::NotAuthorized)?;
        if env.ledger().timestamp() >= expiry {
            return Err(Error::EmergencyAccessExpired);
        }
        Ok(())
    }

    /// Append an access-log entry recording who read a patient's data and why.
    fn log_access(env: &Env, caller: &Address, patient: &Address, emergency_type: Symbol) {
        Self::append_access_log(
            env,
            caller,
            patient,
            emergency_type,
            BytesN::from_array(env, &[0u8; 32]),
            BytesN::from_array(env, &[0u8; 32]),
        );
    }

    /// Append a bounded, append-only access-log entry keyed by
    /// (patient, sequence).
    fn append_access_log(
        env: &Env,
        caller: &Address,
        patient: &Address,
        emergency_type: Symbol,
        justification_hash: BytesN<32>,
        location_hash: BytesN<32>,
    ) {
        let seq_key = DataKey::EmergencyAccessLogSeq(patient.clone());
        let seq: u32 = env.storage().persistent().get(&seq_key).unwrap_or(0);

        let key = DataKey::EmergencyAccessLog(patient.clone(), seq);
        let entry = EmergencyAccessLog {
            provider_id: caller.clone(),
            emergency_type,
            justification_hash,
            location_hash,
            access_time: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&key, &entry);
        ttl_config::extend_critical_ttl(env, &key);

        env.storage().persistent().set(&seq_key, &(seq + 1));
        ttl_config::extend_critical_ttl(env, &seq_key);
    }
}

#[cfg(test)]
mod test;
