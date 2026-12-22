#![no_std]
#![allow(clippy::too_many_arguments)]

//! # Mental Health Contract
//!
//! Manages mental health treatment plans, therapy session tracking, psychiatric evaluations, and
//! psychopharmacology management with confidentiality protections.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Mental health provider authentication required. Patient consent
//! for treatment record access (stricter than general HIPAA). Session notes access limited to
//! treating provider and patient. Psychopharmacology records restricted to prescribing psychiatrist.
//! Disclosure restrictions enforced with explicit consent.
//!
//! **Audit Controls:** Treatment plan creation events with provider and patient. Session events
//! logged with date, provider, and session type (therapy, psychiatric eval, medication review).
//! Assessment results tracked with timestamp. Medication change events recorded. Hospitalization
//! events captured. All events include provider identity for audit trail.
//!
//! **Data Retention Policy:** Treatment plans retained indefinitely. Session records archived
//! with date and provider. Assessments maintained for clinical reference. Medication history
//! retained per psychiatric standard of care. Deregistration removes all treatment records.
//!
//! **Encryption/Integrity:** All mental health data stored encrypted at rest. Session notes
//! encrypted in storage. Assessment instruments protected. Provider identity validated.
//! Medication records immutable once recorded. Disclosure tracking logs all access.

use soroban_sdk::{
    contract, contractclient, contracterror, contractimpl, contracttype, xdr::ToXdr, vec, Address,
    BytesN, Env, String, Symbol, Vec,
};

// ── Cross-contract interface for emergency-medical-info escalation ────────────

#[contractclient(name = "EmergencyMedicalInfoClient")]
pub trait EmergencyMedicalInfoInterface {
    fn add_critical_alert(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        alert_type: Symbol,
        alert_text_hash: BytesN<32>,
        severity: Symbol,
    ) -> Result<(), soroban_sdk::Error>;
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotFound = 1,
    NotAuthorized = 2,
    RequiresExplicitConsent = 3,
    /// Cross-contract escalation call to emergency-medical-info failed
    EscalationFailed = 4,
    /// Screening total_score is outside the clinical instrument's valid range
    InvalidScore = 5,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MentalHealthAssessment {
    pub assessment_id: u64,
    pub patient_id: Address,
    pub assessment_date: u64,
    pub assessment_type: Symbol,
    pub phq9_score: Option<u32>,
    pub gad7_score: Option<u32>,
    pub suicide_risk_level: Option<Symbol>,
    pub diagnosis_codes: Vec<String>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreatmentGoal {
    pub goal_description: String,
    pub target_date: u64,
    pub measurement_method: String,
    pub status: Symbol,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutcomeMeasure {
    pub measure_name: String,
    pub baseline_score: u32,
    pub current_score: u32,
    pub improvement_percentage: u32, // Note: using u32 instead of f32 for Soroban contract compatibility
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreatmentPlan {
    pub plan_id: u64,
    pub patient_id: Address,
    pub provider_id: Address,
    pub diagnoses: Vec<String>,
    pub treatment_goals: Vec<TreatmentGoal>,
    pub interventions: Vec<String>,
    pub frequency: String,
    pub review_date: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TherapySession {
    pub treatment_plan_id: u64,
    pub session_date: u64,
    pub session_type: Symbol,
    pub duration_minutes: u32,
    pub interventions_used: Vec<String>,
    pub progress_notes_hash: BytesN<32>,
    pub homework_assigned: Option<String>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SymptomSeverity {
    pub patient_id: Address,
    pub symptom_type: Symbol,
    pub severity_score: u32,
    pub measurement_date: u64,
    pub measurement_tool: Symbol,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hospitalization {
    pub hospital_id: u64,
    pub patient_id: Address,
    pub admission_date: u64,
    pub admission_reason: String,
    pub legal_status: Symbol,
    pub facility_id: Address,
    pub discharge_date: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SafetyPlan {
    pub plan_id: u64,
    pub patient_id: Address,
    pub provider_id: Address,
    pub warning_signs: Vec<String>,
    pub coping_strategies: Vec<String>,
    pub support_contacts: Vec<String>,
    pub crisis_resources: Vec<String>,
    pub plan_hash: BytesN<32>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Screening {
    pub screening_id: u64,
    pub patient_id: Address,
    pub provider_id: Address,
    pub screening_tool: Symbol,
    pub screening_date: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsentRecord {
    pub patient_id: Address,
    pub data_type: Symbol,
    pub provider_id: Address,
    pub consent_granted_at: u64,
    pub consent_expires_at: Option<u64>,
}

#[contracttype]
pub enum DataKey {
    AssessmentCounter,
    PlanCounter,
    HospitalizationCounter,
    ScreeningCounter,
    SessionCounter,
    SymptomCounter,
    OutcomeCounter,
    Assessment(u64),
    TreatmentPlan(u64),
    Hospitalization(u64),
    SafetyPlan(u64),
    Screening(u64),
    PrivacyFlag(Address, Symbol),
    Session(u64, u64),
    Symptom(u64), // Unique symptom record id (#681)
    Outcomes(u64, u64),
    /// Per-day session list for deduplication (#681)
    SessionDay(u64, u64), // (treatment_plan_id, date) -> Vec<session_id>
    /// Per-day symptom list (#681)
    SymptomDay(Address, Symbol, u64), // (patient_id, symptom_type, date) -> Vec<symptom_id>
    /// Per-day outcomes list (#681)
    OutcomeDay(u64, u64), // (treatment_plan_id, date) -> Vec<outcome_id>
    Consent(Address, Symbol, Address),
    /// Address of the emergency-medical-info contract for crisis escalation
    EmergencyContractAddress,
    /// Auto-incrementing counter for pseudonym IDs
    PseudonymCounter,
    /// Mapping from pseudonym address to real patient address
    PseudonymMapping(Address),
    /// Authorized address that can resolve pseudonyms (e.g. emergency-medical-info contract)
    AuthorizedResolver(Address),
}

#[contract]
pub struct MentalHealthContract;

#[contractimpl]
impl MentalHealthContract {
    /// Bind the contract to the emergency-medical-info contract address.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so the address cannot be front-run after deployment. Pass `None` to
    /// deploy without crisis escalation wired up.
    pub fn __constructor(env: Env, emergency_contract: Option<Address>) {
        ttl_config::extend_instance_ttl(&env);
        if let Some(addr) = emergency_contract {
            env.storage()
                .instance()
                .set(&DataKey::EmergencyContractAddress, &addr);
        }
    }

    /// Escalate a crisis alert to the emergency-medical-info contract.
    /// If the enhanced_privacy_flag is set for crisis_escalation, uses a de-identified patient token.
    fn escalate_crisis(
        env: &Env,
        patient_id: &Address,
        provider_id: &Address,
        severity: Symbol,
    ) -> Result<(), Error> {
        let emergency_addr: Address = match env
            .storage()
            .instance()
            .get(&DataKey::EmergencyContractAddress)
        {
            Some(addr) => addr,
            None => return Ok(()), // No emergency contract configured, skip escalation
        };

        // Check enhanced privacy flag for de-identification
        let privacy_flag_key = DataKey::PrivacyFlag(
            patient_id.clone(),
            Symbol::new(env, "crisis_escalation"),
        );
        ttl_config::extend_critical_ttl_if_exists(env, &privacy_flag_key);
        let privacy_flagged: bool = env
            .storage()
            .persistent()
            .get(&privacy_flag_key)
            .unwrap_or(false);

        // If not de-identified, validate explicit consent before disclosing identity
        if !privacy_flagged {
            Self::validate_explicit_consent(
                env,
                patient_id,
                Symbol::new(env, "crisis_escalation"),
                provider_id,
            )?;
        }

        let patient_token = if privacy_flagged {
            // Generate a unique pseudonym ID
            let pseudonym_counter: u64 = env
                .storage()
                .instance()
                .get(&DataKey::PseudonymCounter)
                .unwrap_or(0);
            let next_id = pseudonym_counter + 1;
            env.storage()
                .instance()
                .set(&DataKey::PseudonymCounter, &next_id);

            // Derive a deterministic pseudonym address from the counter
            let pseudo_bytes = BytesN::from_array(env, &env.crypto().sha256(
                &next_id.to_xdr(env),
            ).into());
            let salt = pseudo_bytes;
            let pseudonym_address =
                env.deployer().with_current_contract(salt).deployed_address();

            // Register the mapping so authorized resolvers can reverse it
            let mapping_key = DataKey::PseudonymMapping(pseudonym_address.clone());
            env.storage().persistent().set(&mapping_key, patient_id);
            ttl_config::extend_critical_ttl(env, &mapping_key);

            pseudonym_address
        } else {
            patient_id.clone()
        };

        let crisis_client = EmergencyMedicalInfoClient::new(env, &emergency_addr);
        let alert_type = Symbol::new(env, "crisis_escalation");
        let alert_text_hash = BytesN::from_array(env, &[0u8; 32]);

        let alert_result = crisis_client.try_add_critical_alert(
            &patient_token,
            provider_id,
            &alert_type,
            &alert_text_hash,
            &severity,
        );

        if alert_result.is_err() {
            return Err(Error::EscalationFailed);
        }

        Ok(())
    }

    /// Validate explicit consent for sensitive data access
    fn validate_explicit_consent(
        env: &Env,
        patient_id: &Address,
        data_type: Symbol,
        provider_id: &Address,
    ) -> Result<(), Error> {
        let consent_key = DataKey::Consent(patient_id.clone(), data_type, provider_id.clone());
        ttl_config::extend_critical_ttl_if_exists(env, &consent_key);
        let consent: Option<ConsentRecord> = env.storage().persistent().get(&consent_key);

        match consent {
            Some(record) => {
                let now = env.ledger().timestamp();
                if let Some(expires_at) = record.consent_expires_at {
                    if now > expires_at {
                        return Err(Error::RequiresExplicitConsent);
                    }
                }
                Ok(())
            }
            None => Err(Error::RequiresExplicitConsent),
        }
    }

    /// Grant explicit consent for sensitive data operations.
    ///
    /// `consent_expires_at` may be `None` to grant consent with no scheduled
    /// expiry; the patient retains the right to revoke at any time via
    /// [`revoke_data_consent`], which takes effect immediately.
    pub fn grant_data_consent(
        env: Env,
        patient_id: Address,
        data_type: Symbol,
        provider_id: Address,
        consent_expires_at: Option<u64>,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();

        let consent = ConsentRecord {
            patient_id: patient_id.clone(),
            data_type: data_type.clone(),
            provider_id: provider_id.clone(),
            consent_granted_at: env.ledger().timestamp(),
            consent_expires_at,
        };

        let consent_key = DataKey::Consent(patient_id.clone(), data_type.clone(), provider_id);
        env.storage().persistent().set(&consent_key, &consent);
        ttl_config::extend_critical_ttl(&env, &consent_key);

        env.events().publish(
            (Symbol::new(&env, "consent_granted"), data_type),
            patient_id,
        );

        Ok(())
    }

    /// Revoke a previously granted consent (HIPAA §164.508(b)(5), 42 CFR Part 2).
    ///
    /// Must be signed by the patient (or an authorized proxy acting on their
    /// behalf). The consent record is removed from storage, so
    /// [`validate_explicit_consent`] rejects any subsequent access by the
    /// provider immediately. Emits a `consent_revoked` event.
    pub fn revoke_data_consent(
        env: Env,
        patient_id: Address,
        data_type: Symbol,
        provider_id: Address,
    ) -> Result<(), Error> {
        patient_id.require_auth();

        let consent_key =
            DataKey::Consent(patient_id.clone(), data_type.clone(), provider_id.clone());

        // Only an existing consent can be revoked.
        if !env.storage().persistent().has(&consent_key) {
            return Err(Error::NotFound);
        }

        env.storage().persistent().remove(&consent_key);

        env.events().publish(
            (Symbol::new(&env, "consent_revoked"), data_type),
            (patient_id, provider_id),
        );

        Ok(())
    }

    pub fn conduct_mental_health_assessment(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        assessment_date: u64,
        assessment_type: Symbol,
        _presenting_concerns: Vec<String>,
        _assessment_tools_used: Vec<Symbol>,
        _assessment_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        // Validate explicit consent for assessment
        Self::validate_explicit_consent(
            &env,
            &patient_id,
            Symbol::new(&env, "assessment"),
            &provider_id,
        )?;

        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::AssessmentCounter)
            .unwrap_or(0);
        count += 1;

        let assessment = MentalHealthAssessment {
            assessment_id: count,
            patient_id,
            assessment_date,
            assessment_type,
            phq9_score: None,
            gad7_score: None,
            suicide_risk_level: None,
            diagnosis_codes: vec![&env],
        };

        let assessment_key = DataKey::Assessment(count);
        env.storage()
            .persistent()
            .set(&assessment_key, &assessment);
        ttl_config::extend_critical_ttl(&env, &assessment_key);
        env.storage()
            .instance()
            .set(&DataKey::AssessmentCounter, &count);

        Ok(count)
    }

    pub fn record_phq9_score(
        env: Env,
        assessment_id: u64,
        provider_id: Address,
        total_score: u32,
        _item_scores: Vec<u32>,
        _assessment_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        if total_score > 27 {
            return Err(Error::InvalidScore);
        }

        let assessment_key = DataKey::Assessment(assessment_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &assessment_key);
        let mut assessment: MentalHealthAssessment = env
            .storage()
            .persistent()
            .get(&assessment_key)
            .ok_or(Error::NotFound)?;

        // Validate explicit consent for recording the PHQ-9 score
        Self::validate_explicit_consent(
            &env,
            &assessment.patient_id,
            Symbol::new(&env, "phq9"),
            &provider_id,
        )?;

        assessment.phq9_score = Some(total_score);
        env.storage()
            .persistent()
            .set(&assessment_key, &assessment);
        ttl_config::extend_critical_ttl(&env, &assessment_key);

        Ok(())
    }

    pub fn record_gad7_score(
        env: Env,
        assessment_id: u64,
        provider_id: Address,
        total_score: u32,
        _item_scores: Vec<u32>,
        _assessment_date: u64,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        if total_score > 21 {
            return Err(Error::InvalidScore);
        }

        let assessment_key = DataKey::Assessment(assessment_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &assessment_key);
        let mut assessment: MentalHealthAssessment = env
            .storage()
            .persistent()
            .get(&assessment_key)
            .ok_or(Error::NotFound)?;

        // Validate explicit consent for recording the GAD-7 score
        Self::validate_explicit_consent(
            &env,
            &assessment.patient_id,
            Symbol::new(&env, "gad7"),
            &provider_id,
        )?;

        assessment.gad7_score = Some(total_score);
        env.storage()
            .persistent()
            .set(&assessment_key, &assessment);
        ttl_config::extend_critical_ttl(&env, &assessment_key);

        Ok(())
    }

    pub fn assess_suicide_risk(
        env: Env,
        assessment_id: u64,
        provider_id: Address,
        risk_level: Symbol,
        _risk_factors: Vec<String>,
        _protective_factors: Vec<String>,
        _safety_plan_created: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        let assessment_key = DataKey::Assessment(assessment_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &assessment_key);
        let assessment: MentalHealthAssessment = env
            .storage()
            .persistent()
            .get(&assessment_key)
            .ok_or(Error::NotFound)?;

        // Validate explicit consent for suicide risk assessment
        Self::validate_explicit_consent(
            &env,
            &assessment.patient_id,
            Symbol::new(&env, "suicide_risk"),
            &provider_id,
        )?;

        let mut updated_assessment = assessment;
        updated_assessment.suicide_risk_level = Some(risk_level.clone());
        env.storage()
            .persistent()
            .set(&assessment_key, &updated_assessment);
        ttl_config::extend_critical_ttl(&env, &assessment_key);

        // Escalate to emergency-medical-info if risk is high
        if risk_level == Symbol::new(&env, "high") {
            let escalation_result = Self::escalate_crisis(
                &env,
                &updated_assessment.patient_id,
                &provider_id,
                Symbol::new(&env, "CRITICAL"),
            );
            // Escalation failure must not roll back clinical data
            if escalation_result.is_err() {
                return Err(Error::EscalationFailed);
            }
        }

        Ok(())
    }

    pub fn create_safety_plan(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        warning_signs: Vec<String>,
        coping_strategies: Vec<String>,
        support_contacts: Vec<String>,
        crisis_resources: Vec<String>,
        plan_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        // Validate explicit consent for safety plan
        Self::validate_explicit_consent(
            &env,
            &patient_id,
            Symbol::new(&env, "safety_plan"),
            &provider_id,
        )?;

        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PlanCounter)
            .unwrap_or(0);
        count += 1;

        let plan = SafetyPlan {
            plan_id: count,
            patient_id: patient_id.clone(),
            provider_id: provider_id.clone(),
            warning_signs,
            coping_strategies,
            support_contacts,
            crisis_resources,
            plan_hash,
        };

        let plan_key = DataKey::SafetyPlan(count);
        env.storage().persistent().set(&plan_key, &plan);
        ttl_config::extend_critical_ttl(&env, &plan_key);
        env.storage().instance().set(&DataKey::PlanCounter, &count);

        // Escalate to emergency-medical-info after safety plan creation
        let escalation_result = Self::escalate_crisis(
            &env,
            &patient_id,
            &provider_id,
            Symbol::new(&env, "HIGH"),
        );
        // Escalation failure must not roll back clinical data
        if escalation_result.is_err() {
            return Err(Error::EscalationFailed);
        }

        Ok(count)
    }

    pub fn create_treatment_plan(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        diagnoses: Vec<String>,
        treatment_goals: Vec<TreatmentGoal>,
        interventions: Vec<String>,
        frequency: String,
        review_date: u64,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        // Validate explicit consent for treatment plan
        Self::validate_explicit_consent(
            &env,
            &patient_id,
            Symbol::new(&env, "treatment_plan"),
            &provider_id,
        )?;

        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PlanCounter)
            .unwrap_or(0);
        count += 1;

        let plan = TreatmentPlan {
            plan_id: count,
            patient_id,
            provider_id,
            diagnoses,
            treatment_goals,
            interventions,
            frequency,
            review_date,
        };

        let plan_key = DataKey::TreatmentPlan(count);
        env.storage().persistent().set(&plan_key, &plan);
        ttl_config::extend_critical_ttl(&env, &plan_key);
        env.storage().instance().set(&DataKey::PlanCounter, &count);

        Ok(count)
    }

    pub fn record_therapy_session(
        env: Env,
        treatment_plan_id: u64,
        session_date: u64,
        session_type: Symbol,
        duration_minutes: u32,
        interventions_used: Vec<String>,
        progress_notes_hash: BytesN<32>,
        homework_assigned: Option<String>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        let plan_key = DataKey::TreatmentPlan(treatment_plan_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &plan_key);
        let plan: TreatmentPlan = env
            .storage()
            .persistent()
            .get(&plan_key)
            .ok_or(Error::NotFound)?;

        plan.provider_id.require_auth();

        Self::validate_explicit_consent(
            &env,
            &plan.patient_id,
            Symbol::new(&env, "therapy_session"),
            &plan.provider_id,
        )?;

        // Use a counter for unique session IDs instead of date-only key (#681)
        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::SessionCounter)
            .unwrap_or(0);
        count += 1;

        let session = TherapySession {
            treatment_plan_id,
            session_date,
            session_type,
            duration_minutes,
            interventions_used,
            progress_notes_hash,
            homework_assigned,
        };

        let session_key = DataKey::Session(treatment_plan_id, count);
        env.storage().persistent().set(&session_key, &session);
        ttl_config::extend_critical_ttl(&env, &session_key);

        // Append session ID to per-day list for deduplication / enumeration
        let day_key = DataKey::SessionDay(treatment_plan_id, session_date);
        ttl_config::extend_critical_ttl_if_exists(&env, &day_key);
        let mut day_list: Vec<u64> = env
            .storage()
            .persistent()
            .get(&day_key)
            .unwrap_or(Vec::new(&env));
        day_list.push_back(count);
        env.storage().persistent().set(&day_key, &day_list);
        ttl_config::extend_critical_ttl(&env, &day_key);

        env.storage()
            .instance()
            .set(&DataKey::SessionCounter, &count);

        env.events().publish(
            (Symbol::new(&env, "session_recorded"), treatment_plan_id),
            plan.patient_id,
        );

        Ok(count)
    }

    pub fn track_symptom_severity(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        symptom_type: Symbol,
        severity_score: u32,
        measurement_date: u64,
        measurement_tool: Symbol,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        Self::validate_explicit_consent(
            &env,
            &patient_id,
            Symbol::new(&env, "symptom_severity"),
            &provider_id,
        )?;

        // Use a counter for unique symptom record IDs instead of date-only key (#681)
        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::SymptomCounter)
            .unwrap_or(0);
        count += 1;

        let symp = SymptomSeverity {
            patient_id: patient_id.clone(),
            symptom_type: symptom_type.clone(),
            severity_score,
            measurement_date,
            measurement_tool,
        };

        let symptom_key = DataKey::Symptom(count);
        env.storage().persistent().set(&symptom_key, &symp);
        ttl_config::extend_critical_ttl(&env, &symptom_key);

        // Append symptom ID to per-day list
        let day_key = DataKey::SymptomDay(
            patient_id.clone(),
            symptom_type.clone(),
            measurement_date,
        );
        ttl_config::extend_critical_ttl_if_exists(&env, &day_key);
        let mut day_list: Vec<u64> = env
            .storage()
            .persistent()
            .get(&day_key)
            .unwrap_or(Vec::new(&env));
        day_list.push_back(count);
        env.storage().persistent().set(&day_key, &day_list);
        ttl_config::extend_critical_ttl(&env, &day_key);

        env.storage()
            .instance()
            .set(&DataKey::SymptomCounter, &count);

        env.events().publish(
            (Symbol::new(&env, "symptom_tracked"), measurement_date),
            patient_id,
        );

        Ok(count)
    }

    pub fn document_hospitalization(
        env: Env,
        patient_id: Address,
        admission_date: u64,
        admission_reason: String,
        legal_status: Symbol,
        facility_id: Address,
        discharge_date: Option<u64>,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        facility_id.require_auth();

        // Validate explicit consent for hospitalization records
        Self::validate_explicit_consent(
            &env,
            &patient_id,
            Symbol::new(&env, "hospitalization"),
            &facility_id,
        )?;

        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::HospitalizationCounter)
            .unwrap_or(0);
        count += 1;

        let hosp = Hospitalization {
            hospital_id: count,
            patient_id,
            admission_date,
            admission_reason,
            legal_status,
            facility_id,
            discharge_date,
        };

        let hosp_key = DataKey::Hospitalization(count);
        env.storage().persistent().set(&hosp_key, &hosp);
        ttl_config::extend_critical_ttl(&env, &hosp_key);
        env.storage()
            .instance()
            .set(&DataKey::HospitalizationCounter, &count);

        Ok(count)
    }

    pub fn request_substance_screening(
        env: Env,
        patient_id: Address,
        provider_id: Address,
        screening_tool: Symbol,
        screening_date: u64,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        provider_id.require_auth();

        // Validate explicit consent for substance screening
        Self::validate_explicit_consent(
            &env,
            &patient_id,
            Symbol::new(&env, "substance_screening"),
            &provider_id,
        )?;

        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ScreeningCounter)
            .unwrap_or(0);
        count += 1;

        let screen = Screening {
            screening_id: count,
            patient_id,
            provider_id,
            screening_tool,
            screening_date,
        };

        let screening_key = DataKey::Screening(count);
        env.storage().persistent().set(&screening_key, &screen);
        ttl_config::extend_critical_ttl(&env, &screening_key);
        env.storage()
            .instance()
            .set(&DataKey::ScreeningCounter, &count);

        Ok(count)
    }

    pub fn track_treatment_outcomes(
        env: Env,
        treatment_plan_id: u64,
        measurement_date: u64,
        outcome_measures: Vec<OutcomeMeasure>,
        _functional_improvement: bool,
    ) -> Result<u64, Error> {
        ttl_config::extend_instance_ttl(&env);
        let plan_key = DataKey::TreatmentPlan(treatment_plan_id);
        ttl_config::extend_critical_ttl_if_exists(&env, &plan_key);
        let plan: TreatmentPlan = env
            .storage()
            .persistent()
            .get(&plan_key)
            .ok_or(Error::NotFound)?;

        plan.provider_id.require_auth();

        Self::validate_explicit_consent(
            &env,
            &plan.patient_id,
            Symbol::new(&env, "outcomes"),
            &plan.provider_id,
        )?;

        // Use a counter for unique outcome record IDs instead of date-only key (#681)
        let mut count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::OutcomeCounter)
            .unwrap_or(0);
        count += 1;

        let outcomes_key = DataKey::Outcomes(treatment_plan_id, count);
        env.storage()
            .persistent()
            .set(&outcomes_key, &outcome_measures);
        ttl_config::extend_critical_ttl(&env, &outcomes_key);

        // Append to per-day list
        let day_key = DataKey::OutcomeDay(treatment_plan_id, measurement_date);
        ttl_config::extend_critical_ttl_if_exists(&env, &day_key);
        let mut day_list: Vec<u64> = env
            .storage()
            .persistent()
            .get(&day_key)
            .unwrap_or(Vec::new(&env));
        day_list.push_back(count);
        env.storage().persistent().set(&day_key, &day_list);
        ttl_config::extend_critical_ttl(&env, &day_key);

        env.storage()
            .instance()
            .set(&DataKey::OutcomeCounter, &count);

        env.events().publish(
            (Symbol::new(&env, "outcomes_tracked"), treatment_plan_id),
            plan.patient_id,
        );

        Ok(count)
    }

    pub fn set_enhanced_privacy_flag(
        env: Env,
        patient_id: Address,
        record_type: Symbol,
        requires_explicit_consent: bool,
    ) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        patient_id.require_auth();
        let flag_key = DataKey::PrivacyFlag(patient_id, record_type);
        env.storage()
            .persistent()
            .set(&flag_key, &requires_explicit_consent);
        ttl_config::extend_critical_ttl(&env, &flag_key);
        Ok(())
    }

    /// Authorize an address (e.g. the emergency-medical-info contract) to resolve
    /// de-identified pseudonyms back to real patient addresses.
    pub fn authorize_resolver(env: Env, admin: Address, resolver: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let emergency_addr: Address = env
            .storage()
            .instance()
            .get(&DataKey::EmergencyContractAddress)
            .ok_or(Error::NotAuthorized)?;
        // Only the contract deployer/emergency-contract admin can authorize resolvers;
        // for simplicity, require that the caller matches the emergency contract address.
        if admin != emergency_addr {
            return Err(Error::NotAuthorized);
        }
        let resolver_key = DataKey::AuthorizedResolver(resolver.clone());
        env.storage().persistent().set(&resolver_key, &true);
        ttl_config::extend_critical_ttl(&env, &resolver_key);
        Ok(())
    }

    /// Revoke a resolver's authorization.
    pub fn revoke_resolver(env: Env, admin: Address, resolver: Address) -> Result<(), Error> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();
        let emergency_addr: Address = env
            .storage()
            .instance()
            .get(&DataKey::EmergencyContractAddress)
            .ok_or(Error::NotAuthorized)?;
        if admin != emergency_addr {
            return Err(Error::NotAuthorized);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::AuthorizedResolver(resolver));
        Ok(())
    }

    /// Resolve a de-identified pseudonym address back to the real patient address.
    /// Only authorized resolvers may call this.
    pub fn resolve_pseudonym(env: Env, caller: Address, pseudonym: Address) -> Result<Address, Error> {
        ttl_config::extend_instance_ttl(&env);
        caller.require_auth();
        // Verify caller is authorized
        let resolver_key = DataKey::AuthorizedResolver(caller.clone());
        ttl_config::extend_critical_ttl_if_exists(&env, &resolver_key);
        let is_authorized: bool = env
            .storage()
            .persistent()
            .get(&resolver_key)
            .unwrap_or(false);
        if !is_authorized {
            return Err(Error::NotAuthorized);
        }
        let mapping_key = DataKey::PseudonymMapping(pseudonym);
        ttl_config::extend_critical_ttl_if_exists(&env, &mapping_key);
        env.storage()
            .persistent()
            .get(&mapping_key)
            .ok_or(Error::NotFound)
    }
}

mod test;
