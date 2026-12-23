use shared::counters::safe_increment_persistent;
use shared::ttl_config;
use soroban_sdk::{Address, Env, Vec};

use crate::types::{
    ClinicalOutcome, ComputedNeeds, DataKey, DietOrder, FoodIntakeRecord, MalnutritionScreening,
    NutritionAssessment, NutritionCarePlan, NutritionIntervention, OutcomeEvaluation,
    SupplementRecommendation, WeightEntry,
};

// -----------------------------------------------------------------------
// Counter helpers
// -----------------------------------------------------------------------

pub fn next_assessment_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::AssessmentCounter)
}

pub fn next_care_plan_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::CarePlanCounter)
}

pub fn next_diet_order_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::DietOrderCounter)
}

// -----------------------------------------------------------------------
// Provider registry & patient consent
// -----------------------------------------------------------------------

pub fn set_provider(env: &Env, provider: &Address, authorized: bool) {
    let key = DataKey::Provider(provider.clone());
    if authorized {
        env.storage().persistent().set(&key, &true);
        ttl_config::extend_critical_ttl(env, &key);
    } else {
        env.storage().persistent().remove(&key);
    }
}

pub fn is_provider(env: &Env, provider: &Address) -> bool {
    let key = DataKey::Provider(provider.clone());
    env.storage().persistent().get(&key).unwrap_or(false)
}

pub fn set_patient_consent(env: &Env, patient_id: &Address, provider: &Address, granted: bool) {
    let key = DataKey::PatientConsent(patient_id.clone(), provider.clone());
    if granted {
        env.storage().persistent().set(&key, &true);
        ttl_config::extend_critical_ttl(env, &key);
    } else {
        env.storage().persistent().remove(&key);
    }
}

pub fn has_patient_consent(env: &Env, patient_id: &Address, provider: &Address) -> bool {
    let key = DataKey::PatientConsent(patient_id.clone(), provider.clone());
    env.storage().persistent().get(&key).unwrap_or(false)
}

/// Authorizes a clinical write: the actor must be a registered provider and
/// either the patient themselves or a provider the patient has consented to.
pub fn require_clinical_write(env: &Env, patient_id: &Address, actor: &Address) {
    actor.require_auth();
    if actor == patient_id {
        return;
    }
    if !is_provider(env, actor) {
        panic!("actor is not a registered provider");
    }
    if !has_patient_consent(env, patient_id, actor) {
        panic!("patient has not consented to this provider");
    }
}

/// Authorizes a read: the requester must be the patient, a registered provider
/// with patient consent, or the dietitian attached to the record.
pub fn require_read_access(env: &Env, patient_id: &Address, requester: &Address, dietitian: Option<&Address>) {
    requester.require_auth();
    if requester == patient_id {
        return;
    }
    if let Some(d) = dietitian {
        if requester == d {
            return;
        }
    }
    if is_provider(env, requester) && has_patient_consent(env, patient_id, requester) {
        return;
    }
    panic!("requester is not authorized to read this patient's data");
}

// -----------------------------------------------------------------------
// NutritionAssessment
// -----------------------------------------------------------------------

pub fn save_assessment(env: &Env, a: &NutritionAssessment) {
    let key = DataKey::Assessment(a.assessment_id);
    env.storage().persistent().set(&key, a);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_assessment(env: &Env, id: u64) -> Option<NutritionAssessment> {
    let key = DataKey::Assessment(id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_patient_assessment(env: &Env, patient_id: &Address, assessment_id: u64) {
    let key = DataKey::PatientAssessments(patient_id.clone());
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(assessment_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

// -----------------------------------------------------------------------
// ComputedNeeds
// -----------------------------------------------------------------------

pub fn save_computed_needs(env: &Env, cn: &ComputedNeeds) {
    let key = DataKey::ComputedNeeds(cn.assessment_id);
    env.storage().persistent().set(&key, cn);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_computed_needs(env: &Env, assessment_id: u64) -> Option<ComputedNeeds> {
    let key = DataKey::ComputedNeeds(assessment_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// NutritionCarePlan
// -----------------------------------------------------------------------

pub fn save_care_plan(env: &Env, plan: &NutritionCarePlan) {
    let key = DataKey::CarePlan(plan.care_plan_id);
    env.storage().persistent().set(&key, plan);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_care_plan(env: &Env, id: u64) -> Option<NutritionCarePlan> {
    let key = DataKey::CarePlan(id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// DietOrder
// -----------------------------------------------------------------------

pub fn save_diet_order(env: &Env, order: &DietOrder) {
    let key = DataKey::DietOrder(order.order_id);
    env.storage().persistent().set(&key, order);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_diet_order(env: &Env, id: u64) -> Option<DietOrder> {
    let key = DataKey::DietOrder(id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_patient_diet_order(env: &Env, patient_id: &Address, order_id: u64) {
    let key = DataKey::PatientDietOrders(patient_id.clone());
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(order_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

// -----------------------------------------------------------------------
// NutritionIntervention (list per care plan)
// -----------------------------------------------------------------------

pub fn append_intervention(env: &Env, care_plan_id: u64, entry: &NutritionIntervention) {
    let key = DataKey::Interventions(care_plan_id);
    let mut list: Vec<NutritionIntervention> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    list.push_back(entry.clone());
    env.storage().persistent().set(&key, &list);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_interventions(env: &Env, care_plan_id: u64) -> Vec<NutritionIntervention> {
    let key = DataKey::Interventions(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// FoodIntake (paged per-entry keys)
// -----------------------------------------------------------------------

pub fn append_food_intake(env: &Env, patient_id: &Address, record: &FoodIntakeRecord) {
    let count_key = DataKey::FoodIntakeCount(patient_id.clone());
    let idx: u64 = env.storage().persistent().get(&count_key).unwrap_or(0);
    let entry_key = DataKey::FoodIntakeEntry(patient_id.clone(), idx);
    env.storage().persistent().set(&entry_key, record);
    ttl_config::extend_critical_ttl(env, &entry_key);
    env.storage().persistent().set(&count_key, &(idx + 1));
    ttl_config::extend_critical_ttl(env, &count_key);
}

pub fn load_food_intake(env: &Env, patient_id: &Address) -> Vec<FoodIntakeRecord> {
    let count_key = DataKey::FoodIntakeCount(patient_id.clone());
    let count: u64 = env.storage().persistent().get(&count_key).unwrap_or(0);
    let mut list: Vec<FoodIntakeRecord> = Vec::new(env);
    for i in 0..count {
        let entry_key = DataKey::FoodIntakeEntry(patient_id.clone(), i);
        if let Some(rec) = env.storage().persistent().get(&entry_key) {
            list.push_back(rec);
        }
    }
    list
}

// -----------------------------------------------------------------------
// WeightHistory (paged per-entry keys)
// -----------------------------------------------------------------------

pub fn append_weight_entry(env: &Env, patient_id: &Address, entry: &WeightEntry) {
    let count_key = DataKey::WeightHistoryCount(patient_id.clone());
    let idx: u64 = env.storage().persistent().get(&count_key).unwrap_or(0);
    let entry_key = DataKey::WeightHistoryEntry(patient_id.clone(), idx);
    env.storage().persistent().set(&entry_key, entry);
    ttl_config::extend_critical_ttl(env, &entry_key);
    env.storage().persistent().set(&count_key, &(idx + 1));
    ttl_config::extend_critical_ttl(env, &count_key);
}

pub fn load_weight_history(env: &Env, patient_id: &Address) -> Vec<WeightEntry> {
    let count_key = DataKey::WeightHistoryCount(patient_id.clone());
    let count: u64 = env.storage().persistent().get(&count_key).unwrap_or(0);
    let mut list: Vec<WeightEntry> = Vec::new(env);
    for i in 0..count {
        let entry_key = DataKey::WeightHistoryEntry(patient_id.clone(), i);
        if let Some(entry) = env.storage().persistent().get(&entry_key) {
            list.push_back(entry);
        }
    }
    list
}

// -----------------------------------------------------------------------
// MalnutritionScreening
// -----------------------------------------------------------------------

pub fn save_malnutrition_screening(env: &Env, s: &MalnutritionScreening) {
    let key = DataKey::MalnutritionScreening(s.assessment_id);
    env.storage().persistent().set(&key, s);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_malnutrition_screening(env: &Env, assessment_id: u64) -> Option<MalnutritionScreening> {
    let key = DataKey::MalnutritionScreening(assessment_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// Supplements
// -----------------------------------------------------------------------

pub fn append_supplement(env: &Env, care_plan_id: u64, rec: &SupplementRecommendation) {
    let key = DataKey::Supplements(care_plan_id);
    let mut list: Vec<SupplementRecommendation> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    list.push_back(rec.clone());
    env.storage().persistent().set(&key, &list);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_supplements(env: &Env, care_plan_id: u64) -> Vec<SupplementRecommendation> {
    let key = DataKey::Supplements(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// OutcomeEvaluation
// -----------------------------------------------------------------------

pub fn save_outcome_evaluation(env: &Env, eval: &OutcomeEvaluation) {
    let key = DataKey::OutcomeEvaluation(eval.care_plan_id);
    env.storage().persistent().set(&key, eval);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_outcome_evaluation(env: &Env, care_plan_id: u64) -> Option<OutcomeEvaluation> {
    let key = DataKey::OutcomeEvaluation(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// ClinicalOutcome
// -----------------------------------------------------------------------

pub fn save_clinical_outcome(env: &Env, outcome: &ClinicalOutcome) {
    let key = DataKey::ClinicalOutcome(outcome.care_plan_id);
    env.storage().persistent().set(&key, outcome);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_clinical_outcome(env: &Env, care_plan_id: u64) -> Option<ClinicalOutcome> {
    let key = DataKey::ClinicalOutcome(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}
