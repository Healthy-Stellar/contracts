use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    /// Reserved: never returned. Soroban has no zero address, so the former
    /// nonzero-address check was a no-op and has been removed. The code is kept
    /// so it is not reused for a different error.
    InvalidAddress = 1,
    AlreadyInitialized = 2,
    NotAuthorized = 3,
}
