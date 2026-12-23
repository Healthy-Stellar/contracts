use shared::counters::safe_increment;
use shared::ttl_config;
use soroban_sdk::{Address, BytesN, Env, Vec};

use crate::{
    AdverseEventReport, ClinicalTrial, DataKey, EligibilityCriteria, Error,
    ParticipantEnrollment, ProtocolAmendment, ProtocolDeviation, SafetyHaltProposal, SafetyReport,
    StudyVisit,
};

/// Get the next trial record ID and increment counter
pub fn get_next_trial_id(env: &Env) -> u64 {
    safe_increment(env, &DataKey::TrialCounter)
}

/// Get the next enrollment ID and increment counter
pub fn get_next_enrollment_id(env: &Env) -> u64 {
    safe_increment(env, &DataKey::EnrollmentCounter)
}

/// Get the next adverse event ID and increment counter
pub fn get_next_event_id(env: &Env) -> u64 {
    safe_increment(env, &DataKey::EventCounter)
}

/// Save a clinical trial record
pub fn save_trial(env: &Env, trial: &ClinicalTrial) {
    let key = DataKey::Trial(trial.trial_record_id);
    env.storage().persistent().set(&key, trial);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get a clinical trial record by ID
pub fn get_trial(env: &Env, trial_record_id: u64) -> Result<ClinicalTrial, Error> {
    let key = DataKey::Trial(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::TrialNotFound)
}

/// Save eligibility criteria for a trial
pub fn save_criteria(env: &Env, criteria: &EligibilityCriteria) {
    let key = DataKey::Criteria(criteria.trial_record_id);
    env.storage().persistent().set(&key, criteria);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get eligibility criteria for a trial
pub fn get_criteria(env: &Env, trial_record_id: u64) -> Result<EligibilityCriteria, Error> {
    let key = DataKey::Criteria(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::CriteriaNotFound)
}

/// Save a participant enrollment record
pub fn save_enrollment(env: &Env, enrollment: &ParticipantEnrollment) {
    let key = DataKey::Enrollment(enrollment.enrollment_id);
    env.storage().persistent().set(&key, enrollment);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get a participant enrollment record by ID
pub fn get_enrollment(env: &Env, enrollment_id: u64) -> Result<ParticipantEnrollment, Error> {
    let key = DataKey::Enrollment(enrollment_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::EnrollmentNotFound)
}

/// Add enrollment ID to trial's enrollment list
pub fn add_trial_enrollment(env: &Env, trial_record_id: u64, enrollment_id: u64) {
    let key = DataKey::TrialEnrollments(trial_record_id);
    let mut enrollments: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));

    enrollments.push_back(enrollment_id);
    env.storage().persistent().set(&key, &enrollments);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get all enrollment IDs for a trial
pub fn get_trial_enrollments(env: &Env, trial_record_id: u64) -> Vec<u64> {
    let key = DataKey::TrialEnrollments(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

/// Add enrollment ID to patient's enrollment list
pub fn add_patient_enrollment(env: &Env, patient_id: &Address, enrollment_id: u64) {
    let key = DataKey::PatientEnrollments(patient_id.clone());
    let mut enrollments: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));

    enrollments.push_back(enrollment_id);
    env.storage().persistent().set(&key, &enrollments);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Save a study visit record
pub fn save_study_visit(env: &Env, visit: &StudyVisit) {
    let key = DataKey::StudyVisit(visit.enrollment_id, visit.visit_number);
    env.storage().persistent().set(&key, visit);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get a study visit record
pub fn get_study_visit(
    env: &Env,
    enrollment_id: u64,
    visit_number: u32,
) -> Result<StudyVisit, Error> {
    let key = DataKey::StudyVisit(enrollment_id, visit_number);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::VisitNotFound)
}

/// Save an adverse event report
pub fn save_adverse_event(env: &Env, event: &AdverseEventReport) {
    let key = DataKey::AdverseEvent(event.event_id);
    env.storage().persistent().set(&key, event);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get an adverse event report
pub fn get_adverse_event(env: &Env, event_id: u64) -> Result<AdverseEventReport, Error> {
    let key = DataKey::AdverseEvent(event_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .ok_or(Error::EventNotFound)
}

/// Save a protocol deviation record
pub fn save_protocol_deviation(env: &Env, enrollment_id: u64, deviation: &ProtocolDeviation) {
    let deviation_count = get_deviation_count(env, enrollment_id);
    let key = DataKey::ProtocolDeviation(enrollment_id, deviation_count);
    env.storage().persistent().set(&key, deviation);
    ttl_config::extend_critical_ttl(env, &key);
    increment_deviation_count(env, enrollment_id);
}

/// Get deviation count for an enrollment
fn get_deviation_count(env: &Env, enrollment_id: u64) -> u64 {
    let key = DataKey::ProtocolDeviation(enrollment_id, u64::MAX);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(0u64)
}

/// Increment deviation count for an enrollment
fn increment_deviation_count(env: &Env, enrollment_id: u64) {
    let count = get_deviation_count(env, enrollment_id);
    let key = DataKey::ProtocolDeviation(enrollment_id, u64::MAX);
    env.storage().persistent().set(&key, &(count + 1));
    ttl_config::extend_critical_ttl(env, &key);
}

/// Save a safety report
pub fn save_safety_report(env: &Env, trial_record_id: u64, report: &SafetyReport) {
    let report_count = get_safety_report_count(env, trial_record_id);
    let key = DataKey::SafetyReport(trial_record_id, report_count);
    env.storage().persistent().set(&key, report);
    ttl_config::extend_critical_ttl(env, &key);
    increment_safety_report_count(env, trial_record_id);
}

/// Get safety report count for a trial
fn get_safety_report_count(env: &Env, trial_record_id: u64) -> u64 {
    let key = DataKey::SafetyReport(trial_record_id, u64::MAX);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(0u64)
}

/// Increment safety report count for a trial
fn increment_safety_report_count(env: &Env, trial_record_id: u64) {
    let count = get_safety_report_count(env, trial_record_id);
    let key = DataKey::SafetyReport(trial_record_id, u64::MAX);
    env.storage().persistent().set(&key, &(count + 1));
    ttl_config::extend_critical_ttl(env, &key);
}

/// Save DSMB member list for a trial
pub fn save_dsmb_members(env: &Env, trial_record_id: u64, members: &Vec<Address>) {
    let key = DataKey::DsmBoard(trial_record_id);
    env.storage().persistent().set(&key, members);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get DSMB member list for a trial
pub fn get_dsmb_members(env: &Env, trial_record_id: u64) -> Option<Vec<Address>> {
    let key = DataKey::DsmBoard(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

/// Save a safety-halt proposal
pub fn save_safety_halt(env: &Env, proposal: &SafetyHaltProposal) {
    let key = DataKey::SafetyHalt(proposal.trial_record_id);
    env.storage().persistent().set(&key, proposal);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get the current safety-halt proposal for a trial
pub fn get_safety_halt(env: &Env, trial_record_id: u64) -> Option<SafetyHaltProposal> {
    let key = DataKey::SafetyHalt(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

/// Save a resume proposal (Suspended -> Active) for a trial
pub fn save_resume_proposal(env: &Env, proposal: &SafetyHaltProposal) {
    let key = DataKey::ResumeProposal(proposal.trial_record_id);
    env.storage().persistent().set(&key, proposal);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get the current resume proposal for a trial
pub fn get_resume_proposal(env: &Env, trial_record_id: u64) -> Option<SafetyHaltProposal> {
    let key = DataKey::ResumeProposal(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

/// Save the DSMB member snapshot captured when a halt proposal was opened.
///
/// The snapshot freezes the voting membership for the lifetime of the
/// proposal so that later board changes cannot alter the threshold under
/// an in-flight vote.
pub fn save_dsmb_snapshot(env: &Env, trial_record_id: u64, members: &Vec<Address>) {
    let key = DataKey::DsmbSnapshot(trial_record_id);
    env.storage().persistent().set(&key, members);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get the DSMB member snapshot for a trial, if one was captured.
pub fn get_dsmb_snapshot(env: &Env, trial_record_id: u64) -> Option<Vec<Address>> {
    let key = DataKey::DsmbSnapshot(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

/// Clear the DSMB member snapshot for a trial.
pub fn clear_dsmb_snapshot(env: &Env, trial_record_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::DsmbSnapshot(trial_record_id));
}

/// Check if patient is already enrolled in trial
pub fn check_duplicate_enrollment(
    env: &Env,
    trial_record_id: u64,
    patient_id: &Address,
) -> bool {
    let enrollments = get_trial_enrollments(env, trial_record_id);

    for enrollment_id in enrollments.iter() {
        if let Ok(enrollment) = get_enrollment(env, enrollment_id) {
            if enrollment.patient_id == *patient_id
                && enrollment.status == crate::EnrollmentStatus::Active
            {
                return true;
            }
        }
    }

    false
}

/// Save a site record for a trial.
pub fn save_site(env: &Env, site: &crate::Site) {
    let key = DataKey::Site(site.trial_record_id, site.site_id);
    env.storage().persistent().set(&key, site);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get a site record.
pub fn get_site(env: &Env, trial_record_id: u64, site_id: u64) -> Option<crate::Site> {
    let key = DataKey::Site(trial_record_id, site_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

/// Get the next site ID for a trial and increment the counter.
pub fn get_next_site_id(env: &Env, trial_record_id: u64) -> u64 {
    let key = DataKey::SiteCounter(trial_record_id);
    let current: u64 = env.storage().instance().get(&key).unwrap_or(0);
    env.storage().instance().set(&key, &(current + 1));
    current
}

/// Add a site_id to the trial's site list.
pub fn add_trial_site(env: &Env, trial_record_id: u64, site_id: u64) {
    let key = DataKey::TrialSites(trial_record_id);
    let mut sites: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    sites.push_back(site_id);
    env.storage().persistent().set(&key, &sites);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Append a protocol amendment record to the trial's amendment log (#485).
pub fn append_amendment(env: &Env, amendment: &ProtocolAmendment) {
    let key = DataKey::AmendmentLog(amendment.trial_record_id);
    let mut log: Vec<ProtocolAmendment> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    log.push_back(amendment.clone());
    env.storage().persistent().set(&key, &log);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Return the full amendment history for a trial (#485).
pub fn get_amendment_log(env: &Env, trial_record_id: u64) -> Vec<ProtocolAmendment> {
    let key = DataKey::AmendmentLog(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

/// Set the current informed-consent document hash for a trial.
pub fn set_consent_version(env: &Env, trial_record_id: u64, consent_hash: &BytesN<32>) {
    let key = DataKey::ConsentVersion(trial_record_id);
    env.storage().persistent().set(&key, consent_hash);
    ttl_config::extend_critical_ttl(env, &key);
}

/// Get the current informed-consent document hash for a trial, if one has been set.
pub fn get_consent_version(env: &Env, trial_record_id: u64) -> Option<BytesN<32>> {
    let key = DataKey::ConsentVersion(trial_record_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}
