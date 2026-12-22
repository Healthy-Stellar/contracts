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
// FoodIntake
// -----------------------------------------------------------------------

pub fn append_food_intake(env: &Env, patient_id: &Address, record: &FoodIntakeRecord) {
    let key = DataKey::FoodIntake(patient_id.clone());
    let mut list: Vec<FoodIntakeRecord> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    list.push_back(record.clone());
    env.storage().persistent().set(&key, &list);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_food_intake(env: &Env, patient_id: &Address) -> Vec<FoodIntakeRecord> {
    let key = DataKey::FoodIntake(patient_id.clone());
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// WeightHistory
// -----------------------------------------------------------------------

pub fn append_weight_entry(env: &Env, patient_id: &Address, entry: &WeightEntry) {
    let key = DataKey::WeightHistory(patient_id.clone());
    let mut list: Vec<WeightEntry> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    list.push_back(entry.clone());
    env.storage().persistent().set(&key, &list);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_weight_history(env: &Env, patient_id: &Address) -> Vec<WeightEntry> {
    let key = DataKey::WeightHistory(patient_id.clone());
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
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

pub fn save_outcome_evaluation(env: &Env, ev: &OutcomeEvaluation) {
    let key = DataKey::OutcomeEvaluation(ev.care_plan_id);
    env.storage().persistent().set(&key, ev);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_outcome_evaluation(env: &Env, care_plan_id: u64) -> Option<OutcomeEvaluation> {
    let key = DataKey::OutcomeEvaluation(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// ClinicalOutcome (#393)
// -----------------------------------------------------------------------

pub fn next_outcome_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::OutcomeCounter)
}

pub fn save_clinical_outcome(env: &Env, outcome: &ClinicalOutcome) {
    let key = DataKey::ClinicalOutcome(outcome.outcome_id);
    env.storage().persistent().set(&key, outcome);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_clinical_outcome(env: &Env, outcome_id: u64) -> Option<ClinicalOutcome> {
    let key = DataKey::ClinicalOutcome(outcome_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn append_plan_outcome(env: &Env, care_plan_id: u64, outcome_id: u64) {
    let key = DataKey::PlanOutcomes(care_plan_id);
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(outcome_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_plan_outcomes(env: &Env, care_plan_id: u64) -> Vec<u64> {
    let key = DataKey::PlanOutcomes(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

pub fn get_plan_version(env: &Env, care_plan_id: u64) -> u64 {
    let key = DataKey::PlanVersion(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key).unwrap_or(1)
}

pub fn increment_plan_version(env: &Env, care_plan_id: u64) {
    let current = get_plan_version(env, care_plan_id);
    let key = DataKey::PlanVersion(care_plan_id);
    env.storage().persistent().set(&key, &(current + 1));
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn add_authorized_provider(env: &Env, care_plan_id: u64, provider: &Address) {
    let key = DataKey::AuthorizedProviders(care_plan_id);
    let mut providers: Vec<Address> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    
    // Check if provider is already authorized
    for p in providers.iter() {
        if p == *provider {
            return; // Already authorized
        }
    }
    
    providers.push_back(provider.clone());
    env.storage().persistent().set(&key, &providers);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn is_provider_authorized(env: &Env, care_plan_id: u64, provider: &Address) -> bool {
    let key = DataKey::AuthorizedProviders(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    let providers: Vec<Address> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));

    for p in providers.iter() {
        if p == *provider {
            return true;
        }
    }
    false
}

// -----------------------------------------------------------------------
// Patient-level outcome index (#566)
// -----------------------------------------------------------------------

pub fn append_patient_outcome(env: &Env, patient_id: &Address, outcome_id: u64) {
    let key = DataKey::PatientOutcomes(patient_id.clone());
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(outcome_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_patient_outcome_ids(env: &Env, patient_id: &Address) -> Vec<u64> {
    let key = DataKey::PatientOutcomes(patient_id.clone());
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// Care-plan contract config (#566)
// -----------------------------------------------------------------------

pub fn set_care_plan_contract_address(env: &Env, addr: &Address) {
    let key = DataKey::CarePlanContractAddress;
    env.storage().persistent().set(&key, addr);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn get_care_plan_contract_address(env: &Env) -> Option<Address> {
    let key = DataKey::CarePlanContractAddress;
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

// -----------------------------------------------------------------------
// Outcome ↔ external care-plan link (#566)
// -----------------------------------------------------------------------

pub fn get_outcome_care_plan_link(env: &Env, outcome_id: u64) -> Option<u64> {
    let key = DataKey::OutcomeCarePlanLink(outcome_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn save_outcome_care_plan_link(env: &Env, outcome_id: u64, care_plan_id: u64) {
    let key = DataKey::OutcomeCarePlanLink(outcome_id);
    env.storage().persistent().set(&key, &care_plan_id);
    ttl_config::extend_critical_ttl(env, &key);
}
