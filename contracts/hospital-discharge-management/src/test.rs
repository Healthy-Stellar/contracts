#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::Address as _, Address, BytesN, Env, String, Vec};

fn create_test_env() -> (Env, Address, Address, BytesN<32>, Address) {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let patient = Address::generate(&env);
    let patient_id = BytesN::from_array(&env, &[1u8; 32]);
    let hospital_id = Address::generate(&env);

    (env, admin, patient, patient_id, hospital_id)
}

#[contract]
pub struct MockHospitalRegistry;

#[contractimpl]
impl MockHospitalRegistry {
    pub fn is_hospital_active(_env: Env, _wallet: Address) -> bool {
        true
    }
}

#[contract]
pub struct MockProviderRegistry;

#[contractimpl]
impl MockProviderRegistry {
    pub fn is_provider_affiliated(_env: Env, _provider: Address, _hospital: Address) -> bool {
        true
    }
}

fn create_client<'a>(env: &'a Env, admin: &Address) -> HospitalDischargeContractClient<'a> {
    let hospital_registry = env.register(MockHospitalRegistry, ());
    let provider_registry = env.register(MockProviderRegistry, ());
    let contract_id = env.register(HospitalDischargeContract, ());
    let client = HospitalDischargeContractClient::new(env, &contract_id);
    client.initialize(admin, &hospital_registry, &provider_registry);
    client
}

#[test]
fn test_initiate_discharge_planning() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let admission_date = 1000u64;
    let expected_discharge_date = 2000u64;

    let plan_id = client.initiate_discharge_planning(
        &admin,
        &patient_id,
        &hospital_id,
        &admission_date,
        &expected_discharge_date,
    );

    assert_eq!(plan_id, 1);

    // Verify plan was stored
    let plan = client.get_discharge_plan(&admin, &plan_id);
    assert_eq!(plan.patient_id, patient_id);
    assert_eq!(plan.hospital_id, hospital_id);
    assert_eq!(plan.admission_date, admission_date);
    assert_eq!(plan.expected_discharge_date, expected_discharge_date);
}

#[test]
fn test_initiate_discharge_planning_invalid_dates() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let admission_date = 2000u64;
    let expected_discharge_date = 1000u64; // Before admission

    let result = client.try_initiate_discharge_planning(
        &admin,
        &patient_id,
        &hospital_id,
        &admission_date,
        &expected_discharge_date,
    );
    assert!(result.is_err());
}

#[test]
fn test_assess_discharge_readiness() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    // First create a discharge plan
    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    // Assess readiness
    let notes = String::from_str(&env, "Patient stable");
    let assessment =
        client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    assert_eq!(assessment.discharge_plan_id, plan_id);
    assert_eq!(assessment.medical_stability_score, 85);
    assert_eq!(assessment.functional_status_score, 80);
    assert_eq!(assessment.support_system_score, 90);
    assert_eq!(assessment.overall_score, 85);
    assert_eq!(assessment.readiness_level, ReadinessLevel::Ready);
}

#[test]
fn test_assess_discharge_readiness_needs_preparation() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Needs home health setup");
    let assessment =
        client.assess_discharge_readiness(&admin, &plan_id, &70u32, &60u32, &65u32, &notes);

    assert_eq!(assessment.overall_score, 65);
    assert_eq!(assessment.readiness_level, ReadinessLevel::NeedsPreparation);
}

#[test]
fn test_assess_discharge_readiness_not_ready() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Medical instability");
    let assessment =
        client.assess_discharge_readiness(&admin, &plan_id, &40u32, &50u32, &45u32, &notes);

    assert_eq!(assessment.overall_score, 45);
    assert_eq!(assessment.readiness_level, ReadinessLevel::NotReady);
}

#[test]
fn test_assess_discharge_readiness_out_of_range_scores_rejected() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Out of range");

    // Score above 100 must be rejected.
    let result = client.try_assess_discharge_readiness(&admin, &plan_id, &101u32, &80u32, &90u32, &notes);
    assert!(result.is_err());

    // (300, 0, 0) previously averaged to 100 and gave Ready; must now be rejected.
    let result2 = client.try_assess_discharge_readiness(&admin, &plan_id, &300u32, &0u32, &0u32, &notes);
    assert!(result2.is_err());
}

#[test]
fn test_assess_discharge_readiness_overflow_rejected() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Overflow");

    // Values near u32::MAX must not panic; they must return an error.
    let result = client.try_assess_discharge_readiness(
        &admin,
        &plan_id,
        &u32::MAX,
        &u32::MAX,
        &u32::MAX,
        &notes,
    );
    assert!(result.is_err());
}

#[test]
fn test_create_discharge_orders() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    let mut medications = Vec::new(&env);
    medications.push_back(DischargeMedication {
        medication_name: String::from_str(&env, "Aspirin"),
        dosage: String::from_str(&env, "81mg"),
        frequency: String::from_str(&env, "Once daily"),
        duration: String::from_str(&env, "Ongoing"),
        instructions: String::from_str(&env, "Take with food"),
    });

    let instructions = String::from_str(&env, "Rest and follow up");
    let restrictions = String::from_str(&env, "No heavy lifting");

    client.create_discharge_orders(&admin, &plan_id, &medications, &instructions, &restrictions);
}

#[test]
fn test_create_discharge_orders_blocked_when_not_ready() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Medical instability");
    client.assess_discharge_readiness(&admin, &plan_id, &40u32, &50u32, &45u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");

    // NotReady must block order creation without an override.
    let result = client.try_create_discharge_orders(
        &admin,
        &plan_id,
        &medications,
        &instructions,
        &restrictions,
    );
    assert!(result.is_err());
}

#[test]
fn test_create_discharge_orders_with_override_when_not_ready() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Medical instability");
    client.assess_discharge_readiness(&admin, &plan_id, &40u32, &50u32, &45u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    let override_reason_hash = BytesN::from_array(&env, &[9u8; 32]);

    // Explicit, recorded override allows order creation.
    client.create_discharge_orders_with_override(
        &admin,
        &plan_id,
        &medications,
        &instructions,
        &restrictions,
        &override_reason_hash,
    );

    let orders = client.get_discharge_orders(&admin, &plan_id);
    assert_eq!(orders.len(), 1);
}

#[test]
fn test_second_discharge_order_bumps_version_and_preserves_history() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    let mut medications = Vec::new(&env);
    medications.push_back(DischargeMedication {
        medication_name: String::from_str(&env, "Aspirin"),
        dosage: String::from_str(&env, "81mg"),
        frequency: String::from_str(&env, "Once daily"),
        duration: String::from_str(&env, "Ongoing"),
        instructions: String::from_str(&env, "Take with food"),
    });

    let instructions = String::from_str(&env, "Rest and follow up");
    let restrictions = String::from_str(&env, "No heavy lifting");

    client.create_discharge_orders(&admin, &plan_id, &medications, &instructions, &restrictions);

    let first_orders = client.get_discharge_orders(&admin, &plan_id);
    assert_eq!(first_orders.len(), 1);
    assert_eq!(first_orders.get(0).unwrap().version, 1);

    let second_instructions = String::from_str(&env, "Updated instructions");
    client.create_discharge_orders(
        &admin,
        &plan_id,
        &medications,
        &second_instructions,
        &restrictions,
    );

    let orders = client.get_discharge_orders(&admin, &plan_id);
    assert_eq!(orders.len(), 2);
    assert_eq!(orders.get(0).unwrap().version, 1);
    assert_eq!(orders.get(0).unwrap().instructions, instructions);
    assert_eq!(orders.get(1).unwrap().version, 2);
    assert_eq!(orders.get(1).unwrap().instructions, second_instructions);
}

#[test]
fn test_arrange_home_health() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let agency_id = BytesN::from_array(&env, &[3u8; 32]);
    let service_type = String::from_str(&env, "Nursing");
    let frequency = String::from_str(&env, "3x per week");
    let start_date = 2100u64;

    client.arrange_home_health(
        &admin,
        &plan_id,
        &agency_id,
        &service_type,
        &frequency,
        &start_date,
    );

    let arrangements = client.get_home_health_arrangements(&admin, &plan_id);
    assert_eq!(arrangements.len(), 1);
}

#[test]
fn test_order_dme_for_discharge() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut equipment_list = Vec::new(&env);
    equipment_list.push_back(String::from_str(&env, "Walker"));
    equipment_list.push_back(String::from_str(&env, "Wheelchair"));

    let supplier_id = BytesN::from_array(&env, &[4u8; 32]);
    let delivery_date = 1900u64;

    client.order_dme_for_discharge(
        &admin,
        &plan_id,
        &equipment_list,
        &supplier_id,
        &delivery_date,
    );

    let orders = client.get_dme_orders(&admin, &plan_id);
    assert_eq!(orders.len(), 1);
}

#[test]
fn test_schedule_followup_appointments() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut appointments = Vec::new(&env);
    appointments.push_back(FollowUpAppointment {
        provider_id: BytesN::from_array(&env, &[5u8; 32]),
        appointment_type: String::from_str(&env, "Primary Care"),
        scheduled_date: 2500u64,
        location: String::from_str(&env, "Clinic A"),
        notes: String::from_str(&env, "Post-discharge checkup"),
    });

    let appointment_ids = client.schedule_followup_appointments(&admin, &plan_id, &appointments);
    assert_eq!(appointment_ids.len(), 1);

    let stored = client.get_followup_appointments(&admin, &plan_id);
    assert_eq!(stored.len(), 1);
}

#[test]
fn test_schedule_followup_appointments_batch_capped() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut appointments = Vec::new(&env);
    // Exceed the cap.
    for i in 0..100u32 {
        appointments.push_back(FollowUpAppointment {
            provider_id: BytesN::from_array(&env, &[5u8; 32]),
            appointment_type: String::from_str(&env, "Primary Care"),
            scheduled_date: 2500u64 + i as u64,
            location: String::from_str(&env, "Clinic A"),
            notes: String::from_str(&env, "Checkup"),
        });
    }

    let result = client.try_schedule_followup_appointments(&admin, &plan_id, &appointments);
    assert!(result.is_err());
}

#[test]
fn test_provide_discharge_education() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut topics = Vec::new(&env);
    topics.push_back(String::from_str(&env, "Medication management"));
    topics.push_back(String::from_str(&env, "Wound care"));

    let mut materials = Vec::new(&env);
    materials.push_back(String::from_str(&env, "Medication list"));
    materials.push_back(String::from_str(&env, "Care instructions"));

    client.provide_discharge_education(&admin, &plan_id, &topics, &materials, &85u32);

    let education = client.get_discharge_education(&admin, &plan_id);
    assert_eq!(education.len(), 1);
}

#[test]
fn test_provide_discharge_education_understanding_out_of_range() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let topics = Vec::new(&env);
    let materials = Vec::new(&env);

    let result = client.try_provide_discharge_education(&admin, &plan_id, &topics, &materials, &101u32);
    assert!(result.is_err());
}

#[test]
fn test_coordinate_with_snf() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let snf_id = BytesN::from_array(&env, &[6u8; 32]);
    let transfer_date = 2050u64;
    let care_requirements = String::from_str(&env, "24/7 nursing care");

    client.coordinate_with_snf(
        &admin,
        &plan_id,
        &snf_id,
        &transfer_date,
        &care_requirements,
    );

    let snf = client.get_snf_coordination(&admin, &plan_id);
    assert_eq!(snf.len(), 1);
}

#[test]
fn test_complete_discharge() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    client.create_discharge_orders(&admin, &plan_id, &medications, &instructions, &restrictions);

    let actual_discharge_date = 1950u64;
    let destination = String::from_str(&env, "Home");

    client.complete_discharge(&admin, &plan_id, &actual_discharge_date, &destination);

    // Verify plan status updated
    let plan = client.get_discharge_plan(&admin, &plan_id);
    assert_eq!(plan.status, DischargeStatus::Completed);
    assert_eq!(plan.actual_discharge_date, Some(actual_discharge_date));

    let completion = client.get_discharge_completion(&admin, &plan_id);
    assert_eq!(completion.destination, destination);
}

#[test]
fn test_complete_discharge_blocked_when_not_ready() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Medical instability");
    client.assess_discharge_readiness(&admin, &plan_id, &40u32, &50u32, &45u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    let override_reason_hash = BytesN::from_array(&env, &[9u8; 32]);
    client.create_discharge_orders_with_override(
        &admin,
        &plan_id,
        &medications,
        &instructions,
        &restrictions,
        &override_reason_hash,
    );

    // NotReady must block completion without an override.
    let result = client.try_complete_discharge(
        &admin,
        &plan_id,
        &1950u64,
        &String::from_str(&env, "Home"),
    );
    assert!(result.is_err());
}

#[test]
fn test_complete_discharge_with_override_when_not_ready() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Medical instability");
    client.assess_discharge_readiness(&admin, &plan_id, &40u32, &50u32, &45u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    let override_reason_hash = BytesN::from_array(&env, &[9u8; 32]);
    client.create_discharge_orders_with_override(
        &admin,
        &plan_id,
        &medications,
        &instructions,
        &restrictions,
        &override_reason_hash,
    );

    // Explicit, recorded override allows completion.
    client.complete_discharge_with_override(
        &admin,
        &plan_id,
        &1950u64,
        &String::from_str(&env, "Home"),
        &override_reason_hash,
    );

    let plan = client.get_discharge_plan(&admin, &plan_id);
    assert_eq!(plan.status, DischargeStatus::Completed);
}

#[test]
fn test_complete_discharge_invalid_dates() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    client.create_discharge_orders(&admin, &plan_id, &medications, &instructions, &restrictions);

    // Before admission date.
    let result1 = client.try_complete_discharge(
        &admin,
        &plan_id,
        &500u64,
        &String::from_str(&env, "Home"),
    );
    assert!(result1.is_err());

    // Far in the future relative to ledger timestamp.
    let result2 = client.try_complete_discharge(
        &admin,
        &plan_id,
        &u64::MAX,
        &String::from_str(&env, "Home"),
    );
    assert!(result2.is_err());
}

#[test]
fn test_track_readmission_risk_high() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut risk_factors = Vec::new(&env);
    risk_factors.push_back(String::from_str(&env, "Multiple comorbidities"));
    risk_factors.push_back(String::from_str(&env, "Limited support system"));

    let mitigation_plan = String::from_str(&env, "Weekly home health visits");

    client.track_readmission_risk(&admin, &plan_id, &risk_factors, &80u32, &mitigation_plan);

    let risks = client.get_readmission_risk(&admin, &plan_id);
    assert_eq!(risks.len(), 1);
}

#[test]
fn test_track_readmission_risk_medium() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut risk_factors = Vec::new(&env);
    risk_factors.push_back(String::from_str(&env, "Recent surgery"));

    let mitigation_plan = String::from_str(&env, "Follow-up in 2 weeks");

    client.track_readmission_risk(&admin, &plan_id, &risk_factors, &60u32, &mitigation_plan);
}

#[test]
fn test_track_readmission_risk_low() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let mut risk_factors = Vec::new(&env);
    risk_factors.push_back(String::from_str(&env, "Good support system"));

    let mitigation_plan = String::from_str(&env, "Standard follow-up");

    client.track_readmission_risk(&admin, &plan_id, &risk_factors, &30u32, &mitigation_plan);
}

#[test]
fn test_track_readmission_risk_out_of_range() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let risk_factors = Vec::new(&env);
    let mitigation_plan = String::from_str(&env, "Monitor");

    let result = client.try_track_readmission_risk(&admin, &plan_id, &risk_factors, &101u32, &mitigation_plan);
    assert!(result.is_err());
}

#[test]
fn test_assess_readiness_nonexistent_plan() {
    let (env, admin, _patient, _patient_id, _hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let notes = String::from_str(&env, "Test");
    let result =
        client.try_assess_discharge_readiness(&admin, &999u64, &80u32, &80u32, &80u32, &notes);
    assert!(result.is_err());
}

#[test]
fn test_multiple_discharge_plans() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    // Create first plan
    let plan_id_1 =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    // Create second plan
    let patient_id_2 = BytesN::from_array(&env, &[10u8; 32]);
    let plan_id_2 =
        client.initiate_discharge_planning(&admin, &patient_id_2, &hospital_id, &1500u64, &2500u64);

    assert_eq!(plan_id_1, 1);
    assert_eq!(plan_id_2, 2);

    // Verify both plans exist independently
    let plan1 = client.get_discharge_plan(&admin, &plan_id_1);
    let plan2 = client.get_discharge_plan(&admin, &plan_id_2);

    assert_eq!(plan1.patient_id, patient_id);
    assert_eq!(plan2.patient_id, patient_id_2);
}

#[test]
fn test_full_discharge_workflow() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    // 1. Initiate discharge planning
    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    // 2. Assess readiness
    let notes = String::from_str(&env, "Ready for discharge");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    // 3. Create discharge orders
    let mut medications = Vec::new(&env);
    medications.push_back(DischargeMedication {
        medication_name: String::from_str(&env, "Aspirin"),
        dosage: String::from_str(&env, "81mg"),
        frequency: String::from_str(&env, "Daily"),
        duration: String::from_str(&env, "Ongoing"),
        instructions: String::from_str(&env, "With food"),
    });
    client.create_discharge_orders(
        &admin,
        &plan_id,
        &medications,
        &String::from_str(&env, "Rest"),
        &String::from_str(&env, "No lifting"),
    );

    // 4. Arrange home health
    let agency_id = BytesN::from_array(&env, &[3u8; 32]);
    client.arrange_home_health(
        &admin,
        &plan_id,
        &agency_id,
        &String::from_str(&env, "Nursing"),
        &String::from_str(&env, "3x/week"),
        &2100u64,
    );

    // 5. Schedule follow-up
    let mut appointments = Vec::new(&env);
    appointments.push_back(FollowUpAppointment {
        provider_id: BytesN::from_array(&env, &[5u8; 32]),
        appointment_type: String::from_str(&env, "Primary Care"),
        scheduled_date: 2500u64,
        location: String::from_str(&env, "Clinic"),
        notes: String::from_str(&env, "Checkup"),
    });
    client.schedule_followup_appointments(&admin, &plan_id, &appointments);

    // 6. Provide education
    let mut topics = Vec::new(&env);
    topics.push_back(String::from_str(&env, "Medications"));
    let mut materials = Vec::new(&env);
    materials.push_back(String::from_str(&env, "Med list"));
    client.provide_discharge_education(&admin, &plan_id, &topics, &materials, &90u32);

    // 7. Track readmission risk
    let mut risk_factors = Vec::new(&env);
    risk_factors.push_back(String::from_str(&env, "Age"));
    client.track_readmission_risk(
        &admin,
        &plan_id,
        &risk_factors,
        &40u32,
        &String::from_str(&env, "Monitor"),
    );

    // 8. Complete discharge
    client.complete_discharge(&admin, &plan_id, &1950u64, &String::from_str(&env, "Home"));

    // Verify final state
    let plan = client.get_discharge_plan(&admin, &plan_id);
    assert_eq!(plan.status, DischargeStatus::Completed);
}

#[test]
fn test_initialize_then_discharge_planning() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let error = client
        .try_initialize(&admin, &Address::generate(&env), &Address::generate(&env))
        .unwrap_err()
        .unwrap();
    assert_eq!(error, Error::AlreadyInitialized);

    // Verify the initial setup remains usable after a rejected second initialization.
    let plan_id = client.initiate_discharge_planning(
        &admin,
        &patient_id,
        &hospital_id,
        &1000u64,
        &2000u64,
    );

    assert_eq!(plan_id, 1);
    let plan = client.get_discharge_plan(&admin, &plan_id);
    assert_eq!(plan.patient_id, patient_id);
}

#[test]
fn test_complete_discharge_unauthorized() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    // Create discharge plan with admin
    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    client.create_discharge_orders(&admin, &plan_id, &medications, &instructions, &restrictions);

    // Generate unrelated address
    let unrelated = Address::generate(&env);

    // Attempt to complete discharge with unauthorized address
    let result = client.try_complete_discharge(
        &unrelated,
        &plan_id,
        &1950u64,
        &String::from_str(&env, "Home"),
    );

    // Should fail with Unauthorized error
    assert!(result.is_err());
}

#[test]
fn test_complete_discharge_missing_readiness_or_orders_fails() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    // 1. Try to complete directly from Planning state (should fail)
    let result1 = client.try_complete_discharge(
        &admin,
        &plan_id,
        &1950u64,
        &String::from_str(&env, "Home"),
    );
    assert!(result1.is_err());

    // 2. Assess readiness (now in ReadinessAssessed) and try to complete (should fail)
    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);
    let result2 = client.try_complete_discharge(
        &admin,
        &plan_id,
        &1950u64,
        &String::from_str(&env, "Home"),
    );
    assert!(result2.is_err());
}

#[test]
fn test_complete_discharge_twice_fails() {
    let (env, admin, _patient, patient_id, hospital_id) = create_test_env();
    let client = create_client(&env, &admin);

    let plan_id =
        client.initiate_discharge_planning(&admin, &patient_id, &hospital_id, &1000u64, &2000u64);

    let notes = String::from_str(&env, "Patient stable");
    client.assess_discharge_readiness(&admin, &plan_id, &85u32, &80u32, &90u32, &notes);

    let medications = Vec::new(&env);
    let instructions = String::from_str(&env, "Rest");
    let restrictions = String::from_str(&env, "No lifting");
    client.create_discharge_orders(&admin,