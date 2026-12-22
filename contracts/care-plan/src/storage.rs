use shared::counters::safe_increment_persistent;
use shared::ttl_config;
use soroban_sdk::{Address, Env, Vec};

use crate::types::{
    Barrier, CareGoal, CarePlan, CareReview, CareTeamMember, DataKey, Intervention,
};

// -----------------------------------------------------------------------
// Counter helpers
// -----------------------------------------------------------------------

pub fn next_care_plan_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::CarePlanCounter)
}

pub fn next_goal_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::GoalCounter)
}

pub fn next_intervention_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::InterventionCounter)
}

pub fn next_barrier_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::BarrierCounter)
}

pub fn next_review_id(env: &Env) -> u64 {
    safe_increment_persistent(env, &DataKey::ReviewCounter)
}

// -----------------------------------------------------------------------
// CarePlan
// -----------------------------------------------------------------------

pub fn save_care_plan(env: &Env, plan: &CarePlan) {
    let key = DataKey::CarePlan(plan.care_plan_id);
    env.storage().persistent().set(&key, plan);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_care_plan(env: &Env, care_plan_id: u64) -> Option<CarePlan> {
    let key = DataKey::CarePlan(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_patient_plan(env: &Env, patient_id: &Address, care_plan_id: u64) {
    let key = DataKey::PatientPlans(patient_id.clone());
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(care_plan_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

// -----------------------------------------------------------------------
// CareGoal
// -----------------------------------------------------------------------

pub fn save_goal(env: &Env, goal: &CareGoal) {
    let key = DataKey::Goal(goal.goal_id);
    env.storage().persistent().set(&key, goal);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_goal(env: &Env, goal_id: u64) -> Option<CareGoal> {
    let key = DataKey::Goal(goal_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_plan_goal(env: &Env, care_plan_id: u64, goal_id: u64) {
    let key = DataKey::PlanGoals(care_plan_id);
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(goal_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_plan_goals(env: &Env, care_plan_id: u64) -> Vec<u64> {
    let key = DataKey::PlanGoals(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// Intervention
// -----------------------------------------------------------------------

pub fn save_intervention(env: &Env, intervention: &Intervention) {
    let key = DataKey::Intervention(intervention.intervention_id);
    env.storage().persistent().set(&key, intervention);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_intervention(env: &Env, intervention_id: u64) -> Option<Intervention> {
    let key = DataKey::Intervention(intervention_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_plan_intervention(env: &Env, care_plan_id: u64, intervention_id: u64) {
    let key = DataKey::PlanInterventions(care_plan_id);
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(intervention_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_plan_interventions(env: &Env, care_plan_id: u64) -> Vec<u64> {
    let key = DataKey::PlanInterventions(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

// -----------------------------------------------------------------------
// Barrier
// -----------------------------------------------------------------------

pub fn save_barrier(env: &Env, barrier: &Barrier) {
    let key = DataKey::Barrier(barrier.barrier_id);
    env.storage().persistent().set(&key, barrier);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_barrier(env: &Env, barrier_id: u64) -> Option<Barrier> {
    let key = DataKey::Barrier(barrier_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_plan_barrier(env: &Env, care_plan_id: u64, barrier_id: u64) {
    let key = DataKey::PlanBarriers(care_plan_id);
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(barrier_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_plan_barriers(env: &Env, care_plan_id: u64) -> Vec<Barrier> {
    let key = DataKey::PlanBarriers(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    let ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    let mut barriers = Vec::new(env);
    for id in ids.iter() {
        if let Some(b) = load_barrier(env, id) {
            barriers.push_back(b);
        }
    }
    barriers
}

// -----------------------------------------------------------------------
// CareReview
// -----------------------------------------------------------------------

pub fn save_review(env: &Env, review: &CareReview) {
    let key = DataKey::Review(review.review_id);
    env.storage().persistent().set(&key, review);
    ttl_config::extend_critical_ttl(env, &key);
}

pub fn load_review(env: &Env, review_id: u64) -> Option<CareReview> {
    let key = DataKey::Review(review_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage().persistent().get(&key)
}

pub fn add_plan_review(env: &Env, care_plan_id: u64, review_id: u64) {
    let key = DataKey::PlanReviews(care_plan_id);
    let mut ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env));
    ids.push_back(review_id);
    env.storage().persistent().set(&key, &ids);
    ttl_config::extend_critical_ttl(env, &key);
}

// -----------------------------------------------------------------------
// Care team
// -----------------------------------------------------------------------

pub fn load_care_team(env: &Env, care_plan_id: u64) -> Vec<CareTeamMember> {
    let key = DataKey::PlanCareTeam(care_plan_id);
    ttl_config::extend_critical_ttl_if_exists(env, &key);
    env.storage()
        .persistent()
        .get(&key)
        .unwrap_or(Vec::new(env))
}

pub fn save_care_team(env: &Env, care_plan_id: u64, team: &Vec<CareTeamMember>) {
    let key = DataKey::PlanCareTeam(care_plan_id);
    env.storage().persistent().set(&key, team);
    ttl_config::extend_critical_ttl(env, &key);
}

// -----------------------------------------------------------------------
// Deregistration helpers
// -----------------------------------------------------------------------

pub fn is_deregistering(env: &Env, patient_id: &Address) -> bool {
    env.storage()
        .persistent()
        .get(&DataKey::Deregistering(patient_id.clone()))
        .unwrap_or(false)
}

pub fn set_deregistering(env: &Env, patient_id: &Address) {
    env.storage()
        .persistent()
        .set(&DataKey::Deregistering(patient_id.clone()), &true);
}

pub fn clear_deregistering(env: &Env, patient_id: &Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::Deregistering(patient_id.clone()));
}

pub fn load_patient_plans(env: &Env, patient_id: &Address) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&DataKey::PatientPlans(patient_id.clone()))
        .unwrap_or(Vec::new(env))
}

pub fn save_patient_plans(env: &Env, patient_id: &Address, ids: &Vec<u64>) {
    env.storage()
        .persistent()
        .set(&DataKey::PatientPlans(patient_id.clone()), ids);
}

pub fn remove_patient_plans(env: &Env, patient_id: &Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::PatientPlans(patient_id.clone()));
}

pub fn remove_goal(env: &Env, goal_id: u64) {
    env.storage().persistent().remove(&DataKey::Goal(goal_id));
}

pub fn remove_intervention(env: &Env, intervention_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::Intervention(intervention_id));
}

pub fn remove_barrier(env: &Env, barrier_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::Barrier(barrier_id));
}

pub fn remove_review(env: &Env, review_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::Review(review_id));
}

pub fn remove_care_plan(env: &Env, care_plan_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::CarePlan(care_plan_id));
}

pub fn remove_plan_goals(env: &Env, care_plan_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::PlanGoals(care_plan_id));
}

pub fn remove_plan_interventions(env: &Env, care_plan_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::PlanInterventions(care_plan_id));
}

pub fn remove_plan_barriers(env: &Env, care_plan_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::PlanBarriers(care_plan_id));
}

pub fn remove_plan_reviews(env: &Env, care_plan_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::PlanReviews(care_plan_id));
}

pub fn remove_care_team(env: &Env, care_plan_id: u64) {
    env.storage()
        .persistent()
        .remove(&DataKey::PlanCareTeam(care_plan_id));
}
