//! Typed errors. Codes 400–499, per the map in `fort-common`.

use fort_common::CommonError;
use soroban_sdk::contracterror;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum RouterError {
    AlreadyInitialized = 400,
    NotInitialized = 401,
    Paused = 402,
    DeadlinePassed = 403,
    NonPositiveAmount = 404,
    MathError = 405,

    /// No request with that id.
    UnknownRequest = 410,
    /// The request is not in the state this transition requires.
    IllegalTransition = 411,
    /// A derived id collided with a live request. Should be unreachable; it is
    /// checked anyway, because "should be unreachable" is what NM-010 was.
    RequestIdCollision = 412,

    /// The refund delay has not elapsed. The EVM version declared this constant
    /// and never checked it — findings NM-004 / NM-010.
    RefundTooEarly = 420,
    /// Cancellation was attempted after a keeper committed. Finding NM-017.
    LockedForFulfilment = 421,

    /// The bridge did not take exactly what it was handed.
    BridgeAmountMismatch = 430,
    /// The adapter reported something other than "nothing stayed on this chain".
    UnexpectedOutcome = 431,
    /// The bridge parameters name a destination the sender did not ask for.
    ///
    /// Finding NM-101. The recipient, the receive token and the chain are the
    /// sender's to choose and are recorded at `deposit`; a keeper supplies the
    /// bridge address and the gas/fee split, which are execution details. A
    /// keeper that could also choose the destination could send every escrowed
    /// deposit to an address of its own.
    BridgeDestinationMismatch = 432,

    /// A rescue or refund tried to reach funds that belong to a user.
    BalanceIsSpokenFor = 440,
    /// An accumulator would have gone negative.
    AccountingUnderflow = 441,

    /// Caller is not the keeper.
    NotKeeper = 450,
    /// Caller is not the request's owner.
    NotRequestOwner = 451,
}

impl From<CommonError> for RouterError {
    fn from(e: CommonError) -> Self {
        match e {
            CommonError::AlreadyInitialized => RouterError::AlreadyInitialized,
            CommonError::NotInitialized => RouterError::NotInitialized,
            CommonError::Paused => RouterError::Paused,
            CommonError::DeadlineExpired => RouterError::DeadlinePassed,
            CommonError::NegativeAmount | CommonError::NonPositiveAmount => {
                RouterError::NonPositiveAmount
            }
            CommonError::MathUnderflow => RouterError::AccountingUnderflow,
            _ => RouterError::MathError,
        }
    }
}
