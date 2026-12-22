use soroban_sdk::{Address, Env, Vec, Symbol};

use crate::ttl_config;
use crate::types::{
    Appeal, AuthorizationRequest, DataKey, ExtensionRequest, PeerToPeerRequest,
    ReviewRecord, Reviewer, SLAConfig, SupportingDocument, UsageRecord,
};

// -----------------------------------------------------------------------
// Counters
// -----------------------------------------------------------------------

pub fn next_auth_id(env: &Env) -> u64 {
    let id: u64 = env
        .storage()
        .persistent()
        .get(&DataKey::AuthCounter)
        .unwrap_or(0);
    let next = id + 1;
    env.storage()
        .persistent()
        .set(&DataKey::AuthCounter, &next);
    next
}

pub fn next_appeal_id(env: &Env) -> u64 {
    let id: u64 = env
        .storage()
        .persistent()
        .get(&DataKey::AppealCounter)
        .unwrap_or(0);
    let next = id + 1;
    env.storage()
        .persistent()
        .set(&DataKey::AppealCounter, &next);
    next
}

pub fn next_review_id(env: &Env) -> u64 {
    let id: u64 = env
        .storage()
        .persistent()
        .get(&DataKey::ReviewCounter)
        .unwrap_or(0);
    let next = id + 1;
    env.storage()
        .persistent()
        .set(&DataKey::ReviewCounter, &next);
    next
}

// -----------------------------------------------------------------------
// AuthorizationRequest
// -----------------------------------------------------------------------

pub fn save_auth_request(env: &Env, req: &AuthorizationRequest) {
    let key = DataKey::AuthRequest(req.auth_request_id);
    env.storage().persistent().set(&key, req);
    ttl_config::extend_operational_ttl(env, &key);
}

pub fn load_auth_request(env: &Env, id: u64) -> Option<AuthorizationRequest> {
    let key = DataKey::AuthRequest(id);
    ttl_config::extend_operational_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_provider_auth(env: &Env, provider_id: &Address, auth_id: u64) {
    let key = DataKey::ProviderAuths(provider_id.clone());
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(auth_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_operational_ttl(env, &key);
}

pub fn add_patient_auth(env: &Env, patient_id: &Address, auth_id: u64) {
    let key = DataKey::PatientAuths(patient_id.clone());
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(auth_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_operational_ttl(env, &key);
}

// -----------------------------------------------------------------------
// Supporting documents
// -----------------------------------------------------------------------

pub fn save_document(env: &Env, auth_request_id: u64, doc: &SupportingDocument) {
    let key = DataKey::Documents(auth_request_id);
    let mut docs: Vec<SupportingDocument> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    docs.push_back(doc.clone());
    env.storage().persistent().set(&key, &docs);
    ttl_config::extend_operational_ttl(env, &key);
}

// -----------------------------------------------------------------------
// PeerToPeer
// -----------------------------------------------------------------------

pub fn save_peer_to_peer(env: &Env, req: &PeerToPeerRequest) {
    let key = DataKey::PeerToPeer(req.auth_request_id);
    env.storage().persistent().set(&key, req);
    ttl_config::extend_operational_ttl(env, &key);
}

pub fn load_peer_to_peer(env: &Env, auth_request_id: u64) -> Option<PeerToPeerRequest> {
    let key = DataKey::PeerToPeer(auth_request_id);
    ttl_config::extend_operational_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// Appeals
// -----------------------------------------------------------------------

pub fn save_appeal(env: &Env, appeal: &Appeal) {
    // Index by appeal_id for direct lookup
    let appeal_key = DataKey::Appeal(appeal.appeal_id);
    env.storage().persistent().set(&appeal_key, appeal);
    ttl_config::extend_operational_ttl(env, &appeal_key);

    // Also append to the auth request's appeal list
    let appeals_key = DataKey::Appeals(appeal.auth_request_id);
    let mut appeals: Vec<Appeal> = env
        .storage()
        .persistent()
        .get(&appeals_key)
        .unwrap_or(Vec::new(env));
    appeals.push_back(appeal.clone());
    env.storage().persistent().set(&appeals_key, &appeals);
    ttl_config::extend_operational_ttl(env, &appeals_key);
}

pub fn load_appeals_for_auth(env: &Env, auth_request_id: u64) -> Vec<Appeal> {
    let key = DataKey::Appeals(auth_request_id);
    ttl_config::extend_operational_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// Review records
// -----------------------------------------------------------------------

pub fn save_review_record(env: &Env, review: &ReviewRecord) {
    let review_key = DataKey::Review(review.review_id);
    env.storage().persistent().set(&review_key, review);
    ttl_config::extend_operational_ttl(env, &review_key);

    let history_key = DataKey::ReviewHistory(review.auth_request_id);
    let mut history: Vec<ReviewRecord> = env
        .storage()
        .persistent()
        .get(&history_key)
        .unwrap_or(Vec::new(env));
    history.push_back(review.clone());
    env.storage().persistent().set(&history_key, &history);
    ttl_config::extend_operational_ttl(env, &history_key);
}

pub fn load_review_history(env: &Env, auth_request_id: u64) -> Vec<ReviewRecord> {
    let key = DataKey::ReviewHistory(auth_request_id);
    ttl_config::extend_operational_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// Extension
// -----------------------------------------------------------------------

pub fn save_extension(env: &Env, ext: &ExtensionRequest) {
    let key = DataKey::Extension(ext.auth_request_id);
    env.storage().persistent().set(&key, ext);
    ttl_config::extend_operational_ttl(env, &key);
}

// -----------------------------------------------------------------------
// Usage records
// -----------------------------------------------------------------------

pub fn save_usage_record(env: &Env, record: &UsageRecord) {
    let key = DataKey::UsageRecords(record.auth_request_id);
    let mut records: Vec<UsageRecord> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    records.push_back(record.clone());
    env.storage().persistent().set(&key, &records);
    ttl_config::extend_operational_ttl(env, &key);
}

// -----------------------------------------------------------------------
// Reviewer Registry
// -----------------------------------------------------------------------

pub fn save_reviewer(env: &Env, reviewer: &Reviewer) {
    env.storage().persistent().set(
        &DataKey::Reviewer(reviewer.insurer_id.clone(), reviewer.reviewer_id.clone()),
        reviewer,
    );

    // Add to insurer's reviewer list
    let list_key = DataKey::InsurerReviewers(reviewer.insurer_id.clone());
    let mut reviewers: Vec<Address> = env
        .storage()
        .persistent()
        .get(&list_key)
        .unwrap_or(Vec::new(env));

    let mut already_listed = false;
    for r in reviewers.iter() {
        if r == reviewer.reviewer_id {
            already_listed = true;
            break;
        }
    }
    if !already_listed {
        reviewers.push_back(reviewer.reviewer_id.clone());
        env.storage().persistent().set(&list_key, &reviewers);
        ttl_config::extend_operational_ttl(env, &list_key);
    }
}

pub fn load_reviewer(env: &Env, insurer_id: &Address, reviewer_id: &Address) -> Option<Reviewer> {
    env.storage()
        .persistent()
        .get(&DataKey::Reviewer(insurer_id.clone(), reviewer_id.clone()))
}

pub fn load_insurer_reviewers(env: &Env, insurer_id: &Address) -> Vec<Address> {
    let key = DataKey::InsurerReviewers(insurer_id.clone());
    ttl_config::extend_operational_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

/// Remove a reviewer from an insurer's reviewer list.
pub fn remove_insurer_reviewer(env: &Env, insurer_id: &Address, reviewer_id: &Address) {
    let key = DataKey::InsurerReviewers(insurer_id.clone());
    let reviewers: Vec<Address> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));

    let mut filtered: Vec<Address> = Vec::new(env);
    for r in reviewers.iter() {
        if r != *reviewer_id {
            filtered.push_back(r);
        }
    }
    env.storage()
        .persistent()
        .set(&DataKey::InsurerReviewers(insurer_id.clone()), &filtered);

    // Only remove the reviewer record if it belongs to this insurer.
    if let Some(existing) = load_reviewer(env, insurer_id, reviewer_id) {
        if existing.insurer_id == *insurer_id {
            env.storage()
                .persistent()
                .remove(&DataKey::Reviewer(insurer_id.clone(), reviewer_id.clone()));
        }
    }
}

pub fn update_reviewer_case_count(
    env: &Env,
    insurer_id: &Address,
    reviewer_id: &Address,
    delta: i32,
) -> Result<(), crate::types::Error> {
    let mut reviewer: Reviewer = load_reviewer(env, insurer_id, reviewer_id)
        .ok_or(crate::types::Error::ReviewerNotFound)?;

    if delta > 0 {
        let new_cases = reviewer
            .current_cases
            .checked_add(delta as u32)
            .ok_or(crate::types::Error::SLAViolation)?;
        if new_cases > reviewer.max_cases {
            return Err(crate::types::Error::SLAViolation);
        }
        reviewer.current_cases = new_cases;
    } else if delta < 0 {
        let decrement = delta.unsigned_abs();
        reviewer.current_cases = reviewer.current_cases.saturating_sub(decrement);
    }

    save_reviewer(env, &reviewer);
    Ok(())
}
