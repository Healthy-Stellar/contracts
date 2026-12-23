#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::Address as _, testutils::Ledger as _, Address, BytesN, Env, String, Vec};

/// Generate a dummy hash filled with a specific byte value.
/// Local helper mirroring the pattern used by other contracts (e.g.
/// provider-registry); `shared::test_utils` is `#[cfg(test)]`-gated and
/// cannot be imported from another crate's test build.
fn dummy_hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}


fn register_hospital_with_anchor(
    env: &Env,
    client: &HospitalRegistryClient<'_>,
    hospital_wallet: &Address,
) {
    let issuer = Address::generate(env);
    client.register_hospital(
        hospital_wallet,
        &String::from_str(env, "General Hospital"),
        &String::from_str(env, "123 Main St, New York, NY"),
        &String::from_str(env, "Services: ER, Surgery, Cardiology"),
        &issuer,
        &dummy_hash(env, 1),
        &dummy_hash(env, 2),
        &60_000_000_u64,
        &dummy_hash(env, 3),
    );
}

#[test]
fn test_set_admin_cannot_bootstrap_without_initialize() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(HospitalRegistry, (&admin,));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let attacker = Address::generate(&env);
    env.mock_all_auths();

    // set_admin must never be usable as a bootstrap path: a caller that is not
    // the admin configured at deploy time cannot self-elect as admin.
    let result = client.try_set_admin(&attacker, &attacker);
    assert_eq!(result, Err(Ok(ContractError::NotAuthorized)));
    assert_eq!(client.get_admin(), Some(admin));
}

#[test]
fn test_set_admin_requires_existing_admin() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let attacker = Address::generate(&env);
    env.mock_all_auths();

    client.set_admin(&client.get_admin().unwrap(), &admin);

    // A non-admin caller cannot rotate the admin.
    let result = client.try_set_admin(&attacker, &attacker);
    assert_eq!(result, Err(Ok(ContractError::NotAuthorized)));
    assert_eq!(client.get_admin(), Some(admin.clone()));

    // The current admin can still rotate to a new admin.
    let new_admin = Address::generate(&env);
    client.set_admin(&admin, &new_admin);
    assert_eq!(client.get_admin(), Some(new_admin));
}

#[test]
fn test_register_hospital_requires_admin() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    let issuer = Address::generate(&env);
    env.mock_all_auths();

    let result = client.try_register_hospital(
        &hospital_wallet,
        &String::from_str(&env, "General Hospital"),
        &String::from_str(&env, "123 Main St, New York, NY"),
        &String::from_str(&env, "Services: ER, Surgery, Cardiology"),
        &issuer,
        &dummy_hash(&env, 1),
        &dummy_hash(&env, 2),
        &60_000_000_u64,
        &dummy_hash(&env, 3),
    );

    assert_eq!(result, Err(Ok(ContractError::NotAuthorized)));
}

#[test]
fn test_register_hospital() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);

    let hospital = client.get_hospital(&hospital_wallet);
    assert_eq!(hospital.name, String::from_str(&env, "General Hospital"));
    assert_eq!(
        hospital.location,
        String::from_str(&env, "123 Main St, New York, NY")
    );
    assert_eq!(
        hospital.metadata,
        String::from_str(&env, "Services: ER, Surgery, Cardiology")
    );
    assert_eq!(hospital.credential.credential_hash, dummy_hash(&env, 1));
}

#[test]
fn test_update_hospital() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);

    client.update_hospital(
        &hospital_wallet,
        &String::from_str(&env, "Services: ER, ICU, Pediatrics, Oncology"),
    );

    let hospital = client.get_hospital(&hospital_wallet);
    assert_eq!(
        hospital.metadata,
        String::from_str(&env, "Services: ER, ICU, Pediatrics, Oncology")
    );
    assert_eq!(hospital.name, String::from_str(&env, "General Hospital"));
}

#[test]
fn test_duplicate_registration() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);

    let issuer = Address::generate(&env);
    let result = client.try_register_hospital(
        &hospital_wallet,
        &String::from_str(&env, "Test Hospital"),
        &String::from_str(&env, "Test Location"),
        &String::from_str(&env, "Test Metadata"),
        &issuer,
        &dummy_hash(&env, 4),
        &dummy_hash(&env, 5),
        &60_000_000_u64,
        &dummy_hash(&env, 6),
    );

    assert_eq!(result, Err(Ok(ContractError::HospitalAlreadyRegistered)));
}

#[test]
fn test_get_nonexistent_hospital() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);

    let result = client.try_get_hospital(&hospital_wallet);
    assert_eq!(result, Err(Ok(ContractError::HospitalNotFound)));
}

#[test]
fn test_update_nonexistent_hospital() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    let result = client.try_update_hospital(
        &hospital_wallet,
        &String::from_str(&env, "Updated Metadata"),
    );
    assert_eq!(result, Err(Ok(ContractError::HospitalNotFound)));
}

#[test]
fn test_expired_hospital_credential_disables_membership() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    let issuer = Address::generate(&env);
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = 100);

    client.register_hospital(
        &hospital_wallet,
        &String::from_str(&env, "City Hospital"),
        &String::from_str(&env, "456 Oak Ave"),
        &String::from_str(&env, "General Services"),
        &issuer,
        &dummy_hash(&env, 1),
        &dummy_hash(&env, 2),
        &150_u64,
        &dummy_hash(&env, 3),
    );
    assert!(client.is_hospital_active(&hospital_wallet));

    env.ledger().with_mut(|li| li.timestamp = 151);
    assert!(!client.is_hospital_active(&hospital_wallet));

    let result = client.try_update_hospital(
        &hospital_wallet,
        &String::from_str(&env, "Should fail"),
    );
    assert_eq!(result, Err(Ok(ContractError::CredentialExpired)));
}

/// Register a hospital whose credential expires at `expires_at` and return
/// `(hospital_wallet, issuer)`.
fn setup_hospital_expiring(
    env: &Env,
    client: &HospitalRegistryClient<'_>,
    expires_at: u64,
) -> (Address, Address) {
    let hospital_wallet = Address::generate(env);
    let issuer = Address::generate(env);
    client.register_hospital(
        &hospital_wallet,
        &String::from_str(env, "City Hospital"),
        &String::from_str(env, "456 Oak Ave"),
        &String::from_str(env, "General Services"),
        &issuer,
        &dummy_hash(env, 1),
        &dummy_hash(env, 2),
        &expires_at,
        &dummy_hash(env, 3),
    );
    (hospital_wallet, issuer)
}

#[test]
fn test_expired_hospital_is_active_again_after_renewal() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(HospitalRegistry, (&admin,));
    let client = HospitalRegistryClient::new(&env, &contract_id);
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = 100);

    let (wallet, issuer) = setup_hospital_expiring(&env, &client, 150);
    env.ledger().with_mut(|li| li.timestamp = 151);
    assert!(!client.is_hospital_active(&wallet));

    client.renew_hospital_credential(
        &wallet,
        &issuer,
        &dummy_hash(&env, 4),
        &dummy_hash(&env, 5),
        &10_000_u64,
        &dummy_hash(&env, 6),
    );

    assert!(client.is_hospital_active(&wallet));
    let hospital = client.get_hospital(&wallet);
    assert_eq!(hospital.credential.expires_at, 10_000);
    assert_eq!(hospital.credential.credential_hash, dummy_hash(&env, 4));
    assert_eq!(hospital.name, String::from_str(&env, "City Hospital"));
}

#[test]
fn test_revoked_hospital_cannot_be_renewed_until_reinstated() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(HospitalRegistry, (&admin,));
    let client = HospitalRegistryClient::new(&env, &contract_id);
    env.mock_all_auths();

    let (wallet, issuer) = setup_hospital_expiring(&env, &client, 1_000);
    client.revoke_hospital_credential(&admin, &wallet);

    let result = client.try_renew_hospital_credential(
        &wallet,
        &issuer,
        &dummy_hash(&env, 4),
        &dummy_hash(&env, 5),
        &10_000_u64,
        &dummy_hash(&env, 6),
    );
    assert_eq!(result, Err(Ok(ContractError::CredentialRevoked)));
    assert!(!client.is_hospital_active(&wallet));

    // Only the admin may reinstate.
    let stranger = Address::generate(&env);
    assert_eq!(
        client.try_reinstate_hospital(&stranger, &wallet),
        Err(Ok(ContractError::NotAuthorized))
    );

    client.reinstate_hospital(&admin, &wallet);
    assert!(client.is_hospital_active(&wallet));

    client.renew_hospital_credential(
        &wallet,
        &issuer,
        &dummy_hash(&env, 4),
        &dummy_hash(&env, 5),
        &10_000_u64,
        &dummy_hash(&env, 6),
    );
    assert_eq!(client.get_hospital(&wallet).credential.expires_at, 10_000);
}

#[test]
fn test_renewal_preserves_configuration() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(HospitalRegistry, (&admin,));
    let client = HospitalRegistryClient::new(&env, &contract_id);
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = 100);

    let (wallet, issuer) = setup_hospital_expiring(&env, &client, 150);
    let config = sample_config(&env);
    client.set_hospital_config(&wallet, &wallet, &config);

    env.ledger().with_mut(|li| li.timestamp = 151);
    client.renew_hospital_credential(
        &wallet,
        &issuer,
        &dummy_hash(&env, 4),
        &dummy_hash(&env, 5),
        &10_000_u64,
        &dummy_hash(&env, 6),
    );

    assert_eq!(client.get_hospital_config(&wallet), config);
}

#[test]
fn test_renewal_rejects_lifetime_above_maximum() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(HospitalRegistry, (&admin,));
    let client = HospitalRegistryClient::new(&env, &contract_id);
    env.mock_all_auths();

    let (wallet, issuer) = setup_hospital_expiring(&env, &client, 1_000);
    let now = env.ledger().timestamp();
    let result = client.try_renew_hospital_credential(
        &wallet,
        &issuer,
        &dummy_hash(&env, 4),
        &dummy_hash(&env, 5),
        &(now + MAX_CREDENTIAL_LIFETIME + 1),
        &dummy_hash(&env, 6),
    );
    assert_eq!(result, Err(Ok(ContractError::InvalidCredentialExpiry)));
}

#[test]
fn test_set_admin_rejects_contract_address() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let contract_id = env.register(HospitalRegistry, (&admin,));
    let client = HospitalRegistryClient::new(&env, &contract_id);
    env.mock_all_auths();

    let result = client.try_set_admin(&admin, &contract_id);
    assert_eq!(result, Err(Ok(ContractError::InvalidAdmin)));
    assert_eq!(client.get_admin(), Some(admin));
}

/// Build a fully-populated [`HospitalConfig`] exercising every field.
fn sample_config(env: &Env) -> HospitalConfig {
    let mut departments: Vec<Department> = Vec::new(env);
    departments.push_back(Department {
        name: String::from_str(env, "Emergency"),
        head: String::from_str(env, "Dr. Smith"),
        contact: String::from_str(env, "er@rmc.org"),
    });

    let mut locations: Vec<Location> = Vec::new(env);
    locations.push_back(Location {
        name: String::from_str(env, "Main Campus"),
        address: String::from_str(env, "789 Pine Rd"),
        metadata: String::from_str(env, "24/7"),
    });

    let mut equipment: Vec<EquipmentResource> = Vec::new(env);
    equipment.push_back(EquipmentResource {
        name: String::from_str(env, "MRI"),
        quantity: 2,
        status: String::from_str(env, "operational"),
        metadata: String::from_str(env, "Siemens Aera"),
    });

    let mut policies: Vec<PolicyProcedure> = Vec::new(env);
    policies.push_back(PolicyProcedure {
        title: String::from_str(env, "Infection Control"),
        version: String::from_str(env, "v3"),
        details: String::from_str(env, "Hand hygiene and PPE policy"),
    });

    let mut channels: Vec<String> = Vec::new(env);
    channels.push_back(String::from_str(env, "sms"));
    channels.push_back(String::from_str(env, "email"));

    let mut alerts: Vec<AlertSetting> = Vec::new(env);
    alerts.push_back(AlertSetting {
        alert_type: String::from_str(env, "code_blue"),
        enabled: true,
        channels,
        escalation_contact: String::from_str(env, "+1-555-0100"),
    });

    let mut insurance_providers: Vec<InsuranceProviderConfig> = Vec::new(env);
    let mut plan_codes: Vec<String> = Vec::new(env);
    plan_codes.push_back(String::from_str(env, "HMO-101"));
    plan_codes.push_back(String::from_str(env, "PPO-202"));
    insurance_providers.push_back(InsuranceProviderConfig {
        provider_name: String::from_str(env, "Acme Health"),
        plan_codes,
        billing_contact: String::from_str(env, "billing@acmehealth.com"),
        metadata: String::from_str(env, "EDI enabled"),
    });

    let mut emergency_protocols: Vec<EmergencyProtocol> = Vec::new(env);
    emergency_protocols.push_back(EmergencyProtocol {
        protocol_name: String::from_str(env, "Fire"),
        description: String::from_str(env, "Evacuate wing A"),
        last_updated: 1_700_000_000,
        contact: String::from_str(env, "safety@rmc.org"),
    });

    HospitalConfig {
        departments,
        locations,
        equipment,
        policies,
        alerts,
        insurance_providers,
        billing: BillingConfig {
            currency: String::from_str(env, "USD"),
            payment_terms: String::from_str(env, "Net 30"),
            tax_id: String::from_str(env, "TAX-001"),
        },
        emergency_protocols,
    }
}

fn max_config(env: &Env) -> HospitalConfig {
    let mut departments = Vec::new(env);
    for _ in 0..MAX_DEPARTMENTS {
        departments.push_back(Department {
            name: String::from_str(env, "D"),
            head: String::from_str(env, "H"),
            contact: String::from_str(env, "C"),
        });
    }

    let mut locations = Vec::new(env);
    for _ in 0..MAX_LOCATIONS {
        locations.push_back(Location {
            name: String::from_str(env, "L"),
            address: String::from_str(env, "A"),
            metadata: String::from_str(env, "M"),
        });
    }

    let mut equipment = Vec::new(env);
    for _ in 0..MAX_EQUIPMENT {
        equipment.push_back(EquipmentResource {
            name: String::from_str(env, "E"),
            quantity: 1,
            status: String::from_str(env, "S"),
            metadata: String::from_str(env, "M"),
        });
    }

    let mut policies = Vec::new(env);
    for _ in 0..MAX_POLICIES {
        policies.push_back(PolicyProcedure {
            title: String::from_str(env, "P"),
            version: String::from_str(env, "1"),
            details: String::from_str(env, "D"),
        });
    }

    let mut alerts = Vec::new(env);
    for _ in 0..MAX_ALERTS {
        alerts.push_back(AlertSetting {
            alert_type: String::from_str(env, "A"),
            enabled: true,
            channels: Vec::new(env),
            escalation_contact: String::from_str(env, "C"),
        });
    }

    let mut insurance_providers = Vec::new(env);
    for _ in 0..MAX_INSURANCE_PROVIDERS {
        insurance_providers.push_back(InsuranceProviderConfig {
            provider_name: String::from_str(env, "I"),
            plan_codes: Vec::new(env),
            billing_contact: String::from_str(env, "B"),
            metadata: String::from_str(env, "M"),
        });
    }

    let mut emergency_protocols = Vec::new(env);
    for _ in 0..MAX_EMERGENCY_PROTOCOLS {
        emergency_protocols.push_back(EmergencyProtocol {
            protocol_name: String::from_str(env, "P"),
            description: String::from_str(env, "D"),
            last_updated: 1,
            contact: String::from_str(env, "C"),
        });
    }

    HospitalConfig {
        departments,
        locations,
        equipment,
        policies,
        alerts,
        insurance_providers,
        billing: BillingConfig {
            currency: String::from_str(env, "USD"),
            payment_terms: String::from_str(env, "Sensitive payment terms"),
            tax_id: String::from_str(env, "Sensitive tax ID"),
        },
        emergency_protocols,
    }
}

#[test]
fn config_update_with_maximum_lists_emits_bounded_audit_event() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);
    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);
    let config = max_config(&env);
    client.set_hospital_config(&hospital_wallet, &hospital_wallet, &config);

    // Shrinking one section of a full config must not require emitting the old config.
    let mut alerts = Vec::new(&env);
    alerts.push_back(AlertSetting {
        alert_type: String::from_str(&env, "updated"),
        enabled: false,
        channels: Vec::new(&env),
        escalation_contact: String::from_str(&env, "C"),
    });
    client.update_alerts(&hospital_wallet, &hospital_wallet, &alerts);

    let stored = client.get_hospital_config(&hospital_wallet);
    assert_eq!(stored.departments.len(), MAX_DEPARTMENTS);
    assert_eq!(stored.locations.len(), MAX_LOCATIONS);
    assert_eq!(stored.equipment.len(), MAX_EQUIPMENT);
    assert_eq!(stored.policies.len(), MAX_POLICIES);
    assert_eq!(stored.alerts.len(), 1);
    assert_eq!(stored.insurance_providers.len(), MAX_INSURANCE_PROVIDERS);
    assert_eq!(stored.emergency_protocols.len(), MAX_EMERGENCY_PROTOCOLS);
    let events = env.events().all();
    assert_eq!(events.len(), 10);
    for (_, _, data) in events.iter() {
        assert!(data.to_xdr(&env).len() < 512);
    }
}

#[test]
fn test_hospital_config_flow() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);

    let config = sample_config(&env);
    // The hospital owner may write its own config.
    client.set_hospital_config(&hospital_wallet, &hospital_wallet, &config);

    let stored = client.get_hospital_config(&hospital_wallet);
    assert_eq!(stored.departments.len(), 1);
    assert_eq!(stored.locations.len(), 1);
    assert_eq!(stored.equipment.len(), 1);
    assert_eq!(stored.policies.len(), 1);
    assert_eq!(stored.alerts.len(), 1);
    assert_eq!(stored.insurance_providers.len(), 1);
    assert_eq!(stored.emergency_protocols.len(), 1);
    assert_eq!(stored.billing.currency, String::from_str(&env, "USD"));

    // The owner can also mutate individual sections.
    let mut departments: Vec<Department> = Vec::new(&env);
    departments.push_back(Department {
        name: String::from_str(&env, "Cardiology"),
        head: String::from_str(&env, "Dr. Lee"),
        contact: String::from_str(&env, "cardio@rmc.org"),
    });
    client.update_departments(&hospital_wallet, &hospital_wallet, &departments);

    let updated = client.get_hospital_config(&hospital_wallet);
    assert_eq!(updated.departments.len(), 1);
    assert_eq!(updated.departments.get(0).unwrap().name, String::from_str(&env, "Cardiology"));
}

#[test]
fn test_set_hospital_config_admin_override() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, ());
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let hospital_wallet = Address::generate(&env);
    let issuer = Address::generate(&env);
    env.mock_all_auths();

    client.initialize_admin(&admin);
    client.register_hospital(
        &hospital_wallet,
        &String::from_str(&env, "General Hospital"),
        &String::from_str(&env, "123 Main St, New York, NY"),
        &String::from_str(&env, "Services: ER, Surgery, Cardiology"),
        &issuer,
        &dummy_hash(&env, 1),
        &dummy_hash(&env, 2),
        &60_000_000_u64,
        &dummy_hash(&env, 3),
    );

    // The registered admin (not the hospital owner) may override the config.
    let config = sample_config(&env);
    client.set_hospital_config(&admin, &hospital_wallet, &config);

    let stored = client.get_hospital_config(&hospital_wallet);
    assert_eq!(stored.departments.len(), 1);
    assert_eq!(stored.alerts.len(), 1);
}

#[test]
fn test_set_hospital_config_rejects_non_owner_non_admin() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, ());
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);

    let stranger = Address::generate(&env);
    let config = sample_config(&env);
    let result = client.try_set_hospital_config(&stranger, &hospital_wallet, &config);
    assert_eq!(result, Err(Ok(ContractError::HospitalNotFound)));
}

#[test]
fn test_config_update_event_emits_hashes_not_tax_id() {
    let env = Env::default();
    let contract_id = env.register(HospitalRegistry, (&Address::generate(&env),));
    let client = HospitalRegistryClient::new(&env, &contract_id);

    let hospital_wallet = Address::generate(&env);
    env.mock_all_auths();

    register_hospital_with_anchor(&env, &client, &hospital_wallet);

    let config = sample_config(&env);
    let tax_id = config.billing.tax_id.clone();
    client.set_hospital_config(&hospital_wallet, &hospital_wallet, &config);

    let events_before = env.events().all().len();

    let mut departments: Vec<Department> = Vec::new(&env);
    departments.push_back(Department {
        name: String::from_str(&env, "Oncology"),
        head: String::from_str(&env, "Dr. Kim"),
        contact: String::from_str(&env, "onco@rmc.org"),
    });
    client.update_departments(&hospital_wallet, &hospital_wallet, &departments);

    let events = env.events().all();
    assert!(events.len() > events_before);

    // The audit event for the config update carries exactly two BytesN<32>
    // hashes (old and new config) and never the billing tax_id.
    let mut found_audit_event = false;
    for (_, _, data) in events.iter() {
        let xdr = data.to_xdr(&env);
        assert!(
            !xdr.windows(tax_id.len() as usize).any(|w| w == tax_id.to_xdr(&env).as_slice()),
            "config update event must not leak the billing tax_id"
        );
        let decoded: Vec<Val> = match Vec::<Val>::try_from_val(&env, &data) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if decoded.len() != 2 {
            continue;
        }
        let first = decoded.get(0).unwrap();
        let second = decoded.get(1).unwrap();
        if let (Ok(a), Ok(b)) = (
            BytesN::<32>::try_from_val(&env, &first),
            BytesN::<32>::try_from_val(&env, &second),
        ) {
            found_audit_event = true;
            assert_ne!(a, b, "old and new config hashes should differ");
        }
    }
    assert!(found_audit_event, "expected an audit event with two BytesN<32> hashes");
}
