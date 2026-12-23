#![no_std]
#![allow(clippy::too_many_arguments)]

//! # Medical Claims Contract
//!
//! Manages healthcare insurance claims processing, claim reconciliation, dispute handling, and
//! payer adjudication with encrypted claim data and privacy policy enforcement.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Provider authorization required for claim submission. Payer
//! (insurer) authentication for claim processing. Patient access to claim status. Dispute
//! authorization restricted to submitting provider and payer. Policy metadata enforces encryption.
//!
//! **Audit Controls:** Claim submission events with provider, patient, and amount. Claim status
//! transition events (submitted, approved, denied, reconciled). Denial reason logged with decision.
//! Dispute creation and resolution events tracked. Reconciliation events emitted for financial audit.
//!
//! **Data Retention Policy:** Claims retained indefinitely for insurance history. Approved claims
//! maintained for payment verification. Denied claims archived with denial reason. Disputes retained
//! with resolution. Reconciliation records maintained for billing audit.
//!
//! **Encryption/Integrity:** Claim data encrypted via EncryptedEnvelopeRef and PolicyMetadata.
//! Claim amount validation prevents overflow. Status enumeration (Pending, Approved, Denied,
//! Disputed, Reconciled) prevents invalid states. Patient-provider linkage validated.

mod test;
mod types;

use shared::privacy::{validate_policy_metadata, PolicyMetadata};
use soroban_sdk::{
    contract, contractclient, contractimpl, contracttype, symbol_short, Address, BytesN, Env,
    Vec,
};
use types::{
    ClaimAdjudicatedEvent, ClaimDisputedEvent, ClaimRecord, ClaimReconciledEvent, ClaimStatus,
    DataKey, DenialInfo, DisputeEscalatedEvent, DisputeOpenedEvent, DisputeRecord,
    DisputeResolvedEvent, DisputeStatus, Error, InsurerPaymentRecord, PatientPaymentRecord,
    PaymentRecordedEvent, ReconciliationStatus, ServiceLine,
};

/// Max claim ids stored per insurer unreconciled page (keeps each entry small).
const UNRECONCILED_PAGE_SIZE: u32 = 100;

// ── Cross-contract interface for consent verification (#300) ──────────────────
//
// #1118: mirror of access-control's `ConsentPurpose`. Unit variants of a
// `#[contracttype]` enum are encoded by variant name, so this matches the
// access-control definition on the wire.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsentPurpose {
    Treatment,
    Payment,
    Operations,
    Research,
    Imaging,
}

/// #1118: access-control scope bit 0x02 = write. Creating a claim record is a
/// write, so a read-only consent must not authorize it.
pub const CONSENT_SCOPE_WRITE: u32 = 0x02;
//
// Defines only the one method we need; the generated `AccessControlClient`
// calls the access-control contract by function name at runtime.
#[contractclient(name = "AccessControlClient")]
pub trait AccessControlInterface {
    /// Returns `()` on success; panics / traps when consent is absent,
    /// expired, or revoked.  The `try_` variant is used below to convert
    /// those failures into `Error::ConsentNotVerified`.
    fn check_consent(
        env: Env,
        subject: Address,
        grantee: Address,
        purpose_code: ConsentPurpose,
        required_scope: u32,
    );
}

// ── Cross-contract interface for insurer credential validation (#527) ─────────
#[contractclient(name = "InsurerRegistryClient")]
pub trait InsurerRegistryInterface {
    fn is_insurer_active(env: Env, wallet: Address) -> bool;
}

#[contract]
pub struct MedicalClaimsSystem;

#[contractimpl]
impl MedicalClaimsSystem {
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

    /// One-time setup: register the contract admin and the access-control
    /// contract that will be queried for patient → provider consent.
    ///
    /// `access_control_id` must be the address of the deployed access-control
    /// contract.  Every `submit_claim` call will cross-contract-call its
    /// `check_consent` function before creating a claim record (#300).
    ///
    /// `financial_records_id` is the address of the deployed financial-records
    /// contract for payment reconciliation (#392).
    ///
    /// `reconciliation_threshold` is the time in seconds after which claims
    /// are considered unreconciled if not matched with payments.
    ///
    /// `insurer_registry_id` is the address of the deployed insurer-registry
    /// contract used to verify insurer credentials before claim submission (#527).
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and elect themselves admin.
    pub fn __constructor(
        env: Env,
        admin: Address,
        access_control_id: Address,
        financial_records_id: Address,
        reconciliation_threshold: u64,
        insurer_registry_id: Address,
    ) {
        ttl_config::extend_instance_ttl(&env);
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::AccessControlId, &access_control_id);
        env.storage()
            .instance()
            .set(&DataKey::FinancialRecordsId, &financial_records_id);
        env.storage()
            .instance()
            .set(&DataKey::ReconciliationThreshold, &reconciliation_threshold);
        env.storage()
            .instance()
            .set(&DataKey::InsurerRegistryId, &insurer_registry_id);
    }

    /// Admin-only: authorize an insurer address to adjudicate and pay claims.
    pub fn register_insurer(env: Env, admin: Address, insurer: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }
        env.storage()
            .persistent()
            .set(&DataKey::Insurer(insurer.clone()), &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::Insurer(insurer));
        Ok(())
    }

    fn require_insurer(env: &Env, insurer: &Address) -> Result<(), Error> {
        let key = DataKey::Insurer(insurer.clone());
        let registered: bool = env.storage().persistent().get(&key).unwrap_or(false);
        if !registered {
            return Err(Error::InsurerNotRegistered);
        }
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        Ok(())
    }

    /// Submit a claim bound to a specific registered insurer.
    pub fn submit_claim(
        env: Env,
        provider_id: Address,
        patient_id: Address,
        insurer_id: Address,
        policy_id: u64,
        service_date: u64,
        service_codes: Vec<ServiceLine>,
        diagnosis_hashes: Vec<BytesN<32>>,
        claim_details_hash: BytesN<32>,
        policy: PolicyMetadata,
        total_amount: i128,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        Self::require_insurer(&env, &insurer_id)?;

        let insurer_registry_id: Address = env
            .storage()
            .instance()
            .get(&DataKey::InsurerRegistryId)
            .ok_or(Error::NotInitialized)?;
        let registry = InsurerRegistryClient::new(&env, &insurer_registry_id);
        if !registry.is_insurer_active(&insurer_id) {
            return Err(Error::InsurerNotActive);
        }

        validate_policy_metadata(&policy).map_err(|_| Error::InvalidPolicyMetadata)?;
        Self::validate_claim_amounts(&service_codes, &diagnosis_hashes, total_amount)?;

        // Ageing uses the contract-stamped submitted_at; service_date is provider-supplied
        // and must not be in the future.
        let now = env.ledger().timestamp();
        if service_date > now {
            return Err(Error::InvalidServiceDate);
        }

        // #300: Verify that the patient has granted consent to this provider
        // before creating a claim record (HIPAA compliance).
        //
        // We look up the access-control contract stored at initialization time,
        // then call check_consent(patient, provider, Payment, 0x02 = write).
        // #1118: billing is a HIPAA *payment* action, distinct from treatment,
        // and creating a claim is a write — a treatment / read-only consent
        // must not authorize it.
        // Any failure (ConsentNotFound / ConsentRevoked / ConsentExpired /
        // ConsentDenied) is surfaced as Error::ConsentNotVerified so callers
        // receive a clear, auditable rejection.
        let access_control_id: Address = env
            .storage()
            .instance()
            .get(&DataKey::AccessControlId)
            .ok_or(Error::NotInitialized)?;

        let ac_client = AccessControlClient::new(&env, &access_control_id);
        let _result = ac_client
            .try_check_consent(
                &patient_id,
                &provider_id,
                &ConsentPurpose::Payment,
                &CONSENT_SCOPE_WRITE,
            )
            .map_err(|_| Error::ConsentNotVerified)?;

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ClaimCounter)
            .unwrap_or(0);
        let claim_id = count + 1;
        env.storage()
            .instance()
            .set(&DataKey::ClaimCounter, &claim_id);

        let claim = ClaimRecord {
            claim_id,
            provider_id: provider_id.clone(),
            patient_id: patient_id.clone(),
            insurer_id: insurer_id.clone(),
            policy_id,
            service_date,
            submitted_at: now,
            service_codes,
            diagnosis_hashes,
            details_hash: claim_details_hash,
            policy,
            total_amount,
            status: ClaimStatus::Submitted,
            approved_amount: None,
            patient_responsibility: None,
            appeal_level: 0,
            insurer_paid_amount: 0,
            patient_paid_amount: 0,
            reconciliation_status: ReconciliationStatus::Pending,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Claim(claim_id), &claim);
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));

        let mut p_claims: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderClaims(provider_id.clone()))
            .unwrap_or(Vec::new(&env));
        p_claims.push_back(claim_id);
        env.storage()
            .persistent()
            .set(&DataKey::ProviderClaims(provider_id.clone()), &p_claims);
        ttl_config::extend_critical_ttl(&env, &DataKey::ProviderClaims(provider_id));

        let mut pat_claims: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientClaims(patient_id.clone()))
            .unwrap_or(Vec::new(&env));
        pat_claims.push_back(claim_id);
        env.storage()
            .persistent()
            .set(&DataKey::PatientClaims(patient_id.clone()), &pat_claims);
        ttl_config::extend_critical_ttl(&env, &DataKey::PatientClaims(patient_id));

        // Track unreconciled claims by insurer
        Self::add_to_unreconciled_index(&env, &insurer_id, claim_id);

        Ok(claim_id)
    }

    /// Adjudicate a claim. Caller must be the registered insurer bound to this claim.
    pub fn adjudicate_claim(
        env: Env,
        claim_id: u64,
        insurer_id: Address,
        approved_lines: Vec<u64>,
        denied_lines: Vec<DenialInfo>,
        approved_amount: i128,
        patient_responsibility: i128,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        insurer_id.require_auth();
        Self::require_insurer(&env, &insurer_id)?;

        let mut claim: ClaimRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Claim(claim_id))
            .ok_or(Error::ClaimNotFound)?;
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));

        if claim.insurer_id != insurer_id {
            return Err(Error::NotAuthorized);
        }

        if claim.status != ClaimStatus::Submitted && claim.status != ClaimStatus::Appealed {
            return Err(Error::InvalidStateTransition);
        }
        let line_allowed_amounts = Self::validate_adjudication_lines(
            &env,
            &claim,
            &approved_lines,
            &denied_lines,
            approved_amount,
        )?;
        let mut adjudicated_amount = 0_i128;
        for line_amount in line_allowed_amounts.iter() {
            adjudicated_amount = Self::checked_add(adjudicated_amount, line_amount)?;
        }
        Self::validate_adjudication_amounts(
            claim.total_amount,
            adjudicated_amount,
            patient_responsibility,
        )?;

        // Re-adjudicating an appealed claim must preserve any payments already
        // recorded against the prior adjudication rather than wiping them out.
        let is_reappeal = claim.status == ClaimStatus::Appealed;

        claim.status = ClaimStatus::Adjudicated;
        claim.approved_amount = Some(adjudicated_amount);
        claim.patient_responsibility = Some(patient_responsibility);
        if !is_reappeal {
            claim.insurer_paid_amount = 0;
            claim.patient_paid_amount = 0;
        }
        Self::refresh_reconciliation_status(&mut claim)?;

        env.storage()
            .persistent()
            .set(&DataKey::Claim(claim_id), &claim);
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));
        env.storage()
            .persistent()
            .set(&DataKey::ApprovedLines(claim_id), &approved_lines);
        ttl_config::extend_critical_ttl(&env, &DataKey::ApprovedLines(claim_id));
        env.storage()
            .persistent()
            .set(&DataKey::DenialInfos(claim_id), &denied_lines);
        ttl_config::extend_critical_ttl(&env, &DataKey::DenialInfos(claim_id));
        env.storage()
            .persistent()
            .set(&DataKey::LineAllowedAmounts(claim_id), &line_allowed_amounts);
        ttl_config::extend_critical_ttl(&env, &DataKey::LineAllowedAmounts(claim_id));
        if !is_reappeal {
            env.storage().persistent().set(
                &DataKey::ClaimPayment(claim_id),
                &Vec::<InsurerPaymentRecord>::new(&env),
            );
            ttl_config::extend_critical_ttl(&env, &DataKey::ClaimPayment(claim_id));
            env.storage().persistent().set(
                &DataKey::PatientPayment(claim_id),
                &Vec::<PatientPaymentRecord>::new(&env),
            );
            ttl_config::extend_critical_ttl(&env, &DataKey::PatientPayment(claim_id));
        }

        // Fully denied (nothing owed by either party) claims leave the unreconciled set.
        if claim.reconciliation_status == ReconciliationStatus::FullyReconciled {
            Self::remove_from_unreconciled_list(&env, &insurer_id, claim_id);
        }

        Ok(())
    }

    pub fn appeal_denial(
        env: Env,
        claim_id: u64,
        provider_id: Address,
        appeal_level: u32,
        _appeal_details_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        let mut claim = Self::load_claim(&env, claim_id)?;
        if claim.provider_id != provider_id {
            return Err(Error::NotAuthorized);
        }
        if claim.status != ClaimStatus::Adjudicated {
            return Err(Error::InvalidStateTransition);
        }
        if appeal_level <= claim.appeal_level || appeal_level > 3 {
            return Err(Error::InvalidAppealLevel);
        }

        claim.status = ClaimStatus::Appealed;
        claim.appeal_level = appeal_level;
        env.storage()
            .persistent()
            .set(&DataKey::Claim(claim_id), &claim);
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));

        Ok(claim_id)
    }

    /// Process payment. Caller must be the registered insurer bound to this claim.
    pub fn process_payment(
        env: Env,
        claim_id: u64,
        insurer_id: Address,
        payment_amount: i128,
        payment_date: u64,
        payment_reference_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        insurer_id.require_auth();
        Self::require_insurer(&env, &insurer_id)?;
        let mut claim = Self::load_claim(&env, claim_id)?;

        if payment_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        if claim.insurer_id != insurer_id {
            return Err(Error::NotAuthorized);
        }

        if claim.reconciliation_status == ReconciliationStatus::Disputed {
            return Err(Error::ClaimDisputed);
        }

        if claim.status != ClaimStatus::Adjudicated {
            return Err(Error::InvalidStateTransition);
        }

        let approved_amount = claim.approved_amount.ok_or(Error::InvalidStateTransition)?;
        let insurer_outstanding = Self::checked_sub(approved_amount, claim.insurer_paid_amount)?;
        if payment_amount > insurer_outstanding {
            return Err(Error::InvalidAmount);
        }

        claim.insurer_paid_amount = Self::checked_add(claim.insurer_paid_amount, payment_amount)?;
        let (insurer_due, patient_due) = Self::refresh_reconciliation_status(&mut claim)?;
        if insurer_due == 0 {
            claim.status = if patient_due == 0 {
                ClaimStatus::Closed
            } else {
                ClaimStatus::Paid
            };
        }

        let mut payments: Vec<InsurerPaymentRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::ClaimPayment(claim_id))
            .unwrap_or(Vec::new(&env));
        payments.push_back(InsurerPaymentRecord {
            payment_date,
            payment_amount,
            payment_reference_hash,
            reconciled: false,
            financial_record_owner: None,
            financial_record_idx: None,
        });

        env.storage()
            .persistent()
            .set(&DataKey::Claim(claim_id), &claim);
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));
        env.storage()
            .persistent()
            .set(&DataKey::ClaimPayment(claim_id), &payments);
        ttl_config::extend_critical_ttl(&env, &DataKey::ClaimPayment(claim_id));

        if claim.status == ClaimStatus::Closed {
            Self::remove_from_unreconciled_list(&env, &claim.insurer_id, claim_id);
        }

        Ok(())
    }

    pub fn apply_patient_payment(
        env: Env,
        claim_id: u64,
        patient_id: Address,
        payment_amount: i128,
        payment_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();

        if payment_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let mut claim = Self::load_claim(&env, claim_id)?;
        if claim.patient_id != patient_id {
            return Err(Error::NotAuthorized);
        }

        if claim.reconciliation_status == ReconciliationStatus::Disputed {
            return Err(Error::ClaimDisputed);
        }

        if claim.status != ClaimStatus::Paid && claim.status != ClaimStatus::Adjudicated {
            return Err(Error::InvalidStateTransition);
        }

        claim.patient_paid_amount = Self::checked_add(claim.patient_paid_amount, payment_amount)?;
        let (insurer_due, patient_due) = Self::refresh_reconciliation_status(&mut claim)?;
        if insurer_due == 0 && patient_due == 0 {
            claim.status = ClaimStatus::Closed;
        } else if insurer_due == 0 {
            claim.status = ClaimStatus::Paid;
        }

        let mut payments: Vec<PatientPaymentRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientPayment(claim_id))
            .unwrap_or(Vec::new(&env));
        payments.push_back(PatientPaymentRecord {
            payment_date,
            payment_amount,
            reconciled: false,
            financial_record_owner: None,
            financial_record_idx: None,
        });

        env.storage()
            .persistent()
            .set(&DataKey::Claim(claim_id), &claim);
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));
        env.storage()
            .persistent()
            .set(&DataKey::PatientPayment(claim_id), &payments);
        ttl_config::extend_critical_ttl(&env, &DataKey::PatientPayment(claim_id));

        if claim.status == ClaimStatus::Closed {
            Self::remove_from_unreconciled_list(&env, &claim.insurer_id, claim_id);
        }

        Ok(())
    }

    pub fn get_claim(
        env: Env,
        requester: Address,
        claim_id: u64,
    ) -> Result<ClaimRecord, Error> {
        requester.require_auth();
        let claim = Self::load_claim(&env, claim_id)?;
        Self::authorize_claim_reader(&env, &requester, &claim)?;
        Ok(claim)
    }

    pub fn get_line_allowed_amounts(
        env: Env,
        requester: Address,
        claim_id: u64,
    ) -> Result<Vec<i128>, Error> {
        requester.require_auth();
        let claim = Self::load_claim(&env, claim_id)?;
        Self::authorize_claim_reader(&env, &requester, &claim)?;
        Ok(env
            .storage()
            .persistent()
            .get(&DataKey::LineAllowedAmounts(claim_id))
            .unwrap_or(Vec::new(&env)))
    }

    pub fn get_insurer_payments(
        env: Env,
        requester: Address,
        claim_id: u64,
    ) -> Result<Vec<InsurerPaymentRecord>, Error> {
        requester.require_auth();
        let claim = Self::load_claim(&env, claim_id)?;
        Self::authorize_claim_reader(&env, &requester, &claim)?;
        Ok(env.storage()
            .persistent()
            .get(&DataKey::ClaimPayment(claim_id))
            .unwrap_or(Vec::new(&env)))
    }

    pub fn get_patient_payments(
        env: Env,
        requester: Address,
        claim_id: u64,
    ) -> Result<Vec<PatientPaymentRecord>, Error> {
        requester.require_auth();
        let claim = Self::load_claim(&env, claim_id)?;
        Self::authorize_claim_reader(&env, &requester, &claim)?;
        Ok(env.storage()
            .persistent()
            .get(&DataKey::PatientPayment(claim_id))
            .unwrap_or(Vec::new(&env)))
    }

    fn authorize_claim_reader(
        env: &Env,
        requester: &Address,
        claim: &ClaimRecord,
    ) -> Result<(), Error> {
        if requester == &claim.patient_id
            || requester == &claim.provider_id
            || requester == &claim.insurer_id
        {
            return Ok(());
        }

        let admin: Option<Address> = env.storage().instance().get(&DataKey::Admin);
        if admin.as_ref() == Some(requester) {
            return Ok(());
        }

        let is_deactivated: bool = env
            .storage()
            .persistent()
            .get(&DataKey::DeactivatedReviewers(requester.clone()))
            .unwrap_or(false);
        if !is_deactivated {
            let reviewers: Vec<Address> = env
                .storage()
                .persistent()
                .get(&DataKey::AuthorizedReviewers)
                .unwrap_or(Vec::new(env));
            for reviewer in reviewers.iter() {
                if reviewer == requester.clone() {
                    return Ok(());
                }
            }
        }

        Err(Error::NotAuthorized)
    }

    fn load_claim(env: &Env, claim_id: u64) -> Result<ClaimRecord, Error> {
        let key = DataKey::Claim(claim_id);
        let claim: ClaimRecord = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::ClaimNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(env, &key);
        Ok(claim)
    }

    fn validate_claim_amounts(
        service_codes: &Vec<ServiceLine>,
        diagnosis_hashes: &Vec<BytesN<32>>,
        total_amount: i128,
    ) -> Result<(), Error> {
        if total_amount < 0 || service_codes.is_empty() {
            return Err(Error::InvalidAmount);
        }

        let mut computed_total = 0_i128;
        for line in service_codes.iter() {
            if line.quantity == 0 || line.charge_amount < 0 {
                return Err(Error::InvalidAmount);
            }
            if line.diagnosis_pointers.is_empty() || line.diagnosis_pointers.len() > 4 {
                return Err(Error::InvalidDiagnosisPointers);
            }
            for pointer in line.diagnosis_pointers.iter() {
                if pointer as u64 >= diagnosis_hashes.len() as u64 {
                    return Err(Error::InvalidDiagnosisPointers);
                }
            }
            computed_total = Self::checked_add(computed_total, line.charge_amount)?;
        }

        if computed_total != total_amount {
            return Err(Error::InvalidAmount);
        }
        Ok(())
    }

    fn validate_adjudication_lines(
        env: &Env,
        claim: &ClaimRecord,
        approved_lines: &Vec<u64>,
        denied_lines: &Vec<DenialInfo>,
        approved_amount: i128,
    ) -> Result<Vec<i128>, Error> {
        let line_count = claim.service_codes.len();
        let mut line_status = Vec::new(env);
        for _ in 0..line_count {
            line_status.push_back(0u32);
        }

        for line_number in approved_lines.iter() {
            if line_number == 0 || line_number > line_count as u64 {
                return Err(Error::InvalidAdjudicationLines);
            }
            let index = (line_number - 1) as u32;
            if line_status.get(index).unwrap_or(0) != 0 {
                return Err(Error::InvalidAdjudicationLines);
            }
            line_status.set(index, 1u32);
        }
        for denial in denied_lines.iter() {
            if denial.line_number == 0 || denial.line_number > line_count as u64 {
                return Err(Error::InvalidAdjudicationLines);
            }
            let index = (denial.line_number - 1) as u32;
            if line_status.get(index).unwrap_or(0) != 0 {
                return Err(Error::InvalidAdjudicationLines);
            }
            line_status.set(index, 2u32);
        }

        let mut approved_charge_total = 0_i128;
        for (index, line) in claim.service_codes.iter().enumerate() {
            match line_status.get(index as u32).unwrap_or(0) {
                1 => {
                    approved_charge_total =
                        Self::checked_add(approved_charge_total, line.charge_amount)?;
                }
                2 => {}
                _ => return Err(Error::InvalidAdjudicationLines),
            }
        }
        if approved_amount > approved_charge_total {
            return Err(Error::InvalidAmount);
        }

        let mut remaining_allowed = approved_amount;
        let mut line_allowed_amounts = Vec::new(env);
        for (index, line) in claim.service_codes.iter().enumerate() {
            if line_status.get(index as u32).unwrap_or(0) == 1 {
                let allowed = if remaining_allowed < line.charge_amount {
                    remaining_allowed
                } else {
                    line.charge_amount
                };
                line_allowed_amounts.push_back(allowed);
                remaining_allowed = Self::checked_sub(remaining_allowed, allowed)?;
            } else {
                line_allowed_amounts.push_back(0);
            }
        }
        if remaining_allowed != 0 {
            return Err(Error::InvalidAmount);
        }
        Ok(line_allowed_amounts)
    }

    fn validate_adjudication_amounts(
        total_amount: i128,
        approved_amount: i128,
        patient_responsibility: i128,
    ) -> Result<(), Error> {
        if total_amount < 0 || approved_amount < 0 || patient_responsibility < 0 {
            return Err(Error::InvalidAmount);
        }

        let allocated = Self::checked_add(approved_amount, patient_responsibility)?;
        if allocated > total_amount {
            return Err(Error::InvalidAmount);
        }
        Ok(())
    }

    fn refresh_reconciliation_status(claim: &mut ClaimRecord) -> Result<(i128, i128), Error> {
        let approved_amount = claim.approved_amount.unwrap_or(0);
        let patient_responsibility = claim.patient_responsibility.unwrap_or(0);

        let insurer_due = Self::checked_sub(approved_amount, claim.insurer_paid_amount)?;
        let patient_due = Self::checked_sub(patient_responsibility, claim.patient_paid_amount)?;

        // Disputed is sticky: only resolve_dispute may clear it.
        if claim.reconciliation_status != ReconciliationStatus::Disputed {
            claim.reconciliation_status = if insurer_due == 0 && patient_due == 0 {
                ReconciliationStatus::FullyReconciled
            } else if claim.insurer_paid_amount > 0 || claim.patient_paid_amount > 0 {
                ReconciliationStatus::PartiallyPaid
            } else {
                ReconciliationStatus::Pending
            };
        }

        Ok((insurer_due, patient_due))
    }

    fn checked_add(lhs: i128, rhs: i128) -> Result<i128, Error> {
        lhs.checked_add(rhs).ok_or(Error::AmountOverflow)
    }

    fn checked_sub(lhs: i128, rhs: i128) -> Result<i128, Error> {
        lhs.checked_sub(rhs)
            .filter(|value| *value >= 0)
            .ok_or(Error::InvalidAmount)
    }

    /// Reconcile a claim with a payment record from the financial-records contract.
    /// Links a payment to a claim and updates reconciliation status.
    /// This operation is transactional - both claim and payment records update or neither does.
    pub fn reconcile_claim(
        env: Env,
        claim_id: u64,
        payment_idx: u32,
        is_insurer_payment: bool,
        financial_record_owner: Address,
        financial_record_idx: u32,
        caller: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        caller.require_auth();

        let mut claim = Self::load_claim(&env, claim_id)?;

        // Verify caller is authorized (insurer for insurer payments, patient for patient payments)
        if is_insurer_payment {
            Self::require_insurer(&env, &caller)?;
            if claim.insurer_id != caller {
                return Err(Error::NotAuthorized);
            }
        } else {
            if claim.patient_id != caller {
                return Err(Error::NotAuthorized);
            }
        }

        // Get and update the payment record
        if is_insurer_payment {
            let mut payments: Vec<InsurerPaymentRecord> = env
                .storage()
                .persistent()
                .get(&DataKey::ClaimPayment(claim_id))
                .ok_or(Error::PaymentNotFound)?;

            if payment_idx >= payments.len() {
                return Err(Error::PaymentNotFound);
            }

            let mut payment = payments.get(payment_idx).ok_or(Error::PaymentNotFound)?;
            if payment.reconciled {
                return Err(Error::PaymentAlreadyReconciled);
            }

            payment.reconciled = true;
            payment.financial_record_owner = Some(financial_record_owner.clone());
            payment.financial_record_idx = Some(financial_record_idx);

            payments.set(payment_idx, payment.clone());
            env.storage()
                .persistent()
                .set(&DataKey::ClaimPayment(claim_id), &payments);
            ttl_config::extend_critical_ttl(&env, &DataKey::ClaimPayment(claim_id));

            // Emit reconciliation event
            let approved_amount = claim.approved_amount.unwrap_or(0);
            let outstanding = Self::checked_sub(approved_amount, claim.insurer_paid_amount)?;

            env.events().publish(
                (symbol_short!("reconcile"), claim_id),
                ClaimReconciledEvent {
                    claim_id,
                    payment_amount: payment.payment_amount,
                    claim_amount: approved_amount,
                    outstanding_balance: outstanding,
                    reconciliation_status: claim.reconciliation_status.clone(),
                },
            );
        } else {
            let mut payments: Vec<PatientPaymentRecord> = env
                .storage()
                .persistent()
                .get(&DataKey::PatientPayment(claim_id))
                .ok_or(Error::PaymentNotFound)?;

            if payment_idx >= payments.len() {
                return Err(Error::PaymentNotFound);
            }

            let mut payment = payments.get(payment_idx).ok_or(Error::PaymentNotFound)?;
            if payment.reconciled {
                return Err(Error::PaymentAlreadyReconciled);
            }

            payment.reconciled = true;
            payment.financial_record_owner = Some(financial_record_owner.clone());
            payment.financial_record_idx = Some(financial_record_idx);

            payments.set(payment_idx, payment.clone());
            env.storage()
                .persistent()
                .set(&DataKey::PatientPayment(claim_id), &payments);
            ttl_config::extend_critical_ttl(&env, &DataKey::PatientPayment(claim_id));

            // Emit reconciliation event
            let patient_responsibility = claim.patient_responsibility.unwrap_or(0);
            let outstanding = Self::checked_sub(patient_responsibility, claim.patient_paid_amount)?;

            env.events().publish(
                (symbol_short!("reconcile"), claim_id),
                ClaimReconciledEvent {
                    claim_id,
                    payment_amount: payment.payment_amount,
                    claim_amount: patient_responsibility,
                    outstanding_balance: outstanding,
                    reconciliation_status: claim.reconciliation_status.clone(),
                },
            );
        }

        // Update insurer unreconciled claims list if fully reconciled
        if claim.reconciliation_status == ReconciliationStatus::FullyReconciled {
            Self::remove_from_unreconciled_list(&env, &claim.insurer_id, claim_id);
        }

        Ok(())
    }

    /// Mark a claim as disputed for reconciliation purposes.
    /// Used when there's a discrepancy between claim and payment amounts.
    pub fn mark_claim_disputed(
        env: Env,
        claim_id: u64,
        caller: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        caller.require_auth();

        let mut claim = Self::load_claim(&env, claim_id)?;

        // Only insurer or provider can mark as disputed
        if caller != claim.insurer_id && caller != claim.provider_id {
            return Err(Error::NotAuthorized);
        }

        claim.reconciliation_status = ReconciliationStatus::Disputed;
        env.storage()
            .persistent()
            .set(&DataKey::Claim(claim_id), &claim);
        ttl_config::extend_critical_ttl(&env, &DataKey::Claim(claim_id));

        env.events().publish(
            (symbol_short!("disputed"), claim_id),
            ClaimDisputedEvent { claim_id, caller },
        );

        Ok(())
    }

    /// Get unreconciled claims for a specific insurer that are older than the
    /// configured threshold. Scans `limit` index pages starting at page `cursor`
    /// and returns the matches plus the next cursor (`None` when exhausted).
    pub fn get_unreconciled_claims(
        env: Env,
        insurer_id: Address,
        cursor: u32,
        limit: u32,
    ) -> Result<(Vec<u64>, Option<u32>), Error> {
        insurer_id.require_auth();
        Self::require_insurer(&env, &insurer_id)?;

        let threshold: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ReconciliationThreshold)
            .unwrap_or(86400); // Default 24 hours

        let current_time = env.ledger().timestamp();
        let cutoff_time = current_time.saturating_sub(threshold);

        let page_count: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::InsurerUnreconciledPageCount(insurer_id.clone()))
            .unwrap_or(0);
        let end = cursor.saturating_add(limit.max(1)).min(page_count);

        let mut unreconciled = Vec::new(&env);

        for page_idx in cursor..end {
            let page_claims: Vec<u64> = env
                .storage()
                .persistent()
                .get(&DataKey::InsurerUnreconciledPage(insurer_id.clone(), page_idx))
                .unwrap_or(Vec::new(&env));

            for claim_id in page_claims.iter() {
                if let Ok(claim) = Self::load_claim(&env, claim_id) {
                    // Check if claim is still unreconciled and older than threshold
                    if claim.reconciliation_status != ReconciliationStatus::FullyReconciled
                        && claim.service_date <= cutoff_time
                    {
                        unreconciled.push_back(claim_id);
                    }
                }
            }
        }

        let next = if end < page_count { Some(end) } else { None };
        Ok((unreconciled, next))
    }

    /// Update the reconciliation threshold (admin only).
    pub fn set_reconciliation_threshold(
        env: Env,
        admin: Address,
        threshold: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }

        env.storage()
            .instance()
            .set(&DataKey::ReconciliationThreshold, &threshold);
        Ok(())
    }

    /// Helper function to append a claim to the insurer's paged unreconciled index
    fn add_to_unreconciled_index(env: &Env, insurer_id: &Address, claim_id: u64) {
        let count_key = DataKey::InsurerUnreconciledPageCount(insurer_id.clone());
        let mut page_count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0);

        let mut page_idx = page_count.saturating_sub(1);
        let mut page: Vec<u64> = if page_count == 0 {
            Vec::new(env)
        } else {
            env.storage()
                .persistent()
                .get(&DataKey::InsurerUnreconciledPage(insurer_id.clone(), page_idx))
                .unwrap_or(Vec::new(env))
        };

        if page_count == 0 || page.len() >= UNRECONCILED_PAGE_SIZE {
            page_idx = page_count;
            page = Vec::new(env);
            page_count += 1;
            env.storage().persistent().set(&count_key, &page_count);
            ttl_config::extend_critical_ttl(env, &count_key);
        }

        let slot = page.len();
        page.push_back(claim_id);
        let page_key = DataKey::InsurerUnreconciledPage(insurer_id.clone(), page_idx);
        env.storage().persistent().set(&page_key, &page);
        ttl_config::extend_critical_ttl(env, &page_key);
        let slot_key = DataKey::UnreconciledSlot(claim_id);
        env.storage().persistent().set(&slot_key, &(page_idx, slot));
        ttl_config::extend_critical_ttl(env, &slot_key);
    }

    /// Helper function to remove a claim from the insurer's unreconciled index.
    /// O(1): the claim's slot is swap-removed and the moved claim's slot updated.
    fn remove_from_unreconciled_list(env: &Env, insurer_id: &Address, claim_id: u64) {
        let slot_key = DataKey::UnreconciledSlot(claim_id);
        let (page_idx, slot): (u32, u32) = match env.storage().persistent().get(&slot_key) {
            Some(s) => s,
            None => return, // not in the unreconciled set (already removed)
        };

        let page_key = DataKey::InsurerUnreconciledPage(insurer_id.clone(), page_idx);
        let mut page: Vec<u64> = env
            .storage()
            .persistent()
            .get(&page_key)
            .unwrap_or(Vec::new(env));

        if let Some(last) = page.len().checked_sub(1) {
            if slot != last {
                let moved = page.get(last).unwrap();
                page.set(slot, moved);
                let moved_key = DataKey::UnreconciledSlot(moved);
                env.storage().persistent().set(&moved_key, &(page_idx, slot));
                ttl_config::extend_critical_ttl(env, &moved_key);
            }
            page.pop_back();
        }

        env.storage().persistent().set(&page_key, &page);
        ttl_config::extend_critical_ttl(env, &page_key);
        env.storage().persistent().remove(&slot_key);
    }

    // ── Dispute Resolution Functions (Issue #520) ────────────────────────────────
    //
    // Three-tier dispute resolution:
    // 1. Claimant (patient/provider) opens a dispute
    // 2. Authorized reviewer resolves the dispute
    // 3. Admin can escalate unresolved disputes

    /// Admin-only: register an address as an authorized dispute reviewer.
    pub fn register_reviewer(env: Env, admin: Address, reviewer: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }

        let mut reviewers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::AuthorizedReviewers)
            .unwrap_or(Vec::new(&env));

        // Avoid duplicate registrations
        for existing in reviewers.iter() {
            if existing == reviewer {
                return Ok(());
            }
        }

        reviewers.push_back(reviewer.clone());
        env.storage()
            .persistent()
            .set(&DataKey::AuthorizedReviewers, &reviewers);
        ttl_config::extend_critical_ttl(&env, &DataKey::AuthorizedReviewers);

        // Clear deactivation flag if reviewer is being re-activated
        env.storage()
            .persistent()
            .remove(&DataKey::DeactivatedReviewers(reviewer));

        Ok(())
    }

    /// Admin-only: deactivate an authorized dispute reviewer, preventing them from resolving disputes.
    pub fn deactivate_reviewer(env: Env, admin: Address, reviewer: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }

        env.storage()
            .persistent()
            .set(&DataKey::DeactivatedReviewers(reviewer.clone()), &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::DeactivatedReviewers(reviewer));

        Ok(())
    }

    /// Open a dispute on a claim. Only the claimant (patient or provider) can open.
    pub fn open_dispute(
        env: Env,
        claim_id: u64,
        claimant: Address,
        reason_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        claimant.require_auth();

        let claim = Self::load_claim(&env, claim_id)?;

        // Only patient or provider (claimant) can open a dispute
        if claimant != claim.patient_id && claimant != claim.provider_id {
            return Err(Error::NotAuthorized);
        }

        let dispute_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::DisputeCounter)
            .unwrap_or(0);
        let dispute_id = dispute_count + 1;

        let dispute = DisputeRecord {
            dispute_id,
            claim_id,
            opened_by: claimant,
            status: DisputeStatus::Open,
            reason_hash,
            opened_at: env.ledger().timestamp(),
            resolved_by: None,
            resolution_hash: None,
            resolved_at: None,
            escalation_level: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::DisputeCounter, &dispute_id);
        env.storage()
            .persistent()
            .set(&DataKey::Dispute(dispute_id), &dispute);
        ttl_config::extend_critical_ttl(&env, &DataKey::Dispute(dispute_id));

        // Track disputes per claim
        let mut claim_disputes: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::ClaimDisputes(claim_id))
            .unwrap_or(Vec::new(&env));
        claim_disputes.push_back(dispute_id);
        env.storage()
            .persistent()
            .set(&DataKey::ClaimDisputes(claim_id), &claim_disputes);
        ttl_config::extend_critical_ttl(&env, &DataKey::ClaimDisputes(claim_id));

        env.events().publish(
            (symbol_short!("dsp_open"), claim_id),
            DisputeOpenedEvent {
                dispute_id,
                claim_id,
                opened_by: dispute.opened_by.clone(),
                reason_hash: dispute.reason_hash.clone(),
            },
        );

        Ok(dispute_id)
    }

    /// Resolve a dispute. Only an authorized reviewer can resolve.
    pub fn resolve_dispute(
        env: Env,
        dispute_id: u64,
        reviewer: Address,
        resolution_hash: BytesN<32>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        reviewer.require_auth();

        // Check if reviewer is deactivated
        let is_deactivated: bool = env
            .storage()
            .persistent()
            .get(&DataKey::DeactivatedReviewers(reviewer.clone()))
            .unwrap_or(false);
        if is_deactivated {
            return Err(Error::NotAuthorizedReviewer);
        }

        // Verify reviewer is authorized
        let reviewers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::AuthorizedReviewers)
            .unwrap_or(Vec::new(&env));

        let mut is_authorized = false;
        for authorized_reviewer in reviewers.iter() {
            if authorized_reviewer == reviewer {
                is_authorized = true;
                break;
            }
        }

        if !is_authorized {
            return Err(Error::NotAuthorizedReviewer);
        }

        let mut dispute: DisputeRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Dispute(dispute_id))
            .ok_or(Error::DisputeNotFound)?;
        ttl_config::extend_critical_ttl(&env, &DataKey::Dispute(dispute_id));

        if dispute.status != DisputeStatus::Open {
            return Err(Error::DisputeAlreadyResolved);
        }

        dispute.status = DisputeStatus::Resolved;
        dispute.resolved_by = Some(reviewer.clone());
        dispute.resolution_hash = Some(resolution_hash.clone());
        dispute.resolved_at = Some(env.ledger().timestamp());

        env.storage()
            .persistent()
            .set(&DataKey::Dispute(dispute_id), &dispute);
        ttl_config::extend_critical_ttl(&env, &DataKey::Dispute(dispute_id));

        // Clear the Disputed reconciliation state once no open dispute remains on the claim.
        let mut claim = Self::load_claim(&env, dispute.claim_id)?;
        if claim.reconciliation_status == ReconciliationStatus::Disputed
            && !Self::has_open_dispute(&env, dispute.claim_id)
        {
            claim.reconciliation_status = ReconciliationStatus::Pending;
            Self::refresh_reconciliation_status(&mut claim)?;
            env.storage()
                .persistent()
                .set(&DataKey::Claim(dispute.claim_id), &claim);
            ttl_config::extend_critical_ttl(&env, &DataKey::Claim(dispute.claim_id));
        }

        env.events().publish(
            (symbol_short!("dsp_res"), dispute.claim_id),
            DisputeResolvedEvent {
                dispute_id,
                claim_id: dispute.claim_id,
                resolved_by: reviewer,
                resolution_hash,
            },
        );

        Ok(())
    }

    /// Escalate a dispute. Only admin can escalate.
    pub fn escalate_dispute(
        env: Env,
        dispute_id: u64,
        admin: Address,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::NotAuthorized);
        }

        let mut dispute: DisputeRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Dispute(dispute_id))
            .ok_or(Error::DisputeNotFound)?;
        ttl_config::extend_critical_ttl(&env, &DataKey::Dispute(dispute_id));

        if dispute.status == DisputeStatus::Closed {
            return Err(Error::InvalidStateTransition);
        }

        dispute.status = DisputeStatus::Escalated;
        dispute.escalation_level = dispute.escalation_level.saturating_add(1);

        env.storage()
            .persistent()
            .set(&DataKey::Dispute(dispute_id), &dispute);
        ttl_config::extend_critical_ttl(&env, &DataKey::Dispute(dispute_id));

        env.events().publish(
            (symbol_short!("dsp_esc"), dispute.claim_id),
            DisputeEscalatedEvent {
                dispute_id,
                claim_id: dispute.claim_id,
                escalated_by: admin,
                escalation_level: dispute.escalation_level,
            },
        );

        Ok(())
    }

    /// True if any dispute on the claim is still Open or Escalated.
    fn has_open_dispute(env: &Env, claim_id: u64) -> bool {
        let disputes_key = DataKey::ClaimDisputes(claim_id);
        let dispute_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&disputes_key)
            .unwrap_or(Vec::new(env));
        ttl_config::extend_critical_ttl_if_exists(env, &disputes_key);
        dispute_ids.iter().any(|id| {
            let key = DataKey::Dispute(id);
            let is_open = env
                .storage()
                .persistent()
                .get::<_, DisputeRecord>(&key)
                .map(|d| d.status == DisputeStatus::Open || d.status == DisputeStatus::Escalated)
                .unwrap_or(false);
            if is_open {
                ttl_config::extend_critical_ttl_if_exists(env, &key);
            }
            is_open
        })
    }
}
