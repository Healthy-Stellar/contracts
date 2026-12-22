use soroban_sdk::contracterror;

#[contracterror]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    Unauthorized = 3,
    RotationPending = 4,
    RotationExpired = 5,
    NoPendingRotation = 6,
    InvalidAmount = 7,
    InsufficientLiquidity = 8,
    PoolPaused = 9,
    InvalidToken = 10,
    SlippageExceeded = 11,
    InvalidFee = 12,
    ZeroAddress = 13,
    InsufficientShares = 14,
    InvalidExpiry = 15,
}
