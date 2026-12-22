use soroban_sdk::{contracttype, Address, String};

/// Metadata stored for each minted badge.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BadgeMetadata {
    pub owner: Address,
    pub badge_type: String,
    pub issued_at: u64,
    /// Optional expiry timestamp (ledger time). `None` means the badge never expires.
    pub expires_at: Option<u64>,
    pub revoked: bool,
}

/// Storage keys used by the nft-badges contract.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataKey {
    /// Allow-list flag for a badge type. Presence means the type is currently allowed.
    AllowedBadgeType(String),
    /// Per-owner active badge slot for a badge type.
    ActiveBadge(Address, String),
    /// Metadata for a badge id.
    Badge(u64),
    /// Monotonic counter for the next badge id.
    NextBadgeId,
    /// Admin address.
    Admin,
}
