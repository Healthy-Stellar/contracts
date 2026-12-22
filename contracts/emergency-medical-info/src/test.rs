#![cfg(test)]
#![allow(deprecated)]

use super::*;
use soroban_sdk::{testutils::Address as _, BytesN, Env, Symbol, Vec};

fn hash(env: &Env, seed: u8) -> BytesN<32> {
    BytesN::from_array(env, &[seed; 32])
}

fn create_test_emergency_contacts(env: &Env) -> Vec<EmergencyContact> {
    let mut contacts = Vec::new(env);

    contacts.push_back(EmergencyContact {
        contact_label_hash: hash(env, 11),
        relationship_class: Symbol::new(env, "spouse"),
        contact_hash: BytesN::from_array(env, &[1u8; 32]),
        priority: 1,
    });

    contacts.push_back(EmergencyContact {
        contact_label_hash: hash(env, 12),
        relationship_class: Symbol::new(env, "parent"),
        contact_hash: BytesN::from_array(env, &[2u8; 32]),
        priority: 2,
    });

    contacts
}

#[test]
fn test_set_emergency_profile() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    env.mock_all_auths();

    let blood_type = Symbol::new(&env, "O_POS");
    let mut allergies = Vec::new(&env);
    allergies.push_back(hash(&env, 21));

    let mut conditions = Vec::new(&env);
    conditions.push_back(hash(&env, 31));
    conditions.push_back(hash(&env, 31));

    let mut medications = Vec::new(&env);
    medications.push_back(hash(&env, 41));
    medications.push_back(hash(&env, 41));

    let contacts = create_test_emergency_contacts(&env);

    client.set_emergency_profile(
        &patient,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );

    // Verify profile was created
    assert!(client.has_emergency_profile(&patient, &patient));

    let profile = client.get_emergency_info(&patient, &patient);
    assert_eq!(profile.blood_type, blood_type);
    assert_eq!(profile.active_condition_hashes.len(), 2);
    assert_eq!(profile.current_medication_hashes.len(), 2);
    assert_eq!(profile.emergency_contacts.len(), 2);
    assert!(!profile.dnr_status);
}

#[test]
fn test_emergency_access_request() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    client.register_responder(&admin, &provider);

    // Setup emergency profile
    let blood_type = Symbol::new(&env, "AB_NEG");
    let mut allergies = Vec::new(&env);
    allergies.push_back(hash(&env, 21));
    let conditions = Vec::new(&env);
    let medications = Vec::new(&env);
    let contacts = create_test_emergency_contacts(&env);

    client.set_emergency_profile(
        &patient,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );

    // Emergency access request
    let emergency_type = Symbol::new(&env, "CARDIAC");
    let justification = hash(&env, 51);
    let location = hash(&env, 52);

    let profile = client.emergency_access_request(
        &provider,
        &patient,
        &emergency_type,
        &justification,
        &location,
    );

    assert_eq!(profile.blood_type, blood_type);
    assert_eq!(profile.emergency_contacts.len(), 2);

    // Verify access was logged
    let logs = client.get_emergency_access_logs(&patient, &0, &10);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs.get(0).unwrap().provider_id, provider);
    assert_eq!(logs.get(0).unwrap().emergency_type, emergency_type);
}

#[test]
fn test_emergency_access_request_rejects_unregistered_responder() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let unregistered_caller = Address::generate(&env);
    env.mock_all_auths();

    // Setup emergency profile
    let blood_type = Symbol::new(&env, "AB_NEG");
    let mut allergies = Vec::new(&env);
    allergies.push_back(hash(&env, 21));
    let conditions = Vec::new(&env);
    let medications = Vec::new(&env);
    let contacts = create_test_emergency_contacts(&env);

    client.set_emergency_profile(
        &patient,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );

    // A caller who was never registered as an emergency responder -- merely
    // controlling an address is not proof of the emergency-responder role.
    let result = client.try_emergency_access_request(
        &unregistered_caller,
        &patient,
        &Symbol::new(&env, "CARDIAC"),
        &hash(&env, 51),
        &hash(&env, 52),
    );
    assert_eq!(result, Err(Ok(Error::NotAuthorized)));

    // No access log should have been written for the rejected attempt.
    let logs = client.get_emergency_access_logs(&patient, &0, &10);
    assert_eq!(logs.len(), 0);
}

#[test]
fn test_add_critical_alert() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    let alert_type = Symbol::new(&env, "ALLERGY");
    let alert_text = hash(&env, 61);
    let severity = Symbol::new(&env, "CRITICAL");

    client.register_responder(&admin, &provider);

    client.add_critical_alert(&patient, &provider, &alert_type, &alert_text, &severity);

    let alerts = client.get_critical_alerts(&patient, &patient);
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts.get(0).unwrap().alert_type, alert_type);
    assert_eq!(alerts.get(0).unwrap().severity, severity);
}

#[test]
fn test_add_critical_alert_rejects_unregistered_responder() {
    let env = Env::default();
    let contract_id = env.register(EmergencyMedicalInfo, ());
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let unregistered_caller = Address::generate(&env);
    let admin = Address::generate(&env);
    env.mock_all_auths();

    client.initialize(&admin);

    // An address that merely signs the call but was never registered as an
    // emergency responder must not be able to fabricate a critical alert.
    let result = client.try_add_critical_alert(
        &patient,
        &unregistered_caller,
        &Symbol::new(&env, "ALLERGY"),
        &hash(&env, 61),
        &Symbol::new(&env, "CRITICAL"),
    );
    assert_eq!(result, Err(Ok(Error::NotAuthorized)));

    let alerts = client.get_critical_alerts(&patient, &patient);
    assert_eq!(alerts.len(), 0);
}

#[test]
fn test_multiple_critical_alerts() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    client.register_responder(&admin, &provider);

    // Add multiple alerts
    client.add_critical_alert(
        &patient,
        &provider,
        &Symbol::new(&env, "ALLERGY"),
        &hash(&env, 51),
        &Symbol::new(&env, "HIGH"),
    );

    client.add_critical_alert(
        &patient,
        &provider,
        &Symbol::new(&env, "CONDITION"),
        &hash(&env, 51),
        &Symbol::new(&env, "CRITICAL"),
    );

    let alerts = client.get_critical_alerts(&patient, &patient);
    assert_eq!(alerts.len(), 2);
}

#[test]
fn test_add_critical_alert_caps_at_max() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    client.register_responder(&admin, &provider);

    for i in 0..(MAX_CRITICAL_ALERTS + 5) {
        client.add_critical_alert(
            &patient,
            &provider,
            &Symbol::new(&env, "ALLERGY"),
            &hash(&env, (i % 250) as u8),
            &Symbol::new(&env, "HIGH"),
        );
    }

    let alerts = client.get_critical_alerts(&patient, &patient);
    assert_eq!(alerts.len(), MAX_CRITICAL_ALERTS);
}

#[test]
fn test_break_glass_is_per_patient() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient_a = Address::generate(&env);
    let patient_b = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    client.register_responder(&admin, &provider);

    let blood_type = Symbol::new(&env, "O_POS");
    let allergies = Vec::new(&env);
    let conditions = Vec::new(&env);
    let medications = Vec::new(&env);
    let contacts = create_test_emergency_contacts(&env);

    client.set_emergency_profile(
        &patient_a,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );
    client.set_emergency_profile(
        &patient_b,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );

    // Break-glass access for patient A must not unlock patient B.
    let _ = client.emergency_access_request(
        &provider,
        &patient_a,
        &Symbol::new(&env, "CARDIAC"),
        &hash(&env, 51),
        &hash(&env, 52),
    );

    let result = client.try_get_emergency_info(&provider, &patient_b);
    assert_eq!(result, Err(Ok(Error::NotAuthorized)));

    // Patient A's access was logged; patient B has no log entries.
    let logs_a = client.get_emergency_access_logs(&patient_a, &0, &10);
    assert_eq!(logs_a.len(), 1);
    let logs_b = client.get_emergency_access_logs(&patient_b, &0, &10);
    assert_eq!(logs_b.len(), 0);
}

#[test]
fn test_break_glass_grant_expires() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    client.register_responder(&admin, &provider);

    let blood_type = Symbol::new(&env, "O_POS");
    let allergies = Vec::new(&env);
    let conditions = Vec::new(&env);
    let medications = Vec::new(&env);
    let contacts = create_test_emergency_contacts(&env);

    client.set_emergency_profile(
        &patient,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );

    let _ = client.emergency_access_request(
        &provider,
        &patient,
        &Symbol::new(&env, "CARDIAC"),
        &hash(&env, 51),
        &hash(&env, 52),
    );

    // Advance ledger time past the break-glass grant window.
    env.ledger().with_mut(|li| {
        li.timestamp += BREAK_GLASS_WINDOW_SECONDS + 1;
    });

    let result = client.try_get_emergency_info(&provider, &patient);
    assert_eq!(result, Err(Ok(Error::NotAuthorized)));
}

#[test]
fn test_every_emergency_read_appends_log() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(EmergencyMedicalInfo, (&admin,));
    let client = EmergencyMedicalInfoClient::new(&env, &contract_id);

    let patient = Address::generate(&env);
    let provider = Address::generate(&env);
    env.mock_all_auths();

    client.register_responder(&admin, &provider);

    let blood_type = Symbol::new(&env, "O_POS");
    let allergies = Vec::new(&env);
    let conditions = Vec::new(&env);
    let medications = Vec::new(&env);
    let contacts = create_test_emergency_contacts(&env);

    client.set_emergency_profile(
        &patient,
        &blood_type,
        &allergies,
        &conditions,
        &medications,
        &contacts,
    );

    let _ = client.emergency_access_request(
        &provider,
        &patient,
        &Symbol::new(&env, "CARDIAC"),
        &hash(&env, 51),
        &hash(&env, 52),
    );
    let _ = client.emergency_access_request(
        &provider,
        &patient,
        &Symbol::new(&env, "TRAUMA"),
        &hash(&env, 53),
        &hash(&env, 54),
    );

    let logs = client.get_emergency_access_logs(&patient, &0, &10);
    assert_eq!(logs.len(), 2);
}
