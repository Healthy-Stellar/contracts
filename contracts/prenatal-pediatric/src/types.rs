use soroban_sdk::{contracttype, Address, BytesN, String, Vec};

/// Maximum number of guardians allowed per child.
pub const MAX_GUARDIANS: u32 = 5;

/// Record types that can be scoped by an access grant.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
#[allow(clippy::enum_variant_names)]
pub enum RecordType {
    Pregnancy = 0,
    Visit = 1,
    Ultrasound = 2,
    Delivery = 3,
    Growth = 4,
    All = 5,
}

/// A scoped, expiring access grant issued to a grantee.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessGrant {
    pub grantee: Address,
    pub record_type: RecordType,
    pub expires_at: u64,
    pub granted_by: Address,
}

/// A single pediatric growth measurement.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrowthRecord {
    pub age_months: u32,
    pub weight_grams: u32,
    pub height_mm: u32,
    pub recorded_at: u64,
}

/// Event emitted when a pregnancy record is created.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PregnancyCreatedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub pregnancy_id: u64,
    pub timestamp: u64,
}

/// Event emitted when a delivery record is created.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryCreatedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub delivery_id: u64,
    pub timestamp: u64,
}

/// Event emitted when a newborn record is created.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewbornCreatedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub newborn_id: u64,
    pub timestamp: u64,
}

/// Event emitted when a growth record is created.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrowthRecordedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub age_months: u32,
    pub timestamp: u64,
}

/// Event emitted when a guardian is added.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardianAddedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub guardian: Address,
    pub timestamp: u64,
}

/// Event emitted when a guardian is removed.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardianRemovedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub guardian: Address,
    pub timestamp: u64,
}

/// Event emitted when guardianship is released at majority.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardianshipReleasedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub child_wallet: Address,
    pub timestamp: u64,
}

/// Event emitted when a scoped access grant is issued.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessGrantedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub grantee: Address,
    pub record_type: RecordType,
    pub expires_at: u64,
    pub timestamp: u64,
}

/// Event emitted when an access grant is revoked.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessRevokedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub grantee: Address,
    pub timestamp: u64,
}

/// Event emitted when a child identity is bound to a wallet.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentityBoundEvent {
    pub patient_pseudonym: BytesN<32>,
    pub child_wallet: Address,
    pub timestamp: u64,
}

/// Event emitted when a visit record is created.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VisitCreatedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub visit_id: u64,
    pub timestamp: u64,
}

/// Event emitted when an ultrasound record is created.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UltrasoundCreatedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub ultrasound_id: u64,
    pub timestamp: u64,
}

/// Event emitted when a note is attached to a record.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NoteAddedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub note: String,
    pub timestamp: u64,
}

/// Event emitted when a guardian quorum is configured.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardianQuorumSetEvent {
    pub patient_pseudonym: BytesN<32>,
    pub quorum: u32,
    pub timestamp: u64,
}

/// Event emitted when a guardian list is initialized.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuardiansInitializedEvent {
    pub patient_pseudonym: BytesN<32>,
    pub guardians: Vec<Address>,
    pub timestamp: u64,
}
