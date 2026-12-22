use soroban_sdk::{Address, Env};

#[soroban_sdk::contract]
pub struct MockProviderRegistry;

#[soroban_sdk::contractimpl]
impl MockProviderRegistry {
    pub fn is_provider(env: Env, provider: Address) -> bool {
        let key = soroban_sdk::Symbol::new(&env, "is_prov");
        env.storage().instance().get(&key).unwrap_or(true)
    }
    pub fn set_is_provider(env: Env, val: bool) {
        let key = soroban_sdk::Symbol::new(&env, "is_prov");
        env.storage().instance().set(&key, &val);
    }

}

#[cfg(test)]
mod tests {
    use crate::{ConsentScope, Error, HealthRecords, HealthRecordsClient, RecordCategory};
    use patient_registry::{MedicalRegistry, MedicalRegistryClient};
    use provider_registry::{ProviderRegistry, ProviderRegistryClient};
    use shared::privacy::{EncryptedEnvelopeRef, PolicyMetadata};
    use soroban_sdk::{
        testutils::{Address as _, MockAuth, MockAuthInvoke},
        Address, Bytes, BytesN, Env, IntoVal, String, Symbol, Vec,
    };

    fn encrypted_ref(env: &Env, seed: u8) -> EncryptedEnvelopeRef {
        EncryptedEnvelopeRef {
            content_hash: BytesN::from_array(env, &[seed; 32]),
            envelope_uri: String::from_str(env, "enc+ipfs://bafyvalidhealthref"),
            key_version_id: String::from_str(env, "kv:v01"),
        }
    }

    fn policy(env: &Env) -> PolicyMetadata {
        PolicyMetadata {
            retention_class: Symbol::new(env, "clinical"),
            access_policy_hash: BytesN::from_array(env, &[7u8; 32]),
            purpose: Symbol::new(env, "treatment"),
        }
    }

    fn setup(env: &Env) -> (HealthRecordsClient<'static>, Address, Address) {
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let admin = Address::generate(env);
        let contract_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let client = HealthRecordsClient::new(env, &contract_id);
        let patient = Address::generate(env);
        let provider = Address::generate(env);
        (client, patient, provider)
    }

    fn full_scope() -> ConsentScope {
        ConsentScope {
            can_read: true,
            can_write: true,
            can_share: true,
            expires_at: 0,
        }
    }

    #[test]
    fn test_create_record_with_consent() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));

        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        let record = client.get_record(&patient, &record_id);

        assert_eq!(record.integrity_hash.len(), 32);
        let hash_bytes: Bytes = record.integrity_hash.into();
        assert_ne!(hash_bytes, Bytes::new(&env));
    }

    #[test]
    fn test_create_record_without_consent_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));

        let result =
            client.try_create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        assert_eq!(result, Err(Ok(Error::ConsentNotGranted)));
    }

    #[test]
    fn test_get_record_by_patient() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Prescription;
        let rdesc = Some(String::from_str(&env, "PRESCRIPTION"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let record = client.get_record(&patient, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_get_record_by_consented_provider() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Consultation;
        let rdesc = Some(String::from_str(&env, "DIAGNOSIS"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let record = client.get_record(&provider, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_get_record_unauthorized_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);
        let stranger = Address::generate(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Imaging;
        let rdesc = Some(String::from_str(&env, "XRAY"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let result = client.try_get_record(&stranger, &record_id);
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_get_record_after_consent_revoked_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        client.revoke_consent(&patient, &provider);

        let result = client.try_get_record(&provider, &record_id);
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_verify_record_integrity_valid() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Prescription;
        let rdesc = Some(String::from_str(&env, "PRESCRIPTION"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        let record = client.get_record(&patient, &record_id);

        let stored_hash: Bytes = record.integrity_hash.into();
        assert!(client.verify_record_integrity(&patient, &record_id, &stored_hash));
    }

    #[test]
    fn test_verify_record_integrity_tampered_returns_false() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Consultation;
        let rdesc = Some(String::from_str(&env, "DIAGNOSIS"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let tampered_hash = Bytes::from_array(&env, &[0u8; 32]);
        assert!(!client.verify_record_integrity(&patient, &record_id, &tampered_hash));
    }

    #[test]
    fn test_verify_integrity_unauthorized_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);
        let stranger = Address::generate(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Imaging;
        let rdesc = Some(String::from_str(&env, "XRAY"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        let record = client.get_record(&patient, &record_id);
        let hash: Bytes = record.integrity_hash.into();

        let result = client.try_verify_record_integrity(&stranger, &record_id, &hash);
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_verify_nonexistent_record_returns_false() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, _) = setup(&env);

        let hash = Bytes::from_array(&env, &[0u8; 32]);
        assert!(!client.verify_record_integrity(&patient, &999u64, &hash));
    }

    #[test]
    fn test_verify_wrong_length_hash_returns_false() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Imaging;
        let rdesc = Some(String::from_str(&env, "XRAY"));
        let record_id =
            client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let short_hash = Bytes::from_array(&env, &[0u8; 16]);
        assert!(!client.verify_record_integrity(&patient, &record_id, &short_hash));
    }

    #[test]
    fn test_create_record_fails_if_provider_not_registered() {
        let env = Env::default();
        env.mock_all_auths();
        
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let mock_pr_client = crate::test::MockProviderRegistryClient::new(&env, &mock_pr_id);
        mock_pr_client.set_is_provider(&false);
        
        let admin = Address::generate(&env);
        let contract_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let client = HealthRecordsClient::new(&env, &contract_id);

        let patient = Address::generate(&env);
        let provider = Address::generate(&env);

        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Imaging;
        let rdesc = Some(String::from_str(&env, "XRAY"));

        let result = client.try_create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        assert_eq!(result, Err(Ok(Error::ProviderNotRegistered)));
    }

    #[test]
    fn test_create_records_batch_fails_if_provider_not_registered() {
        let env = Env::default();
        env.mock_all_auths();
        
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let mock_pr_client = crate::test::MockProviderRegistryClient::new(&env, &mock_pr_id);
        mock_pr_client.set_is_provider(&false);
        
        let admin = Address::generate(&env);
        let contract_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let client = HealthRecordsClient::new(&env, &contract_id);

        let patient = Address::generate(&env);
        let provider = Address::generate(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        let mut records = soroban_sdk::Vec::new(&env);
        records.push_back(crate::RecordInput {
            patient: patient.clone(),
            encrypted_ref: encrypted_ref(&env, 1),
            record_category: RecordCategory::Imaging,
            record_description: Some(String::from_str(&env, "XRAY")),
            policy: policy(&env),
        });
        
        let result = client.try_create_records_batch(&provider, &records);
        assert_eq!(result, Err(Ok(Error::ProviderNotRegistered)));
    }

    mod cross_contract_workflow_tests {
        use super::*;
        use crate::{ConsentScope, RecordCategory};
        use patient_registry::{MedicalRegistry, MedicalRegistryClient};
        use provider_registry::{ProviderRegistry, ProviderRegistryClient};
        use soroban_sdk::{
            testutils::Address as _, vec, Address, BytesN, Env, IntoVal, String, Symbol, Vec,
        };

        #[test]
        fn test_provider_patient_healthrecord_record_creation_flow() {
            let env = Env::default();
            env.mock_all_auths();

            let provider_registry_id = env.register(ProviderRegistry, ());
            let patient_registry_id = env.register(MedicalRegistry, ());
            let admin = Address::generate(&env);
            let hr_contract_id = env.register(HealthRecords, (&admin, &provider_registry_id));

            let provider_client = ProviderRegistryClient::new(&env, &provider_registry_id);
            let patient_client = MedicalRegistryClient::new(&env, &patient_registry_id);
            let hr_client = HealthRecordsClient::new(&env, &hr_contract_id);

            let provider = Address::generate(&env);
            let patient = Address::generate(&env);

            provider_client.initialize(&admin);
            provider_client.register_provider(
                &admin,
                &provider,
                &String::from_str(&env, "Provider One"),
                &String::from_str(&env, "General Practice"),
                &String::from_str(&env, "LIC-100"),
                &BytesN::from_array(&env, &[1u8; 32]),
                &Address::generate(&env),
                &BytesN::from_array(&env, &[2u8; 32]),
                &u64::MAX,
                &BytesN::from_array(&env, &[3u8; 32]),
            );

            patient_client.register_patient(
                &patient,
                &String::from_str(&env, "Alice Patient"),
                &631152000u64,
                &encrypted_ref(&env, 5),
                &policy(&env),
            );

            let provider_is_registered: bool = env.invoke_contract(
                &provider_registry_id,
                &Symbol::new(&env, "is_provider"),
                vec![&env, provider.clone().into_val(&env)],
            );
            assert!(provider_is_registered);

            let patient_is_registered: bool = env.invoke_contract(
                &patient_registry_id,
                &Symbol::new(&env, "is_patient_registered"),
                vec![&env, patient.clone().into_val(&env)],
            );
            assert!(patient_is_registered);

            hr_client.grant_consent(&patient, &provider, &ConsentScope {
                can_read: true,
                can_write: true,
                can_share: true,
                expires_at: 0,
            });

            let record_id = hr_client
                .create_record(
                    &patient,
                    &provider,
                    &encrypted_ref(&env, 9),
                    &RecordCategory::Consultation,
                    &Some(String::from_str(&env, "DIAGNOSIS")),
                    &policy(&env),
                );
            let record = hr_client.get_record(&patient, &record_id);

            assert_eq!(record.patient, patient);
            assert_eq!(record.provider, provider);
            assert_eq!(record.record_description, Some(String::from_str(&env, "DIAGNOSIS")));
        }

        #[test]
        fn test_cross_contract_error_propagation_for_missing_consent() {
            let env = Env::default();
            env.mock_all_auths();

            let provider_registry_id = env.register(ProviderRegistry, ());
            let patient_registry_id = env.register(MedicalRegistry, ());
            let admin = Address::generate(&env);
            let hr_contract_id = env.register(HealthRecords, (&admin, &provider_registry_id));

            let provider_client = ProviderRegistryClient::new(&env, &provider_registry_id);
            let patient_client = MedicalRegistryClient::new(&env, &patient_registry_id);
            let hr_client = HealthRecordsClient::new(&env, &hr_contract_id);

            let provider = Address::generate(&env);
            let patient = Address::generate(&env);

            provider_client.initialize(&admin);
            provider_client.register_provider(
                &admin,
                &provider,
                &String::from_str(&env, "Provider Two"),
                &String::from_str(&env, "Specialty"),
                &String::from_str(&env, "LIC-200"),
                &BytesN::from_array(&env, &[4u8; 32]),
                &Address::generate(&env),
                &BytesN::from_array(&env, &[5u8; 32]),
                &u64::MAX,
                &BytesN::from_array(&env, &[6u8; 32]),
            );

            patient_client.register_patient(
                &patient,
                &String::from_str(&env, "Bob Patient"),
                &631152000u64,
                &encrypted_ref(&env, 5),
                &policy(&env),
            );

            let result: Result<Result<u64, _>, Result<Error, _>> = env.try_invoke_contract(
                &hr_contract_id,
                &Symbol::new(&env, "create_record"),
                vec![
                    &env,
                    patient.clone().into_val(&env),
                    provider.clone().into_val(&env),
                    encrypted_ref(&env, 10).into_val(&env),
                    RecordCategory::Lab.into_val(&env),
                    Some(String::from_str(&env, "LAB")).into_val(&env),
                    policy(&env).into_val(&env),
                ],
            );

            assert_eq!(result, Err(Ok(Error::ConsentNotGranted)));
        }

        #[test]
        fn test_consent_grant_access_revoke_denies_provider() {
            let env = Env::default();
            env.mock_all_auths();
            let (client, patient, provider) = setup(&env);

            client.grant_consent(&patient, &provider, &ConsentScope {
                can_read: true,
                can_write: true,
                can_share: true,
                expires_at: 0,
            });
            let record_id = client
                .create_record(
                    &patient,
                    &provider,
                    &encrypted_ref(&env, 11),
                    &RecordCategory::Imaging,
                    &Some(String::from_str(&env, "XRAY")),
                    &policy(&env),
                );

            let record = client.get_record(&provider, &record_id);
            assert_eq!(record.record_id, record_id);

            client.revoke_consent(&patient, &provider);
            let result = client.try_get_record(&provider, &record_id);
            assert_eq!(result, Err(Ok(Error::Unauthorized)));
        }
    }
}

#[cfg(test)]
mod cross_contract_correlation_tests {
    use crate::{HealthRecords, HealthRecordsClient};
    use patient_registry::{MedicalRegistry, MedicalRegistryClient};
    use soroban_sdk::{testutils::Address as _, Address, BytesN, Env, String};

    fn corr_id(env: &Env, seed: u8) -> BytesN<32> {
        BytesN::from_array(env, &[seed; 32])
    }

    fn setup_both(
        env: &Env,
    ) -> (
        HealthRecordsClient<'static>,
        MedicalRegistryClient<'static>,
    ) {
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let admin = Address::generate(env);
        let hr_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let pr_id = env.register(MedicalRegistry, ());
        let hr_client = HealthRecordsClient::new(env, &hr_id);
        (
            hr_client,
            MedicalRegistryClient::new(env, &pr_id),
        )
    }

    /// Scenario 1: same correlation ID links one incident in each contract.
    #[test]
    fn test_correlated_incidents_appear_in_both_contracts() {
        let env = Env::default();
        env.mock_all_auths();
        let (hr, pr) = setup_both(&env);
        let reporter = Address::generate(&env);
        let cid = corr_id(&env, 0xAA);

        let hr_incident = hr.report_incident(
            &reporter,
            &1u32,
            &String::from_str(&env, "hr: unauthorized access"),
            &Some(cid.clone()),
        );
        let pr_incident = pr.report_incident(
            &reporter,
            &1u32,
            &String::from_str(&env, "pr: patient not found"),
            &Some(cid.clone()),
        );

        // Each contract's own storage holds the incident under the correlation index.
        let hr_ids = hr.get_incidents_by_correlation_id(&cid);
        let pr_ids = pr.get_incidents_by_correlation_id(&cid);

        assert_eq!(hr_ids.len(), 1);
        assert_eq!(hr_ids.get(0).unwrap(), hr_incident);

        assert_eq!(pr_ids.len(), 1);
        assert_eq!(pr_ids.get(0).unwrap(), pr_incident);
    }

    /// Scenario 2: multiple incidents across both contracts share one correlation ID.
    #[test]
    fn test_multiple_incidents_same_correlation_id() {
        let env = Env::default();
        env.mock_all_auths();
        let (hr, pr) = setup_both(&env);
        let reporter = Address::generate(&env);
        let cid = corr_id(&env, 0xBB);

        hr.report_incident(
            &reporter,
            &2u32,
            &String::from_str(&env, "hr: consent revoked"),
            &Some(cid.clone()),
        );
        hr.report_incident(
            &reporter,
            &3u32,
            &String::from_str(&env, "hr: integrity check failed"),
            &Some(cid.clone()),
        );
        pr.report_incident(
            &reporter,
            &2u32,
            &String::from_str(&env, "pr: duplicate registration"),
            &Some(cid.clone()),
        );

        assert_eq!(hr.get_incidents_by_correlation_id(&cid).len(), 2);
        assert_eq!(pr.get_incidents_by_correlation_id(&cid).len(), 1);
    }

    /// Scenario 3: incidents without a correlation ID are not returned by the query.
    #[test]
    fn test_uncorrelated_incidents_not_returned() {
        let env = Env::default();
        env.mock_all_auths();
        let (hr, pr) = setup_both(&env);
        let reporter = Address::generate(&env);
        let cid = corr_id(&env, 0xCC);

        // Fire incidents with no correlation ID.
        hr.report_incident(
            &reporter,
            &9u32,
            &String::from_str(&env, "hr: unrelated error"),
            &None,
        );
        pr.report_incident(
            &reporter,
            &9u32,
            &String::from_str(&env, "pr: unrelated error"),
            &None,
        );

        // The correlation index for `cid` must be empty.
        assert_eq!(hr.get_incidents_by_correlation_id(&cid).len(), 0);
        assert_eq!(pr.get_incidents_by_correlation_id(&cid).len(), 0);
    }

    /// Scenario 4: different correlation IDs are kept isolated from each other.
    #[test]
    fn test_different_correlation_ids_are_isolated() {
        let env = Env::default();
        env.mock_all_auths();
        let (hr, _pr) = setup_both(&env);
        let reporter = Address::generate(&env);
        let cid_a = corr_id(&env, 0x01);
        let cid_b = corr_id(&env, 0x02);

        hr.report_incident(
            &reporter,
            &1u32,
            &String::from_str(&env, "incident for A"),
            &Some(cid_a.clone()),
        );
        hr.report_incident(
            &reporter,
            &2u32,
            &String::from_str(&env, "incident for B"),
            &Some(cid_b.clone()),
        );

        assert_eq!(hr.get_incidents_by_correlation_id(&cid_a).len(), 1);
        assert_eq!(hr.get_incidents_by_correlation_id(&cid_b).len(), 1);
    }
}


/// Tests for issue #472: bulk record creation via `create_records_batch`.
#[cfg(test)]
mod batch_creation_tests {
    use crate::{ConsentScope, Error, HealthRecords, HealthRecordsClient, RecordCategory, RecordInput};
    use shared::privacy::{EncryptedEnvelopeRef, PolicyMetadata};
    use soroban_sdk::{testutils::Address as _, Address, BytesN, Env, String, Symbol, Vec};

    fn setup(env: &Env) -> (HealthRecordsClient<'static>, Address, Address) {
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let admin = Address::generate(env);
        let contract_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let client = HealthRecordsClient::new(env, &contract_id);
        let patient = Address::generate(env);
        let provider = Address::generate(env);
        (client, patient, provider)
    }

    fn encrypted_ref(env: &Env, seed: u8) -> EncryptedEnvelopeRef {
        EncryptedEnvelopeRef {
            content_hash: BytesN::from_array(env, &[seed; 32]),
            envelope_uri: String::from_str(env, "enc+ipfs://bafyvalidhealthref"),
            key_version_id: String::from_str(env, "kv:v01"),
        }
    }

    fn policy(env: &Env) -> PolicyMetadata {
        PolicyMetadata {
            retention_class: Symbol::new(env, "clinical"),
            access_policy_hash: BytesN::from_array(env, &[7u8; 32]),
            purpose: Symbol::new(env, "treatment"),
        }
    }

    fn write_scope() -> ConsentScope {
        ConsentScope {
            can_read: true,
            can_write: true,
            can_share: false,
            expires_at: 0,
        }
    }

    #[test]
    fn test_batch_creates_multiple_records_single_patient() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        inputs.push_back(RecordInput {
            patient: patient.clone(),
            encrypted_ref: encrypted_ref(&env, 1),
            record_category: RecordCategory::Lab,
            record_description: Some(String::from_str(&env, "LAB_RESULT")),
            policy: policy(&env),
        });
        inputs.push_back(RecordInput {
            patient: patient.clone(),
            encrypted_ref: encrypted_ref(&env, 2),
            record_category: RecordCategory::Consultation,
            record_description: Some(String::from_str(&env, "DIAGNOSIS")),
            policy: policy(&env),
        });
        inputs.push_back(RecordInput {
            patient: patient.clone(),
            encrypted_ref: encrypted_ref(&env, 3),
            record_category: RecordCategory::Prescription,
            record_description: Some(String::from_str(&env, "PRESCRIPTION")),
            policy: policy(&env),
        });

        let ids = client.create_records_batch(&provider, &inputs);

        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn test_batch_returns_unique_sequential_ids() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        for seed in 1u8..=5u8 {
            inputs.push_back(RecordInput {
                patient: patient.clone(),
                encrypted_ref: encrypted_ref(&env, seed),
                record_category: RecordCategory::Lab,
                record_description: Some(String::from_str(&env, "LAB")),
                policy: policy(&env),
            });
        }

        let ids = client.create_records_batch(&provider, &inputs);

        assert_eq!(ids.len(), 5);
        // All IDs must be distinct
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                assert_ne!(ids.get(i).unwrap(), ids.get(j).unwrap());
            }
        }
    }

    #[test]
    fn test_batch_records_are_retrievable_by_patient() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        inputs.push_back(RecordInput {
            patient: patient.clone(),
            encrypted_ref: encrypted_ref(&env, 10),
            record_category: RecordCategory::Imaging,
            record_description: Some(String::from_str(&env, "XRAY")),
            policy: policy(&env),
        });
        inputs.push_back(RecordInput {
            patient: patient.clone(),
            encrypted_ref: encrypted_ref(&env, 11),
            record_category: RecordCategory::Imaging,
            record_description: Some(String::from_str(&env, "SCAN")),
            policy: policy(&env),
        });

        let ids = client.create_records_batch(&provider, &inputs);

        let record0 = client.get_record(&patient, &ids.get(0).unwrap());
        assert_eq!(record0.record_id, ids.get(0).unwrap());
        assert_eq!(record0.record_description, Some(String::from_str(&env, "XRAY")));

        let record1 = client.get_record(&patient, &ids.get(1).unwrap());
        assert_eq!(record1.record_id, ids.get(1).unwrap());
        assert_eq!(record1.record_description, Some(String::from_str(&env, "SCAN")));
    }

    #[test]
    fn test_batch_up_to_max_size_succeeds() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        for seed in 1u8..=10u8 {
            inputs.push_back(RecordInput {
                patient: patient.clone(),
                encrypted_ref: encrypted_ref(&env, seed),
                record_category: RecordCategory::Lab,
                record_description: Some(String::from_str(&env, "LAB")),
                policy: policy(&env),
            });
        }

        let ids = client.create_records_batch(&provider, &inputs);
        assert_eq!(ids.len(), 10);
    }

    #[test]
    fn test_batch_exceeds_max_size_returns_batch_too_large() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        for seed in 1u8..=11u8 {
            inputs.push_back(RecordInput {
                patient: patient.clone(),
                encrypted_ref: encrypted_ref(&env, seed),
                record_category: RecordCategory::Lab,
                record_description: Some(String::from_str(&env, "LAB")),
                policy: policy(&env),
            });
        }

        let result = client.try_create_records_batch(&provider, &inputs);
        assert_eq!(result, Err(Ok(Error::BatchTooLarge)));
    }

    #[test]
    fn test_batch_fails_if_one_patient_has_no_consent() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient_a, provider) = setup(&env);
        let patient_b = Address::generate(&env);

        // Only patient_a has consent; patient_b does not.
        client.grant_consent(&patient_a, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        inputs.push_back(RecordInput {
            patient: patient_a.clone(),
            encrypted_ref: encrypted_ref(&env, 1),
            record_category: RecordCategory::Lab,
            record_description: Some(String::from_str(&env, "LAB")),
            policy: policy(&env),
        });
        inputs.push_back(RecordInput {
            patient: patient_b.clone(),
            encrypted_ref: encrypted_ref(&env, 2),
            record_category: RecordCategory::Lab,
            record_description: Some(String::from_str(&env, "LAB")),
            policy: policy(&env),
        });

        let result = client.try_create_records_batch(&provider, &inputs);
        assert_eq!(result, Err(Ok(Error::ConsentNotGranted)));
    }

    #[test]
    fn test_batch_multi_patient_all_consented_succeeds() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient_a, provider) = setup(&env);
        let patient_b = Address::generate(&env);

        client.grant_consent(&patient_a, &provider, &write_scope());
        client.grant_consent(&patient_b, &provider, &write_scope());

        let mut inputs: Vec<RecordInput> = Vec::new(&env);
        inputs.push_back(RecordInput {
            patient: patient_a.clone(),
            encrypted_ref: encrypted_ref(&env, 1),
            record_category: RecordCategory::Consultation,
            record_description: Some(String::from_str(&env, "DIAGNOSIS")),
            policy: policy(&env),
        });
        inputs.push_back(RecordInput {
            patient: patient_b.clone(),
            encrypted_ref: encrypted_ref(&env, 2),
            record_category: RecordCategory::Prescription,
            record_description: Some(String::from_str(&env, "PRESCRIPTION")),
            policy: policy(&env),
        });

        let ids = client.create_records_batch(&provider, &inputs);
        assert_eq!(ids.len(), 2);

        let rec_a = client.get_record(&patient_a, &ids.get(0).unwrap());
        assert_eq!(rec_a.patient, patient_a);

        let rec_b = client.get_record(&patient_b, &ids.get(1).unwrap());
        assert_eq!(rec_b.patient, patient_b);
    }

    #[test]
    fn test_empty_batch_succeeds_with_no_ids() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _patient, provider) = setup(&env);

        let inputs: Vec<RecordInput> = Vec::new(&env);
        let ids = client.create_records_batch(&provider, &inputs);
        assert_eq!(ids.len(), 0);
    }
}

/// Tests for issue #473: granular `ConsentScope` replacing binary consent.
#[cfg(test)]
mod consent_scope_tests {
    use crate::{ConsentScope, Error, HealthRecords, HealthRecordsClient, RecordCategory};
    use shared::privacy::{EncryptedEnvelopeRef, PolicyMetadata};
    use soroban_sdk::{
        testutils::{Address as _, Ledger as _},
        Address, Bytes, BytesN, Env, String, Symbol,
    };

    fn setup(env: &Env) -> (HealthRecordsClient<'static>, Address, Address) {
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let admin = Address::generate(env);
        let contract_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let client = HealthRecordsClient::new(env, &contract_id);
        let patient = Address::generate(env);
        let provider = Address::generate(env);
        (client, patient, provider)
    }

    fn encrypted_ref(env: &Env, seed: u8) -> EncryptedEnvelopeRef {
        EncryptedEnvelopeRef {
            content_hash: BytesN::from_array(env, &[seed; 32]),
            envelope_uri: String::from_str(env, "enc+ipfs://bafyvalidhealthref"),
            key_version_id: String::from_str(env, "kv:v01"),
        }
    }

    fn policy(env: &Env) -> PolicyMetadata {
        PolicyMetadata {
            retention_class: Symbol::new(env, "clinical"),
            access_policy_hash: BytesN::from_array(env, &[7u8; 32]),
            purpose: Symbol::new(env, "treatment"),
        }
    }

    fn full_scope() -> ConsentScope {
        ConsentScope {
            can_read: true,
            can_write: true,
            can_share: true,
            expires_at: 0,
        }
    }

    fn read_only_scope() -> ConsentScope {
        ConsentScope {
            can_read: true,
            can_write: false,
            can_share: false,
            expires_at: 0,
        }
    }

    fn write_only_scope() -> ConsentScope {
        ConsentScope {
            can_read: false,
            can_write: true,
            can_share: false,
            expires_at: 0,
        }
    }

    #[test]
    fn test_full_scope_allows_read_and_write() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let record = client.get_record(&provider, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_read_only_scope_allows_get_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // First create a record with full access, then downgrade to read-only.
        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Downgrade consent to read-only.
        client.grant_consent(&patient, &provider, &read_only_scope());

        // Provider can still read.
        let record = client.get_record(&provider, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_read_only_scope_blocks_create_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Grant read-only — provider cannot write.
        client.grant_consent(&patient, &provider, &read_only_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let result = client.try_create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_write_only_scope_allows_create_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_only_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Prescription;
        let rdesc = Some(String::from_str(&env, "PRESCRIPTION"));
        // create_record should succeed with write-only consent.
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Patient can always read their own record.
        let record = client.get_record(&patient, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_write_only_scope_blocks_get_record_by_provider() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_only_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Consultation;
        let rdesc = Some(String::from_str(&env, "DIAGNOSIS"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Provider has no read permission.
        let result = client.try_get_record(&provider, &record_id);
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_expired_consent_denies_create_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Consent expires at ledger timestamp 5000.
        let expiring_scope = ConsentScope {
            can_read: true,
            can_write: true,
            can_share: false,
            expires_at: 5000,
        };
        // Grant consent while ledger timestamp is 0 (active: 5000 > 0).
        client.grant_consent(&patient, &provider, &expiring_scope);

        // Advance ledger past expiry.
        env.ledger().with_mut(|li| li.timestamp = 10_000);

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let result = client.try_create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));
        assert_eq!(result, Err(Ok(Error::ConsentNotGranted)));
    }

    #[test]
    fn test_expired_consent_denies_get_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Consent expires at 5000; create record while it's still valid.
        let expiring_scope = ConsentScope {
            can_read: true,
            can_write: true,
            can_share: false,
            expires_at: 5000,
        };
        client.grant_consent(&patient, &provider, &expiring_scope);

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Advance ledger past expiry.
        env.ledger().with_mut(|li| li.timestamp = 10_000);

        let result = client.try_get_record(&provider, &record_id);
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_non_expired_consent_allows_access() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Advance ledger to 1000, expiry is 5000.
        env.ledger().with_mut(|li| li.timestamp = 1_000);

        let expiring_scope = ConsentScope {
            can_read: true,
            can_write: true,
            can_share: false,
            expires_at: 5_000,
        };
        client.grant_consent(&patient, &provider, &expiring_scope);

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Imaging;
        let rdesc = Some(String::from_str(&env, "XRAY"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Advance to just before expiry.
        env.ledger().with_mut(|li| li.timestamp = 4_999);
        let record = client.get_record(&provider, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_zero_expires_at_means_never_expires() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // expires_at = 0 → never expires.
        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Prescription;
        let rdesc = Some(String::from_str(&env, "PRESCRIPTION"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Far-future ledger timestamp.
        env.ledger().with_mut(|li| li.timestamp = u64::MAX / 2);

        let record = client.get_record(&provider, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_revoke_consent_removes_scope_entirely() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        client.revoke_consent(&patient, &provider);

        // After revocation, both read and write are denied.
        let result_read = client.try_get_record(&provider, &record_id);
        assert_eq!(result_read, Err(Ok(Error::Unauthorized)));

        let reference2 = encrypted_ref(&env, 2);
        let result_write = client.try_create_record(&patient, &provider, &reference2, &rtype, &rdesc, &policy(&env));
        assert_eq!(result_write, Err(Ok(Error::ConsentNotGranted)));
    }

    #[test]
    fn test_grant_consent_updates_existing_scope() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Start with write-only.
        client.grant_consent(&patient, &provider, &write_only_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Upgrade to full scope.
        client.grant_consent(&patient, &provider, &full_scope());

        // Provider can now read too.
        let record = client.get_record(&provider, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_patient_can_always_read_own_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Grant full scope to create the record.
        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Consultation;
        let rdesc = Some(String::from_str(&env, "DIAGNOSIS"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // Revoke provider consent entirely.
        client.revoke_consent(&patient, &provider);

        // Patient can still read their own record regardless.
        let record = client.get_record(&patient, &record_id);
        assert_eq!(record.record_id, record_id);
    }

    #[test]
    fn test_read_only_scope_blocks_update_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Create the record with full access, then downgrade to read-only.
        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        client.grant_consent(&patient, &provider, &read_only_scope());

        // A read-only provider must not be able to overwrite record content.
        let new_reference = encrypted_ref(&env, 2);
        let result = client.try_update_record(
            &provider,
            &record_id,
            &new_reference,
            &rtype,
            &Some(String::from_str(&env, "TAMPERED")),
            &policy(&env),
        );
        assert_eq!(result, Err(Ok(Error::Unauthorized)));

        // The record must be unchanged.
        let record = client.get_record(&patient, &record_id);
        assert_eq!(record.version, 1);
        assert_eq!(record.record_description, rdesc);
    }

    #[test]
    fn test_write_only_scope_allows_update_record() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_only_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let new_reference = encrypted_ref(&env, 2);
        let new_version = client.update_record(
            &provider,
            &record_id,
            &new_reference,
            &rtype,
            &Some(String::from_str(&env, "AMENDED")),
            &policy(&env),
        );
        assert_eq!(new_version, 2);
    }

    #[test]
    fn test_write_only_scope_blocks_get_record_version() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &write_only_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        // A write-only provider must not be able to read historical versions.
        let result = client.try_get_record_version(&provider, &record_id, &1u32);
        assert_eq!(result, Err(Ok(Error::Unauthorized)));
    }

    #[test]
    fn test_read_only_scope_allows_get_record_version() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        // Create and amend the record with full access.
        client.grant_consent(&patient, &provider, &full_scope());
        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "LAB_RESULT"));
        let record_id = client.create_record(&patient, &provider, &reference, &rtype, &rdesc, &policy(&env));

        let new_reference = encrypted_ref(&env, 2);
        client.update_record(
            &provider,
            &record_id,
            &new_reference,
            &rtype,
            &Some(String::from_str(&env, "AMENDED")),
            &policy(&env),
        );

        // Downgrade to read-only.
        client.grant_consent(&patient, &provider, &read_only_scope());

        // A read-only provider can still fetch the historical version.
        let version1 = client.get_record_version(&provider, &record_id, &1u32);
        assert_eq!(version1.record_description, rdesc);
    }

    #[test]
    fn test_update_record_removes_stale_category_index() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let initial_category = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "Initial LAB"));

        let record_id = client.create_record(&patient, &provider, &reference, &initial_category, &rdesc, &policy(&env));

        let admin = client.get_admin();
        let initial_records = client.get_records_by_category(&admin, &initial_category, &0u32);
        assert_eq!(initial_records.len(), 1);
        assert_eq!(initial_records.get(0).unwrap(), record_id);

        let new_reference = encrypted_ref(&env, 2);
        let new_category = RecordCategory::Imaging;
        client.update_record(
            &provider,
            &record_id,
            &new_reference,
            &new_category,
            &Some(String::from_str(&env, "Updated to Imaging")),
            &policy(&env),
        );

        let old_category_records = client.get_records_by_category(&admin, &initial_category, &0u32);
        assert_eq!(old_category_records.len(), 0, "old category should not contain the record after category change");

        let new_category_records = client.get_records_by_category(&admin, &new_category, &0u32);
        assert_eq!(new_category_records.len(), 1);
        assert_eq!(new_category_records.get(0).unwrap(), record_id);
    }

    #[test]
    fn test_nonce_replay_protection() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        let reference = encrypted_ref(&env, 1);
        let rtype = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "Test record"));
        let nonce: u64 = 1;

        let record_id = client.create_record(
            &patient,
            &provider,
            &reference,
            &rtype,
            &rdesc,
            &policy(&env),
            &nonce,
        );
        assert!(record_id > 0);

        let new_reference = encrypted_ref(&env, 2);
        let nonce_too_old: u64 = 1;
        let result = client.try_update_record(
            &provider,
            &record_id,
            &new_reference,
            &rtype,
            &Some(String::from_str(&env, "Updated")),
            &policy(&env),
            &nonce_too_old,
        );
        assert_eq!(result, Err(Ok(Error::StaleNonce)), "replayed nonce should be rejected");

        let new_nonce: u64 = 2;
        let updated_version = client.update_record(
            &provider,
            &record_id,
            &new_reference,
            &rtype,
            &Some(String::from_str(&env, "Updated")),
            &policy(&env),
            &new_nonce,
        );
        assert_eq!(updated_version, 2);
    }

    #[test]
    fn test_issue_1003_write_authorization_consistency() {
        let env = Env::default();
        let (client, patient, provider) = setup(&env);
        let reference = encrypted_ref(&env, 10);
        let category = RecordCategory::Lab;
        let rdesc = Some(String::from_str(&env, "Blood Test"));
        let pol = policy(&env);

        // Grant consent with can_write = true
        env.mock_all_auths();
        client.grant_consent(&patient, &provider, &full_scope(), &1u64);

        // 1. Both create_record and create_records_batch succeed with only provider auth
        let single_id = client.create_record(
            &patient,
            &provider,
            &reference,
            &category,
            &rdesc,
            &pol,
            &1u64,
        );
        assert!(single_id > 0);

        let mut batch_entries = Vec::new(&env);
        batch_entries.push_back(crate::RecordInput {
            patient: patient.clone(),
            encrypted_ref: reference.clone(),
            record_category: category.clone(),
            record_description: rdesc.clone(),
            policy: pol.clone(),
        });
        let batch_ids = client.create_records_batch(&provider, &batch_entries, &2u64);
        assert_eq!(batch_ids.len(), 1);

        // 2. Provider with read-only consent cannot write to either path
        let other_provider = Address::generate(&env);
        let read_only_scope = ConsentScope {
            can_read: true,
            can_write: false,
            can_share: false,
            expires_at: 0,
        };
        client.grant_consent(&patient, &other_provider, &read_only_scope, &2u64);

        let single_err = client.try_create_record(
            &patient,
            &other_provider,
            &reference,
            &category,
            &rdesc,
            &pol,
            &1u64,
        );
        assert_eq!(single_err.unwrap_err().unwrap(), Error::Unauthorized);

        let mut unauthorized_batch = Vec::new(&env);
        unauthorized_batch.push_back(crate::RecordInput {
            patient: patient.clone(),
            encrypted_ref: reference.clone(),
            record_category: category.clone(),
            record_description: rdesc.clone(),
            policy: pol.clone(),
        });
        let batch_err = client.try_create_records_batch(&other_provider, &unauthorized_batch, &1u64);
        assert_eq!(batch_err.unwrap_err().unwrap(), Error::Unauthorized);
    }

    #[test]
    fn test_issue_1002_category_index_paged_buckets_and_auth() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);
        let admin = client.get_admin();
        let unauthorized = Address::generate(&env);

        client.grant_consent(&patient, &provider, &full_scope(), &1u64);

        let category = RecordCategory::Consultation;
        let reference = encrypted_ref(&env, 20);
        let rdesc = Some(String::from_str(&env, "Consultation Note"));
        let pol = policy(&env);

        let id1 = client.create_record(&patient, &provider, &reference, &category, &rdesc, &pol, &1u64);

        // Admin can fetch page 0
        let page0 = client.get_records_by_category(&admin, &category, &0u32);
        assert_eq!(page0.len(), 1);
        assert_eq!(page0.get(0).unwrap(), id1);

        // Unauthorized caller is rejected
        let unauth_res = client.try_get_records_by_category(&unauthorized, &category, &0u32);
        assert_eq!(unauth_res.unwrap_err().unwrap(), Error::Unauthorized);

        // Analytics address can also fetch
        let analytics = Address::generate(&env);
        client.set_analytics_address(&admin, &analytics);
        let analytics_res = client.get_records_by_category(&analytics, &category, &0u32);
        assert_eq!(analytics_res.len(), 1);
        assert_eq!(analytics_res.get(0).unwrap(), id1);
    }

    /// Issue #1207: persistent clinical records and their patient index pages must
    /// survive past the default persistent TTL because writes extend the TTL.
    #[test]
    fn test_persistent_record_and_index_survive_past_default_ttl() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);
        let admin = client.get_admin();

        client.grant_consent(&patient, &provider, &full_scope(), &1u64);

        let category = RecordCategory::Lab;
        let reference = encrypted_ref(&env, 30);
        let rdesc = Some(String::from_str(&env, "TTL SURVIVAL LAB"));
        let pol = policy(&env);

        let record_id = client.create_record(
            &patient,
            &provider,
            &reference,
            &category,
            &rdesc,
            &pol,
            &1u64,
        );

        // Advance well past the network minimum persistent TTL.
        env.ledger().with_mut(|l| {
            l.sequence_number += 1_000_000;
        });

        // The record itself must still be readable.
        let record = client.get_record(&patient, &record_id);
        assert_eq!(record.record_id, record_id);
        assert_eq!(record.record_description, rdesc);

        // The per-patient index page must still be readable too.
        let page = client.get_records_by_category(&admin, &category, &0u32);
        assert_eq!(page.len(), 1);
        assert_eq!(page.get(0).unwrap(), record_id);
    }
}

/// Tests for issue #1215: resumable, budgeted `deregister_patient`.
#[cfg(test)]
mod deregister_patient_tests {
    use crate::{ConsentScope, Error, HealthRecords, HealthRecordsClient, RecordCategory};
    use shared::privacy::{EncryptedEnvelopeRef, PolicyMetadata};
    use soroban_sdk::{testutils::Address as _, Address, BytesN, Env, String, Symbol};

    fn setup(env: &Env) -> (HealthRecordsClient<'static>, Address, Address) {
        let mock_pr_id = env.register(crate::test::MockProviderRegistry, ());
        let admin = Address::generate(env);
        let contract_id = env.register(HealthRecords, (&admin, &mock_pr_id));
        let client = HealthRecordsClient::new(env, &contract_id);
        let patient = Address::generate(env);
        let provider = Address::generate(env);
        (client, patient, provider)
    }

    fn encrypted_ref(env: &Env, seed: u8) -> EncryptedEnvelopeRef {
        EncryptedEnvelopeRef {
            content_hash: BytesN::from_array(env, &[seed; 32]),
            envelope_uri: String::from_str(env, "enc+ipfs://bafyvalidhealthref"),
            key_version_id: String::from_str(env, "kv:v01"),
        }
    }

    fn policy(env: &Env) -> PolicyMetadata {
        PolicyMetadata {
            retention_class: Symbol::new(env, "clinical"),
            access_policy_hash: BytesN::from_array(env, &[7u8; 32]),
            purpose: Symbol::new(env, "treatment"),
        }
    }

    fn full_scope() -> ConsentScope {
        ConsentScope {
            can_read: true,
            can_write: true,
            can_share: true,
            expires_at: 0,
        }
    }

    #[test]
    fn test_deregister_rejects_zero_max_items() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, _provider) = setup(&env);

        let result = client.try_deregister_patient(&patient, &1u64, &0u32);
        assert!(result.is_err(), "max_items == 0 must be rejected");
    }

    #[test]
    fn test_deregister_batched_erasure_requires_multiple_calls() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, patient, provider) = setup(&env);

        client.grant_consent(&patient, &provider, &full_scope());

        // Create more records than the per-call budget so erasure must resume.
        let mut record_ids = soroban_sdk::Vec::new(&env);
        for seed in 1u8..=6u8 {
            let id = client.create_record(
                &patient,
                &provider,
                &encrypted_ref(&env, seed),
                &RecordCategory::Lab,
                &Some(String::from_str(&env, "LAB")),
                &policy(&env),
            );
            record_ids.push_back(id);
        }

        let max_items: u32 = 2;
        let mut nonce: u64 = 1;
        let mut previous_remaining: Option<u32> = None;
        let mut calls = 0u32;

        loop {
            let remaining = client.deregister_patient(&patient, &nonce, &max_items);
            calls += 1;

            if let Some(prev) = previous_remaining {
                assert!(
                    remaining < prev,
                    "remaining must decrease monotonically: {} -> {}",
                    prev,
                    remaining
                );
            }
            previous_remaining = Some(remaining);

            if remaining == 0 {
                break;
            }

            assert!(calls < 20, "erasure did not converge");
            nonce += 1;
        }

        assert!(calls > 1, "erasure should require multiple budgeted calls");

        // Every record must be unreadable afterwards, even by the patient.
        for i in 0..record_ids.len() {
            let id = record_ids.get(i).unwrap();
            let result = client.try_get_record(&patient, &id);
            assert!(result.is_err(), "record {} should be unreadable after erasure", id);
        }
    }
}
