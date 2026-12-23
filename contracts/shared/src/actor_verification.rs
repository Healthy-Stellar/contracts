#![no_std]

use soroban_sdk::{contracttype, vec, Address, Env, IntoVal, Symbol};

/// Actor types for verification
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActorType {
    Patient,
    Provider,
    Hospital,
    Insurer,
}

/// Cached positive verification result with expiration.
/// Only successful verifications are cached; failures are never stored.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerificationCache {
    pub verified: bool,
    pub expires_at: u64,
}

/// Storage key for verification cache
#[contracttype]
pub enum VerificationKey {
    Cache(ActorType, Address),
    /// Registry contract addresses stored by the host contract during initialization.
    PatientRegistry,
    ProviderRegistry,
    HospitalRegistry,
    InsurerRegistry,
    /// Optional doctor-registry consulted for provider (clinician) activity checks.
    DoctorRegistry,
}

/// Errors returned by [`verify_actor`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerificationError {
    /// No registry address is stored for the requested actor type.
    RegistryNotConfigured,
}

/// Lifetime of a cached positive result, in ledger seconds (5 minutes).
///
/// Kept short so that a deactivation in the registry takes effect quickly.
/// Negative results are never cached, so a newly registered actor is accepted
/// on the very next check.
pub const CACHE_DURATION: u64 = 300;

/// Verify if an address is a registered actor of the given type.
///
/// Registry addresses must be stored in instance storage under the
/// `VerificationKey::{Patient,Provider,Hospital,Insurer}Registry` keys
/// before this function is called; otherwise
/// [`VerificationError::RegistryNotConfigured`] is returned.
///
/// A positive result is cached in temporary storage for [`CACHE_DURATION`]
/// seconds to save repeated cross-contract calls. A negative result is not
/// cached, and clears any cached entry for the actor.
pub fn verify_actor(
    env: &Env,
    actor_type: ActorType,
    address: &Address,
) -> Result<bool, VerificationError> {
    // Check cache first (only positive results are ever stored)
    let cache_key = VerificationKey::Cache(actor_type.clone(), address.clone());
    if let Some(cache) = env
        .storage()
        .temporary()
        .get::<VerificationKey, VerificationCache>(&cache_key)
    {
        if cache.verified && env.ledger().timestamp() < cache.expires_at {
            return Ok(true);
        }
    }

    let registry_key = match actor_type {
        ActorType::Patient => VerificationKey::PatientRegistry,
        ActorType::Provider => VerificationKey::ProviderRegistry,
        ActorType::Hospital => VerificationKey::HospitalRegistry,
        ActorType::Insurer => VerificationKey::InsurerRegistry,
    };
    let registry: Address = env
        .storage()
        .instance()
        .get::<VerificationKey, Address>(&registry_key)
        .ok_or(VerificationError::RegistryNotConfigured)?;

    // Perform verification based on actor type
    let verified = match actor_type {
        ActorType::Patient => call_registry(env, &registry, "is_patient_registered", address),
        ActorType::Provider => verify_provider(env, &registry, address),
        ActorType::Hospital => call_registry(env, &registry, "is_hospital_active", address),
        ActorType::Insurer => call_registry(env, &registry, "is_insurer_active", address),
    };

    if verified {
        let cache = VerificationCache {
            verified: true,
            expires_at: env.ledger().timestamp().saturating_add(CACHE_DURATION),
        };
        env.storage().temporary().set(&cache_key, &cache);
    } else {
        env.storage().temporary().remove(&cache_key);
    }

    Ok(verified)
}

fn call_registry(env: &Env, registry: &Address, func: &str, address: &Address) -> bool {
    let args = vec![env, address.clone().into_val(env)];
    env.invoke_contract(registry, &Symbol::new(env, func), args)
}

fn verify_provider(env: &Env, registry: &Address, address: &Address) -> bool {
    if !is_provider_registered(env, registry, address) {
        return false;
    }

    // If a doctor-registry is configured, a provider must also be an active doctor.
    if let Some(doctor_registry) = env
        .storage()
        .instance()
        .get::<VerificationKey, Address>(&VerificationKey::DoctorRegistry)
    {
        return is_doctor_active(env, &doctor_registry, address);
    }

    true
}

/// Helper to check if a provider is registered with a provider registry.
pub fn is_provider_registered(env: &Env, provider_registry: &Address, provider: &Address) -> bool {
    let args = vec![env, provider.clone().into_val(env)];
    env.invoke_contract(provider_registry, &Symbol::new(env, "is_provider"), args)
}

/// Helper to check whether a doctor profile is active in the doctor registry.
/// Consults `doctor-registry`'s `is_active` entry point so that deactivation
/// in the doctor registry takes effect for provider checks.
pub fn is_doctor_active(env: &Env, doctor_registry: &Address, doctor: &Address) -> bool {
    let args = vec![env, doctor.clone().into_val(env)];
    env.invoke_contract(doctor_registry, &Symbol::new(env, "is_active"), args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, Address, Env};
    use soroban_sdk::testutils::{Address as _, Ledger};

    #[contract]
    pub struct MockProviderRegistry;

    #[contractimpl]
    impl MockProviderRegistry {
        pub fn is_provider(_env: Env, _provider: Address) -> bool {
            true
        }
    }

    #[contract]
    pub struct MockDoctorRegistry;

    #[contractimpl]
    impl MockDoctorRegistry {
        pub fn is_active(_env: Env, _doctor: Address) -> bool {
            true
        }
    }

    #[contract]
    pub struct MockPatientRegistry;

    #[contractimpl]
    impl MockPatientRegistry {
        pub fn register(env: Env, patient: Address) {
            env.storage().persistent().set(&patient, &true);
        }

        pub fn deregister(env: Env, patient: Address) {
            env.storage().persistent().remove(&patient);
        }

        pub fn is_patient_registered(env: Env, patient: Address) -> bool {
            env.storage().persistent().get(&patient).unwrap_or(false)
        }
    }

    /// Host contract whose storage holds the registry address and the cache.
    #[contract]
    pub struct HostContract;

    #[contractimpl]
    impl HostContract {
        pub fn noop() {}
    }

    fn setup_patient_registry(env: &Env) -> (Address, MockPatientRegistryClient<'_>) {
        let host = env.register(HostContract, ());
        let registry_id = env.register(MockPatientRegistry, ());
        env.as_contract(&host, || {
            env.storage()
                .instance()
                .set(&VerificationKey::PatientRegistry, &registry_id);
        });
        (host, MockPatientRegistryClient::new(env, &registry_id))
    }

    fn verify_patient_in(env: &Env, host: &Address, patient: &Address) -> Result<bool, VerificationError> {
        env.as_contract(host, || verify_actor(env, ActorType::Patient, patient))
    }

    #[test]
    fn test_actor_accepted_right_after_registering() {
        let env = Env::default();
        let (host, registry) = setup_patient_registry(&env);
        let patient = Address::generate(&env);

        // Checked just before registering: rejected, and the rejection is not cached.
        assert_eq!(verify_patient_in(&env, &host, &patient), Ok(false));

        registry.register(&patient);

        // Accepted immediately afterwards, without waiting for any cache to expire.
        assert_eq!(verify_patient_in(&env, &host, &patient), Ok(true));
    }

    #[test]
    fn test_unconfigured_registry_returns_error() {
        let env = Env::default();
        let host = env.register(HostContract, ());
        let patient = Address::generate(&env);

        let result = env.as_contract(&host, || verify_actor(&env, ActorType::Patient, &patient));
        assert_eq!(result, Err(VerificationError::RegistryNotConfigured));

        // Nothing is cached for the failed check.
        env.as_contract(&host, || {
            assert!(!env
                .storage()
                .temporary()
                .has(&VerificationKey::Cache(ActorType::Patient, patient.clone())));
        });
    }

    #[test]
    fn test_positive_result_expires_after_cache_duration() {
        let env = Env::default();
        env.ledger().set_timestamp(1_000);
        let (host, registry) = setup_patient_registry(&env);
        let patient = Address::generate(&env);

        registry.register(&patient);
        assert_eq!(verify_patient_in(&env, &host, &patient), Ok(true));

        // Within the cache lifetime the cached positive result is used.
        registry.deregister(&patient);
        env.ledger().set_timestamp(1_000 + CACHE_DURATION - 1);
        assert_eq!(verify_patient_in(&env, &host, &patient), Ok(true));

        // Once it expires, the registry is consulted again.
        env.ledger().set_timestamp(1_000 + CACHE_DURATION);
        assert_eq!(verify_patient_in(&env, &host, &patient), Ok(false));
    }

    #[test]
    fn test_is_provider_registered() {
        let env = Env::default();
        let registry_id = env.register(MockProviderRegistry, ());
        let provider = Address::generate(&env);

        let is_reg = is_provider_registered(&env, &registry_id, &provider);
        assert!(is_reg);
    }

    #[test]
    fn test_is_doctor_active() {
        let env = Env::default();
        let doctor_registry_id = env.register(MockDoctorRegistry, ());
        let doctor = Address::generate(&env);

        assert!(is_doctor_active(&env, &doctor_registry_id, &doctor));
    }
}
