#![no_std]

//! # Access Control Contract
//!
//! Comprehensive role-based access control (RBAC) system with unified consent engine,
//! emergency access overrides, and audit trail support for HIPAA-compliant healthcare data access.
//!
//! ## HIPAA Compliance
//!
//! **Access Control Safeguards:** Role-Based Access Control (RBAC) with nine roles (Admin, Doctor, Nurse,
//! Patient, Insurer, Auditor, Provider, PayerReviewer, EmergencyResponder). Expiring role assignments,
//! entity registration validation, and composite uniqueness indexes prevent unauthorized access.
//!
//! **Role Hierarchy:** `grant_role` only succeeds if the granter's highest active role level is
//! strictly greater than the target role's level (see `role_level`). Levels, high to low:
//! the literal contract admin address (5, unconditional) > Admin / EmergencyResponder (4) >
//! Doctor / PayerReviewer (3) > Nurse / Auditor (2) > Provider / Insurer / Patient (1).
//! EmergencyResponder and PayerReviewer sit at the top alongside Admin/Doctor because they unlock
//! high-trust powers — an unsuppressible 1-hour emergency data-access override, and the ability to
//! revoke any grantor's access permissions, respectively — that must never be mintable by a
//! Nurse-level (or lower) account.
//!
//! **Audit Controls:** Monotonic operation IDs (op_id) track every access grant, revocation, consent,
//! and emergency access event. Events published: grant, revoke, consent, revoke_consent, did_aud,
//! emergency_access, deactivate, role_grant, role_revoke. Audit systems can replay events for
//! forensic analysis and compliance reporting.
//!
//! **Data Retention Policy:** Explicit consent records (ConsentRecord) with configurable expiration;
//! temporary storage for emergency access grants (1-hour TTL); persistent storage for role assignments
//! and access permissions. Deregister_patient removes all patient-specific state including Entity,
//! AccessList, DID, and all Consent records.
//!
//! **Encryption/Integrity:** DID (W3C Decentralized Identifier) registration per address provides
//! cryptographic identity anchoring. Commit-reveal anti-front-running mechanism via SHA256 hashing.
//! Rate limiting (10 ops/block) prevents consent operation abuse. All cryptographic operations use
//! Soroban's verified crypto module.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, xdr::ToXdr, Address, Bytes,
    BytesN, Env, String, Vec,
};

mod test;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ContractError {
    InvalidDidFormat = 1,
    AlreadyInitialized = 2,
    EntityAlreadyRegistered = 3,
    EntityNotFound = 4,
    GrantorNotRegistered = 5,
    GranteeNotRegistered = 6,
    AccessAlreadyGranted = 7,
    NotAuthorizedToRevoke = 8,
    AccessPermissionNotFound = 9,
    ContractNotInitialized = 10,
    OnlyAdminCanDeactivate = 11,
    // #228: commit-reveal
    CommitNotFound = 12,
    CommitHashMismatch = 13,
    CommitAlreadyUsed = 14,
    // #223: unified consent engine
    ConsentNotFound = 15,
    ConsentExpired = 16,
    ConsentRevoked = 17,
    ConsentDenied = 18,
    InvalidScopeMask = 19,
    InsufficientRole = 20,
    RoleAlreadyGranted = 21,
    RoleNotFound = 22,
    RateLimitExceeded = 23,
    /// A Vec parameter or accumulator exceeds its maximum allowed length.
    InputTooLarge = 24,
    /// A commit-reveal commit has expired (older than COMMIT_EXPIRY_SECS).
    CommitExpired = 25,
    /// The batch of role assignments exceeds the maximum allowed size.
    BatchTooLarge = 26,
    /// #625: grantor or grantee entity has been deactivated via `deactivate_entity`.
    EntityInactive = 27,
    /// The entity is already active.
    EntityAlreadyActive = 28,
}

/// Maximum number of access permissions a single grantee may accumulate.
pub const MAX_ACCESS_LIST_LEN: u32 = 200;
/// Maximum number of addresses authorized for a single resource.
pub const MAX_RESOURCE_AUTHORIZED: u32 = 200;
/// Maximum entries in a grant_roles_batch call.
pub const BATCH_SIZE_LIMIT: u32 = 20;
/// Commit-reveal window: commits older than this many seconds are rejected.
pub const COMMIT_EXPIRY_SECS: u64 = 3600;

/// #1118: consent scope bits. `check_consent` requires an explicit, non-zero
/// combination of these; `0` is rejected as `InvalidScopeMask`.
pub const SCOPE_READ: u32 = 0x01;
pub const SCOPE_WRITE: u32 = 0x02;
pub const SCOPE_SHARE: u32 = 0x04;
/// #1118: maximum byte length of a consent `legal_basis` string.
pub const MAX_LEGAL_BASIS_LEN: u32 = 64;

/// --------------------
/// Role Types (RBAC)
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Role {
    Admin,
    Doctor,
    Nurse,
    Patient,
    Insurer,
    Auditor,
    Provider,
    PayerReviewer,
    EmergencyResponder,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleAssignment {
    pub granted_by: Address,
    pub granted_at: u64,
    pub expires_at: u64,
}

/// Entry in a bulk role-assignment batch (#491).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoleBatchEntry {
    pub entity: Address,
    pub role: Role,
    /// Role lifetime in seconds from the time of the batch call; 0 = no expiry.
    pub duration_secs: u64,
}

/// --------------------
/// Entity Types
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EntityType {
    Hospital,
    Doctor,
    Patient,
    Insurer,
    Admin,
}

/// --------------------
/// Entity Data
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntityData {
    pub entity_type: EntityType,
    pub name: String,
    pub metadata: String,
    pub active: bool,
}

/// --------------------
/// Access Permission
/// #222: op_id added for correlation / forensic auditability
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessPermission {
    pub resource_id: String,
    pub granted_by: Address,
    pub granted_at: u64,
    pub expires_at: u64, // 0 means no expiration
    pub op_id: u64,      // #222: immutable operation receipt / correlation ID
}

/// --------------------
/// #223: Unified Consent Record
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConsentStatus {
    Active,
    Revoked,
    Expired,
}

/// #1118: closed set of consent purposes. HIPAA treats treatment, payment and
/// health-care operations as separate purposes, so each one needs its own
/// consent; a free-form string allowed `"Treatment"` and `"treatment"` to be
/// two different purposes.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConsentPurpose {
    Treatment,
    Payment,
    Operations,
    Research,
    Imaging,
}

/// Index entry for subject's consent list.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsentIndexEntry {
    pub grantee: Address,
    pub purpose_code: ConsentPurpose,
}

/// #676: index entry recording one (grantee, resource) grant a grantor made,
/// so that deregistering the grantor can revoke every grant it handed out.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantorIndexEntry {
    pub grantee: Address,
    pub resource_id: String,
}

/// A structured consent object capturing all HIPAA/GDPR-relevant semantics.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsentRecord {
    /// The data subject (patient) granting consent.
    pub subject: Address,
    /// The party receiving access (provider, researcher, etc.).
    pub grantee: Address,
    /// Bitmask of permitted operations (e.g. 0x01=read, 0x02=write, 0x04=share).
    pub scope_mask: u32,
    /// Purpose of the consent (#1118: closed enum, not a free-form string).
    pub purpose_code: ConsentPurpose,
    /// Legal basis (e.g. "explicit_consent", "vital_interest", "legal_obligation").
    pub legal_basis: String,
    /// Unix timestamp when consent was granted.
    pub granted_at: u64,
    /// Unix timestamp when consent expires; 0 = no expiry.
    pub expires_at: u64,
    /// Current status.
    pub status: ConsentStatus,
    /// Monotonic operation ID for auditability.
    pub op_id: u64,
}

/// --------------------
/// #228: Pending commit for commit-reveal anti-front-running
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingCommit {
    pub committer: Address,
    pub committed_at: u64,
    pub used: bool,
}

/// --------------------
/// #489: Emergency access override record
/// --------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EmergencyAccessRecord {
    pub responder: Address,
    pub justification_hash: BytesN<32>,
    pub granted_at: u64,
    /// Expires one hour (3600 seconds) after `granted_at`.
    pub expires_at: u64,
    pub op_id: u64,
}

/// --------------------
/// Storage Keys
/// --------------------
#[contracttype]
pub enum DataKey {
    Admin,
    Entity(Address),
    AccessList(Address),                    // Entity -> Vec<AccessPermission>
    ResourceAccess(String),                 // Resource -> Vec<Address> (authorized parties)
    Did(Address),
    // #220: composite uniqueness index: (grantor, grantee, resource) -> bool
    GrantIndex(Address, Address, String),
    // #222: monotonic operation counter
    OpCounter,
    // #228: commit-reveal: hash -> PendingCommit
    Commit(BytesN<32>),
    // #223: unified consent engine
    // (subject, grantee, purpose_code) -> ConsentRecord
    Consent(Address, Address, ConsentPurpose),
    // subject -> Vec<(grantee, purpose_code)> for enumeration
    SubjectConsents(Address),
    // #676: grantor -> Vec<GrantorIndexEntry> of every (grantee, resource) it granted access to
    GrantedByIndex(Address),
    // RBAC: (address, role) -> RoleAssignment
    RoleAssignment(Address, Role),
    // Rate limiting: (address, ledger_sequence) -> u32 count
    RateLimit(Address, u32),
    // #489: (responder, patient) -> EmergencyAccessRecord
    EmergencyAccess(Address, Address),
    // #1069: resource_id -> owner Address (only the owner or an admin may grant access)
    ResourceOwner(String),
}

#[contract]
pub struct AccessControl;

#[contractimpl]
impl AccessControl {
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

    // -------------------------------------------------------------------------
    // Rate limiting
    // -------------------------------------------------------------------------

    const MAX_CONSENT_OPS_PER_BLOCK: u32 = 10;

    /// Increment the per-caller per-block consent operation counter and return
    /// `RateLimitExceeded` if the limit is breached.
    fn check_rate_limit(env: &Env, caller: &Address) -> Result<(), ContractError> {
        let seq = env.ledger().sequence();
        let key = DataKey::RateLimit(caller.clone(), seq);
        let count: u32 = env.storage().temporary().get(&key).unwrap_or(0);
        if count >= Self::MAX_CONSENT_OPS_PER_BLOCK {
            return Err(ContractError::RateLimitExceeded);
        }
        // TTL of 1 ledger is enough — the entry is only meaningful for the
        // current sequence number.
        env.storage().temporary().set(&key, &(count + 1));
        env.storage().temporary().extend_ttl(&key, 1, 1);
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Internal role helpers
    // -------------------------------------------------------------------------

    /// Returns the stored `RoleAssignment` for `(address, role)` if it exists
    /// **and** has not expired. Expired entries are treated as absent.
    fn load_active_role(
        env: &Env,
        address: &Address,
        role: &Role,
    ) -> Option<RoleAssignment> {
        let key = DataKey::RoleAssignment(address.clone(), role.clone());
        let assignment: RoleAssignment = env.storage().persistent().get(&key)?;
        let now = env.ledger().timestamp();
        if assignment.expires_at != 0 && assignment.expires_at <= now {
            return None;
        }
        Some(assignment)
    }

    /// Returns `Ok(assignment)` if the role is active, `Err(ConsentExpired)` if the
    /// role exists but has expired, or `Err(RoleNotFound)` if it was never granted.
    fn check_role_expiry(
        env: &Env,
        address: &Address,
        role: &Role,
    ) -> Result<RoleAssignment, ContractError> {
        let key = DataKey::RoleAssignment(address.clone(), role.clone());
        let assignment: RoleAssignment = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::RoleNotFound)?;
        let now = env.ledger().timestamp();
        if assignment.expires_at != 0 && assignment.expires_at <= now {
            return Err(ContractError::ConsentExpired);
        }
        Ok(assignment)
    }

    /// Asserts that `caller` holds `role` (and the role has not expired).
    /// Returns `ConsentExpired` if expired, `InsufficientRole` otherwise.
    fn require_role(
        env: &Env,
        caller: &Address,
        role: &Role,
    ) -> Result<(), ContractError> {
        // Admin always satisfies any role check.
        let admin_opt: Option<Address> = env.storage().persistent().get(&DataKey::Admin);
        if let Some(ref admin) = admin_opt {
            if caller == admin {
                return Ok(());
            }
        }
        match Self::check_role_expiry(env, caller, role) {
            Ok(_) => Ok(()),
            Err(ContractError::ConsentExpired) => Err(ContractError::ConsentExpired),
            Err(_) => Err(ContractError::InsufficientRole),
        }
    }

    // -------------------------------------------------------------------------
    // Initialize
    // -------------------------------------------------------------------------

    /// Store the admin and bootstrap its role. Runs atomically at deployment, so
    /// it cannot be front-run by a caller passing their own address as admin.
    pub fn __constructor(env: Env, admin: Address) {
        env.storage().persistent().set(&DataKey::Admin, &admin);

        // Bootstrap: give the admin the Admin role so role checks are uniform.
        let bootstrap = RoleAssignment {
            granted_by: admin.clone(),
            granted_at: env.ledger().timestamp(),
            expires_at: 0,
        };
        env.storage().persistent().set(
            &DataKey::RoleAssignment(admin.clone(), Role::Admin),
            &bootstrap,
        );

        env.events()
            .publish((symbol_short!("init"), admin), symbol_short!("success"));
    }

    // -------------------------------------------------------------------------
    // Role management
    // -------------------------------------------------------------------------

    /// Grant `role` to `grantee`. The grantor must hold the `Admin` role **or**
    /// hold a role whose level is strictly higher than the role being granted.
    ///
    /// Role hierarchy (higher value = more privileged), see `role_level`:
    ///   Admin(4) = EmergencyResponder(4) > Doctor(3) = PayerReviewer(3) >
    ///   Nurse(2) = Auditor(2) > Provider/Insurer/Patient(1)
    ///
    /// Note: because the check is strict (`>`), only the literal contract admin
    /// address (treated as level 5) can grant a level-4 role such as
    /// `EmergencyResponder` — holding `Admin` or `EmergencyResponder` itself is
    /// not sufficient to grant another level-4 role.
    ///
    /// # Arguments
    /// * `granter`    - Must hold a role with level > role_level(role).
    /// * `grantee`    - Address receiving the role.
    /// * `role`       - The role to grant.
    /// * `expires_at` - Expiry timestamp; pass `0` for no expiry.
    pub fn grant_role(
        env: Env,
        granter: Address,
        grantee: Address,
        role: Role,
        expires_at: u64,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        granter.require_auth();

        // Determine the granter's highest active role level.
        let granter_level = Self::highest_role_level(&env, &granter);
        let required_level = Self::role_level(&role);

        if granter_level <= required_level {
            return Err(ContractError::InsufficientRole);
        }

        let key = DataKey::RoleAssignment(grantee.clone(), role.clone());
        if env.storage().persistent().has(&key) {
            // Allow re-grant only if the existing assignment has expired.
            if Self::load_active_role(&env, &grantee, &role).is_some() {
                return Err(ContractError::RoleAlreadyGranted);
            }
        }

        let assignment = RoleAssignment {
            granted_by: granter.clone(),
            granted_at: env.ledger().timestamp(),
            expires_at,
        };
        env.storage().persistent().set(&key, &assignment);

        env.events().publish(
            (symbol_short!("role_grt"), grantee, role),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Revoke `role` from `revokee`. Only an address that holds the `Admin`
    /// role may call this.
    ///
    /// # Arguments
    /// * `revoker`  - Must hold the `Admin` role.
    /// * `revokee`  - Address losing the role.
    /// * `role`     - The role to revoke.
    pub fn revoke_role(
        env: Env,
        revoker: Address,
        revokee: Address,
        role: Role,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        revoker.require_auth();
        Self::require_role(&env, &revoker, &Role::Admin)?;

        let key = DataKey::RoleAssignment(revokee.clone(), role.clone());
        if !env.storage().persistent().has(&key) {
            return Err(ContractError::RoleNotFound);
        }
        env.storage().persistent().remove(&key);

        env.events().publish(
            (symbol_short!("role_rev"), revokee, role),
            symbol_short!("success"),
        );
        Ok(())
    }

    /// Returns `true` if `address` currently holds `role` (and it has not
    /// expired). Does **not** require any auth — safe to call as a view.
    pub fn has_role(env: Env, address: Address, role: Role) -> bool {
        // Admin address always satisfies any role.
        let admin_opt: Option<Address> = env.storage().persistent().get(&DataKey::Admin);
        if let Some(ref admin) = admin_opt {
            if &address == admin {
                return true;
            }
        }
        Self::load_active_role(&env, &address, &role).is_some()
    }

    /// Returns the full `RoleAssignment` for `(address, role)`, or an error
    /// if the role was never granted or has expired.
    pub fn get_role_assignment(
        env: Env,
        address: Address,
        role: Role,
    ) -> Result<RoleAssignment, ContractError> {
        Self::load_active_role(&env, &address, &role)
            .ok_or(ContractError::RoleNotFound)
    }

    /// Register a new entity in the system
    pub fn register_entity(
        env: Env,
        wallet: Address,
        entity_type: EntityType,
        name: String,
        metadata: String,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        wallet.require_auth();

        let key = DataKey::Entity(wallet.clone());
        if env.storage().persistent().has(&key) {
            return Err(ContractError::EntityAlreadyRegistered);
        }

        let entity = EntityData {
            entity_type,
            name,
            metadata,
            active: true,
        };

        env.storage().persistent().set(&key, &entity);

        // Initialize empty access list for the entity
        let empty_access: Vec<AccessPermission> = Vec::new(&env);
        env.storage()
            .persistent()
            .set(&DataKey::AccessList(wallet.clone()), &empty_access);

        env.events()
            .publish((symbol_short!("reg_ent"), wallet), symbol_short!("success"));
        Ok(())
    }

    // -----------------------------------------------------------------------
    // #228: Commit phase — caller submits hash(nonce || grantor || grantee ||
    //       resource_id) before the reveal (grant_access) call.
    // -----------------------------------------------------------------------
    /// Commit a hash before calling grant_access to prevent front-running.
    ///
    /// # Arguments
    /// * `committer` - The address that will later call grant_access
    /// * `commit_hash` - sha256(nonce || grantor || grantee || resource_id)
    pub fn commit_grant(
        env: Env,
        committer: Address,
        commit_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        committer.require_auth();

        let key = DataKey::Commit(commit_hash.clone());
        // Reject re-use of the same hash
        if env.storage().temporary().has(&key) {
            return Err(ContractError::CommitAlreadyUsed);
        }

        let commit = PendingCommit {
            committer: committer.clone(),
            committed_at: env.ledger().timestamp(),
            used: false,
        };
        // Store with a TTL of ~1 hour (3600 ledgers at ~1s each)
        env.storage().temporary().set(&key, &commit);
        env.storage()
            .temporary()
            .extend_ttl(&key, 3600, 3600);

        env.events()
            .publish((symbol_short!("committed"), committer), commit_hash);
        Ok(())
    }

    /// Register the owner of a resource (admin only). `register_entity` is
    /// permissionless, so ownership cannot be self-claimed by the grantor.
    ///
    /// # Arguments
    /// * `admin`       - Must hold the `Admin` role (or be the stored admin)
    /// * `resource_id` - The identifier of the resource
    /// * `owner`       - The address allowed to grant access to the resource
    pub fn set_resource_owner(
        env: Env,
        admin: Address,
        resource_id: String,
        owner: Address,
    ) -> Result<(), ContractError> {
        admin.require_auth();
        Self::require_role(&env, &admin, &Role::Admin)?;

        env.storage()
            .persistent()
            .set(&DataKey::ResourceOwner(resource_id.clone()), &owner);

        env.events().publish(
            (symbol_short!("res_own"), resource_id),
            owner,
        );
        Ok(())
    }

    /// Grant access permission to an entity for a specific resource.
    ///
    /// The grantor must be the registered owner of `resource_id` (see
    /// `set_resource_owner`) or hold the `Admin` role (#1069).
    ///
    /// For sensitive operations, callers should first call `commit_grant` with
    /// hash(nonce || grantor || grantee || resource_id) and pass the same
    /// `nonce` here so the contract can verify the commit (anti-front-running).
    ///
    /// Pass `nonce = None` to skip commit-reveal verification (backward-compat).
    ///
    /// # Arguments
    /// * `grantor`      - The address granting access (must be authorized)
    /// * `grantee`      - The address receiving access
    /// * `resource_id`  - The identifier of the resource
    /// * `expires_at`   - Expiration timestamp (0 for no expiration)
    /// * `nonce`        - Optional nonce used in commit_grant
    pub fn grant_access(
        env: Env,
        grantor: Address,
        grantee: Address,
        resource_id: String,
        expires_at: u64,
        nonce: Option<BytesN<32>>,
    ) -> Result<u64, ContractError> {
        ttl_config::extend_instance_ttl(&env);
        grantor.require_auth();

        // #228: verify commit if nonce provided
        if let Some(n) = nonce {
            Self::verify_and_consume_commit(&env, &grantor, &grantee, &resource_id, n)?;
        }

        // Verify grantor is a registered, active entity (#625: a deactivated
        // entity must not be able to keep granting access).
        let grantor_entity: EntityData = env
            .storage()
            .persistent()
            .get(&DataKey::Entity(grantor.clone()))
            .ok_or(ContractError::GrantorNotRegistered)?;
        if !grantor_entity.active {
            return Err(ContractError::EntityInactive);
        }

        // Verify grantee is a registered, active entity (#625: a deactivated
        // entity must not be able to keep receiving access).
        let grantee_entity: EntityData = env
            .storage()
            .persistent()
            .get(&DataKey::Entity(grantee.clone()))
            .ok_or(ContractError::GranteeNotRegistered)?;
        if !grantee_entity.active {
            return Err(ContractError::EntityInactive);
        }

        // #1069: grantor must own the resource (or be an admin). Without this,
        // any self-registered entity could grant access to any resource_id.
        let owner: Option<Address> = env
            .storage()
            .persistent()
            .get(&DataKey::ResourceOwner(resource_id.clone()));
        if owner.as_ref() != Some(&grantor)
            && Self::require_role(&env, &grantor, &Role::Admin).is_err()
        {
            return Err(ContractError::NotResourceOwner);
        }

        // #220: composite uniqueness check — (grantor, grantee, resource_id)
        let grant_idx = DataKey::GrantIndex(
            grantor.clone(),
            grantee.clone(),
            resource_id.clone(),
        );
        if env.storage().persistent().has(&grant_idx) {
            return Err(ContractError::AccessAlreadyGranted);
        }

        // #222: assign monotonic operation ID
        let op_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::OpCounter)
            .unwrap_or(0u64)
            + 1;
        env.storage().instance().set(&DataKey::OpCounter, &op_id);

        let permission = AccessPermission {
            resource_id: resource_id.clone(),
            granted_by: grantor.clone(),
            granted_at: env.ledger().timestamp(),
            expires_at,
            op_id,
        };

        // Add permission to grantee's access list
        let access_key = DataKey::AccessList(grantee.clone());
        let mut access_list: Vec<AccessPermission> = env
            .storage()
            .persistent()
            .get(&access_key)
            .unwrap_or(Vec::new(&env));

        if access_list.len() >= MAX_ACCESS_LIST_LEN {
            return Err(ContractError::InputTooLarge);
        }
        access_list.push_back(permission);
        env.storage().persistent().set(&access_key, &access_list);

        // #220: record composite grant index
        env.storage().persistent().set(&grant_idx, &true);

        // #676: record grantor-side index so deregistering the grantor can
        // find and revoke every grant it made.
        let granted_key = DataKey::GrantedByIndex(grantor.clone());
        let mut granted_index: Vec<GrantorIndexEntry> = env
            .storage()
            .persistent()
            .get(&granted_key)
            .unwrap_or(Vec::new(&env));
        if granted_index.len() >= MAX_ACCESS_LIST_LEN {
            return Err(ContractError::InputTooLarge);
        }
        granted_index.push_back(GrantorIndexEntry {
            grantee: grantee.clone(),
            resource_id: resource_id.clone(),
        });
        env.storage().persistent().set(&granted_key, &granted_index);

        // #224: add grantee to resource's authorized parties (symmetric index)
        let resource_key = DataKey::ResourceAccess(resource_id.clone());
        let mut authorized: Vec<Address> = env
            .storage()
            .persistent()
            .get(&resource_key)
            .unwrap_or(Vec::new(&env));
        if authorized.len() >= MAX_RESOURCE_AUTHORIZED {
            return Err(ContractError::InputTooLarge);
        }
        authorized.push_back(grantee.clone());
        env.storage().persistent().set(&resource_key, &authorized);

        // #222: include op_id in event for correlation
        env.events().publish(
            (symbol_short!("grant"), grantee, resource_id),
            op_id,
        );
        Ok(op_id)
    }

    /// Revoke access permission from an entity for a specific resource.
    ///
    /// Atomically removes the permission from ALL indexes:
    ///   1. grantee's AccessList
    ///   2. resource's ResourceAccess list
    ///   3. composite GrantIndex
    ///
    /// # Arguments
    /// * `revoker`     - The address revoking access (must be the grantor of the
    ///                   targeted permission, the admin, or hold PayerReviewer)
    /// * `revokee`     - The address losing access
    /// * `resource_id` - The identifier of the resource
    /// * `grantor`     - Optional grantor whose grant to revoke. If `None`, the
    ///                   revoker's own grant is preferred, else the first grant
    ///                   on the resource is targeted.
    pub fn revoke_access(
        env: Env,
        revoker: Address,
        revokee: Address,
        resource_id: String,
        grantor: Option<Address>,
    ) -> Result<u64, ContractError> {
        ttl_config::extend_instance_ttl(&env);
        revoker.require_auth();

        let admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(ContractError::ContractNotInitialized)?;

        // --- Step 1: remove one matching grant from grantee's access list ---
        let access_key = DataKey::AccessList(revokee.clone());
        let access_list: Vec<AccessPermission> = env
            .storage()
            .persistent()
            .get(&access_key)
            .unwrap_or(Vec::new(&env));

        let target_grantor = grantor.unwrap_or_else(|| {
            let mut first: Option<Address> = None;
            for i in 0..access_list.len() {
                if let Some(permission) = access_list.get(i) {
                    if permission.resource_id == resource_id {
                        if permission.granted_by == revoker {
                            return revoker.clone();
                        }
                        if first.is_none() {
                            first = Some(permission.granted_by.clone());
                        }
                    }
                }
            }
            first.unwrap_or_else(|| revoker.clone())
        });

        let mut new_access_list: Vec<AccessPermission> = Vec::new(&env);
        let mut found_grantor: Option<Address> = None;
        let mut revoked_op_id: u64 = 0;

        for i in 0..access_list.len() {
            if let Some(permission) = access_list.get(i) {
                if permission.resource_id == resource_id
                    && permission.granted_by == target_grantor
                    && found_grantor.is_none()
                {
                    // Authorize against the matched grant: grantor, admin, or PayerReviewer
                    let is_grantor = permission.granted_by == revoker;
                    let is_admin = revoker == admin;
                    let is_payer_reviewer =
                        Self::load_active_role(&env, &revoker, &Role::PayerReviewer).is_some();
                    if !is_grantor && !is_admin && !is_payer_reviewer {
                        return Err(ContractError::NotAuthorizedToRevoke);
                    }
                    found_grantor = Some(permission.granted_by.clone());
                    revoked_op_id = permission.op_id;
                    // skip — effectively removing it
                } else {
                    new_access_list.push_back(permission);
                }
            }
        }

        let grantor = found_grantor.ok_or(ContractError::AccessPermissionNotFound)?;

        env.storage()
            .persistent()
            .set(&access_key, &new_access_list);

        // --- Step 2: remove exactly one entry for this grant from resource's authorized parties (#224 atomic) ---
        // ResourceAccess holds one entry per grant, so removing every occurrence
        // would drop other grantors' grants and desync it from check_access.
        let resource_key = DataKey::ResourceAccess(resource_id.clone());
        let authorized: Vec<Address> = env
            .storage()
            .persistent()
            .get(&resource_key)
            .unwrap_or(Vec::new(&env));

        let mut new_authorized: Vec<Address> = Vec::new(&env);
        let mut removed_authorized = false;
        for i in 0..authorized.len() {
            if let Some(addr) = authorized.get(i) {
                if addr == revokee && !removed_authorized {
                    removed_authorized = true;
                } else {
                    new_authorized.push_back(addr);
                }
            }
        }
        env.storage()
            .persistent()
            .set(&resource_key, &new_authorized);

        // --- Step 3: remove composite grant index (#220 + #224 symmetric) ---
        let grant_idx = DataKey::GrantIndex(
            grantor.clone(),
            revokee.clone(),
            resource_id.clone(),
        );
        env.storage().persistent().remove(&grant_idx);

        // --- Step 4: remove from grantor-side index (#676) ---
        let granted_key = DataKey::GrantedByIndex(grantor);
        let granted_index: Vec<GrantorIndexEntry> = env
            .storage()
            .persistent()
            .get(&granted_key)
            .unwrap_or(Vec::new(&env));
        let mut new_granted_index: Vec<GrantorIndexEntry> = Vec::new(&env);
        for i in 0..granted_index.len() {
            if let Some(entry) = granted_index.get(i) {
                if !(entry.grantee == revokee && entry.resource_id == resource_id) {
                    new_granted_index.push_back(entry);
                }
            }
        }
        env.storage()
            .persistent()
            .set(&granted_key, &new_granted_index);

        // #222: assign op_id for the revocation event
        let op_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::OpCounter)
            .unwrap_or(0u64)
            + 1;
        env.storage().instance().set(&DataKey::OpCounter, &op_id);

        // #222: include both the revocation op_id and the original grant op_id
        env.events().publish(
            (symbol_short!("revoke"), revokee, resource_id),
            (op_id, revoked_op_id),
        );
        Ok(op_id)
    }

    /// Check if an entity has access to a specific resource
    pub fn check_access(env: Env, entity: Address, resource_id: String) -> bool {
        ttl_config::extend_instance_ttl(&env);
        if let Some(data) = env
            .storage()
            .persistent()
            .get::<DataKey, EntityData>(&DataKey::Entity(entity.clone()))
        {
            if !data.active {
                return false;
            }
        }

        let access_key = DataKey::AccessList(entity);
        let access_list: Vec<AccessPermission> = env
            .storage()
            .persistent()
            .get(&access_key)
            .unwrap_or(Vec::new(&env));

        let current_time = env.ledger().timestamp();

        for i in 0..access_list.len() {
            if let Some(permission) = access_list.get(i) {
                if permission.resource_id == resource_id {
                    if permission.expires_at == 0 || permission.expires_at > current_time {
                        return true;
                    }
                }
            }
        }

        false
    }

    /// Get all entities with access to a specific resource
    pub fn get_authorized_parties(env: Env, resource_id: String) -> Vec<Address> {
        let resource_key = DataKey::ResourceAccess(resource_id);
        env.storage()
            .persistent()
            .get(&resource_key)
            .unwrap_or(Vec::new(&env))
    }

    /// Get entity details by wallet address
    pub fn get_entity(env: Env, wallet: Address) -> Result<EntityData, ContractError> {
        let key = DataKey::Entity(wallet);
        env.storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::EntityNotFound)
    }

    /// Get all access permissions for an entity
    pub fn get_entity_permissions(env: Env, wallet: Address) -> Vec<AccessPermission> {
        let access_key = DataKey::AccessList(wallet);
        env.storage()
            .persistent()
            .get(&access_key)
            .unwrap_or(Vec::new(&env))
    }

    /// Update entity metadata
    pub fn update_entity(env: Env, wallet: Address, metadata: String) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        wallet.require_auth();

        let key = DataKey::Entity(wallet.clone());
        let mut entity: EntityData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::EntityNotFound)?;

        entity.metadata = metadata;
        env.storage().persistent().set(&key, &entity);

        env.events()
            .publish((symbol_short!("upd_ent"), wallet), symbol_short!("success"));
        Ok(())
    }

    /// Deactivate an entity (admin only).
    ///
    /// In addition to marking the entity inactive, this actually revokes the
    /// entity's held permissions and every permission it issued, cleaning up
    /// the symmetric indexes and reverse grantor indexes. It also marks every
    /// `ConsentRecord` where the entity is the subject as `Revoked`, emitting
    /// an `acc_rev`/`cst_rev` event for each. Reactivation does not restore
    /// revoked grants or consents.
    pub fn deactivate_entity(
        env: Env,
        admin: Address,
        wallet: Address,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(ContractError::ContractNotInitialized)?;

        if admin != stored_admin {
            return Err(ContractError::OnlyAdminCanDeactivate);
        }

        let key = DataKey::Entity(wallet.clone());
        let mut entity: EntityData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::EntityNotFound)?;

        entity.active = false;
        env.storage().persistent().set(&key, &entity);

        // ── Revoke every AccessPermission held by this entity ─────────────────
        // Emit an `acc_rev` event per active entry, then actually clear the
        // entity's AccessList plus the symmetric ResourceAccess/GrantIndex
        // entries (mirrors `revoke_access`), instead of only emitting events.
        let access_key = DataKey::AccessList(wallet.clone());
        let access_list: Vec<AccessPermission> = env
            .storage()
            .persistent()
            .get(&access_key)
            .unwrap_or(Vec::new(&env));

        let now = env.ledger().timestamp();
        env.storage().persistent().remove(&access_key);
        for i in 0..access_list.len() {
            if let Some(permission) = access_list.get(i) {
                // Only emit for non-expired permissions — expired ones were
                // already effectively inactive.
                let is_active =
                    permission.expires_at == 0 || permission.expires_at > now;
                if is_active {
                    env.events().publish(
                        (
                            symbol_short!("acc_rev"),
                            wallet.clone(),
                            permission.resource_id.clone(),
                        ),
                        permission.op_id,
                    );
                }

                // Symmetric ResourceAccess cleanup: this entity's entire
                // AccessList is being removed, so it no longer has any grant
                // for this resource, regardless of grantor.
                let resource_key = DataKey::ResourceAccess(permission.resource_id.clone());
                let authorized: Vec<Address> = env
                    .storage()
                    .persistent()
                    .get(&resource_key)
                    .unwrap_or(Vec::new(&env));
                let mut new_authorized: Vec<Address> = Vec::new(&env);
                for j in 0..authorized.len() {
                    if let Some(addr) = authorized.get(j) {
                        if addr != wallet {
                            new_authorized.push_back(addr);
                        }
                    }
                }
                env.storage()
                    .persistent()
                    .set(&resource_key, &new_authorized);

                // Composite GrantIndex cleanup.
                env.storage().persistent().remove(&DataKey::GrantIndex(
                    permission.granted_by.clone(),
                    wallet.clone(),
                    permission.resource_id.clone(),
                ));

                // Remove this grantee from the original grantor's reverse
                // index, otherwise later deregistration walks stale entries.
                let granted_key = DataKey::GrantedByIndex(permission.granted_by.clone());
                let granted_index: Vec<GrantorIndexEntry> = env
                    .storage()
                    .persistent()
                    .get(&granted_key)
                    .unwrap_or(Vec::new(&env));
                let mut new_granted_index: Vec<GrantorIndexEntry> = Vec::new(&env);
                for j in 0..granted_index.len() {
                    if let Some(entry) = granted_index.get(j) {
                        if !(entry.grantee == wallet
                            && entry.resource_id == permission.resource_id)
                        {
                            new_granted_index.push_back(entry);
                        }
                    }
                }
                env.storage()
                    .persistent()
                    .set(&granted_key, &new_granted_index);
            }
        }

        // ── Revoke every AccessPermission issued by this entity ──────────────
        let granted_key = DataKey::GrantedByIndex(wallet.clone());
        let granted_index: Vec<GrantorIndexEntry> = env
            .storage()
            .persistent()
            .get(&granted_key)
            .unwrap_or(Vec::new(&env));
        for i in 0..granted_index.len() {
            if let Some(entry) = granted_index.get(i) {
                let grantee_key = DataKey::AccessList(entry.grantee.clone());
                let grantee_list: Vec<AccessPermission> = env
                    .storage()
                    .persistent()
                    .get(&grantee_key)
                    .unwrap_or(Vec::new(&env));
                let mut new_grantee_list: Vec<AccessPermission> = Vec::new(&env);
                let mut revoked_op_id: Option<u64> = None;
                for j in 0..grantee_list.len() {
                    if let Some(permission) = grantee_list.get(j) {
                        let is_this_grant = permission.resource_id == entry.resource_id
                            && permission.granted_by == wallet;
                        if is_this_grant {
                            let is_active =
                                permission.expires_at == 0 || permission.expires_at > now;
                            if is_active {
                                revoked_op_id = Some(permission.op_id);
                            }
                        } else {
                            new_grantee_list.push_back(permission);
                        }
                    }
                }
                env.storage()
                    .persistent()
                    .set(&grantee_key, &new_grantee_list);

                if let Some(op_id) = revoked_op_id {
                    env.events().publish(
                        (
                            symbol_short!("acc_rev"),
                            entry.grantee.clone(),
                            entry.resource_id.clone(),
                        ),
                        op_id,
                    );
                }

                let mut still_authorized = false;
                for permission in new_grantee_list.iter() {
                    if permission.resource_id == entry.resource_id {
                        still_authorized = true;
                        break;
                    }
                }
                if !still_authorized {
                    let resource_key = DataKey::ResourceAccess(entry.resource_id.clone());
                    let authorized: Vec<Address> = env
                        .storage()
                        .persistent()
                        .get(&resource_key)
                        .unwrap_or(Vec::new(&env));
                    let mut new_authorized: Vec<Address> = Vec::new(&env);
                    for j in 0..authorized.len() {
                        if let Some(addr) = authorized.get(j) {
                            if addr != entry.grantee {
                                new_authorized.push_back(addr);
                            }
                        }
                    }
                    env.storage()
                        .persistent()
                        .set(&resource_key, &new_authorized);
                }

                env.storage().persistent().remove(&DataKey::GrantIndex(
                    wallet.clone(),
                    entry.grantee.clone(),
                    entry.resource_id.clone(),
                ));
            }
        }
        env.storage().persistent().remove(&granted_key);

        // ── Revoke every ConsentRecord where this entity is the subject ───────
        // Walk the subject's consent index, mark each still-Active record as
        // Revoked, and emit a `cst_rev` event for it.
        let idx_key = DataKey::SubjectConsents(wallet.clone());
        let consent_index: Vec<ConsentIndexEntry> = env
            .storage()
            .persistent()
            .get(&idx_key)
            .unwrap_or(Vec::new(&env));

        for i in 0..consent_index.len() {
            if let Some(entry) = consent_index.get(i) {
                let consent_key = DataKey::Consent(
                    wallet.clone(),
                    entry.grantee.clone(),
                    entry.purpose_code,
                );
                if let Some(mut record) = env
                    .storage()
                    .persistent()
                    .get::<DataKey, ConsentRecord>(&consent_key)
                {
                    let is_active = matches!(record.status, ConsentStatus::Active)
                        && (record.expires_at == 0 || record.expires_at > now);
                    if is_active {
                        env.events().publish(
                            (
                                symbol_short!("cst_rev"),
                                wallet.clone(),
                                entry.grantee.clone(),
                            ),
                            (entry.purpose_code, record.op_id),
                        );
                    }
                    record.status = ConsentStatus::Revoked;
                    env.storage().persistent().set(&consent_key, &record);
                }
            }
        }

        // ── Emit the top-level deactivation event ─────────────────────────────
        // Downstream consumers that prefer a single "deactivate = revoke all"
        // signal can listen for this event alone.
        env.events()
            .publish((symbol_short!("deact"), wallet), symbol_short!("success"));
        Ok(())
    }

    /// Reactivate an entity previously deactivated by the administrator.
    /// Revoked consents remain revoked and must be granted again by their subjects.
    pub fn reactivate_entity(
        env: Env,
        admin: Address,
        wallet: Address,
    ) -> Result<(), ContractError> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(ContractError::ContractNotInitialized)?;
        if admin != stored_admin {
            return Err(ContractError::OnlyAdminCanDeactivate);
        }

        let key = DataKey::Entity(wallet.clone());
        let mut entity: EntityData = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::EntityNotFound)?;
        if entity.active {
            return Err(ContractError::EntityAlreadyActive);
        }
        entity.active = true;
        env.storage().persistent().set(&key, &entity);
        env.events()
            .publish((symbol_short!("reactiv"), wallet), symbol_short!("success"));
        Ok(())
    }

    /// Register or update a W3C DID for the provided address.
    pub fn register_did(env: Env, address: Address, did: Bytes) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        address.require_auth();
        Self::validate_did(&did)?;

        let key = DataKey::Did(address.clone());
        let old_did: Option<Bytes> = env.storage().persistent().get(&key);
        let old_hash: Option<BytesN<32>> = old_did.map(|d| env.crypto().sha256(&d).into());
        let new_hash: BytesN<32> = env.crypto().sha256(&did).into();

        env.storage().persistent().set(&key, &did);
        env.events()
            .publish((symbol_short!("did_aud"), address), (old_hash, new_hash));
        Ok(())
    }

    /// Returns the DID registered for an address, if present.
    pub fn get_did(env: Env, address: Address) -> Option<Bytes> {
        env.storage().persistent().get(&DataKey::Did(address))
    }

    // -----------------------------------------------------------------------
    // #223: Unified Consent Engine
    // -----------------------------------------------------------------------

    /// Grant structured consent from a subject (patient) to a grantee.
    ///
    /// # Arguments
    /// * `subject`      - The data subject granting consent (must auth)
    /// * `grantee`      - The party receiving access
    /// * `scope_mask`   - Bitmask: 0x01=read, 0x02=write, 0x04=share
    /// * `purpose_code` - One of [`ConsentPurpose`]
    /// * `legal_basis`  - e.g. "explicit_consent", "vital_interest" (1..=64 bytes)
    /// * `expires_at`   - Unix timestamp strictly in the future; 0 = no expiry
    ///
    /// #1118: the grantee must be a registered, active entity so that the
    /// consent can later be centrally suspended via `deactivate_entity`.
    pub fn grant_consent(
        env: Env,
        subject: Address,
        grantee: Address,
        scope_mask: u32,
        purpose_code: ConsentPurpose,
        legal_basis: String,
        expires_at: u64,
    ) -> Result<u64, ContractError> {
        ttl_config::extend_instance_ttl(&env);
        subject.require_auth();

        Self::check_rate_limit(&env, &subject)?;

        if scope_mask == 0 || (scope_mask & !(SCOPE_READ | SCOPE_WRITE | SCOPE_SHARE)) != 0 {
            return Err(ContractError::InvalidScopeMask);
        }

        if expires_at != 0 && expires_at <= env.ledger().timestamp() {
            return Err(ContractError::InvalidExpiry);
        }

        if legal_basis.is_empty() {
            return Err(ContractError::InvalidLegalBasis);
        }
        if legal_basis.len() > MAX_LEGAL_BASIS_LEN {
            return Err(ContractError::InputTooLarge);
        }

        let grantee_data: EntityData = env
            .storage()
            .persistent()
            .get(&DataKey::Entity(grantee.clone()))
            .ok_or(ContractError::GranteeNotRegistered)?;
        if !grantee_data.active {
            return Err(ContractError::EntityInactive);
        }

        let op_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::OpCounter)
            .unwrap_or(0u64)
            + 1;
        env.storage().instance().set(&DataKey::OpCounter, &op_id);

        let record = ConsentRecord {
            subject: subject.clone(),
            grantee: grantee.clone(),
            scope_mask,
            purpose_code,
            legal_basis,
            granted_at: env.ledger().timestamp(),
            expires_at,
            status: ConsentStatus::Active,
            op_id,
        };

        let key = DataKey::Consent(subject.clone(), grantee.clone(), purpose_code);
        env.storage().persistent().set(&key, &record);

        // Update subject's consent index.
        let idx_key = DataKey::SubjectConsents(subject.clone());
        let mut index: Vec<ConsentIndexEntry> = env
            .storage()
            .persistent()
            .get(&idx_key)
            .unwrap_or(Vec::new(&env));
        // Replace existing entry for same (grantee, purpose) if present.
        let mut found = false;
        for i in 0..index.len() {
            if let Some(entry) = index.get(i) {
                if entry.grantee == grantee && entry.purpose_code == purpose_code {
                    found = true;
                    break;
                }
            }
        }
        if !found {
            index.push_back(ConsentIndexEntry {
                grantee: grantee.clone(),
                purpose_code,
            });
            env.storage().persistent().set(&idx_key, &index);
        }

        env.events().publish(
            (symbol_short!("consent"), subject, grantee),
            (purpose_code, scope_mask, op_id),
        );

        Ok(op_id)
    }

    /// Revoke a previously granted consent.
    pub fn revoke_consent(
        env: Env,
        subject: Address,
        grantee: Address,
        purpose_code: ConsentPurpose,
    ) -> Result<u64, ContractError> {
        ttl_config::extend_instance_ttl(&env);
        subject.require_auth();

        Self::check_rate_limit(&env, &subject)?;

        let key = DataKey::Consent(subject.clone(), grantee.clone(), purpose_code);
        let mut record: ConsentRecord = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::ConsentNotFound)?;

        record.status = ConsentStatus::Revoked;
        env.storage().persistent().set(&key, &record);

        let op_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::OpCounter)
            .unwrap_or(0u64)
            + 1;
        env.storage().instance().set(&DataKey::OpCounter, &op_id);

        env.events().publish(
            (symbol_short!("rev_cst"), subject, grantee),
            (purpose_code, op_id),
        );

        Ok(op_id)
    }

    /// Check whether active consent exists for (subject, grantee, purpose_code)
    /// and that the requested scope bits are all covered.
    /// Returns `Ok(())` if access is permitted, or an error otherwise.
    ///
    /// #1118: `required_scope` must name at least one explicit scope bit;
    /// `0` is rejected with `InvalidScopeMask` instead of matching any
    /// consent. The grantee must be a registered, active entity — an
    /// unregistered grantee could never be deactivated, so its consent could
    /// not be centrally suspended.
    pub fn check_consent(
        env: Env,
        subject: Address,
        grantee: Address,
        purpose_code: ConsentPurpose,
        required_scope: u32,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        let grantee_data: EntityData = env
            .storage()
            .persistent()
            .get(&DataKey::Entity(grantee.clone()))
            .ok_or(ContractError::ConsentDenied)?;
        if !grantee_data.active {
            return Err(ContractError::ConsentDenied);
        }
        if let Some(data) = env
            .storage()
            .persistent()
            .get::<DataKey, EntityData>(&DataKey::Entity(subject.clone()))
        {
            if !data.active {
                return Err(ContractError::ConsentDenied);
            }
        }

        let key = DataKey::Consent(subject, grantee, purpose_code);
        let record: ConsentRecord = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::ConsentNotFound)?;

        match record.status {
            ConsentStatus::Revoked => return Err(ContractError::ConsentRevoked),
            ConsentStatus::Expired => return Err(ContractError::ConsentExpired),
            ConsentStatus::Active => {}
        }

        let now = env.ledger().timestamp();
        if record.expires_at != 0 && now > record.expires_at {
            return Err(ContractError::ConsentExpired);
        }

        if (record.scope_mask & required_scope) != required_scope {
            return Err(ContractError::ConsentDenied);
        }

        Ok(())
    }

    /// Return the full consent record for a (subject, grantee, purpose_code) triple.
    pub fn get_consent(
        env: Env,
        subject: Address,
        grantee: Address,
        purpose_code: ConsentPurpose,
    ) -> Result<ConsentRecord, ContractError> {
        env.storage()
            .persistent()
            .get(&DataKey::Consent(subject, grantee, purpose_code))
            .ok_or(ContractError::ConsentNotFound)
    }

    // -----------------------------------------------------------------------
    // #489: Emergency access override
    // -----------------------------------------------------------------------

    /// Grant 1-hour read-only emergency access to `patient` data.
    ///
    /// Caller must hold the `EmergencyResponder` role.  An
    /// `EmergencyAccessGranted` event is always emitted and cannot be
    /// suppressed.  On the patient's next interaction the emitted event
    /// serves as the notification flag.
    ///
    /// # Arguments
    /// * `responder`          - Must hold `Role::EmergencyResponder`
    /// * `patient`            - The patient whose data is being accessed
    /// * `justification_hash` - sha256 of the written justification (stored off-chain)
    pub fn emergency_access(
        env: Env,
        responder: Address,
        patient: Address,
        justification_hash: BytesN<32>,
    ) -> Result<u64, ContractError> {
        ttl_config::extend_instance_ttl(&env);
        responder.require_auth();

        // Only EmergencyResponder role (or admin) may call this.
        Self::require_role(&env, &responder, &Role::EmergencyResponder)?;

        let now = env.ledger().timestamp();
        let expires_at = now + 3600; // 1 hour

        let op_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::OpCounter)
            .unwrap_or(0u64)
            + 1;
        env.storage().instance().set(&DataKey::OpCounter, &op_id);

        let record = EmergencyAccessRecord {
            responder: responder.clone(),
            justification_hash: justification_hash.clone(),
            granted_at: now,
            expires_at,
            op_id,
        };

        // Stored as temporary so it naturally expires; TTL = 3600 ledgers.
        let key = DataKey::EmergencyAccess(responder.clone(), patient.clone());
        env.storage().temporary().set(&key, &record);
        env.storage().temporary().extend_ttl(&key, 3600, 3600);

        // Mandatory, unsuppressable audit event.
        env.events().publish(
            (symbol_short!("emrg_acc"), responder, patient),
            (justification_hash, expires_at, op_id),
        );

        Ok(op_id)
    }

    /// Check whether an active (non-expired) emergency access grant exists for
    /// `(responder, patient)`.  Safe to call as a view.
    pub fn check_emergency_access(env: Env, responder: Address, patient: Address) -> bool {
        ttl_config::extend_instance_ttl(&env);
        let key = DataKey::EmergencyAccess(responder, patient);
        let record: Option<EmergencyAccessRecord> = env.storage().temporary().get(&key);
        match record {
            Some(r) => env.ledger().timestamp() < r.expires_at,
            None => false,
        }
    }

    // -----------------------------------------------------------------------
    // Patient deregistration hook
    // -----------------------------------------------------------------------

    /// Remove all access-control state for a deregistered patient.
    ///
    /// Clears:
    /// - `Entity` record
    /// - `AccessList` (all permissions granted to the patient), plus the
    ///   symmetric `ResourceAccess`/`GrantIndex` entries for each one
    /// - Every access grant the patient made as grantor, removed from the
    ///   grantee's own `AccessList` along with the symmetric
    ///   `ResourceAccess`/`GrantIndex` entries
    /// - `SubjectConsents` index + every `Consent` record where the patient is
    ///   the subject
    /// - `Did` registration
    ///
    /// Only callable by the stored admin.
    pub fn deregister_patient(env: Env, patient: Address) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        let admin: Address = env
            .storage()
            .persistent()
            .get(&DataKey::Admin)
            .ok_or(ContractError::ContractNotInitialized)?;
        admin.require_auth();

        // Remove entity record
        env.storage()
            .persistent()
            .remove(&DataKey::Entity(patient.clone()));

        // ── Clean up access the patient held as grantee ───────────────────────
        // Removing AccessList(patient) alone leaves the patient's address in
        // ResourceAccess and the composite GrantIndex, which both blocks a
        // future re-grant (spurious AccessAlreadyGranted) and orphans the
        // patient's address in get_authorized_parties().
        let access_key = DataKey::AccessList(patient.clone());
        let access_list: Vec<AccessPermission> = env
            .storage()
            .persistent()
            .get(&access_key)
            .unwrap_or(Vec::new(&env));

        for i in 0..access_list.len() {
            if let Some(permission) = access_list.get(i) {
                let resource_key = DataKey::ResourceAccess(permission.resource_id.clone());
                let authorized: Vec<Address> = env
                    .storage()
                    .persistent()
                    .get(&resource_key)
                    .unwrap_or(Vec::new(&env));
                let mut new_authorized: Vec<Address> = Vec::new(&env);
                for j in 0..authorized.len() {
                    if let Some(addr) = authorized.get(j) {
                        if addr != patient {
                            new_authorized.push_back(addr);
                        }
                    }
                }
                env.storage()
                    .persistent()
                    .set(&resource_key, &new_authorized);

                env.storage().persistent().remove(&DataKey::GrantIndex(
                    permission.granted_by.clone(),
                    patient.clone(),
                    permission.resource_id.clone(),
                ));
            }
        }
        env.storage().persistent().remove(&access_key);

        // ── Revoke access the patient granted to others as grantor ────────────
        // Otherwise a doctor/insurer who received access from the patient
        // retains it forever.
        let granted_key = DataKey::GrantedByIndex(patient.clone());
        let granted_index: Vec<GrantorIndexEntry> = env
            .storage()
            .persistent()
            .get(&granted_key)
            .unwrap_or(Vec::new(&env));

        for i in 0..granted_index.len() {
            if let Some(entry) = granted_index.get(i) {
                // Remove the permission from the grantee's own AccessList.
                let grantee_key = DataKey::AccessList(entry.grantee.clone());
                let grantee_list: Vec<AccessPermission> = env
                    .storage()
                    .persistent()
                    .get(&grantee_key)
                    .unwrap_or(Vec::new(&env));
                let mut new_grantee_list: Vec<AccessPermission> = Vec::new(&env);
                for j in 0..grantee_list.len() {
                    if let Some(permission) = grantee_list.get(j) {
                        let is_this_grant = permission.resource_id == entry.resource_id
                            && permission.granted_by == patient;
                        if !is_this_grant {
                            new_grantee_list.push_back(permission);
                        }
                    }
                }
                env.storage()
                    .persistent()
                    .set(&grantee_key, &new_grantee_list);

                // Symmetric ResourceAccess cleanup.
                let resource_key = DataKey::ResourceAccess(entry.resource_id.clone());
                let authorized: Vec<Address> = env
                    .storage()
                    .persistent()
                    .get(&resource_key)
                    .unwrap_or(Vec::new(&env));
                let mut new_authorized: Vec<Address> = Vec::new(&env);
                for j in 0..authorized.len() {
                    if let Some(addr) = authorized.get(j) {
                        if addr != entry.grantee {
                            new_authorized.push_back(addr);
                        }
                    }
                }
                env.storage()
                    .persistent()
                    .set(&resource_key, &new_authorized);

                // Composite GrantIndex cleanup.
                env.storage().persistent().remove(&DataKey::GrantIndex(
                    patient.clone(),
                    entry.grantee.clone(),
                    entry.resource_id.clone(),
                ));
            }
        }
        env.storage().persistent().remove(&granted_key);

        // Remove DID
        env.storage()
            .persistent()
            .remove(&DataKey::Did(patient.clone()));

        // Remove all consent records where patient is the subject
        let idx_key = DataKey::SubjectConsents(patient.clone());
        let consent_index: Vec<ConsentIndexEntry> = env
            .storage()
            .persistent()
            .get(&idx_key)
            .unwrap_or(Vec::new(&env));

        for i in 0..consent_index.len() {
            if let Some(entry) = consent_index.get(i) {
                env.storage().persistent().remove(&DataKey::Consent(
                    patient.clone(),
                    entry.grantee,
                    entry.purpose_code,
                ));
            }
        }
        env.storage().persistent().remove(&idx_key);

        env.events().publish(
            (symbol_short!("pat_dreg"), patient),
            symbol_short!("ac_clean"),
        );
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    /// Numeric role level for hierarchy enforcement (#488, #626).
    /// Higher value = more privileged. Every role has an explicit level — no
    /// catch-all — so a newly added `Role` variant must be assigned one here
    /// deliberately rather than silently falling into the lowest tier.
    ///
    /// `EmergencyResponder` and `PayerReviewer` are pinned to the
    /// Admin/Doctor tier (4/3) because they unlock high-trust powers (an
    /// unsuppressible emergency data-access override, and the ability to
    /// revoke any grantor's access permissions) that must not be grantable
    /// by a Nurse-level account.
    fn role_level(role: &Role) -> u8 {
        match role {
            Role::Admin => 4,
            Role::EmergencyResponder => 4,
            Role::Doctor => 3,
            Role::PayerReviewer => 3,
            Role::Nurse => 2,
            Role::Auditor => 2,
            Role::Provider => 1,
            Role::Insurer => 1,
            Role::Patient => 1,
        }
    }

    /// Returns the highest active role level held by `address`, or 0 if none.
    /// The stored admin address is unconditionally treated as level 5.
    fn highest_role_level(env: &Env, address: &Address) -> u8 {
        let admin_opt: Option<Address> = env.storage().persistent().get(&DataKey::Admin);
        if let Some(ref admin) = admin_opt {
            if address == admin {
                return 5;
            }
        }
        let roles = [
            Role::Admin,
            Role::Doctor,
            Role::Nurse,
            Role::Patient,
            Role::Insurer,
            Role::Auditor,
            Role::Provider,
            Role::PayerReviewer,
            Role::EmergencyResponder,
        ];
        let mut max_level: u8 = 0;
        for role in &roles {
            if Self::load_active_role(env, address, role).is_some() {
                let lvl = Self::role_level(role);
                if lvl > max_level {
                    max_level = lvl;
                }
            }
        }
        max_level
    }

    fn validate_did(did: &Bytes) -> Result<(), ContractError> {
        // Minimum: "did:a:b" = 7 bytes
        if did.len() < 7 {
            return Err(ContractError::InvalidDidFormat);
        }
        // Must start with "did:"
        if did.get(0).unwrap_or_default() != b'd'
            || did.get(1).unwrap_or_default() != b'i'
            || did.get(2).unwrap_or_default() != b'd'
            || did.get(3).unwrap_or_default() != b':'
        {
            return Err(ContractError::InvalidDidFormat);
        }
        // Find the second colon separating method from identifier.
        // Method must be [a-z0-9]+ (W3C DID spec §3.1).
        let mut second_colon: Option<u32> = None;
        let len = did.len();
        let mut i = 4u32;
        while i < len {
            let ch = did.get(i).unwrap_or_default();
            if ch == b':' {
                second_colon = Some(i);
                break;
            }
            // Method chars must be lowercase alpha or digit
            if !ch.is_ascii_lowercase() && !ch.is_ascii_digit() {
                return Err(ContractError::InvalidDidFormat);
            }
            i += 1;
        }
        let method_end = match second_colon {
            Some(pos) => pos,
            None => return Err(ContractError::InvalidDidFormat), // no second colon
        };
        // Method must be non-empty (method_end > 4)
        if method_end == 4 {
            return Err(ContractError::InvalidDidFormat);
        }
        // Identifier (everything after the second colon) must be non-empty
        if method_end + 1 >= len {
            return Err(ContractError::InvalidDidFormat);
        }
        Ok(())
    }

    /// #228: Verify that a valid commit exists for (grantor, grantee, resource_id, nonce)
    /// and mark it as used.
    fn verify_and_consume_commit(
        env: &Env,
        grantor: &Address,
        grantee: &Address,
        resource_id: &String,
        nonce: BytesN<32>,
    ) -> Result<(), ContractError> {
        // Reconstruct the expected hash: sha256(nonce || grantor_xdr || grantee_xdr || resource_xdr)
        let mut data = Bytes::new(env);
        data.append(&nonce.clone().into());
        data.append(&grantor.clone().to_xdr(env));
        data.append(&grantee.clone().to_xdr(env));
        data.append(&resource_id.clone().to_xdr(env));
        let expected_hash: BytesN<32> = env.crypto().sha256(&data).into();

        let key = DataKey::Commit(expected_hash.clone());
        let mut commit: PendingCommit = env
            .storage()
            .temporary()
            .get(&key)
            .ok_or(ContractError::CommitNotFound)?;

        if commit.used {
            return Err(ContractError::CommitAlreadyUsed);
        }

        if env.ledger().timestamp() > commit.committed_at + COMMIT_EXPIRY_SECS {
            return Err(ContractError::CommitExpired);
        }

        commit.used = true;
        env.storage().temporary().set(&key, &commit);
        Ok(())
    }

    /// Grant a role to multiple entities in a single atomic call (#491).
    ///
    /// # Arguments
    /// * `admin`       - Must hold a role level strictly higher than each role being granted.
    /// * `assignments` - Vec of `RoleBatchEntry`; capped at `BATCH_SIZE_LIMIT`.
    pub fn grant_roles_batch(
        env: Env,
        admin: Address,
        assignments: Vec<RoleBatchEntry>,
    ) -> Result<(), ContractError> {
        ttl_config::extend_instance_ttl(&env);
        admin.require_auth();

        if assignments.len() > BATCH_SIZE_LIMIT {
            return Err(ContractError::BatchTooLarge);
        }

        let granter_level = Self::highest_role_level(&env, &admin);
        let now = env.ledger().timestamp();

        // Validate all entries before writing any (atomicity guarantee).
        for i in 0..assignments.len() {
            let entry = assignments.get(i).unwrap();
            // Hierarchy check
            if granter_level <= Self::role_level(&entry.role) {
                return Err(ContractError::InsufficientRole);
            }
            let key = DataKey::RoleAssignment(entry.entity.clone(), entry.role.clone());
            if env.storage().persistent().has(&key) {
                if Self::load_active_role(&env, &entry.entity, &entry.role).is_some() {
                    return Err(ContractError::RoleAlreadyGranted);
                }
            }
        }

        // Write phase.
        for i in 0..assignments.len() {
            let entry = assignments.get(i).unwrap();
            let expires_at = if entry.duration_secs == 0 {
                0u64
            } else {
                now + entry.duration_secs
            };
            let key = DataKey::RoleAssignment(entry.entity.clone(), entry.role.clone());
            let assignment = RoleAssignment {
                granted_by: admin.clone(),
                granted_at: now,
                expires_at,
            };
            env.storage().persistent().set(&key, &assignment);
            env.events().publish(
                (symbol_short!("role_grt"), entry.entity, entry.role),
                symbol_short!("batch"),
            );
        }

        Ok(())
    }
}
