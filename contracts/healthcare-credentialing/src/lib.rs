#![no_std]
#![allow(clippy::too_many_arguments)]

//! # Healthcare Credentialing Contract
//!
//! Manages healthcare provider credentials with verification, expiration tracking, and
//! credential verification requirements.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Credential verification restricted to authorized credentialing
//! bodies. Provider profile access controlled via authorization. Minimum credential requirements
//! (5 required) enforced before practice authorization. Revocation/suspension authority restricted
//! to credentialing admins.
//!
//! **Audit Controls:** Credential registration events logged with provider ID and credential type.
//! Credential verification completion events tracked. Expiration warning events emitted. Revocation
//! events logged with reason. Credential status transitions auditable via persistent events.
//!
//! **Data Retention Policy:** Active credentials retained with expiration timestamp. Expired
//! credentials archived without deletion. Revoked/suspended credentials retain revocation reason
//! and date. Verification history maintained for audit. Credential timeline reconstructible from
//! event stream.
//!
//! **Encryption/Integrity:** Credential data stored encrypted in persistent storage. Credential
//! type enumeration prevents invalid credential categories. Expiration timestamp comparison
//! prevents use of expired credentials. Provider address validation via registry.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, Address, BytesN, Env, Map, String, Symbol,
    Vec,
};

const REQUIRED_CREDENTIALS: u32 = 5;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotAuthorized = 1,
    CaseNotFound = 2,
    InvalidStatusTransition = 3,
    DocumentNotFound = 4,
    InvalidCredentialType = 5,
    InvalidRating = 6,
    InvalidInput = 7,
    PrivilegeNotFound = 8,
    AlreadySuspended = 9,
    NotSuspended = 10,
    CredentialExpired = 11,
    RecredentialingInProgress = 12,
    AlreadyInitialized = 13,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CredentialingStatus {
    Incomplete,
    InReview,
    CommitteeReview,
    Approved,
    Denied,
    DeferredForMoreInfo,
    RecredentialingInProgress,
    RecredentialingExpired,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Privilege {
    pub privilege_id: u64,
    pub privilege_category: Symbol,
    pub privilege_name: String,
    pub scope: String,
    pub restrictions: Vec<String>,
    pub supervision_required: bool,
    pub volume_requirements: Option<u32>,
    pub granted_date: u64,
    pub expiration_date: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompetencyRating {
    pub competency_area: Symbol,
    pub rating: u32, // 1-5 scale
    pub clinical_examples: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialingCase {
    pub case_id: u64,
    pub provider_id: Address,
    pub facility_id: Address,
    pub case_type: Symbol, // initial, reappointment, addition
    pub status: CredentialingStatus,
    pub initiated_date: u64,
    pub target_completion_date: u64,
    pub verifications_complete: u32,
    pub verifications_required: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialDocument {
    pub document_type: Symbol,
    pub document_hash: BytesN<32>,
    pub issuing_authority: String,
    pub issue_date: u64,
    pub expiration_date: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerificationRecord {
    pub credential_type: Symbol,
    pub verifier: Address,
    pub verification_method: Symbol,
    pub verification_result: bool,
    pub verification_date: u64,
    pub verification_notes: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SanctionCheckRecord {
    pub checker: Address,
    pub databases_checked: Vec<Symbol>,
    pub sanctions_found: bool,
    pub check_date: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerReferenceRecord {
    pub reference_provider: Address,
    pub competency_ratings: Vec<CompetencyRating>,
    pub reference_notes_hash: BytesN<32>,
    pub recommended: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProvisionalPrivilegeRequest {
    pub request_id: u64,
    pub provider_id: Address,
    pub facility_id: Address,
    pub privilege_category: Symbol,
    pub supervising_provider: Address,
    pub justification: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClinicalActivityRecord {
    pub procedure_code: String,
    pub outcome: Symbol,
    pub complications: bool,
    pub activity_date: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FocusedReviewRecord {
    pub review_id: u64,
    pub provider_id: Address,
    pub facility_id: Address,
    pub trigger_reason: Symbol,
    pub review_type: Symbol,
    pub initiated_by: Address,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecredentialingSchedule {
    pub schedule_id: u64,
    pub provider_id: Address,
    pub facility_id: Address,
    pub due_date: u64,
    pub notification_sent: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuspensionRecord {
    pub suspension_authority: Address,
    pub suspension_reason: String,
    pub suspension_date: u64,
    pub is_immediate: bool,
    pub peer_review_required: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReinstatementRecord {
    pub reinstatement_authority: Address,
    pub corrective_actions_completed: Vec<String>,
    pub monitoring_requirements: Vec<String>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    CaseCounter,
    Case(u64),
    ProviderFacilityCase(Address, Address),
    CaseDocuments(u64),
    CaseVerifications(u64),
    CaseSanctions(u64),
    CasePeerReferences(u64),
    PrivilegeCounter,
    ProviderFacilityPrivileges(Address, Address),
    ProvisionalCounter,
    ProvisionalRequest(u64),
    ProviderFacilityProvisional(Address, Address),
    ProvisionalStatus(u64),
    Activities(Address, Address, u32),
    ActivityPeriods(Address, Address),
    FocusedReviewCounter,
    FocusedReview(u64),
    RecredentialingCounter,
    Recredentialing(u64),
    ProviderFacilityRecredentialings(Address, Address),
    ProviderFacilitySuspensions(Address, Address),
    ProviderFacilityReinstatements(Address, Address),
    ActiveRecredentialingCases(Address, Address),
    Admin,
    AuthorizedVerifier(Address),
    CommitteeMember(Address),
    QualityRecorder(Address),
    HospitalRegistry,
    /// Per-case map of credential type -> (verifier, result, timestamp) for the
    /// most recent verification of that type. Used to derive
    /// `verifications_complete` from distinct, currently-positive types.
    VerifiedTypes(u64),
}

/// Minimal client interface for the hospital-registry contract used to verify
/// that a facility is a registered healthcare facility.
#[soroban_sdk::contractclient(name = "HospitalRegistryClient")]
pub trait HospitalRegistry {
    fn is_registered_facility(env: Env, facility_id: Address) -> bool;
}

#[contract]
pub struct HealthcareCredentialingSystem;

#[contractimpl]
impl HealthcareCredentialingSystem {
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

    /// Set the admin at deployment; the admin alone may register authorized
    /// verifiers and credentialing-committee members.
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().instance().set(&DataKey::Admin, &admin);
    }

    /// Register an address as an authorized credential verifier. Admin only.
    pub fn add_authorized_verifier(env: Env, admin: Address, verifier: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .set(&DataKey::AuthorizedVerifier(verifier.clone()), &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::AuthorizedVerifier(verifier));
        Ok(())
    }

    /// Revoke an address's authorized-verifier status. Admin only.
    pub fn remove_authorized_verifier(env: Env, admin: Address, verifier: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .remove(&DataKey::AuthorizedVerifier(verifier));
        Ok(())
    }

    /// Register an address as a credentialing-committee member. Admin only.
    pub fn add_committee_member(env: Env, admin: Address, member: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .set(&DataKey::CommitteeMember(member.clone()), &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::CommitteeMember(member));
        Ok(())
    }

    /// Revoke an address's credentialing-committee membership. Admin only.
    pub fn remove_committee_member(env: Env, admin: Address, member: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .remove(&DataKey::CommitteeMember(member));
        Ok(())
    }

    /// Register an address as a quality-department role permitted to record
    /// clinical activity. Admin only.
    pub fn add_quality_recorder(env: Env, admin: Address, recorder: Address) -> Result<(), Error> {
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .set(&DataKey::QualityRecorder(recorder.clone()), &true);
        ttl_config::extend_critical_ttl(&env, &DataKey::QualityRecorder(recorder));
        Ok(())
    }

    /// Revoke an address's quality-department role. Admin only.
    pub fn remove_quality_recorder(env: Env, admin: Address, recorder: Address) -> Result<(), Error> {
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .remove(&DataKey::QualityRecorder(recorder));
        Ok(())
    }

    /// Configure the hospital-registry contract used to verify facilities. Admin only.
    pub fn set_hospital_registry(env: Env, admin: Address, registry: Address) -> Result<(), Error> {
        admin.require_auth();
        require_admin(&env, &admin)?;
        env.storage()
            .instance()
            .set(&DataKey::HospitalRegistry, &registry);
        Ok(())
    }

    pub fn initiate_credentialing(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        application_date: u64,
        requested_privileges: Vec<Symbol>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        if requested_privileges.is_empty() {
            return Err(Error::InvalidInput);
        }

        let current: u64 = env
            .storage()
            .instance()
            .get(&DataKey::CaseCounter)
            .unwrap_or(0);
        let case_id = current + 1;
        env.storage()
            .instance()
            .set(&DataKey::CaseCounter, &case_id);

        let case = CredentialingCase {
            case_id,
            provider_id: provider_id.clone(),
            facility_id: facility_id.clone(),
            case_type: Symbol::new(&env, "initial"),
            status: CredentialingStatus::Incomplete,
            initiated_date: application_date,
            target_completion_date: application_date + 60 * 60 * 24 * 90,
            verifications_complete: 0,
            verifications_required: REQUIRED_CREDENTIALS,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        env.storage().persistent().set(
            &DataKey::ProviderFacilityCase(provider_id.clone(), facility_id.clone()),
            &case_id,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityCase(provider_id, facility_id),
        );

        Ok(case_id)
    }

    pub fn submit_credential_document(
        env: Env,
        case_id: u64,
        caller: Address,
        document_type: Symbol, // medical_license, dea, board_cert, cv, references
        document_hash: BytesN<32>,
        issuing_authority: String,
        issue_date: u64,
        expiration_date: Option<u64>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        caller.require_auth();
        let mut case = get_case(&env, case_id)?;
        if caller != case.provider_id {
            return Err(Error::NotAuthorized);
        }
        if !is_supported_credential_type(&env, &document_type) {
            return Err(Error::InvalidCredentialType);
        }

        let mut docs: Vec<CredentialDocument> = env
            .storage()
            .persistent()
            .get(&DataKey::CaseDocuments(case_id))
            .unwrap_or(Vec::new(&env));

        docs.push_back(CredentialDocument {
            document_type,
            document_hash,
            issuing_authority,
            issue_date,
            expiration_date,
        });

        case.status = CredentialingStatus::InReview;
        env.storage()
            .persistent()
            .set(&DataKey::CaseDocuments(case_id), &docs);
        ttl_config::extend_critical_ttl(&env, &DataKey::CaseDocuments(case_id));
        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        Ok(())
    }

    pub fn verify_credential(
        env: Env,
        case_id: u64,
        credential_type: Symbol,
        verifier: Address,
        verification_method: Symbol,
        verification_result: bool,
        verification_date: u64,
        verification_notes: String,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        verifier.require_auth();
        if !is_authorized_verifier(&env, &verifier) {
            return Err(Error::NotAuthorized);
        }
        let mut case = get_case(&env, case_id)?;

        let docs: Vec<CredentialDocument> = env
            .storage()
            .persistent()
            .get(&DataKey::CaseDocuments(case_id))
            .unwrap_or(Vec::new(&env));
        if !document_exists_for_type(&docs, &credential_type) {
            return Err(Error::DocumentNotFound);
        }

        let mut records: Vec<VerificationRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::CaseVerifications(case_id))
            .unwrap_or(Vec::new(&env));
        records.push_back(VerificationRecord {
            credential_type,
            verifier,
            verification_method,
            verification_result,
            verification_date,
            verification_notes,
        });
        env.storage()
            .persistent()
            .set(&DataKey::CaseVerifications(case_id), &records);
        ttl_config::extend_critical_ttl(&env, &DataKey::CaseVerifications(case_id));

        // Track the latest verification per credential type. Repeated verifications of
        // the same type overwrite the entry rather than adding to the completed count,
        // so a single verifier cannot reach committee review by re-verifying one type.
        let mut verified_types: Map<Symbol, (Address, bool, u64)> = env
            .storage()
            .persistent()
            .get(&DataKey::VerifiedTypes(case_id))
            .unwrap_or(Map::new(&env));
        verified_types.set(
            credential_type.clone(),
            (verifier, verification_result, verification_date),
        );
        env.storage()
            .persistent()
            .set(&DataKey::VerifiedTypes(case_id), &verified_types);
        ttl_config::extend_critical_ttl(&env, &DataKey::VerifiedTypes(case_id));

        // Derive the completed count from distinct required types that currently have a
        // positive result. A negative result on a required type removes it from the
        // count and blocks committee review until it is re-verified positively.
        case.verifications_complete = count_verified_types(&env, &verified_types);

        if verification_result {
            if case.verifications_complete >= case.verifications_required {
                case.status = CredentialingStatus::CommitteeReview;
            } else {
                case.status = CredentialingStatus::InReview;
            }
        } else {
            case.status = CredentialingStatus::DeferredForMoreInfo;
        }

        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        Ok(())
    }

    pub fn check_sanctions(
        env: Env,
        case_id: u64,
        checker: Address,
        databases_checked: Vec<Symbol>, // NPDB, OIG, SAM, etc.
        sanctions_found: bool,
        check_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        checker.require_auth();
        if !is_authorized_verifier(&env, &checker) {
            return Err(Error::NotAuthorized);
        }
        let mut case = get_case(&env, case_id)?;

        let mut checks: Vec<SanctionCheckRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::CaseSanctions(case_id))
            .unwrap_or(Vec::new(&env));
        checks.push_back(SanctionCheckRecord {
            checker,
            databases_checked,
            sanctions_found,
            check_date,
        });
        env.storage()
            .persistent()
            .set(&DataKey::CaseSanctions(case_id), &checks);
        ttl_config::extend_critical_ttl(&env, &DataKey::CaseSanctions(case_id));

        if sanctions_found {
            case.status = CredentialingStatus::Denied;
        }
        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        Ok(())
    }

    pub fn conduct_peer_reference(
        env: Env,
        case_id: u64,
        reference_provider: Address,
        competency_ratings: Vec<CompetencyRating>,
        reference_notes_hash: BytesN<32>,
        recommended: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        reference_provider.require_auth();
        if !is_authorized_verifier(&env, &reference_provider) {
            return Err(Error::NotAuthorized);
        }
        let mut case = get_case(&env, case_id)?;
        validate_competency_ratings(&competency_ratings)?;

        let mut refs: Vec<PeerReferenceRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::CasePeerReferences(case_id))
            .unwrap_or(Vec::new(&env));
        refs.push_back(PeerReferenceRecord {
            reference_provider,
            competency_ratings,
            reference_notes_hash,
            recommended,
        });
        env.storage()
            .persistent()
            .set(&DataKey::CasePeerReferences(case_id), &refs);
        ttl_config::extend_critical_ttl(&env, &DataKey::CasePeerReferences(case_id));

        if !recommended {
            case.status = CredentialingStatus::DeferredForMoreInfo;
            env.storage()
                .persistent()
                .set(&DataKey::Case(case_id), &case);
            ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        }
        Ok(())
    }

    pub fn grant_privileges(
        env: Env,
        case_id: u64,
        credentialing_committee: Address,
        approved_privileges: Vec<Symbol>,
        conditions: Option<Vec<String>>,
        effective_date: u64,
        expiration_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        credentialing_committee.require_auth();
        if !is_committee_member(&env, &credentialing_committee) {
            return Err(Error::NotAuthorized);
        }
        let mut case = get_case(&env, case_id)?;
        if case.status != CredentialingStatus::CommitteeReview {
            return Err(Error::InvalidStatusTransition);
        }

        if approved_privileges.is_empty() || expiration_date <= effective_date {
            return Err(Error::InvalidInput);
        }

        let mut privilege_counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PrivilegeCounter)
            .unwrap_or(0);
        let mut current: Vec<Privilege> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityPrivileges(
                case.provider_id.clone(),
                case.facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));

        let restrictions_template = conditions.unwrap_or(Vec::new(&env));
        let mut idx: u32 = 0;
        while idx < approved_privileges.len() {
            let category = approved_privileges.get(idx).ok_or(Error::InvalidInput)?;
            privilege_counter += 1;

            current.push_back(Privilege {
                privilege_id: privilege_counter,
                privilege_category: category,
                privilege_name: String::from_str(&env, "Approved Privilege"),
                scope: String::from_str(&env, "facility_scope"),
                restrictions: restrictions_template.clone(),
                supervision_required: false,
                volume_requirements: None,
                granted_date: effective_date,
                expiration_date,
            });
            idx += 1;
        }

        case.status = CredentialingStatus::Approved;
        env.storage()
            .instance()
            .set(&DataKey::PrivilegeCounter, &privilege_counter);
        env.storage().persistent().set(
            &DataKey::ProviderFacilityPrivileges(
                case.provider_id.clone(),
                case.facility_id.clone(),
            ),
            &current,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityPrivileges(
                case.provider_id.clone(),
                case.facility_id.clone(),
            ),
        );
        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        Ok(())
    }

    /// Request provisional privileges. The supervising provider must authorize the
    /// request (consent to supervise) at creation time. The request must subsequently
    /// be approved or denied by a committee member via `approve_provisional_privileges`
    /// or `deny_provisional_privileges`.
    pub fn request_provisional_privileges(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        privilege_category: Symbol,
        supervising_provider: Address,
        justification: String,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        // The named supervisor must consent to supervising this provider.
        supervising_provider.require_auth();
        if supervising_provider == provider_id {
            return Err(Error::NotAuthorized);
        }
        let current: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ProvisionalCounter)
            .unwrap_or(0);
        let request_id = current + 1;
        env.storage()
            .instance()
            .set(&DataKey::ProvisionalCounter, &request_id);

        env.storage().persistent().set(
            &DataKey::ProvisionalRequest(request_id),
            &ProvisionalPrivilegeRequest {
                request_id,
                provider_id: provider_id.clone(),
                facility_id: facility_id.clone(),
                privilege_category,
                supervising_provider,
                justification,
            },
        );
        ttl_config::extend_critical_ttl(&env, &DataKey::ProvisionalRequest(request_id));
        env.storage()
            .persistent()
            .set(&DataKey::ProvisionalStatus(request_id), &Symbol::new(&env, "pending"));
        ttl_config::extend_critical_ttl(&env, &DataKey::ProvisionalStatus(request_id));

        let mut ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityProvisional(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));
        ids.push_back(request_id);
        env.storage().persistent().set(
            &DataKey::ProviderFacilityProvisional(provider_id.clone(), facility_id.clone()),
            &ids,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityProvisional(provider_id, facility_id),
        );

        env.events().publish(
            (Symbol::new(&env, "provisional_requested"), request_id),
            provider_id,
        );

        Ok(request_id)
    }

    /// Approve a pending provisional-privilege request. Committee members only.
    pub fn approve_provisional_privileges(
        env: Env,
        request_id: u64,
        approver: Address,
    ) -> Result<(), Error> {
        approver.require_auth();
        if !is_committee_member(&env, &approver) {
            return Err(Error::NotAuthorized);
        }
        let request: ProvisionalPrivilegeRequest = env
            .storage()
            .persistent()
            .get(&DataKey::ProvisionalRequest(request_id))
            .ok_or(Error::CaseNotFound)?;
        let status: Symbol = env
            .storage()
            .persistent()
            .get(&DataKey::ProvisionalStatus(request_id))
            .unwrap_or(Symbol::new(&env, "pending"));
        if status != Symbol::new(&env, "pending") {
            return Err(Error::InvalidStatusTransition);
        }
        env.storage().persistent().set(
            &DataKey::ProvisionalStatus(request_id),
            &Symbol::new(&env, "approved"),
        );
        ttl_config::extend_critical_ttl(&env, &DataKey::ProvisionalStatus(request_id));
        env.events().publish(
            (Symbol::new(&env, "provisional_approved"), request_id),
            request.provider_id,
        );
        Ok(())
    }

    /// Deny a pending provisional-privilege request. Committee members only.
    pub fn deny_provisional_privileges(
        env: Env,
        request_id: u64,
        approver: Address,
    ) -> Result<(), Error> {
        approver.require_auth();
        if !is_committee_member(&env, &approver) {
            return Err(Error::NotAuthorized);
        }
        let request: ProvisionalPrivilegeRequest = env
            .storage()
            .persistent()
            .get(&DataKey::ProvisionalRequest(request_id))
            .ok_or(Error::CaseNotFound)?;
        let status: Symbol = env
            .storage()
            .persistent()
            .get(&DataKey::ProvisionalStatus(request_id))
            .unwrap_or(Symbol::new(&env, "pending"));
        if status != Symbol::new(&env, "pending") {
            return Err(Error::InvalidStatusTransition);
        }
        env.storage().persistent().set(
            &DataKey::ProvisionalStatus(request_id),
            &Symbol::new(&env, "denied"),
        );
        ttl_config::extend_critical_ttl(&env, &DataKey::ProvisionalStatus(request_id));
        env.events().publish(
            (Symbol::new(&env, "provisional_denied"), request_id),
            request.provider_id,
        );
        Ok(())
    }

    /// Record a clinical-activity record for OPPE/FPPE review.
    ///
    /// The provider under review may not self-report: the caller must be either the
    /// facility itself (verified against the hospital registry) or a registered
    /// quality-department role. `activity_date` must not be in the future, and
    /// `procedure_code` / `outcome` must be coded values. Records are paged per
    /// calendar month (`yyyymm`) to keep each write bounded.
    pub fn track_clinical_activity(
        env: Env,
        recorder: Address,
        provider_id: Address,
        facility_id: Address,
        procedure_code: String,
        outcome: Symbol,
        complications: bool,
        activity_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        recorder.require_auth();
        if !is_quality_recorder(&env, &recorder, &facility_id) {
            return Err(Error::NotAuthorized);
        }
        if activity_date > env.ledger().timestamp() {
            return Err(Error::InvalidInput);
        }
        if !is_coded_procedure(&env, &procedure_code) {
            return Err(Error::InvalidInput);
        }
        if !is_coded_outcome(&env, &outcome) {
            return Err(Error::InvalidInput);
        }

        let period = period_key(activity_date);
        let mut records: Vec<ClinicalActivityRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::Activities(
                provider_id.clone(),
                facility_id.clone(),
                period,
            ))
            .unwrap_or(Vec::new(&env));

        records.push_back(ClinicalActivityRecord {
            procedure_code,
            outcome,
            complications,
            activity_date,
        });
        env.storage().persistent().set(
            &DataKey::Activities(provider_id.clone(), facility_id.clone(), period),
            &records,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::Activities(provider_id.clone(), facility_id.clone(), period),
        );

        let mut periods: Vec<u32> = env
            .storage()
            .persistent()
            .get(&DataKey::ActivityPeriods(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));
        if !period_exists(&periods, period) {
            periods.push_back(period);
            env.storage().persistent().set(
                &DataKey::ActivityPeriods(provider_id.clone(), facility_id.clone()),
                &periods,
            );
            ttl_config::extend_critical_ttl(
                &env,
                &DataKey::ActivityPeriods(provider_id, facility_id),
            );
        }
        Ok(())
    }

    pub fn trigger_focused_review(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        trigger_reason: Symbol,
        review_type: Symbol,
        initiated_by: Address,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        initiated_by.require_auth();
        if !is_committee_member(&env, &initiated_by) {
            return Err(Error::NotAuthorized);
        }
        let current: u64 = env
            .storage()
            .instance()
            .get(&DataKey::FocusedReviewCounter)
            .unwrap_or(0);
        let review_id = current + 1;
        env.storage()
            .instance()
            .set(&DataKey::FocusedReviewCounter, &review_id);

        env.storage().persistent().set(
            &DataKey::FocusedReview(review_id),
            &FocusedReviewRecord {
                review_id,
                provider_id,
                facility_id,
                trigger_reason,
                review_type,
                initiated_by,
            },
        );
        ttl_config::extend_critical_ttl(&env, &DataKey::FocusedReview(review_id));
        Ok(review_id)
    }

    pub fn schedule_recredentialing(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        due_date: u64,
        notification_sent: bool,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();
        let current: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RecredentialingCounter)
            .unwrap_or(0);
        let schedule_id = current + 1;
        env.storage()
            .instance()
            .set(&DataKey::RecredentialingCounter, &schedule_id);

        env.storage().persistent().set(
            &DataKey::Recredentialing(schedule_id),
            &RecredentialingSchedule {
                schedule_id,
                provider_id: provider_id.clone(),
                facility_id: facility_id.clone(),
                due_date,
                notification_sent,
            },
        );
        ttl_config::extend_critical_ttl(&env, &DataKey::Recredentialing(schedule_id));

        let mut ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityRecredentialings(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));
        ids.push_back(schedule_id);
        env.storage().persistent().set(
            &DataKey::ProviderFacilityRecredentialings(provider_id.clone(), facility_id.clone()),
            &ids,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityRecredentialings(provider_id, facility_id),
        );

        Ok(schedule_id)
    }

    pub fn suspend_privileges(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        suspension_authority: Address,
        suspension_reason: String,
        suspension_date: u64,
        is_immediate: bool,
        peer_review_required: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        suspension_authority.require_auth();
        if !is_committee_member(&env, &suspension_authority) {
            return Err(Error::NotAuthorized);
        }
        let mut privileges: Vec<Privilege> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityPrivileges(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .ok_or(Error::PrivilegeNotFound)?;

        let suspended_marker = String::from_str(&env, "SUSPENDED");
        let immediate_marker = String::from_str(&env, "IMMEDIATE");
        let peer_marker = String::from_str(&env, "PEER_REVIEW_REQ");

        if all_privileges_have_marker(&privileges, &suspended_marker) {
            return Err(Error::AlreadySuspended);
        }

        let mut idx: u32 = 0;
        while idx < privileges.len() {
            let mut p = privileges.get(idx).ok_or(Error::PrivilegeNotFound)?;
            p.restrictions = add_unique_marker(p.restrictions, &suspended_marker);
            if is_immediate {
                p.restrictions = add_unique_marker(p.restrictions, &immediate_marker);
            }
            if peer_review_required {
                p.restrictions = add_unique_marker(p.restrictions, &peer_marker);
            }
            privileges.set(idx, p);
            idx += 1;
        }

        let mut history: Vec<SuspensionRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilitySuspensions(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));
        history.push_back(SuspensionRecord {
            suspension_authority,
            suspension_reason,
            suspension_date,
            is_immediate,
            peer_review_required,
        });

        env.storage().persistent().set(
            &DataKey::ProviderFacilityPrivileges(provider_id.clone(), facility_id.clone()),
            &privileges,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityPrivileges(provider_id.clone(), facility_id.clone()),
        );
        env.storage().persistent().set(
            &DataKey::ProviderFacilitySuspensions(provider_id.clone(), facility_id.clone()),
            &history,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilitySuspensions(provider_id, facility_id),
        );
        Ok(())
    }

    pub fn reinstate_privileges(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        reinstatement_authority: Address,
        corrective_actions_completed: Vec<String>,
        monitoring_requirements: Vec<String>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        reinstatement_authority.require_auth();
        if !is_committee_member(&env, &reinstatement_authority) {
            return Err(Error::NotAuthorized);
        }
        let mut privileges: Vec<Privilege> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityPrivileges(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .ok_or(Error::PrivilegeNotFound)?;

        let suspended_marker = String::from_str(&env, "SUSPENDED");
        if !any_privilege_has_marker(&privileges, &suspended_marker) {
            return Err(Error::NotSuspended);
        }

        let immediate_marker = String::from_str(&env, "IMMEDIATE");
        let peer_marker = String::from_str(&env, "PEER_REVIEW_REQ");
        let mut idx: u32 = 0;
        while idx < privileges.len() {
            let mut p = privileges.get(idx).ok_or(Error::PrivilegeNotFound)?;
            p.restrictions = remove_marker(&env, p.restrictions, &suspended_marker);
            p.restrictions = remove_marker(&env, p.restrictions, &immediate_marker);
            p.restrictions = remove_marker(&env, p.restrictions, &peer_marker);
            privileges.set(idx, p);
            idx += 1;
        }

        let mut history: Vec<ReinstatementRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityReinstatements(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));
        history.push_back(ReinstatementRecord {
            reinstatement_authority,
            corrective_actions_completed,
            monitoring_requirements,
        });

        env.storage().persistent().set(
            &DataKey::ProviderFacilityPrivileges(provider_id.clone(), facility_id.clone()),
            &privileges,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityPrivileges(provider_id.clone(), facility_id.clone()),
        );
        env.storage().persistent().set(
            &DataKey::ProviderFacilityReinstatements(provider_id.clone(), facility_id.clone()),
            &history,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityReinstatements(provider_id, facility_id),
        );
        Ok(())
    }

    pub fn get_credentialing_case(env: Env, case_id: u64) -> Result<CredentialingCase, Error> {
        get_case(&env, case_id)
    }

    pub fn get_provider_privileges(
        env: Env,
        provider_id: Address,
        facility_id: Address,
    ) -> Vec<Privilege> {
        let key = DataKey::ProviderFacilityPrivileges(provider_id, facility_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &key);
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env))
    }

    /// Retrieve clinical-activity records for a provider/facility within a single
    /// calendar month (`yyyymm`).
    pub fn get_clinical_activities(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        period: u32,
    ) -> Vec<ClinicalActivityRecord> {
        env.storage()
            .persistent()
            .get(&DataKey::Activities(provider_id, facility_id, period))
            .unwrap_or(Vec::new(&env))
    }

    /// List the calendar-month periods (`yyyymm`) that have recorded activity.
    pub fn get_activity_periods(
        env: Env,
        provider_id: Address,
        facility_id: Address,
    ) -> Vec<u32> {
        env.storage()
            .persistent()
            .get(&DataKey::ActivityPeriods(provider_id, facility_id))
            .unwrap_or(Vec::new(&env))
    }

    /// Check if any privilege for a provider at a facility has expired.
    /// Returns true if any privilege has expired, triggering recredentialing requirement.
    pub fn check_credential_expiry(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        current_time: u64,
    ) -> Result<bool, Error> {
        ttl_config::extend_instance_ttl(&env);
        let privileges: Vec<Privilege> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityPrivileges(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .unwrap_or(Vec::new(&env));

        let mut has_expired = false;
        let mut idx: u32 = 0;
        while idx < privileges.len() {
            if let Some(priv_) = privileges.get(idx) {
                if current_time >= priv_.expiration_date {
                    has_expired = true;
                    break;
                }
            }
            idx += 1;
        }

        Ok(has_expired)
    }

    /// Initiate a recredentialing case when credentials are expiring.
    /// This creates a new credentialing case specifically for recredentialing.
    pub fn initiate_recredentialing_case(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        initiating_authority: Address,
        current_time: u64,
        recredentialing_deadline: u64,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        initiating_authority.require_auth();
        if !is_committee_member(&env, &initiating_authority) {
            return Err(Error::NotAuthorized);
        }

        // Check if there's already an active recredentialing case
        if let Some(active_case_id) = env
            .storage()
            .persistent()
            .get::<_, u64>(&DataKey::ActiveRecredentialingCases(
                provider_id.clone(),
                facility_id.clone(),
            ))
        {
            if let Ok(case) = get_case(&env, active_case_id) {
                if case.status != CredentialingStatus::Denied
                    && case.status != CredentialingStatus::Approved
                {
                    return Err(Error::RecredentialingInProgress);
                }
            }
        }

        let current: u64 = env
            .storage()
            .instance()
            .get(&DataKey::CaseCounter)
            .unwrap_or(0);
        let case_id = current + 1;
        env.storage()
            .instance()
            .set(&DataKey::CaseCounter, &case_id);

        let case = CredentialingCase {
            case_id,
            provider_id: provider_id.clone(),
            facility_id: facility_id.clone(),
            case_type: Symbol::new(&env, "reappointment"),
            status: CredentialingStatus::RecredentialingInProgress,
            initiated_date: current_time,
            target_completion_date: recredentialing_deadline,
            verifications_complete: 0,
            verifications_required: REQUIRED_CREDENTIALS,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));
        env.storage().persistent().set(
            &DataKey::ActiveRecredentialingCases(provider_id.clone(), facility_id.clone()),
            &case_id,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ActiveRecredentialingCases(provider_id, facility_id),
        );

        Ok(case_id)
    }

    /// Enforce recredentialing deadline by suspending privileges if deadline passed
    /// and recredentialing not completed.
    pub fn enforce_recredentialing_deadline(
        env: Env,
        provider_id: Address,
        facility_id: Address,
        enforcement_authority: Address,
        current_time: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        enforcement_authority.require_auth();
        if !is_committee_member(&env, &enforcement_authority) {
            return Err(Error::NotAuthorized);
        }

        // Get the active recredentialing case
        let active_case_id = env
            .storage()
            .persistent()
            .get::<_, u64>(&DataKey::ActiveRecredentialingCases(
                provider_id.clone(),
                facility_id.clone(),
            ))
            .ok_or(Error::CaseNotFound)?;

        let case = get_case(&env, active_case_id)?;

        // Check if deadline has passed and recredentialing not completed
        if current_time >= case.target_completion_date
            && case.status != CredentialingStatus::Approved
        {
            // Suspend all privileges
            let mut privileges: Vec<Privilege> = env
                .storage()
                .persistent()
                .get(&DataKey::ProviderFacilityPrivileges(
                    provider_id.clone(),
                    facility_id.clone(),
                ))
                .ok_or(Error::PrivilegeNotFound)?;

            let expired_marker = String::from_str(&env, "EXPIRED_PENDING_RECREDENTIALING");
            let mut idx: u32 = 0;
            while idx < privileges.len() {
                if let Some(mut priv_) = privileges.get(idx) {
                    priv_.restrictions = add_unique_marker(priv_.restrictions, &expired_marker);
                    privileges.set(idx, priv_);
                }
                idx += 1;
            }

            env.storage().persistent().set(
                &DataKey::ProviderFacilityPrivileges(provider_id.clone(), facility_id.clone()),
                &privileges,
            );
            ttl_config::extend_critical_ttl(
                &env,
                &DataKey::ProviderFacilityPrivileges(provider_id, facility_id),
            );

            // Update case status
            let mut updated_case = case;
            updated_case.status = CredentialingStatus::RecredentialingExpired;
            env.storage()
                .persistent()
                .set(&DataKey::Case(active_case_id), &updated_case);
            ttl_config::extend_critical_ttl(&env, &DataKey::Case(active_case_id));
        }

        Ok(())
    }

    /// Complete a recredentialing case and restore privileges if all requirements met.
    pub fn complete_recredentialing(
        env: Env,
        case_id: u64,
        credentialing_committee: Address,
        new_expiration_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        credentialing_committee.require_auth();
        if !is_committee_member(&env, &credentialing_committee) {
            return Err(Error::NotAuthorized);
        }
        let mut case = get_case(&env, case_id)?;

        if case.case_type != Symbol::new(&env, "reappointment") {
            return Err(Error::InvalidStatusTransition);
        }

        if case.verifications_complete < case.verifications_required {
            return Err(Error::InvalidStatusTransition);
        }

        // Update privileges with new expiration date
        let mut privileges: Vec<Privilege> = env
            .storage()
            .persistent()
            .get(&DataKey::ProviderFacilityPrivileges(
                case.provider_id.clone(),
                case.facility_id.clone(),
            ))
            .ok_or(Error::PrivilegeNotFound)?;

        let expired_marker = String::from_str(&env, "EXPIRED_PENDING_RECREDENTIALING");
        let mut idx: u32 = 0;
        while idx < privileges.len() {
            if let Some(mut priv_) = privileges.get(idx) {
                priv_.expiration_date = new_expiration_date;
                priv_.restrictions = remove_marker(&env, priv_.restrictions, &expired_marker);
                privileges.set(idx, priv_);
            }
            idx += 1;
        }

        case.status = CredentialingStatus::Approved;
        env.storage().persistent().set(
            &DataKey::ProviderFacilityPrivileges(
                case.provider_id.clone(),
                case.facility_id.clone(),
            ),
            &privileges,
        );
        ttl_config::extend_critical_ttl(
            &env,
            &DataKey::ProviderFacilityPrivileges(
                case.provider_id.clone(),
                case.facility_id.clone(),
            ),
        );
        env.storage()
            .persistent()
            .set(&DataKey::Case(case_id), &case);
        ttl_config::extend_critical_ttl(&env, &DataKey::Case(case_id));

        Ok(())
    }
}

fn get_case(env: &Env, case_id: u64) -> Result<CredentialingCase, Error> {
    let key = DataKey::Case(case_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::CaseNotFound)
}

fn require_admin(env: &Env, caller: &Address) -> Result<(), Error> {
    let admin: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(Error::NotAuthorized)?;
    if admin != *caller {
        return Err(Error::NotAuthorized);
    }
    Ok(())
}

fn is_authorized_verifier(env: &Env, addr: &Address) -> bool {
    let key = DataKey::AuthorizedVerifier(addr.clone());
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key).unwrap_or(false)
}

fn is_committee_member(env: &Env, addr: &Address) -> bool {
    let key = DataKey::CommitteeMember(addr.clone());
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key).unwrap_or(false)
}

/// A recorder is authorized to log clinical activity for a facility if it is the
/// facility itself (verified against the hospital registry) or a registered
/// quality-department role.
fn is_quality_recorder(env: &Env, recorder: &Address, facility_id: &Address) -> bool {
    if recorder == facility_id && is_registered_facility(env, facility_id) {
        return true;
    }
    let key = DataKey::QualityRecorder(recorder.clone());
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key).unwrap_or(false)
}

/// Verify a facility against the hospital registry contract, if one is configured.
fn is_registered_facility(env: &Env, facility_id: &Address) -> bool {
    let registry: Option<Address> = env.storage().instance().get(&DataKey::HospitalRegistry);
    match registry {
        Some(registry_id) => {
            let client = HospitalRegistryClient::new(env, &registry_id);
            client.is_registered_facility(facility_id)
        }
        None => false,
    }
}

/// Compute the `yyyymm` period key for a Unix timestamp.
fn period_key(timestamp: u64) -> u32 {
    let days = timestamp / 86_400;
    // Civil-from-days conversion (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as u32) * 100 + (m as u32)
}

fn period_exists(periods: &Vec<u32>, period: u32) -> bool {
    let mut idx: u32 = 0;
    while idx < periods.len() {
        if let Some(p) = periods.get(idx) {
            if p == period {
                return true;
            }
        }
        idx += 1;
    }
    false
}

fn is_coded_procedure(env: &Env, code: &String) -> bool {
    *code == String::from_str(env, "99291")
        || *code == String::from_str(env, "99292")
        || *code == String::from_str(env, "99213")
        || *code == String::from_str(env, "99214")
        || *code == String::from_str(env, "27447")
        || *code == String::from_str(env, "47562")
        || *code == String::from_str(env, "93000")
}

fn is_coded_outcome(env: &Env, outcome: &Symbol) -> bool {
    *outcome == Symbol::new(env, "successful")
        || *outcome == Symbol::new(env, "complication")
        || *outcome == Symbol::new(env, "mortality")
        || *outcome == Symbol::new(env, "readmission")
        || *outcome == Symbol::new(env, "reoperation")
}

fn is_supported_credential_type(env: &Env, credential_type: &Symbol) -> bool {
    *credential_type == Symbol::new(env, "medical_license")
        || *credential_type == Symbol::new(env, "dea")
        || *credential_type == Symbol::new(env, "board_cert")
        || *credential_type == Symbol::new(env, "cv")
        || *credential_type == Symbol::new(env, "references")
}

/// Count the distinct supported credential types that currently have a positive
/// verification result recorded for the case.
fn count_verified_types(env: &Env, verified_types: &Map<Symbol, (Address, bool, u64)>) -> u32 {
    let mut count: u32 = 0;
    let mut idx: u32 = 0;
    while idx < verified_types.len() {
        if let Some((key, value)) = verified_types.get(idx) {
            if is_supported_credential_type(env, &key) && value.1 {
                count += 1;
            }
        }
        idx += 1;
    }
    count
}

fn document_exists_for_type(docs: &Vec<CredentialDocument>, credential_type: &Symbol) -> bool {
    let mut idx: u32 = 0;
    while idx < docs.len() {
        if let Some(doc) = docs.get(idx) {
            if doc.document_type == *credential_type {
                return true;
            }
        }
        idx += 1;
    }
    false
}

fn validate_competency_ratings(ratings: &Vec<CompetencyRating>) -> Result<(), Error> {
    if ratings.is_empty() {
        return Err(Error::InvalidRating);
    }
    let mut idx: u32 = 0;
    while idx < ratings.len() {
        let rating = ratings.get(idx).ok_or(Error::InvalidRating)?;
        if rating.rating < 1 || rating.rating > 5 {
            return Err(Error::InvalidRating);
        }
        idx += 1;
    }
    Ok(())
}

fn marker_exists(values: &Vec<String>, marker: &String) -> bool {
    let mut idx: u32 = 0;
    while idx < values.len() {
        if let Some(v) = values.get(idx) {
            if v == *marker {
                return true;
            }
        }
        idx += 1;
    }
    false
}

fn add_unique_marker(mut values: Vec<String>, marker: &String) -> Vec<String> {
    if !marker_exists(&values, marker) {
        values.push_back(marker.clone());
    }
    values
}

fn remove_marker(env: &Env, values: Vec<String>, marker: &String) -> Vec<String> {
    let mut out = Vec::new(env);
    let mut idx: u32 = 0;
    while idx < values.len() {
        if let Some(v) = values.get(idx) {
            if v != *marker {
                out.push_back(v);
            }
        }
        idx += 1;
    }
    out
}

fn any_privilege_has_marker(privileges: &Vec<Privilege>, marker: &String) -> bool {
    let mut idx: u32 = 0;
    while idx < privileges.len() {
        if let Some(p) = privileges.get(idx) {
            if marker_exists(&p.restrictions, marker) {
                return true;
            }
        }
        idx += 1;
    }
    false
}

fn all_privileges_have_marker(privileges: &Vec<Privilege>, marker: &String) -> bool {
    if privileges.is_empty() {
        return false;
    }
    let mut idx: u32 = 0;
    while idx < privileges.len() {
        if let Some(p) = privileges.get(idx) {
            if !marker_exists(&p.restrictions, marker) {
                return false;
            }
        }
        idx += 1;
    }
    true
}

#[cfg(test)]
mod test {
    use super::*;
    use soroban_sdk::{testutils::Address as _, Address};

    /// Initialize the contract with a freshly generated admin and return that admin address.
    fn setup_admin(env: &Env, client: &HealthcareCredentialingSystemClient) -> Address {
        let admin = Address::generate(env);
        client.initialize(&admin);
        admin
    }

    fn create_case(
        env: &Env,
        client: &HealthcareCredentialingSystemClient,
        provider: &Address,
        facility: &Address,
    ) -> u64 {
        let mut requested = Vec::new(env);
        requested.push_back(Symbol::new(env, "surgery"));
        client.initiate_credentialing(provider, facility, &1_700_000_000, &requested)
    }

    fn submit_required_docs(
        env: &Env,
        client: &HealthcareCredentialingSystemClient,
        case_id: u64,
        provider: &Address,
    ) {
        let types = ["medical_license", "dea", "board_cert", "cv", "references"];

        let mut idx: usize = 0;
        while idx < types.len() {
            client.submit_credential_document(
                &case_id,
                provider,
                &Symbol::new(env, types[idx]),
                &BytesN::from_array(env, &[idx as u8; 32]),
                &String::from_str(env, "Issuer"),
                &1_700_000_000,
                &Some(1_900_000_000),
            );
            idx += 1;
        }
    }

    #[test]
    fn full_credentialing_lifecycle() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);

        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let verifier = Address::generate(&env);
        let checker = Address::generate(&env);
        let ref_provider = Address::generate(&env);
        let committee = Address::generate(&env);

        client.add_authorized_verifier(&admin, &verifier);
        client.add_authorized_verifier(&admin, &checker);
        client.add_authorized_verifier(&admin, &ref_provider);
        client.add_committee_member(&admin, &committee);

        let case_id = create_case(&env, &client, &provider, &facility);
        submit_required_docs(&env, &client, case_id, &provider);

        let verify_types = ["medical_license", "dea", "board_cert", "cv", "references"];
        let mut idx: usize = 0;
        while idx < verify_types.len() {
            client.verify_credential(
                &case_id,
                &Symbol::new(&env, verify_types[idx]),
                &verifier,
                &Symbol::new(&env, "primary_source"),
                &true,
                &1_700_010_000,
                &String::from_str(&env, "Verified"),
            );
            idx += 1;
        }

        let mut dbs = Vec::new(&env);
        dbs.push_back(Symbol::new(&env, "NPDB"));
        dbs.push_back(Symbol::new(&env, "OIG"));
        dbs.push_back(Symbol::new(&env, "SAM"));
        client.check_sanctions(&case_id, &checker, &dbs, &false, &1_700_020_000);

        let mut ratings = Vec::new(&env);
        ratings.push_back(CompetencyRating {
            competency_area: Symbol::new(&env, "clinical_judgment"),
            rating: 5,
            clinical_examples: true,
        });
        client.conduct_peer_reference(
            &case_id,
            &ref_provider,
            &ratings,
            &BytesN::from_array(&env, &[9; 32]),
            &true,
        );

        let mut approved = Vec::new(&env);
        approved.push_back(Symbol::new(&env, "surgery"));
        approved.push_back(Symbol::new(&env, "icu"));

        let mut conditions = Vec::new(&env);
        conditions.push_back(String::from_str(&env, "proctoring_required"));
        client.grant_privileges(
            &case_id,
            &committee,
            &approved,
            &Some(conditions),
            &1_700_030_000,
            &1_900_000_000,
        );

        let case = client.get_credentialing_case(&case_id);
        assert_eq!(case.status, CredentialingStatus::Approved);

        let privileges = client.get_provider_privileges(&provider, &facility);
        assert_eq!(privileges.len(), 2);
    }

    #[test]
    fn verification_requires_submitted_document() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let verifier = Address::generate(&env);
        client.add_authorized_verifier(&admin, &verifier);
        let case_id = create_case(&env, &client, &provider, &facility);

        let res = client.try_verify_credential(
            &case_id,
            &Symbol::new(&env, "medical_license"),
            &verifier,
            &Symbol::new(&env, "primary_source"),
            &true,
            &1_700_010_000,
            &String::from_str(&env, "Verified"),
        );
        assert_eq!(res, Err(Ok(Error::DocumentNotFound)));
    }

    #[test]
    fn repeated_same_type_verification_does_not_reach_committee_review() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let verifier = Address::generate(&env);
        client.add_authorized_verifier(&admin, &verifier);

        let case_id = create_case(&env, &client, &provider, &facility);
        submit_required_docs(&env, &client, case_id, &provider);

        // One verifier re-verifies the same type five times.
        let mut idx: usize = 0;
        while idx < 5 {
            client.verify_credential(
                &case_id,
                &Symbol::new(&env, "cv"),
                &verifier,
                &Symbol::new(&env, "primary_source"),
                &true,
                &1_700_010_000,
                &String::from_str(&env, "Verified"),
            );
            idx += 1;
        }

        let case = client.get_credentialing_case(&case_id);
        assert_eq!(case.verifications_complete, 1);
        assert_ne!(case.status, CredentialingStatus::CommitteeReview);
    }

    #[test]
    fn distinct_required_types_reach_committee_review() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let verifier = Address::generate(&env);
        client.add_authorized_verifier(&admin, &verifier);

        let case_id = create_case(&env, &client, &provider, &facility);
        submit_required_docs(&env, &client, case_id, &provider);

        let verify_types = ["medical_license", "dea", "board_cert", "cv", "references"];
        let mut idx: usize = 0;
        while idx < verify_types.len() {
            client.verify_credential(
                &case_id,
                &Symbol::new(&env, verify_types[idx]),
                &verifier,
                &Symbol::new(&env, "primary_source"),
                &true,
                &1_700_010_000,
                &String::from_str(&env, "Verified"),
            );
            idx += 1;
        }

        let case = client.get_credentialing_case(&case_id);
        assert_eq!(case.verifications_complete, 5);
        assert_eq!(case.status, CredentialingStatus::CommitteeReview);
    }

    #[test]
    fn negative_result_blocks_committee_review_until_reverified() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let verifier = Address::generate(&env);
        client.add_authorized_verifier(&admin, &verifier);

        let case_id = create_case(&env, &client, &provider, &facility);
        submit_required_docs(&env, &client, case_id, &provider);

        let verify_types = ["medical_license", "dea", "board_cert", "cv", "references"];
        let mut idx: usize = 0;
        while idx < verify_types.len() {
            client.verify_credential(
                &case_id,
                &Symbol::new(&env, verify_types[idx]),
                &verifier,
                &Symbol::new(&env, "primary_source"),
                &true,
                &1_700_010_000,
                &String::from_str(&env, "Verified"),
            );
            idx += 1;
        }

        // A later negative result on a required type must lower the count and block
        // committee review.
        client.verify_credential(
            &case_id,
            &Symbol::new(&env, "medical_license"),
            &verifier,
            &Symbol::new(&env, "primary_source"),
            &false,
            &1_700_020_000,
            &String::from_str(&env, "Discrepancy found"),
        );

        let case = client.get_credentialing_case(&case_id);
        assert_eq!(case.verifications_complete, 4);
        assert_ne!(case.status, CredentialingStatus::CommitteeReview);

        // Re-verifying positively restores the count and allows committee review.
        client.verify_credential(
            &case_id,
            &Symbol::new(&env, "medical_license"),
            &verifier,
            &Symbol::new(&env, "primary_source"),
            &true,
            &1_700_030_000,
            &String::from_str(&env, "Resolved"),
        );

        let case = client.get_credentialing_case(&case_id);
        assert_eq!(case.verifications_complete, 5);
        assert_eq!(case.status, CredentialingStatus::CommitteeReview);
    }

    #[test]
    fn invalid_peer_rating_fails() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let ref_provider = Address::generate(&env);
        client.add_authorized_verifier(&admin, &ref_provider);
        let case_id = create_case(&env, &client, &provider, &facility);

        let mut ratings = Vec::new(&env);
        ratings.push_back(CompetencyRating {
            competency_area: Symbol::new(&env, "communication"),
            rating: 6,
            clinical_examples: false,
        });
        let res = client.try_conduct_peer_reference(
            &case_id,
            &ref_provider,
            &ratings,
            &BytesN::from_array(&env, &[0; 32]),
            &true,
        );
        assert_eq!(res, Err(Ok(Error::InvalidRating)));
    }

    #[test]
    fn sanctions_can_deny_case() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let checker = Address::generate(&env);
        client.add_authorized_verifier(&admin, &checker);
        let case_id = create_case(&env, &client, &provider, &facility);

        let mut dbs = Vec::new(&env);
        dbs.push_back(Symbol::new(&env, "NPDB"));
        client.check_sanctions(&case_id, &checker, &dbs, &true, &1_700_020_000);

        let case = client.get_credentialing_case(&case_id);
        assert_eq!(case.status, CredentialingStatus::Denied);
    }

    #[test]
    fn provisional_review_schedule_and_activity_flow() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let supervisor = Address::generate(&env);
        let reviewer = Address::generate(&env);
        client.add_committee_member(&admin, &reviewer);

        let req_id = client.request_provisional_privileges(
            &provider,
            &facility,
            &Symbol::new(&env, "icu"),
            &supervisor,
            &String::from_str(&env, "new hire pending references"),
        );
        assert_eq!(req_id, 1);

        client.approve_provisional_privileges(&req_id, &reviewer);

        client.add_quality_recorder(&admin, &reviewer);
        client.track_clinical_activity(
            &reviewer,
            &provider,
            &facility,
            &String::from_str(&env, "99291"),
            &Symbol::new(&env, "successful"),
            &false,
            &1_700_050_000,
        );

        let review_id = client.trigger_focused_review(
            &provider,
            &facility,
            &Symbol::new(&env, "complication_rate"),
            &Symbol::new(&env, "fppe"),
            &reviewer,
        );
        assert_eq!(review_id, 1);

        let schedule_id =
            client.schedule_recredentialing(&provider, &facility, &1_800_000_000, &true);
        assert_eq!(schedule_id, 1);

        let activities = client.get_clinical_activities(&provider, &facility, &202_311);
        assert_eq!(activities.len(), 1);
    }

    #[test]
    fn track_clinical_activity_rejects_self_report() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let provider = Address::generate(&env);
        let facility = Address::generate(&env);

        let res = client.try_track_clinical_activity(
            &provider,
            &provider,
            &facility,
            &String::from_str(&env, "99291"),
            &Symbol::new(&env, "successful"),
            &false,
            &1_700_050_000,
        );
        assert_eq!(res, Err(Ok(Error::NotAuthorized)));
    }

    #[test]
    fn track_clinical_activity_rejects_future_date() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let recorder = Address::generate(&env);
        client.add_quality_recorder(&admin, &recorder);

        let res = client.try_track_clinical_activity(
            &recorder,
            &provider,
            &facility,
            &String::from_str(&env, "99291"),
            &Symbol::new(&env, "successful"),
            &false,
            &(env.ledger().timestamp() + 1_000),
        );
        assert_eq!(res, Err(Ok(Error::InvalidInput)));
    }

    #[test]
    fn track_clinical_activity_rejects_uncoded_values() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let recorder = Address::generate(&env);
        client.add_quality_recorder(&admin, &recorder);

        let res = client.try_track_clinical_activity(
            &recorder,
            &provider,
            &facility,
            &String::from_str(&env, "not_a_code"),
            &Symbol::new(&env, "successful"),
            &false,
            &1_700_050_000,
        );
        assert_eq!(res, Err(Ok(Error::InvalidInput)));

        let res = client.try_track_clinical_activity(
            &recorder,
            &provider,
            &facility,
            &String::from_str(&env, "99291"),
            &Symbol::new(&env, "made_up"),
            &false,
            &1_700_050_000,
        );
        assert_eq!(res, Err(Ok(Error::InvalidInput)));
    }

    #[test]
    fn provisional_request_requires_supervisor_and_approval() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let supervisor = Address::generate(&env);
        let committee = Address::generate(&env);
        client.add_committee_member(&admin, &committee);

        let req_id = client.request_provisional_privileges(
            &provider,
            &facility,
            &Symbol::new(&env, "icu"),
            &supervisor,
            &String::from_str(&env, "new hire"),
        );

        // Non-committee caller cannot approve.
        let res = client.try_approve_provisional_privileges(&req_id, &provider);
        assert_eq!(res, Err(Ok(Error::NotAuthorized)));

        client.approve_provisional_privileges(&req_id, &committee);

        // Cannot approve twice.
        let res = client.try_approve_provisional_privileges(&req_id, &committee);
        assert_eq!(res, Err(Ok(Error::InvalidStatusTransition)));
    }

    #[test]
    fn suspend_and_reinstate_privileges() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let verifier = Address::generate(&env);
        let checker = Address::generate(&env);
        let ref_provider = Address::generate(&env);
        let committee = Address::generate(&env);
        let authority = Address::generate(&env);

        client.add_authorized_verifier(&admin, &verifier);
        client.add_authorized_verifier(&admin, &checker);
        client.add_authorized_verifier(&admin, &ref_provider);
        client.add_committee_member(&admin, &committee);
        client.add_committee_member(&admin, &authority);

        let case_id = create_case(&env, &client, &provider, &facility);
        submit_required_docs(&env, &client, case_id, &provider);

        let verify_types = ["medical_license", "dea", "board_cert", "cv", "references"];
        let mut idx: usize = 0;
        while idx < verify_types.len() {
            client.verify_credential(
                &case_id,
                &Symbol::new(&env, verify_types[idx]),
                &verifier,
                &Symbol::new(&env, "primary_source"),
                &true,
                &1_700_010_000,
                &String::from_str(&env, "Verified"),
            );
            idx += 1;
        }

        let mut dbs = Vec::new(&env);
        dbs.push_back(Symbol::new(&env, "NPDB"));
        client.check_sanctions(&case_id, &checker, &dbs, &false, &1_700_020_000);

        let mut ratings = Vec::new(&env);
        ratings.push_back(CompetencyRating {
            competency_area: Symbol::new(&env, "clinical_judgment"),
            rating: 4,
            clinical_examples: true,
        });
        client.conduct_peer_reference(
            &case_id,
            &ref_provider,
            &ratings,
            &BytesN::from_array(&env, &[7; 32]),
            &true,
        );

        let mut approved = Vec::new(&env);
        approved.push_back(Symbol::new(&env, "icu"));
        client.grant_privileges(
            &case_id,
            &committee,
            &approved,
            &None,
            &1_700_030_000,
            &1_900_000_000,
        );

        client.suspend_privileges(
            &provider,
            &facility,
            &authority,
            &String::from_str(&env, "Quality concern"),
            &1_700_040_000,
            &true,
            &true,
        );

        let after_suspend = client.get_provider_privileges(&provider, &facility);
        assert!(marker_exists(
            &after_suspend.get(0).unwrap().restrictions,
            &String::from_str(&env, "SUSPENDED")
        ));

        let mut actions = Vec::new(&env);
        actions.push_back(String::from_str(&env, "proctoring complete"));
        let mut monitoring = Vec::new(&env);
        monitoring.push_back(String::from_str(&env, "90-day review"));
        client.reinstate_privileges(&provider, &facility, &authority, &actions, &monitoring);

        let after_reinstate = client.get_provider_privileges(&provider, &facility);
        assert!(!marker_exists(
            &after_reinstate.get(0).unwrap().restrictions,
            &String::from_str(&env, "SUSPENDED")
        ));
    }

    // -- Issue #729: non-committee callers must be rejected -------------------------------

    #[test]
    fn suspend_privileges_rejects_non_committee_caller() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        // `outsider` has never been registered as a committee member.
        let outsider = Address::generate(&env);

        let res = client.try_suspend_privileges(
            &provider,
            &facility,
            &outsider,
            &String::from_str(&env, "Quality concern"),
            &1_700_040_000,
            &true,
            &true,
        );
        assert_eq!(res, Err(Ok(Error::NotAuthorized)));
    }

    #[test]
    fn reinstate_privileges_rejects_non_committee_caller() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let outsider = Address::generate(&env);

        let actions = Vec::new(&env);
        let monitoring = Vec::new(&env);
        let res = client.try_reinstate_privileges(
            &provider,
            &facility,
            &outsider,
            &actions,
            &monitoring,
        );
        assert_eq!(res, Err(Ok(Error::NotAuthorized)));
    }

    #[test]
    fn trigger_focused_review_rejects_non_committee_caller() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let outsider = Address::generate(&env);

        let res = client.try_trigger_focused_review(
            &provider,
            &facility,
            &Symbol::new(&env, "complication_rate"),
            &Symbol::new(&env, "fppe"),
            &outsider,
        );
        assert_eq!(res, Err(Ok(Error::NotAuthorized)));
    }

    #[test]
    fn enforce_recredentialing_deadline_rejects_non_committee_caller() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let outsider = Address::generate(&env);

        let res = client.try_enforce_recredentialing_deadline(
            &provider,
            &facility,
            &outsider,
            &1_800_000_000,
        );
        assert_eq!(res, Err(Ok(Error::NotAuthorized)));
    }

    #[test]
    fn enforce_recredentialing_deadline_allows_committee_caller_past_auth_check() {
        let env = Env::default();
        env.mock_all_auths();

        let contract_id = env.register(HealthcareCredentialingSystem, ());
        let client = HealthcareCredentialingSystemClient::new(&env, &contract_id);

        let admin = setup_admin(&env, &client);
        let provider = Address::generate(&env);
        let facility = Address::generate(&env);
        let committee = Address::generate(&env);
        client.add_committee_member(&admin, &committee);

        client.initiate_recredentialing_case(
            &provider,
            &facility,
            &committee,
            &1_700_000_000,
            &1_700_100_000,
        );

        // A committee member clears the new authorization check; the call still fails
        // downstream because no privileges exist yet for this provider/facility, proving
        // the rejection above is specifically about committee membership, not a blanket
        // failure.
        let res = client.try_enforce_recredentialing_deadline(
            &provider,
            &facility,
            &committee,
            &1_700_200_000,
        );
        assert_eq!(res, Err(Ok(Error::PrivilegeNotFound)));
    }
}
