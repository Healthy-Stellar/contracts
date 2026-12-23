use crate::types::{DataKey, Error, Referral, ReferralStatus};
use shared::privacy::validate_nonzero_address;
use shared::counters::safe_increment;
use shared::pagination::{self, PageParams};
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env, IntoVal, Symbol, Vec, vec};

/// Maximum number of referral ids stored in a single index page.
const INDEX_PAGE_SIZE: u32 = 20;

#[contract]
pub struct ReferralContract;

#[contractimpl]
impl ReferralContract {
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

    /// Runs atomically at deployment, so the admin and provider registry cannot
    /// be chosen by a front-runner.
    pub fn __constructor(env: Env, admin: Address, provider_registry: Address) {
        validate_nonzero_address(&admin).expect("admin address must not be zero");
        validate_nonzero_address(&provider_registry).expect("provider registry address must not be zero");
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::ProviderRegistry, &provider_registry);
    }

    pub fn set_provider_registry(
        env: Env,
        admin: Address,
        provider_registry: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if stored_admin != admin {
            return Err(Error::NotAuthorized);
        }
        admin.require_auth();
        validate_nonzero_address(&provider_registry).map_err(|_| Error::InvalidAddress)?;
        env.storage()
            .instance()
            .set(&DataKey::ProviderRegistry, &provider_registry);
        env.events().publish(
            (Symbol::new(&env, "provider_registry_updated"),),
            provider_registry,
        );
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

    /// Appends `referral_id` to the paged index stored under `key_prefix`
    /// for `owner`, extending the TTL of the touched page.
    fn append_to_index(env: &Env, key_prefix: Symbol, owner: &Address, referral_id: u64) {
        let count_key = DataKey::IndexCount(key_prefix.clone(), owner.clone());
        let count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0);
        let page_index = count / INDEX_PAGE_SIZE;
        let page_key = DataKey::IndexPage(key_prefix, owner.clone(), page_index);

        let mut page: Vec<u64> = env
            .storage()
            .persistent()
            .get(&page_key)
            .unwrap_or_else(|| vec![env]);
        page.push_back(referral_id);

        env.storage().persistent().set(&page_key, &page);
        ttl_config::extend_persistent_ttl(env, &page_key);

        let new_count = count.saturating_add(1);
        env.storage().persistent().set(&count_key, &new_count);
        ttl_config::extend_persistent_ttl(env, &count_key);
    }

    /// Reads a bounded page of referral ids from the index stored under
    /// `key_prefix` for `owner`.
    fn read_index_page(
        env: &Env,
        key_prefix: Symbol,
        owner: &Address,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<u64>, Error> {
        let params = PageParams::new(page, page_size).map_err(|_| Error::InvalidPage)?;
        let count_key = DataKey::IndexCount(key_prefix.clone(), owner.clone());
        let count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0);

        let mut result = vec![env];
        let mut remaining = params.limit();
        let mut current_page = params.page();

        while remaining > 0 {
            let page_key = DataKey::IndexPage(key_prefix.clone(), owner.clone(), current_page);
            let Some(stored) = env
                .storage()
                .persistent()
                .get::<_, Vec<u64>>(&page_key)
            else {
                break;
            };
            ttl_config::extend_persistent_ttl(env, &page_key);
            for id in stored.iter() {
                if remaining == 0 {
                    break;
                }
                result.push_back(id);
                remaining -= 1;
            }
            current_page += 1;
        }

        let _ = count;
        Ok(result)
    }

    pub fn create_referral(
        env: Env,
        referring_provider: Address,
        patient_id: Address,
        referred_to: Address,
        specialty: Symbol,
        reason_hash: BytesN<32>,
        priority: Symbol,
        clinical_summary_hash: BytesN<32>,
        requested_services_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&referring_provider).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&patient_id).map_err(|_| Error::InvalidAddress)?;
        validate_nonzero_address(&referred_to).map_err(|_| Error::InvalidAddress)?;
        referring_provider.require_auth();

        if !Self::is_provider_registered(&env, &referring_provider) {
            return Err(Error::ProviderNotRegistered);
        }

        if !Self::is_provider_registered(&env, &referred_to) {
            return Err(Error::ProviderNotRegistered);
        }

        // Patient consent: the patient must co-sign the disclosure of their
        // information to the receiving provider.
        patient_id.require_auth();

        let referral_id = safe_increment(&env, &DataKey::ReferralCount);

        let referral = Referral {
            referral_id,
            referring_provider,
            receiving_provider: referred_to,
            patient_id,
            specialty,
            reason_hash,
            priority,
            status: ReferralStatus::Pending,
            created_at: env.ledger().timestamp(),
            accepted_at: None,
            completed_at: None,
            consultation_summary_hash: None,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Referral(referral_id), &referral);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Referral(referral_id));

        Self::append_to_index(
            &env,
            Symbol::new(&env, "provider_index"),
            &referral.referring_provider,
            referral_id,
        );
        Self::append_to_index(
            &env,
            Symbol::new(&env, "provider_index"),
            &referral.receiving_provider,
            referral_id,
        );
        Self::append_to_index(
            &env,
            Symbol::new(&env, "patient_index"),
            &referral.patient_id,
            referral_id,
        );

        // Emit events for extended data that is not stored in the state struct to save space.
        // Only hashes are published; no free-text clinical content leaves the contract.
        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "referral_created"),
            referral_id,
            &referral.patient_id,
            (clinical_summary_hash, requested_services_hash),
        );

        Ok(referral_id)
    }

    /// Returns the referral identified by `referral_id`.
    ///
    /// Only the patient, the referring provider or the receiving provider may
    /// read it; any other caller is rejected with `NotAuthorized`.
    pub fn get_referral(
        env: Env,
        caller: Address,
        referral_id: u64,
    ) -> Result<Referral, Error> {
        validate_nonzero_address(&caller).map_err(|_| Error::InvalidAddress)?;
        caller.require_auth();

        let referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.patient_id != caller
            && referral.referring_provider != caller
            && referral.receiving_provider != caller
        {
            return Err(Error::NotAuthorized);
        }

        ttl_config::extend_persistent_ttl(&env, &DataKey::Referral(referral_id));
        Ok(referral)
    }

    /// Returns a bounded page of referral ids involving `caller` as either the
    /// referring or the receiving provider, in creation order.
    pub fn get_referrals_for_provider(
        env: Env,
        caller: Address,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<u64>, Error> {
        validate_nonzero_address(&caller).map_err(|_| Error::InvalidAddress)?;
        caller.require_auth();
        Self::read_index_page(
            &env,
            Symbol::new(&env, "provider_index"),
            &caller,
            page,
            page_size,
        )
    }

    /// Returns a bounded page of referral ids belonging to `patient`, in
    /// creation order.
    pub fn get_referrals_for_patient(
        env: Env,
        patient: Address,
        page: u32,
        page_size: u32,
    ) -> Result<Vec<u64>, Error> {
        validate_nonzero_address(&patient).map_err(|_| Error::InvalidAddress)?;
        patient.require_auth();
        Self::read_index_page(
            &env,
            Symbol::new(&env, "patient_index"),
            &patient,
            page,
            page_size,
        )
    }

    pub fn accept_referral(
        env: Env,
        referral_id: u64,
        receiving_provider: Address,
        estimated_appointment_date: Option<u64>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&receiving_provider).map_err(|_| Error::InvalidAddress)?;
        receiving_provider.require_auth();

        ttl_config::extend_operational_ttl_if_exists(&env, &DataKey::Referral(referral_id));
        let mut referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.receiving_provider != receiving_provider {
            return Err(Error::NotAuthorized);
        }

        if referral.status != ReferralStatus::Pending {
            return Err(Error::InvalidStatusTransition);
        }

        referral.status = ReferralStatus::Accepted;
        referral.accepted_at = Some(env.ledger().timestamp());

        env.storage()
            .persistent()
            .set(&DataKey::Referral(referral_id), &referral);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Referral(referral_id));
        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "referral_accepted"),
            referral_id,
            &referral.patient_id,
            estimated_appointment_date,
        );

        Ok(())
    }

    pub fn decline_referral(
        env: Env,
        referral_id: u64,
        receiving_provider: Address,
        decline_reason_hash: BytesN<32>,
        suggest_alternative: Option<Address>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&receiving_provider).map_err(|_| Error::InvalidAddress)?;
        if let Some(alt) = &suggest_alternative {
            validate_nonzero_address(alt).map_err(|_| Error::InvalidAddress)?;
        }
        receiving_provider.require_auth();

        ttl_config::extend_operational_ttl_if_exists(&env, &DataKey::Referral(referral_id));
        let mut referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.receiving_provider != receiving_provider {
            return Err(Error::NotAuthorized);
        }

        if referral.status != ReferralStatus::Pending {
            return Err(Error::InvalidStatusTransition);
        }

        referral.status = ReferralStatus::Declined;

        env.storage()
            .persistent()
            .set(&DataKey::Referral(referral_id), &referral);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Referral(referral_id));
        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "referral_declined"),
            referral_id,
            &referral.patient_id,
            (decline_reason_hash, suggest_alternative),
        );

        Ok(())
    }

    /// Returns whether `current -> new_status` is a legal state transition.
    ///
    /// This mirrors (and generalizes to all `ReferralStatus` variants) the
    /// gating already enforced by the dedicated transition functions:
    /// `accept_referral` and `decline_referral` both require `Pending`, and
    /// `complete_referral` rejects `Pending`/`Declined`/`Cancelled`. Same-state
    /// transitions and any backward/terminal-state jump are disallowed.
    fn is_valid_status_transition(current: &ReferralStatus, new_status: &ReferralStatus) -> bool {
        use ReferralStatus::*;
        matches!(
            (current, new_status),
            (Pending, Accepted)
                | (Pending, Declined)
                | (Pending, Cancelled)
                | (Accepted, Scheduled)
                | (Accepted, InProgress)
                | (Accepted, Cancelled)
                | (Accepted, Completed)
                | (Scheduled, InProgress)
                | (Scheduled, Cancelled)
                | (Scheduled, Completed)
                | (InProgress, Completed)
        )
    }

    pub fn update_referral_status(
        env: Env,
        referral_id: u64,
        provider_id: Address,
        status: Symbol,
        status_note_hash: Option<BytesN<32>>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&provider_id).map_err(|_| Error::InvalidAddress)?;
        provider_id.require_auth();

        ttl_config::extend_operational_ttl_if_exists(&env, &DataKey::Referral(referral_id));
        let mut referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.receiving_provider != provider_id && referral.referring_provider != provider_id
        {
            return Err(Error::NotAuthorized);
        }

        let new_status = if status == Symbol::new(&env, "Pending") {
            ReferralStatus::Pending
        } else if status == Symbol::new(&env, "Accepted") {
            ReferralStatus::Accepted
        } else if status == Symbol::new(&env, "Declined") {
            ReferralStatus::Declined
        } else if status == Symbol::new(&env, "Scheduled") {
            ReferralStatus::Scheduled
        } else if status == Symbol::new(&env, "InProgress") {
            ReferralStatus::InProgress
        } else if status == Symbol::new(&env, "Completed") {
            ReferralStatus::Completed
        } else if status == Symbol::new(&env, "Cancelled") {
            ReferralStatus::Cancelled
        } else {
            return Err(Error::InvalidStatusTransition);
        };

        if referral.receiving_provider != provider_id
            && matches!(
                &new_status,
                ReferralStatus::Accepted | ReferralStatus::Declined | ReferralStatus::Completed
            )
        {
            return Err(Error::NotAuthorized);
        }

        if !Self::is_valid_status_transition(&referral.status, &new_status) {
            return Err(Error::InvalidStatusTransition);
        }

        // Keep the timestamp fields consistent with what the dedicated
        // accept_referral / complete_referral functions record for the
        // corresponding transitions.
        if new_status == ReferralStatus::Accepted {
            referral.accepted_at = Some(env.ledger().timestamp());
        }
        if new_status == ReferralStatus::Completed {
            referral.completed_at = Some(env.ledger().timestamp());
        }

        referral.status = new_status;
        env.storage()
            .persistent()
            .set(&DataKey::Referral(referral_id), &referral);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Referral(referral_id));
        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "referral_status_updated"),
            referral_id,
            &referral.patient_id,
            (status, status_note_hash),
        );

        Ok(())
    }

    pub fn complete_referral(
        env: Env,
        referral_id: u64,
        receiving_provider: Address,
        consultation_summary_hash: BytesN<32>,
        recommendations_hash: BytesN<32>,
        followup_required: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&receiving_provider).map_err(|_| Error::InvalidAddress)?;
        receiving_provider.require_auth();

        ttl_config::extend_operational_ttl_if_exists(&env, &DataKey::Referral(referral_id));
        let mut referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.receiving_provider != receiving_provider {
            return Err(Error::NotAuthorized);
        }

        if !Self::is_valid_status_transition(&referral.status, &ReferralStatus::Completed) {
            return Err(Error::InvalidStatusTransition);
        }

        referral.status = ReferralStatus::Completed;
        referral.completed_at = Some(env.ledger().timestamp());
        referral.consultation_summary_hash = Some(consultation_summary_hash.clone());

        env.storage()
            .persistent()
            .set(&DataKey::Referral(referral_id), &referral);
        ttl_config::extend_persistent_ttl(&env, &DataKey::Referral(referral_id));
        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "referral_completed"),
            referral_id,
            &referral.patient_id,
            (
                consultation_summary_hash,
                recommendations_hash,
                followup_required,
            ),
        );

        Ok(())
    }

    pub fn share_care_summary(
        env: Env,
        referral_id: u64,
        from_provider: Address,
        summary_type: Symbol,
        summary_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&from_provider).map_err(|_| Error::InvalidAddress)?;
        from_provider.require_auth();

        ttl_config::extend_operational_ttl_if_exists(&env, &DataKey::Referral(referral_id));
        let referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.receiving_provider != from_provider
            && referral.referring_provider != from_provider
        {
            return Err(Error::NotAuthorized);
        }

        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "care_summary_shared"),
            referral_id,
            &referral.patient_id,
            (from_provider, summary_type, summary_hash),
        );

        Ok(())
    }

    pub fn request_care_summary(
        env: Env,
        referral_id: u64,
        requesting_provider: Address,
        information_needed_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        validate_nonzero_address(&requesting_provider).map_err(|_| Error::InvalidAddress)?;
        requesting_provider.require_auth();

        ttl_config::extend_operational_ttl_if_exists(&env, &DataKey::Referral(referral_id));
        let referral: Referral = env
            .storage()
            .persistent()
            .get(&DataKey::Referral(referral_id))
            .ok_or(Error::ReferralNotFound)?;

        if referral.receiving_provider != requesting_provider
            && referral.referring_provider != requesting_provider
        {
            return Err(Error::NotAuthorized);
        }

        shared::events::emit_redacted(
            &env,
            Symbol::new(&env, "care_summary_requested"),
            referral_id,
            &referral.patient_id,
            (requesting_provider, information_needed_hash),
        );

        Ok(())
    }
}
