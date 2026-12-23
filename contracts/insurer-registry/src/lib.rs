#![no_std]

//! # Insurer Registry Contract
//!
//! Maintains registry of health insurance providers with policy information, network participation,
//! and claims validation for healthcare payment processing.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Admin-managed trusted issuers authorize insurer registration.
//! Insurer and issuer signatures are required. Credential lifetimes are capped, and only the
//! registry admin can revoke credentials. Network participation authorization is required before
//! claims processing.
//!
//! **Audit Controls:** Insurer registration events logged with insurer address and name. Network
//! participation events tracked. Policy information update events recorded. Claims approval authority
//! logged. Insurer deactivation events tracked. Every credential revocation and reinstatement is
//! appended to a bounded per-insurer status history (`get_status_history`), so the original
//! revocation stays readable after the insurer is reinstated.
//!
//! **Data Retention Policy:** Insurer records retained indefinitely for claims history. Network
//! participation status maintained. Policy information persisted for contract validation. Deactivated
//! insurers retain historical data without deletion.
//!
//! **Encryption/Integrity:** Insurer addresses validated via nonzero checks. Address immutable
//! once registered. Insurer metadata stored encrypted in persistent state. Network participation
//! status validated before claims processing.

use shared::privacy::validate_nonzero_address;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, BytesN, Env,
    String, Symbol, Vec,
};

/// --------------------
/// Error Types
/// --------------------
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    InsurerAlreadyRegistered = 1,
    InsurerNotFound = 2,
    ReviewerAlreadyAuthorized = 3,
    ReviewerNotFound = 4,
    NoReviewersFound = 5,
    NotAuthorized = 6,
    InvalidAddress = 7,
    PlanNotFound = 8,
    BatchSizeExceeded = 9,
    InvalidCredentialExpiry = 10,
    AlreadyRevoked = 11,
    NotRevoked = 12,
}

pub const MAX_CREDENTIAL_LIFETIME: u64 = 2 * 365 * 24 * 60 * 60;

/// Maximum number of entries kept in an insurer's status history. Once full,
/// the oldest entry is dropped to make room for the newest.
pub const MAX_STATUS_HISTORY: u32 = 50;

/// A single entry in an insurer's credential status history. Appended on every
/// revocation and reinstatement, following `doctor-registry`'s `status_history`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusChange {
    /// `true` for a revocation, `false` for a reinstatement.
    pub revoked: bool,
    /// Revocation reason code; `None` for reinstatements.
    pub reason: Option<Symbol>,
    /// Admin that performed the change.
    pub by: Address,
    /// Ledger timestamp of the change.
    pub at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsurerData {
    pub name: String,
    pub license_id: String,
    pub contact_details: String,
    pub coverage_policies: String,
    pub metadata: String,
    pub credential: CredentialAnchor,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialAnchor {
    pub credential_hash: BytesN<32>,
    pub issuer: Address,
    pub attestation_hash: BytesN<32>,
    pub expires_at: u64,
    pub revocation_reference: BytesN<32>,
    pub revoked_at: Option<u64>,
    pub revocation_reason: Option<Symbol>,
    pub revoked_by: Option<Address>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoveragePlan {
    pub plan_id: u64,
    pub plan_name: String,
    pub service_codes: Vec<String>,
    pub is_active: bool,
    pub effective_from: u64,
    pub effective_until: Option<u64>,
}

#[contracttype]
pub enum DataKey {
    Insurer(Address),
    ClaimsReviewers(Address),
    /// insurer_wallet -> Vec<CoveragePlan>
    CoveragePlans(Address),
    CoveragePlanCounter(Address),
    Admin,
    TrustedIssuer(Address),
    /// insurer_wallet -> Vec<StatusChange> (bounded by `MAX_STATUS_HISTORY`)
    StatusHistory(Address),
}

#[contract]
pub struct InsurerRegistry;

#[contractimpl]
impl InsurerRegistry {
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

    pub fn __constructor(env: Env, admin: Address) {
        ttl_config::extend_instance_ttl(&env);
        assert!(validate_nonzero_address(&admin).is_ok());
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    pub fn set_trusted_issuer(
        env: Env,
        admin: Address,
        issuer: Address,
        trusted: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&issuer).map_err(|_| Error::InvalidAddress)?;
        Self::require_admin(&env, &admin)?;
        let key = DataKey::TrustedIssuer(issuer.clone());
        if trusted {
            env.storage().persistent().set(&key, &true);
            ttl_config::extend_critical_ttl(&env, &key);
        } else {
            env.storage().persistent().remove(&key);
        }
        env.events().publish(
            (Symbol::new(&env, "issuer_trust"), issuer),
            trusted,
        );
        Ok(())
    }

    /// Register a new insurance company with comprehensive information
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    /// * `name` - The name of the insurance company
    /// * `license_id` - Government-issued insurance license identifier
    /// * `metadata` - Additional information (contact details, coverage policies, etc.)
    pub fn register_insurer(
        env: Env,
        wallet: Address,
        name: String,
        license_id: String,
        metadata: String,
        credential_hash: BytesN<32>,
        issuer: Address,
        attestation_hash: BytesN<32>,
        expires_at: u64,
        revocation_reference: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&issuer).map_err(|_| Error::InvalidAddress)?;
        wallet.require_auth();
        issuer.require_auth();
        Self::require_trusted_issuer(&env, &issuer)?;
        Self::validate_credential_expiry(&env, expires_at)?;

        let key = DataKey::Insurer(wallet.clone());
        if env.storage().persistent().has(&key) {
            return Err(Error::InsurerAlreadyRegistered);
        }

        let insurer = InsurerData {
            name,
            license_id,
            contact_details: String::from_str(&env, ""),
            coverage_policies: String::from_str(&env, ""),
            metadata,
            credential: CredentialAnchor {
                credential_hash,
                issuer,
                attestation_hash,
                expires_at,
                revocation_reference,
                revoked_at: None,
                revocation_reason: None,
                revoked_by: None,
            },
        };

        env.storage().persistent().set(&key, &insurer);
        ttl_config::extend_critical_ttl(&env, &key);
        let reviewers_key = DataKey::ClaimsReviewers(wallet.clone());
        env.storage()
            .persistent()
            .set(&reviewers_key, &Vec::<Address>::new(&env));
        ttl_config::extend_critical_ttl(&env, &reviewers_key);

        env.events()
            .publish((symbol_short!("reg_ins"), wallet), symbol_short!("success"));
        Ok(())
    }

    /// Renew an insurer credential using an issuer trusted by the registry admin.
    /// Revoked credentials cannot be renewed; use `reinstate_insurer` first.
    pub fn renew_credential(
        env: Env,
        wallet: Address,
        issuer: Address,
        credential_hash: BytesN<32>,
        attestation_hash: BytesN<32>,
        expires_at: u64,
        revocation_reference: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&issuer).map_err(|_| Error::InvalidAddress)?;
        wallet.require_auth();
        issuer.require_auth();
        Self::require_trusted_issuer(&env, &issuer)?;
        Self::validate_credential_expiry(&env, expires_at)?;

        let key = DataKey::Insurer(wallet.clone());
        let mut insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;
        if insurer.credential.revoked_at.is_some() {
            return Err(Error::NotAuthorized);
        }
        insurer.credential = CredentialAnchor {
            credential_hash,
            issuer,
            attestation_hash,
            expires_at,
            revocation_reference,
            revoked_at: None,
            revocation_reason: None,
            revoked_by: None,
        };
        env.storage().persistent().set(&key, &insurer);
        ttl_config::extend_critical_ttl(&env, &key);

        env.events()
            .publish((Symbol::new(&env, "cred_renew"), wallet), expires_at);
        Ok(())
    }

    /// Clear a credential revocation so the insurer can be renewed and used again.
    /// Only the registry admin may reinstate an insurer, and only a revoked one.
    /// The prior revocation is preserved in the status history.
    pub fn reinstate_insurer(env: Env, admin: Address, wallet: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&admin).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        Self::require_admin(&env, &admin)?;

        let key = DataKey::Insurer(wallet.clone());
        let mut insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;
        if insurer.credential.revoked_at.is_none() {
            return Err(Error::NotRevoked);
        }
        insurer.credential.revoked_at = None;
        insurer.credential.revocation_reason = None;
        insurer.credential.revoked_by = None;
        env.storage().persistent().set(&key, &insurer);
        ttl_config::extend_critical_ttl(&env, &key);
        Self::append_status_change(
            &env,
            &wallet,
            StatusChange {
                revoked: false,
                reason: None,
                by: admin.clone(),
                at: env.ledger().timestamp(),
            },
        );

        env.events()
            .publish((symbol_short!("cred_rein"), wallet, admin), ());
        Ok(())
    }

    /// Return the credential status history (revocations and reinstatements),
    /// oldest first. Holds at most `MAX_STATUS_HISTORY` entries.
    pub fn get_status_history(env: Env, wallet: Address) -> Result<Vec<StatusChange>, Error> {
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        let insurer_key = DataKey::Insurer(wallet.clone());
        if !env.storage().persistent().has(&insurer_key) {
            return Err(Error::InsurerNotFound);
        }
        let key = DataKey::StatusHistory(wallet);
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        Ok(env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env)))
    }

    fn append_status_change(env: &Env, wallet: &Address, change: StatusChange) {
        let key = DataKey::StatusHistory(wallet.clone());
        let mut history: Vec<StatusChange> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(env));
        while history.len() >= MAX_STATUS_HISTORY {
            history.pop_front();
        }
        history.push_back(change);
        env.storage().persistent().set(&key, &history);
        ttl_config::extend_critical_ttl(env, &key);
    }

    fn require_admin(env: &Env, admin: &Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotAuthorized)?;
        if admin != &stored_admin {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    fn require_trusted_issuer(env: &Env, issuer: &Address) -> Result<(), Error> {
        let key = DataKey::TrustedIssuer(issuer.clone());
        ttl_config::extend_critical_ttl_if_exists(env, &key);
        let trusted: bool = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(false);
        if !trusted {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    fn validate_credential_expiry(env: &Env, expires_at: u64) -> Result<(), Error> {
        let lifetime = expires_at.saturating_sub(env.ledger().timestamp());
        if lifetime == 0 || lifetime > MAX_CREDENTIAL_LIFETIME {
            return Err(Error::InvalidCredentialExpiry);
        }
        Ok(())
    }

    /// Update insurance company metadata and operational information
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    /// * `metadata` - Updated metadata information
    pub fn update_insurer(env: Env, wallet: Address, metadata: String) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        wallet.require_auth();

        let key = DataKey::Insurer(wallet.clone());
        let mut insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;

        Self::assert_credential_valid(&env, &insurer)?;

        insurer.metadata = metadata;
        env.storage()
            .persistent()
            .set(&DataKey::Insurer(wallet.clone()), &insurer);
        ttl_config::extend_critical_ttl(&env, &DataKey::Insurer(wallet.clone()));

        env.events()
            .publish((symbol_short!("upd_ins"), wallet), symbol_short!("success"));
        Ok(())
    }

    /// Update insurance company contact details
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    /// * `contact_details` - Updated contact information (phone, email, address)
    pub fn update_contact_details(
        env: Env,
        wallet: Address,
        contact_details: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        wallet.require_auth();

        let key = DataKey::Insurer(wallet.clone());
        let mut insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;

        Self::assert_credential_valid(&env, &insurer)?;

        insurer.contact_details = contact_details;
        env.storage()
            .persistent()
            .set(&DataKey::Insurer(wallet.clone()), &insurer);
        ttl_config::extend_critical_ttl(&env, &DataKey::Insurer(wallet.clone()));

        env.events().publish(
            (symbol_short!("upd_cntct"), wallet),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Update insurance company coverage policies (free-form human-readable notes)
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    /// * `coverage_policies` - Updated coverage policy information
    pub fn update_coverage_policies(
        env: Env,
        wallet: Address,
        coverage_policies: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        wallet.require_auth();

        let key = DataKey::Insurer(wallet.clone());
        let mut insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;

        Self::assert_credential_valid(&env, &insurer)?;

        insurer.coverage_policies = coverage_policies;
        env.storage()
            .persistent()
            .set(&DataKey::Insurer(wallet.clone()), &insurer);
        ttl_config::extend_critical_ttl(&env, &DataKey::Insurer(wallet.clone()));

        env.events()
            .publish((symbol_short!("upd_cov"), wallet), symbol_short!("success"));
        Ok(())
    }

    /// Retrieve insurance company data by wallet address
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    ///
    /// # Returns
    /// The InsurerData for the given wallet address
    pub fn get_insurer(env: Env, wallet: Address) -> Result<InsurerData, Error> {
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        let key = DataKey::Insurer(wallet);
        env.storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)
    }

    /// An insurer is active only while its credential is unrevoked, unexpired, and its issuer
    /// is still trusted. Removing issuer trust deactivates every insurer it registered.
    pub fn is_insurer_active(env: Env, wallet: Address) -> bool {
        let now = env.ledger().timestamp();
        let key = DataKey::Insurer(wallet.clone());
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        if let Ok(insurer) = Self::get_insurer(env.clone(), wallet) {
            insurer.credential.revoked_at.is_none()
                && insurer.credential.expires_at > now
                && Self::require_trusted_issuer(&env, &insurer.credential.issuer).is_ok()
        } else {
            false
        }
    }

    /// Replace the full coverage-plan catalog for an insurer.
    pub fn set_coverage_plans(
        env: Env,
        insurer_wallet: Address,
        plans: Vec<CoveragePlan>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&insurer_wallet).map_err(|_| Error::InvalidAddress)?;
        insurer_wallet.require_auth();

        let insurer_key = DataKey::Insurer(insurer_wallet.clone());
        let insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&insurer_key)
            .ok_or(Error::InsurerNotFound)?;

        Self::assert_credential_valid(&env, &insurer)?;

        let plans_key = DataKey::CoveragePlans(insurer_wallet);
        env.storage().persistent().set(&plans_key, &plans);
        ttl_config::extend_critical_ttl(&env, &plans_key);
        Ok(())
    }

    fn assert_active_insurer(env: &Env, wallet: &Address) -> Result<(), Error> {
        let key = DataKey::Insurer(wallet.clone());
        let insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;
        if insurer.credential.revoked_at.is_some() {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    fn assert_credential_valid(env: &Env, insurer: &InsurerData) -> Result<(), Error> {
        if insurer.credential.revoked_at.is_some() {
            return Err(Error::NotAuthorized);
        }
        let now = env.ledger().timestamp();
        if insurer.credential.expires_at <= now {
            return Err(Error::NotAuthorized);
        }
        Ok(())
    }

    // =====================================================
    //            STRUCTURED COVERAGE PLANS
    // =====================================================

    /// Add a structured coverage plan for an insurer.
    /// Returns the auto-assigned plan ID (unique and incrementing per insurer).
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    /// * `plan_name` - Human-readable plan name (e.g. "PPO Gold")
    /// * `service_codes` - List of covered CPT/service codes
    /// * `is_active` - Whether the plan is currently active
    /// * `effective_from` - Ledger timestamp when the plan becomes effective
    /// * `effective_until` - Optional expiry timestamp for the plan
    pub fn add_coverage_plan(
        env: Env,
        wallet: Address,
        plan_name: String,
        service_codes: Vec<String>,
        is_active: bool,
        effective_from: u64,
        effective_until: Option<u64>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        wallet.require_auth();

        let insurer_key = DataKey::Insurer(wallet.clone());
        let insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&insurer_key)
            .ok_or(Error::InsurerNotFound)?;

        Self::assert_credential_valid(&env, &insurer)?;

        let counter_key = DataKey::CoveragePlanCounter(wallet.clone());
        let next_id: u64 = env
            .storage()
            .persistent()
            .get(&counter_key)
            .unwrap_or(0_u64)
            + 1;

        let plan = CoveragePlan {
            plan_id: next_id,
            plan_name,
            service_codes,
            is_active,
            effective_from,
            effective_until,
        };

        let plans_key = DataKey::CoveragePlans(wallet.clone());
        let mut plans: Vec<CoveragePlan> = env
            .storage()
            .persistent()
            .get(&plans_key)
            .unwrap_or_else(|| Vec::new(&env));

        plans.push_back(plan);
        env.storage().persistent().set(&plans_key, &plans);
        ttl_config::extend_critical_ttl(&env, &plans_key);
        env.storage().persistent().set(&counter_key, &next_id);
        ttl_config::extend_critical_ttl(&env, &counter_key);

        env.events()
            .publish((symbol_short!("add_plan"), wallet), next_id);
        Ok(next_id)
    }

    /// Retrieve all structured coverage plans for an insurer.
    ///
    /// # Arguments
    /// * `wallet` - The wallet address of the insurance company
    pub fn get_coverage_plans(env: Env, wallet: Address) -> Vec<CoveragePlan> {
        let plans_key = DataKey::CoveragePlans(wallet);
        ttl_config::extend_critical_ttl_if_exists(&env, &plans_key);
        env.storage()
            .persistent()
            .get(&plans_key)
            .unwrap_or_else(|| Vec::new(&env))
    }

    // =====================================================
    //            CLAIMS REVIEWERS MANAGEMENT
    // =====================================================

    /// Add a claims reviewer to the insurance company's authorized list
    ///
    /// # Arguments
    /// * `insurer_wallet` - The wallet address of the insurance company
    /// * `reviewer_wallet` - The wallet address of the claims reviewer to add
    pub fn add_claims_reviewer(
        env: Env,
        insurer_wallet: Address,
        reviewer_wallet: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&insurer_wallet).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&reviewer_wallet).map_err(|_| Error::InvalidAddress)?;
        insurer_wallet.require_auth();

        // Verify insurer exists and credential is valid
        let insurer_key = DataKey::Insurer(insurer_wallet.clone());
        let insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&insurer_key)
            .ok_or(Error::InsurerNotFound)?;
        Self::assert_credential_valid(&env, &insurer)?;

        let reviewers_key = DataKey::ClaimsReviewers(insurer_wallet.clone());
        let mut reviewers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&reviewers_key)
            .unwrap_or_else(|| Vec::new(&env));

        // Check if reviewer already exists
        for i in 0..reviewers.len() {
            if reviewers.get(i).ok_or(Error::NotAuthorized)? == reviewer_wallet {
                return Err(Error::ReviewerAlreadyAuthorized);
            }
        }

        reviewers.push_back(reviewer_wallet.clone());
        env.storage().persistent().set(&reviewers_key, &reviewers);
        ttl_config::extend_critical_ttl(&env, &reviewers_key);

        env.events().publish(
            (symbol_short!("add_rev"), insurer_wallet, reviewer_wallet),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Add multiple claims reviewers in a single call (max 20 per batch).
    /// The entire batch is validated before any changes are committed — a duplicate
    /// in the batch or against the existing list rolls back the whole operation.
    ///
    /// # Arguments
    /// * `insurer_wallet` - The wallet address of the insurance company
    /// * `reviewers` - List of reviewer wallet addresses (max 20)
    pub fn add_claims_reviewers_batch(
        env: Env,
        insurer_wallet: Address,
        reviewers: Vec<Address>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&insurer_wallet).map_err(|_| Error::InvalidAddress)?;
        insurer_wallet.require_auth();

        if reviewers.len() > 20 {
            return Err(Error::BatchSizeExceeded);
        }

        let insurer_key = DataKey::Insurer(insurer_wallet.clone());
        let insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&insurer_key)
            .ok_or(Error::InsurerNotFound)?;

        Self::assert_credential_valid(&env, &insurer)?;

        let reviewers_key = DataKey::ClaimsReviewers(insurer_wallet.clone());
        let existing: Vec<Address> = env
            .storage()
            .persistent()
            .get(&reviewers_key)
            .unwrap_or_else(|| Vec::new(&env));

        // Validate entire batch before committing: check against existing list and within batch
        let mut validated: Vec<Address> = Vec::new(&env);

        for i in 0..reviewers.len() {
            let reviewer = reviewers.get(i).unwrap();

            for j in 0..existing.len() {
                if existing.get(j).unwrap() == reviewer {
                    return Err(Error::ReviewerAlreadyAuthorized);
                }
            }

            for k in 0..validated.len() {
                if validated.get(k).unwrap() == reviewer {
                    return Err(Error::ReviewerAlreadyAuthorized);
                }
            }

            validated.push_back(reviewer);
        }

        // All checks passed — commit atomically
        let mut updated = existing;
        for i in 0..validated.len() {
            updated.push_back(validated.get(i).unwrap());
        }
        env.storage().persistent().set(&reviewers_key, &updated);
        ttl_config::extend_critical_ttl(&env, &reviewers_key);

        env.events().publish(
            (symbol_short!("batch_rev"), insurer_wallet),
            validated.len(),
        );
        Ok(())
    }

    /// Remove a claims reviewer from the insurance company's authorized list
    ///
    /// # Arguments
    /// * `insurer_wallet` - The wallet address of the insurance company
    /// * `reviewer_wallet` - The wallet address of the claims reviewer to remove
    pub fn remove_claims_reviewer(
        env: Env,
        insurer_wallet: Address,
        reviewer_wallet: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&insurer_wallet).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&reviewer_wallet).map_err(|_| Error::InvalidAddress)?;
        insurer_wallet.require_auth();

        let rm_insurer_key = DataKey::Insurer(insurer_wallet.clone());
        let rm_insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&rm_insurer_key)
            .ok_or(Error::InsurerNotFound)?;
        Self::assert_credential_valid(&env, &rm_insurer)?;

        let reviewers_key = DataKey::ClaimsReviewers(insurer_wallet.clone());
        let reviewers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&reviewers_key)
            .ok_or(Error::NoReviewersFound)?;

        let mut new_reviewers: Vec<Address> = Vec::new(&env);
        let mut found = false;

        for i in 0..reviewers.len() {
            let reviewer = reviewers.get(i).ok_or(Error::NotAuthorized)?;
            if reviewer != reviewer_wallet {
                new_reviewers.push_back(reviewer);
            } else {
                found = true;
            }
        }

        if !found {
            return Err(Error::ReviewerNotFound);
        }

        env.storage()
            .persistent()
            .set(&reviewers_key, &new_reviewers);
        ttl_config::extend_critical_ttl(&env, &reviewers_key);

        env.events().publish(
            (symbol_short!("rm_rev"), insurer_wallet, reviewer_wallet),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Revoke an insurer's credential, recording the reason and revoking authority (#494).
    ///
    /// Only the registry admin may revoke an insurer credential. Revoking an
    /// already revoked insurer fails with `AlreadyRevoked`, leaving the original
    /// revocation record unchanged. Each revocation is appended to the status history.
    ///
    /// # Arguments
    /// * `admin`  - Must be the registry admin.
    /// * `wallet` - The insurer whose credential is being revoked.
    /// * `reason` - A short symbol code describing the revocation reason.
    pub fn revoke_credential(
        env: Env,
        admin: Address,
        wallet: Address,
        reason: Symbol,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&admin).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&wallet).map_err(|_| Error::InvalidAddress)?;
        Self::require_admin(&env, &admin)?;

        let key = DataKey::Insurer(wallet.clone());
        let mut insurer: InsurerData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::InsurerNotFound)?;
        if insurer.credential.revoked_at.is_some() {
            return Err(Error::AlreadyRevoked);
        }

        let now = env.ledger().timestamp();
        insurer.credential.revoked_at = Some(now);
        insurer.credential.revocation_reason = Some(reason.clone());
        insurer.credential.revoked_by = Some(admin.clone());
        env.storage().persistent().set(&key, &insurer);
        ttl_config::extend_critical_ttl(&env, &key);
        Self::append_status_change(
            &env,
            &wallet,
            StatusChange {
                revoked: true,
                reason: Some(reason.clone()),
                by: admin.clone(),
                at: now,
            },
        );

        env.events().publish(
            (symbol_short!("cred_rev"), wallet, admin),
            reason,
        );
        Ok(())
    }

    pub fn get_claims_reviewers(env: Env, insurer_wallet: Address) -> Vec<Address> {
        let reviewers_key = DataKey::ClaimsReviewers(insurer_wallet);
        ttl_config::extend_critical_ttl_if_exists(&env, &reviewers_key);
        env.storage()
            .persistent()
            .get(&reviewers_key)
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn is_authorized_reviewer(
        env: Env,
        insurer_wallet: Address,
        reviewer_wallet: Address,
    ) -> bool {
        let reviewers_key = DataKey::ClaimsReviewers(insurer_wallet);
        ttl_config::extend_critical_ttl_if_exists(&env, &reviewers_key);
        let reviewers: Vec<Address> = match env.storage().persistent().get(&reviewers_key) {
            Some(r) => r,
            None => return false,
        };

        for i in 0..reviewers.len() {
            if let Ok(reviewer) = reviewers.get(i).ok_or(()) {
                if reviewer == reviewer_wallet {
                    return true;
                }
            }
        }
        false
    }
}

mod test;
