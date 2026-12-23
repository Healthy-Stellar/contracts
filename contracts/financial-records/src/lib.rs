//! Financial Records Contract
//!
//! Manages patient financial records, billing, payments, and insurance claims
//! on the Stellar blockchain with encryption and access control.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Bytes, BytesN, Env,
    String, Symbol, Vec,
};
use ttl_config::extend_critical_ttl;

// ============================================================================
// Error Types
// ============================================================================

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    Unauthorized = 3,
    RecordNotFound = 4,
    InvalidAmount = 5,
    InvalidStatus = 6,
    AccessDenied = 7,
    GrantNotFound = 8,
    GrantExpired = 9,
    GrantRevoked = 10,
    InvalidInput = 11,
    DuplicateRecord = 12,
    InsufficientFunds = 13,
    PaymentFailed = 14,
    ClaimNotFound = 15,
    InvalidClaimStatus = 16,
    EncryptionError = 17,
    Paused = 18,
    DuplicatePayment = 19,
}

// ============================================================================
// Data Types
// ============================================================================

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordType {
    Invoice,
    Payment,
    InsuranceClaim,
    Refund,
    Adjustment,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordStatus {
    Pending,
    Processing,
    PartiallyPaid,
    Completed,
    Failed,
    Cancelled,
    Disputed,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaimStatus {
    Pending,
    Approved,
    Denied,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaymentMethod {
    Cash,
    CreditCard,
    DebitCard,
    Insurance,
    BankTransfer,
    Crypto,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinancialRecord {
    pub id: u64,
    pub patient_id: Address,
    pub record_type: RecordType,
    pub amount: i128,
    pub currency: Symbol,
    pub status: RecordStatus,
    pub amount_paid: i128,
    pub description: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub encrypted_data: Option<Bytes>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Payment {
    pub id: u64,
    pub record_id: u64,
    pub payer: Address,
    pub amount: i128,
    pub method: PaymentMethod,
    pub paid_at: u64,
    pub transaction_ref: BytesN<32>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsuranceClaim {
    pub id: u64,
    pub record_id: u64,
    pub patient_id: Address,
    pub provider_id: Address,
    pub claim_amount: i128,
    pub approved_amount: i128,
    pub status: ClaimStatus,
    pub submitted_at: u64,
    pub processed_at: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessGrant {
    pub grantee: Address,
    pub granted_by: Address,
    pub granted_at: u64,
    pub expires_at: u64,
    pub revoked: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractConfig {
    pub admin: Address,
    pub paused: bool,
    pub initialized_at: u64,
}

// ============================================================================
// Storage Keys
// ============================================================================

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    Config,
    RecordCounter,
    PaymentCounter,
    ClaimCounter,
    Record(u64),
    Payment(u64),
    Claim(u64),
    PatientRecords(Address),
    AccessGrant(Address, Address),
    PaymentRef(BytesN<32>),
    Provider(Address),
    RecordClaimed(u64),
}

// ============================================================================
// Contract
// ============================================================================

#[contract]
pub struct FinancialRecordsContract;

#[contractimpl]
impl FinancialRecordsContract {
    /// Initialize the contract with an admin address.
    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Config) {
            return Err(Error::AlreadyInitialized);
        }

        admin.require_auth();

        let config = ContractConfig {
            admin,
            paused: false,
            initialized_at: env.ledger().timestamp(),
        };

        env.storage().instance().set(&DataKey::Config, &config);
        env.storage().instance().set(&DataKey::RecordCounter, &0u64);
        env.storage().instance().set(&DataKey::PaymentCounter, &0u64);
        env.storage().instance().set(&DataKey::ClaimCounter, &0u64);

        env.events()
            .publish((symbol_short!("init"),), config.initialized_at);

        Ok(())
    }

    /// Create a new financial record for a patient.
    pub fn create_record(
        env: Env,
        patient_id: Address,
        record_type: RecordType,
        amount: i128,
        currency: Symbol,
        description: String,
        encrypted_data: Option<Bytes>,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env)?;
        patient_id.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let mut counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RecordCounter)
            .unwrap_or(0);
        counter += 1;

        let now = env.ledger().timestamp();
        let record = FinancialRecord {
            id: counter,
            patient_id: patient_id.clone(),
            record_type,
            amount,
            currency,
            status: RecordStatus::Pending,
            amount_paid: 0,
            description,
            created_at: now,
            updated_at: now,
            encrypted_data,
        };

        env.storage()
            .persistent()
            .set(&DataKey::Record(counter), &record);
        extend_critical_ttl(&env, &DataKey::Record(counter));
        env.storage().instance().set(&DataKey::RecordCounter, &counter);

        let mut patient_records: Vec<u64> = env
            .storage()
            .persistent()
            .get(&DataKey::PatientRecords(patient_id.clone()))
            .unwrap_or(Vec::new(&env));
        patient_records.push_back(counter);
        env.storage()
            .persistent()
            .set(&DataKey::PatientRecords(patient_id.clone()), &patient_records);
        extend_critical_ttl(&env, &DataKey::PatientRecords(patient_id));

        env.events()
            .publish((symbol_short!("rec_new"),), counter);

        Ok(counter)
    }

    /// Retrieve a financial record by id.
    pub fn get_record(env: Env, record_id: u64) -> Result<FinancialRecord, Error> {
        let key = DataKey::Record(record_id);
        let record: FinancialRecord = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::RecordNotFound)?;
        extend_critical_ttl(&env, &key);
        Ok(record)
    }

    /// Update the status of a financial record (admin only).
    ///
    /// `Completed` and `PartiallyPaid` are derived from payments and cannot be
    /// set directly. Terminal records cannot be changed, and a record with
    /// payments cannot be cancelled since there is no refund path.
    pub fn update_record_status(
        env: Env,
        record_id: u64,
        status: RecordStatus,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env)?;
        Self::require_admin(&env)?;

        let record_key = DataKey::Record(record_id);
        let mut record: FinancialRecord = env
            .storage()
            .persistent()
            .get(&record_key)
            .ok_or(Error::RecordNotFound)?;
        extend_critical_ttl(&env, &record_key);

        if matches!(status, RecordStatus::Completed | RecordStatus::PartiallyPaid)
            || Self::is_terminal(&record.status)
            || (status == RecordStatus::Cancelled && record.amount_paid > 0)
        {
            return Err(Error::InvalidStatus);
        }

        record.status = status;
        record.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&record_key, &record);
        extend_critical_ttl(&env, &record_key);

        env.events()
            .publish((symbol_short!("rec_upd"),), record_id);

        Ok(())
    }

    /// Cancel an unpaid record (patient only). Only `Pending` records can be cancelled.
    pub fn request_cancel(env: Env, patient_id: Address, record_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env)?;
        patient_id.require_auth();

        let mut record: FinancialRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Record(record_id))
            .ok_or(Error::RecordNotFound)?;

        if record.patient_id != patient_id {
            return Err(Error::Unauthorized);
        }
        if record.status != RecordStatus::Pending {
            return Err(Error::InvalidStatus);
        }

        record.status = RecordStatus::Cancelled;
        record.updated_at = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&DataKey::Record(record_id), &record);

        env.events()
            .publish((symbol_short!("rec_upd"),), record_id);

        Ok(())
    }

    /// Record a payment against a financial record.
    pub fn record_payment(
        env: Env,
        record_id: u64,
        payer: Address,
        amount: i128,
        method: PaymentMethod,
        transaction_ref: BytesN<32>,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env)?;
        payer.require_auth();

        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let record_key = DataKey::Record(record_id);
        let mut record: FinancialRecord = env
            .storage()
            .persistent()
            .get(&record_key)
            .ok_or(Error::RecordNotFound)?;
        extend_critical_ttl(&env, &record_key);

        if payer != record.patient_id
            && !Self::has_access(env.clone(), record.patient_id.clone(), payer.clone())
        {
            return Err(Error::AccessDenied);
        }

        if !matches!(
            record.status,
            RecordStatus::Pending | RecordStatus::Processing | RecordStatus::PartiallyPaid
        ) {
            return Err(Error::InvalidStatus);
        }

        if amount > record.amount - record.amount_paid {
            return Err(Error::InvalidAmount);
        }

        let ref_key = DataKey::PaymentRef(transaction_ref.clone());
        if env.storage().persistent().has(&ref_key) {
            return Err(Error::DuplicatePayment);
        }

        let mut counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PaymentCounter)
            .unwrap_or(0);
        counter += 1;

        let payment = Payment {
            id: counter,
            record_id,
            payer,
            amount,
            method,
            paid_at: env.ledger().timestamp(),
            transaction_ref,
        };

        let payment_key = DataKey::Payment(counter);
        env.storage()
            .persistent()
            .set(&payment_key, &payment);
        extend_critical_ttl(&env, &payment_key);
        env.storage().instance().set(&DataKey::PaymentCounter, &counter);

        record.amount_paid += amount;
        record.status = if record.amount_paid == record.amount {
            RecordStatus::Completed
        } else {
            RecordStatus::PartiallyPaid
        };
        record.updated_at = env.ledger().timestamp();
        env.storage()
            .persistent()
            .set(&record_key, &record);
        extend_critical_ttl(&env, &record_key);

        env.events()
            .publish((symbol_short!("pay_new"),), counter);

        Ok(counter)
    }

    /// Register a provider allowed to submit insurance claims (admin only).
    pub fn register_provider(env: Env, provider_id: Address) -> Result<(), Error> {
        Self::require_admin(&env)?;

        env.storage()
            .persistent()
            .set(&DataKey::Provider(provider_id.clone()), &true);

        env.events()
            .publish((symbol_short!("prv_reg"),), provider_id);

        Ok(())
    }

    /// Submit an insurance claim for a record (registered provider only).
    ///
    /// Total claimed against a record cannot exceed the record amount.
    pub fn submit_claim(
        env: Env,
        record_id: u64,
        provider_id: Address,
        claim_amount: i128,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env)?;
        provider_id.require_auth();

        if !env
            .storage()
            .persistent()
            .get::<DataKey, bool>(&DataKey::Provider(provider_id.clone()))
            .unwrap_or(false)
        {
            return Err(Error::Unauthorized);
        }

        if claim_amount <= 0 {
            return Err(Error::InvalidAmount);
        }

        let record_key = DataKey::Record(record_id);
        let record: FinancialRecord = env
            .storage()
            .persistent()
            .get(&record_key)
            .ok_or(Error::RecordNotFound)?;
        extend_critical_ttl(&env, &record_key);

        let claimed_key = DataKey::RecordClaimed(record_id);
        let already_claimed: i128 = env
            .storage()
            .persistent()
            .get(&claimed_key)
            .unwrap_or(0);
        if claim_amount > record.amount - already_claimed {
            return Err(Error::InvalidAmount);
        }
        env.storage()
            .persistent()
            .set(&claimed_key, &(already_claimed + claim_amount));

        let mut counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ClaimCounter)
            .unwrap_or(0);
        counter += 1;

        let claim = InsuranceClaim {
            id: counter,
            record_id,
            patient_id: record.patient_id.clone(),
            provider_id,
            claim_amount,
            approved_amount: 0,
            status: ClaimStatus::Pending,
            submitted_at: env.ledger().timestamp(),
            processed_at: None,
        };

        let claim_key = DataKey::Claim(counter);
        env.storage()
            .persistent()
            .set(&claim_key, &claim);
        extend_critical_ttl(&env, &claim_key);
        env.storage().instance().set(&DataKey::ClaimCounter, &counter);

        env.events()
            .publish((symbol_short!("clm_new"),), counter);

        Ok(counter)
    }

    /// Process a pending insurance claim as `Approved` or `Denied` (admin only).
    ///
    /// Approved amount must be within `0..=claim_amount`. A denied claim must
    /// have an approved amount of zero and releases its amount back to the record.
    pub fn process_claim(
        env: Env,
        claim_id: u64,
        approved_amount: i128,
        status: ClaimStatus,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env)?;
        Self::require_admin(&env)?;

        let claim_key = DataKey::Claim(claim_id);
        let mut claim: InsuranceClaim = env
            .storage()
            .persistent()
            .get(&claim_key)
            .ok_or(Error::ClaimNotFound)?;
        extend_critical_ttl(&env, &claim_key);

        if claim.status != ClaimStatus::Pending {
            return Err(Error::InvalidClaimStatus);
        }
        let denied = match status {
            ClaimStatus::Approved => false,
            ClaimStatus::Denied => true,
            ClaimStatus::Pending => return Err(Error::InvalidClaimStatus),
        };
        if approved_amount < 0 || approved_amount > claim.claim_amount {
            return Err(Error::InvalidAmount);
        }
        if denied && approved_amount != 0 {
            return Err(Error::InvalidAmount);
        }

        if denied {
            let claimed_key = DataKey::RecordClaimed(claim.record_id);
            let already_claimed: i128 = env
                .storage()
                .persistent()
                .get(&claimed_key)
                .unwrap_or(0);
            env.storage()
                .persistent()
                .set(&claimed_key, &(already_claimed - claim.claim_amount));
        }

        claim.approved_amount = approved_amount;
        claim.status = status;
        claim.processed_at = Some(env.ledger().timestamp());

        env.storage()
            .persistent()
            .set(&claim_key, &claim);
        extend_critical_ttl(&env, &claim_key);

        env.events()
            .publish((symbol_short!("clm_prc"),), claim_id);

        Ok(())
    }

    /// Grant read access to a patient's records.
    pub fn grant_access(
        env: Env,
        patient_id: Address,
        grantee: Address,
        expires_at: u64,
    ) -> Result<(), Error> {
        patient_id.require_auth();

        let grant = AccessGrant {
            grantee: grantee.clone(),
            granted_by: patient_id.clone(),
            granted_at: env.ledger().timestamp(),
            expires_at,
            revoked: false,
        };

        let grant_key = DataKey::AccessGrant(patient_id.clone(), grantee.clone());
        env.storage().persistent().set(&grant_key, &grant);
        extend_critical_ttl(&env, &grant_key);

        env.events().publish(
            (symbol_short!("acc_grn"),),
            (patient_id, grantee),
        );

        Ok(())
    }

    /// Revoke a previously granted access.
    pub fn revoke_access(
        env: Env,
        patient_id: Address,
        grantee: Address,
    ) -> Result<(), Error> {
        patient_id.require_auth();

        let key = DataKey::AccessGrant(patient_id.clone(), grantee.clone());
        let mut grant: AccessGrant = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(Error::GrantNotFound)?;

        extend_critical_ttl(&env, &key);
        grant.revoked = true;
        env.storage().persistent().set(&key, &grant);
        extend_critical_ttl(&env, &key);

        env.events().publish(
            (symbol_short!("acc_rvk"),),
            (patient_id, grantee),
        );

        Ok(())
    }

    /// Check whether a grantee currently has access to a patient's records.
    pub fn has_access(env: Env, patient_id: Address, grantee: Address) -> bool {
        let key = DataKey::AccessGrant(patient_id, grantee);
        match env
            .storage()
            .persistent()
            .get::<DataKey, AccessGrant>(&key)
        {
            Some(grant) => {
                extend_critical_ttl(&env, &key);
                !grant.revoked && grant.expires_at > env.ledger().timestamp()
            }
            None => false,
        }
    }

    /// List all record ids for a patient.
    pub fn get_patient_records(env: Env, patient_id: Address) -> Vec<u64> {
        let key = DataKey::PatientRecords(patient_id);
        let records: Vec<u64> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));
        extend_critical_ttl(&env, &key);
        records
    }

    /// Pause or unpause the contract (admin only).
    pub fn set_paused(env: Env, paused: bool) -> Result<(), Error> {
        Self::require_admin(&env)?;

        let mut config: ContractConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config)
            .ok_or(Error::NotInitialized)?;

        config.paused = paused;
        env.storage().instance().set(&DataKey::Config, &config);

        env.events()
            .publish((symbol_short!("paused"),), paused);

        Ok(())
    }

    // ========================================================================
    // Internal helpers
    // ========================================================================

    fn require_admin(env: &Env) -> Result<Address, Error> {
        let config: ContractConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config)
            .ok_or(Error::NotInitialized)?;
        config.admin.require_auth();
        Ok(config.admin)
    }

    fn is_terminal(status: &RecordStatus) -> bool {
        matches!(
            status,
            RecordStatus::Completed | RecordStatus::Cancelled | RecordStatus::Failed
        )
    }

    fn require_not_paused(env: &Env) -> Result<(), Error> {
        let config: ContractConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config)
            .ok_or(Error::NotInitialized)?;
        if config.paused {
            return Err(Error::Paused);
        }
        Ok(())
    }
}
