use soroban_sdk::{contracterror, contracttype, Address, BytesN, Symbol};

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotAuthorized = 1,
    ReferralNotFound = 2,
    InvalidStatusTransition = 3,
    /// Reserved: never returned. Soroban has no zero address, so the former
    /// nonzero-address check was a no-op and has been removed. The code is kept
    /// so it is not reused for a different error.
    InvalidAddress = 4,
    ProviderNotRegistered = 5,
    AlreadyInitialized = 6,
    NotInitialized = 7,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReferralStatus {
    Pending,
    Accepted,
    Declined,
    Scheduled,
    InProgress,
    Completed,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Referral {
    pub referral_id: u64,
    pub referring_provider: Address,
    pub receiving_provider: Address,
    pub patient_id: Address,
    pub specialty: Symbol,
    pub reason_hash: BytesN<32>,
    pub priority: Symbol,
    pub status: ReferralStatus,
    pub created_at: u64,
    pub accepted_at: Option<u64>,
    pub completed_at: Option<u64>,
    pub consultation_summary_hash: Option<BytesN<32>>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    Referral(u64),
    ReferralCount,
    ProviderRegistry,
    Admin,
    ProviderReferralIndex(Address, u32),
    ProviderReferralIndexHead(Address),
    PatientReferralIndex(Address, u32),
    PatientReferralIndexHead(Address),
}