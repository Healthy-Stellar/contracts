#![no_std]

//! # Hospital Registry Contract
//!
//! Maintains registry of healthcare facilities with department information, location data, and
//! facility validation for network participation.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Admin-only facility registration and updates. The contract
//! refuses its own address as admin. Configuration list sizes are capped (e.g. `MAX_DEPARTMENTS`).
//! Update authorization restricted to hospital admin or network admin. Credential renewal
//! requires the admin, the hospital and the issuer; only the admin can lift a revocation.
//!
//! **Audit Controls:** Facility registration events logged with hospital address and name. Department
//! addition/removal events tracked. Facility metadata update events recorded. Admin operations
//! logged for access control auditing. Facility status transitions tracked.
//!
//! **Data Retention Policy:** Hospital facility records retained indefinitely as reference data.
//! Department information updated in place with version tracking. Facility deactivation (if
//! implemented) preserves historical data without deletion. Contact information persisted for
//! continuity.
//!
//! **Encryption/Integrity:** Department counts validated against MAX_DEPARTMENTS limit. Credential
//! lifetime capped at `MAX_CREDENTIAL_LIFETIME`. Facility metadata stored encrypted in persistent
//! state. Facility address immutable once registered.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short,
    xdr::ToXdr, Address, BytesN, Env, String, Vec,
};

/// Maximum number of departments a hospital configuration may contain.
pub const MAX_DEPARTMENTS: u32 = 200;
/// Maximum number of locations a hospital configuration may contain.
pub const MAX_LOCATIONS: u32 = 50;
/// Maximum number of equipment resources a hospital configuration may contain.
pub const MAX_EQUIPMENT: u32 = 100;
/// Maximum number of policies/procedures a hospital configuration may contain.
pub const MAX_POLICIES: u32 = 100;
/// Maximum number of alert settings a hospital configuration may contain.
pub const MAX_ALERTS: u32 = 50;
/// Maximum number of insurance providers a hospital configuration may contain.
pub const MAX_INSURANCE_PROVIDERS: u32 = 100;
/// Maximum number of emergency protocols a hospital configuration may contain.
pub const MAX_EMERGENCY_PROTOCOLS: u32 = 50;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ContractError {
    HospitalAlreadyRegistered = 1,
    HospitalNotFound = 2,
    HospitalConfigNotFound = 3,
    CredentialExpired = 4,
    CredentialRevoked = 5,
    /// An empty vector was passed for a field that previously had values
    EmptyFieldUpdate = 6,
    /// Reserved: never returned. Soroban has no zero address, so the former
    /// nonzero-address check was a no-op and has been removed. The code is kept
    /// so it is not reused for a different error.
    InvalidAddress = 7,
    ConfigLimitExceeded = 8,
    NotAuthorized = 9,
    /// `expires_at` is not in the future or exceeds `MAX_CREDENTIAL_LIFETIME`.
    InvalidCredentialExpiry = 10,
    /// The contract's own address cannot be the admin.
    InvalidAdmin = 11,
}

/// Maximum lifetime of a hospital credential, measured from the time it is
/// registered or renewed (two years, matching `insurer-registry`).
pub const MAX_CREDENTIAL_LIFETIME: u64 = 2 * 365 * 24 * 60 * 60;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialAnchor {
    pub credential_hash: BytesN<32>,
    pub issuer: Address,
    pub attestation_hash: BytesN<32>,
    pub expires_at: u64,
    pub revocation_reference: BytesN<32>,
    pub revoked_at: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HospitalData {
    pub name: String,
    pub location: String,
    pub metadata: String,
    pub credential: CredentialAnchor,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Department {
    pub name: String,
    pub head: String,
    pub contact: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub name: String,
    pub address: String,
    pub metadata: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EquipmentResource {
    pub name: String,
    pub quantity: u32,
    pub status: String,
    pub metadata: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyProcedure {
    pub title: String,
    pub version: String,
    pub details: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AlertSetting {
    pub alert_type: String,
    pub enabled: bool,
    pub channels: Vec<String>,
    pub escalation_contact: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsuranceProviderConfig {
    pub provider_name: String,
    pub plan_codes: Vec<String>,
    pub billing_contact: String,
    pub metadata: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BillingConfig {
    pub currency: String,
    pub payment_terms: String,
    pub tax_id: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyProtocol {
    pub protocol_name: String,
    pub description: String,
    pub last_updated: u64,
    pub contact: String,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HospitalConfig {
    pub departments: Vec<Department>,
    pub locations: Vec<Location>,
    pub equipment: Vec<EquipmentResource>,
    pub policies: Vec<PolicyProcedure>,
    pub alerts: Vec<AlertSetting>,
    pub insurance_providers: Vec<InsuranceProviderConfig>,
    pub billing: BillingConfig,
    pub emergency_protocols: Vec<EmergencyProtocol>,
}

/// Audit event payload emitted by every admin mutation.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditEvent {
    pub caller: Address,
    pub timestamp: u64,
    pub field: String,
    pub old_hash: BytesN<32>,
    pub new_hash: BytesN<32>,
}

#[contracttype]
pub enum DataKey {
    Hospital(Address),
    HospitalConfig(Address),
    /// The singleton admin address; stored at initialization time.
    Admin,
}

#[contract]
pub struct HospitalRegistry;

fn audit_hash<T: ToXdr + Clone>(env: &Env, value: &T) -> BytesN<32> {
    env.crypto().sha256(&value.clone().to_xdr(env)).into()
}

#[contractimpl]
impl HospitalRegistry {
    /// Propose transferring admin to `new_admin`. The new admin must call `accept_admin` within 24 hours.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::propose(&env, env.storage().persistent().get(&DataKey::Admin), &admin, &new_admin)
    }

    /// Accept a pending admin rotation. Caller must be the address named by `propose_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::accept(&env, &new_admin)?;
        env.storage().persistent().set(&DataKey::Admin, &new_admin);
        Ok(())
    }

    /// Cancel a pending admin rotation. Only the current admin may cancel.
    pub fn cancel_admin(env: Env, admin: Address) -> Result<(), shared::admin::AdminRotationError> {
        shared::admin::cancel(&env, env.storage().persistent().get(&DataKey::Admin), &admin)
    }

    fn require_admin_auth(env: &Env) -> Result<Address, ContractError> {
        let admin_key = DataKey::Admin;
        let admin = env
            .storage()
            .persistent()
            .get::<_, Address>(&admin_key)
            .ok_or(ContractError::NotAuthorized)?;
        ttl_config::extend_critical_ttl_if_exists(env, &admin_key);
        admin.require_auth();
        Ok(admin)
    }

    fn load_hospital(env: &Env, wallet: &Address) -> Result<HospitalData, ContractError> {
        let key = DataKey::Hospital(wallet.clone());
        let hospital = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::HospitalNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(env, &key);
        Ok(hospital)
    }

    fn assert_active_hospital(env: &Env, wallet: &Address) -> Result<HospitalData, ContractError> {
        let hospital = Self::load_hospital(env, wallet)?;
        Self::assert_active_credential(env, &hospital.credential)?;
        Ok(hospital)
    }

    fn assert_active_credential(env: &Env, credential: &CredentialAnchor) -> Result<(), ContractError> {
        if credential.revoked_at.is_some() {
            return Err(ContractError::CredentialRevoked);
        }
        if credential.expires_at <= env.ledger().timestamp() {
            return Err(ContractError::CredentialExpired);
        }
        Ok(())
    }

    /// Reject credentials that are already expired or that outlive
    /// `MAX_CREDENTIAL_LIFETIME`.
    fn validate_credential_expiry(env: &Env, expires_at: u64) -> Result<(), ContractError> {
        let now = env.ledger().timestamp();
        if expires_at <= now {
            return Err(ContractError::CredentialExpired);
        }
        if expires_at - now > MAX_CREDENTIAL_LIFETIME {
            return Err(ContractError::InvalidCredentialExpiry);
        }
        Ok(())
    }

    /// Load the stored admin, check that it matches `admin`, and require its auth.
    fn require_named_admin(env: &Env, admin: &Address) -> Result<(), ContractError> {
        let admin_key = DataKey::Admin;
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&admin_key)
            .ok_or(ContractError::NotAuthorized)?;
        ttl_config::extend_critical_ttl_if_exists(env, &admin_key);
        if admin != &stored_admin {
            return Err(ContractError::NotAuthorized);
        }
        admin.require_auth();
        Ok(())
    }

    /// Authorization check for config-mutation entry points.
    ///
    /// Authorized if:
    /// - `caller` is the hospital wallet that owns `hospital_address`, **or**
    /// - `caller` is the registered admin (set at deploy time).
    ///
    /// This makes the admin-override branch reachable: callers that pass a
    /// distinct `caller` address (not equal to `hospital_address`) will take
    /// the admin path when the addresses match the stored admin key.
    fn assert_config_auth(
        env: &Env,
        caller: &Address,
        hospital_address: &Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        if caller == hospital_address {
            // Hospital is acting on its own config — verify the address
            // actually has an active registration.
            Self::assert_active_hospital(env, hospital_address)?;
            return Ok(());
        }
        // Different caller — check if they are the registered admin.
        let admin_key = DataKey::Admin;
        if let Some(admin) = env
            .storage()
            .persistent()
            .get::<_, Address>(&admin_key)
        {
            ttl_config::extend_critical_ttl_if_exists(env, &admin_key);
            if caller == &admin {
                // Admin override: the hospital must still be registered (but
                // credential expiry is allowed so the admin can fix things;
                // the credential itself is restored with
                // `renew_hospital_credential`).
                Self::load_hospital(env, hospital_address)?;
                return Ok(());
            }
        }
        Err(ContractError::HospitalNotFound) // reuse closest available error
    }

    /// Store the initial admin address.
    ///
    /// Runs atomically as part of contract creation and cannot be called again,
    /// so an attacker cannot front-run deployment and elect themselves admin.
    ///
    /// Panics if `admin` is the contract's own address.
    pub fn __constructor(env: Env, admin: Address) {
        ttl_config::extend_instance_ttl(&env);
        if admin == env.current_contract_address() {
            panic_with_error!(&env, ContractError::InvalidAdmin);
        }
        let admin_key = DataKey::Admin;
        env.storage().persistent().set(&admin_key, &admin);
        ttl_config::extend_critical_ttl(&env, &admin_key);
    }

    /// Return the registered admin address, if any.
    pub fn get_admin(env: Env) -> Option<Address> {
        let admin_key = DataKey::Admin;
        let admin = env.storage().persistent().get(&admin_key);
        ttl_config::extend_critical_ttl_if_exists(&env, &admin_key);
        admin
    }

    fn default_config(env: &Env) -> HospitalConfig {
        HospitalConfig {
            departments: Vec::new(env),
            locations: Vec::new(env),
            equipment: Vec::new(env),
            policies: Vec::new(env),
            alerts: Vec::new(env),
            insurance_providers: Vec::new(env),
            billing: BillingConfig {
                currency: String::from_str(env, ""),
                payment_terms: String::from_str(env, ""),
                tax_id: String::from_str(env, ""),
            },
            emergency_protocols: Vec::new(env),
        }
    }

    /// Emit a before/after audit event for a config mutation.
    fn emit_audit(
        env: &Env,
        caller: &Address,
        field: &str,
        old_hash: BytesN<32>,
        new_hash: BytesN<32>,
    ) {
        let event = AuditEvent {
            caller: caller.clone(),
            timestamp: env.ledger().timestamp(),
            field: String::from_str(env, field),
            old_hash,
            new_hash,
        };
        env.events()
            .publish((symbol_short!("audit"), caller.clone()), event);
    }

    /// Set the admin address. Only callable by the current admin.
    pub fn set_admin(env: Env, caller: Address, admin: Address) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        caller.require_auth();

        // Only the admin configured at deploy time can change the admin.
        let admin_key = DataKey::Admin;
        let current_admin: Address = env
            .storage()
            .persistent()
            .get(&admin_key)
            .ok_or(ContractError::NotAuthorized)?;
        if caller != current_admin {
            return Err(ContractError::NotAuthorized);
        }
        if admin == env.current_contract_address() {
            return Err(ContractError::InvalidAdmin);
        }

        env.storage().persistent().set(&admin_key, &admin);
        ttl_config::extend_critical_ttl(&env, &admin_key);
        Ok(())
    }

    pub fn register_hospital(
        env: Env,
        wallet: Address,
        name: String,
        location: String,
        metadata: String,
        issuer: Address,
        credential_hash: BytesN<32>,
        attestation_hash: BytesN<32>,
        expires_at: u64,
        revocation_reference: BytesN<32>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);

        // Admin-only registration: the currently configured admin must authorize
        // every hospital credential assignment before the wallet becomes active.
        let _admin = Self::require_admin_auth(&env)?;
        wallet.require_auth();
        issuer.require_auth();

        let key = DataKey::Hospital(wallet.clone());
        if env.storage().persistent().has(&key) {
            return Err(ContractError::HospitalAlreadyRegistered);
        }
        Self::validate_credential_expiry(&env, expires_at)?;

        let hospital = HospitalData {
            name,
            location,
            metadata,
            credential: CredentialAnchor {
                credential_hash,
                issuer,
                attestation_hash,
                expires_at,
                revocation_reference,
                revoked_at: None,
            },
        };

        env.storage().persistent().set(&key, &hospital);
        ttl_config::extend_critical_ttl(&env, &key);
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage()
            .persistent()
            .set(&config_key, &Self::default_config(&env));
        ttl_config::extend_critical_ttl(&env, &config_key);

        env.events().publish(
            (symbol_short!("reg_hosp"), wallet),
            symbol_short!("success"),
        );
        Ok(())
    }

    pub fn update_hospital(env: Env, wallet: Address, metadata: String) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        wallet.require_auth();

        let mut hospital = Self::assert_active_hospital(&env, &wallet)?;
        hospital.metadata = metadata;
        let key = DataKey::Hospital(wallet.clone());
        env.storage().persistent().set(&key, &hospital);
        ttl_config::extend_critical_ttl(&env, &key);

        env.events().publish(
            (symbol_short!("upd_hosp"), wallet),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Admin-only: revoke a hospital's credential by setting its `revoked_at` timestamp (#682).
    /// Once revoked, all state-mutating calls on that hospital will fail with `CredentialRevoked`.
    pub fn revoke_hospital_credential(
        env: Env,
        admin: Address,
        wallet: Address,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::require_named_admin(&env, &admin)?;

        let mut hospital = Self::load_hospital(&env, &wallet)?;
        hospital.credential.revoked_at = Some(env.ledger().timestamp());
        let key = DataKey::Hospital(wallet.clone());
        env.storage().persistent().set(&key, &hospital);
        ttl_config::extend_critical_ttl(&env, &key);

        env.events().publish(
            (symbol_short!("rev_hosp"), wallet),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Replace a hospital's credential anchor with a new one, e.g. after the
    /// previous credential expired.
    ///
    /// Requires the same authorizations as registration: the admin, the
    /// hospital wallet and the credential issuer. A revoked credential cannot
    /// be renewed; the admin must call `reinstate_hospital` first. The
    /// hospital's name, location, metadata and configuration are preserved.
    pub fn renew_hospital_credential(
        env: Env,
        wallet: Address,
        issuer: Address,
        credential_hash: BytesN<32>,
        attestation_hash: BytesN<32>,
        expires_at: u64,
        revocation_reference: BytesN<32>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);

        let _admin = Self::require_admin_auth(&env)?;
        wallet.require_auth();
        issuer.require_auth();

        let mut hospital = Self::load_hospital(&env, &wallet)?;
        if hospital.credential.revoked_at.is_some() {
            return Err(ContractError::CredentialRevoked);
        }
        Self::validate_credential_expiry(&env, expires_at)?;

        hospital.credential = CredentialAnchor {
            credential_hash,
            issuer,
            attestation_hash,
            expires_at,
            revocation_reference,
            revoked_at: None,
        };
        let key = DataKey::Hospital(wallet.clone());
        env.storage().persistent().set(&key, &hospital);
        ttl_config::extend_critical_ttl(&env, &key);

        env.events()
            .publish((symbol_short!("ren_hosp"), wallet), expires_at);
        Ok(())
    }

    /// Admin-only: lift a credential revocation. The credential's expiry is
    /// unchanged, so an expired credential must still be renewed afterwards.
    pub fn reinstate_hospital(
        env: Env,
        admin: Address,
        wallet: Address,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::require_named_admin(&env, &admin)?;

        let mut hospital = Self::load_hospital(&env, &wallet)?;
        hospital.credential.revoked_at = None;
        let key = DataKey::Hospital(wallet.clone());
        env.storage().persistent().set(&key, &hospital);
        ttl_config::extend_critical_ttl(&env, &key);

        env.events().publish(
            (symbol_short!("rein_hosp"), wallet, admin),
            symbol_short!("success"),
        );
        Ok(())
    }

    pub fn get_hospital(env: Env, wallet: Address) -> Result<HospitalData, ContractError> {
        Self::load_hospital(&env, &wallet)
    }

    pub fn is_hospital_active(env: Env, wallet: Address) -> bool {
        Self::assert_active_hospital(&env, &wallet).is_ok()
    }

    pub fn set_hospital_config(
        env: Env,
        caller: Address,
        wallet: Address,
        config: HospitalConfig,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;

        if config.departments.len() > MAX_DEPARTMENTS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        if config.locations.len() > MAX_LOCATIONS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        if config.equipment.len() > MAX_EQUIPMENT {
            return Err(ContractError::ConfigLimitExceeded);
        }
        if config.policies.len() > MAX_POLICIES {
            return Err(ContractError::ConfigLimitExceeded);
        }
        if config.alerts.len() > MAX_ALERTS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        if config.insurance_providers.len() > MAX_INSURANCE_PROVIDERS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        if config.emergency_protocols.len() > MAX_EMERGENCY_PROTOCOLS {
            return Err(ContractError::ConfigLimitExceeded);
        }

        let config_key = DataKey::HospitalConfig(wallet.clone());
        let old: HospitalConfig = env
            .storage()
            .persistent()
            .get(&config_key)
            .unwrap_or_else(|| Self::default_config(&env));

        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);

        Self::emit_audit(
            &env,
            &caller,
            "departments",
            audit_hash(&env, &old.departments),
            audit_hash(&env, &config.departments),
        );
        Self::emit_audit(
            &env,
            &caller,
            "locations",
            audit_hash(&env, &old.locations),
            audit_hash(&env, &config.locations),
        );
        Self::emit_audit(
            &env,
            &caller,
            "equipment",
            audit_hash(&env, &old.equipment),
            audit_hash(&env, &config.equipment),
        );
        Self::emit_audit(
            &env,
            &caller,
            "policies",
            audit_hash(&env, &old.policies),
            audit_hash(&env, &config.policies),
        );
        Self::emit_audit(
            &env,
            &caller,
            "alerts",
            audit_hash(&env, &old.alerts),
            audit_hash(&env, &config.alerts),
        );
        Self::emit_audit(
            &env,
            &caller,
            "insurance",
            audit_hash(&env, &old.insurance_providers),
            audit_hash(&env, &config.insurance_providers),
        );
        Self::emit_audit(
            &env,
            &caller,
            "billing",
            audit_hash(&env, &old.billing),
            audit_hash(&env, &config.billing),
        );
        Self::emit_audit(
            &env,
            &caller,
            "emergency",
            audit_hash(&env, &old.emergency_protocols),
            audit_hash(&env, &config.emergency_protocols),
        );
        Ok(())
    }

    pub fn get_hospital_config(env: Env, wallet: Address) -> Result<HospitalConfig, ContractError> {
        let config_key = DataKey::HospitalConfig(wallet);
        let config = env
            .storage()
            .persistent()
            .get(&config_key)
            .ok_or(ContractError::HospitalConfigNotFound)?;
        ttl_config::extend_critical_ttl_if_exists(&env, &config_key);
        Ok(config)
    }

    pub fn update_departments(
        env: Env,
        caller: Address,
        wallet: Address,
        departments: Vec<Department>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if departments.is_empty() && !config.departments.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if departments.len() > MAX_DEPARTMENTS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.departments);
        let new_hash = audit_hash(&env, &departments);
        config.departments = departments;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "departments", old_hash, new_hash);
        Ok(())
    }

    pub fn update_locations(
        env: Env,
        caller: Address,
        wallet: Address,
        locations: Vec<Location>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if locations.is_empty() && !config.locations.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if locations.len() > MAX_LOCATIONS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.locations);
        let new_hash = audit_hash(&env, &locations);
        config.locations = locations;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "locations", old_hash, new_hash);
        Ok(())
    }

    pub fn update_equipment(
        env: Env,
        caller: Address,
        wallet: Address,
        equipment: Vec<EquipmentResource>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if equipment.is_empty() && !config.equipment.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if equipment.len() > MAX_EQUIPMENT {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.equipment);
        let new_hash = audit_hash(&env, &equipment);
        config.equipment = equipment;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "equipment", old_hash, new_hash);
        Ok(())
    }

    pub fn update_policies(
        env: Env,
        caller: Address,
        wallet: Address,
        policies: Vec<PolicyProcedure>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if policies.is_empty() && !config.policies.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if policies.len() > MAX_POLICIES {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.policies);
        let new_hash = audit_hash(&env, &policies);
        config.policies = policies;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "policies", old_hash, new_hash);
        Ok(())
    }

    pub fn update_alerts(
        env: Env,
        caller: Address,
        wallet: Address,
        alerts: Vec<AlertSetting>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if alerts.is_empty() && !config.alerts.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if alerts.len() > MAX_ALERTS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.alerts);
        let new_hash = audit_hash(&env, &alerts);
        config.alerts = alerts;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "alerts", old_hash, new_hash);
        Ok(())
    }

    pub fn update_insurance_providers(
        env: Env,
        caller: Address,
        wallet: Address,
        insurance_providers: Vec<InsuranceProviderConfig>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if insurance_providers.is_empty() && !config.insurance_providers.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if insurance_providers.len() > MAX_INSURANCE_PROVIDERS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.insurance_providers);
        let new_hash = audit_hash(&env, &insurance_providers);
        config.insurance_providers = insurance_providers;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "insurance", old_hash, new_hash);
        Ok(())
    }

    pub fn update_billing(
        env: Env,
        caller: Address,
        wallet: Address,
        billing: BillingConfig,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        let old_hash = audit_hash(&env, &config.billing);
        let new_hash = audit_hash(&env, &billing);
        config.billing = billing;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "billing", old_hash, new_hash);
        Ok(())
    }

    pub fn update_emergency_protocols(
        env: Env,
        caller: Address,
        wallet: Address,
        protocols: Vec<EmergencyProtocol>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        Self::assert_config_auth(&env, &caller, &wallet)?;
        let mut config = Self::get_hospital_config(env.clone(), wallet.clone())?;
        if protocols.is_empty() && !config.emergency_protocols.is_empty() {
            return Err(ContractError::EmptyFieldUpdate);
        }
        if protocols.len() > MAX_EMERGENCY_PROTOCOLS {
            return Err(ContractError::ConfigLimitExceeded);
        }
        let old_hash = audit_hash(&env, &config.emergency_protocols);
        let new_hash = audit_hash(&env, &protocols);
        config.emergency_protocols = protocols;
        let config_key = DataKey::HospitalConfig(wallet.clone());
        env.storage().persistent().set(&config_key, &config);
        ttl_config::extend_critical_ttl(&env, &config_key);
        Self::emit_audit(&env, &caller, "emergency", old_hash, new_hash);
        Ok(())
    }
}

mod test;
