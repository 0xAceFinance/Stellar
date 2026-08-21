use fort_common::CommonError;
use soroban_sdk::contracterror;

/// `fort-swap-router` errors.
///
/// # Two ranges, one enum
///
/// A contract can only return one error type, but the vault's failures come from
/// two places: its own logic, and the `fort-common` primitives it builds on.
/// Rather than collapse every common failure into a single opaque variant — which
/// would give twenty distinct conditions one identity — the common codes are
/// mirrored here **with their original numeric values**.
///
/// So `Error(Contract, #20)` means "paused" whether it was raised by
/// `fort_common::pause` or by anything else in the system, and an integrator
/// learns one code per condition rather than one per layer.
///
/// `test::access::common_error_codes_are_mirrored_exactly` asserts the numbers
/// agree. Codes 200–299 are this contract's own, per the map in
/// `fort_common::error`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum SwapRouterError {
    // -- mirrored from CommonError, identical codes -------------------------
    AlreadyInitialized = 10,
    NotInitialized = 11,
    NoPendingOwner = 12,
    Paused = 20,
    NotPaused = 21,
    ActionAlreadyQueued = 30,
    NoActionQueued = 31,
    ActionHashMismatch = 32,
    TimelockNotElapsed = 33,
    TimelockExpired = 34,
    DelayOutOfBounds = 35,
    StorageVersionMismatch = 40,
    MathOverflow = 60,
    MathUnderflow = 61,
    DivideByZero = 62,
    BpsOutOfRange = 63,
    BpsSumMismatch = 64,
    IntegerConversion = 65,
    NonPositiveAmount = 66,
    NegativeAmount = 67,
    ResidualBalance = 70,
    InvalidAddress = 80,
    DeadlineExpired = 81,
    EmptyInput = 82,

    // -- registry, 210–219 --------------------------------------------------
    /// No protocol registered under this key.
    UnknownProtocol = 210,
    /// A protocol is already registered under this key.
    ProtocolExists = 211,
    /// The protocol is registered but disabled.
    ProtocolDisabled = 212,

    // -- entries, 220–229 ---------------------------------------------------
    /// More entries than [`crate::MAX_ENTRIES`].
    TooManyEntries = 220,
    /// The adapter reported a different output token than the entry declared.
    TokenOutMismatch = 221,
    /// The output did not reach the declared minimum, measured by the router.
    OutputBelowMinimum = 222,
    /// A split produced fewer parts than there were entries. Unreachable unless
    /// `split_with_remainder_to_last` breaks its own postcondition; present so
    /// the dispatch loop has no reason to index without checking.
    SplitLengthMismatch = 223,
    /// The adapter reported a different output *form* than the entry declared.
    OutputKindMismatch = 224,
    /// The entry declared a form this contract cannot route.
    UnsupportedEntryKind = 225,
    /// A position leg carried a `min_out` that was not positive.
    PositionRequiresMinOut = 226,
    /// The swap leg produced something other than spendable base asset.
    SwapMustProduceBaseAsset = 227,

    // -- splits, 240–249 ------------------------------------------------------
    /// A split part rounded to zero.
    ///
    /// The caller's entry shares are basis points, and the fee comes off the
    /// top before they are applied — so an entry that is tiny relative to the
    /// total can be allocated nothing once a fee is set. Dispatching that leg
    /// hands an adapter an amount of zero, which every adapter refuses with
    /// `AdapterError::AmountConversion`: a guaranteed revert, raised by the
    /// wrong contract, naming a value the caller never passed.
    ///
    /// Refused here instead, with this contract's own error. The strategy
    /// executor has always done exactly this for a step
    /// (`NonPositiveStepAmount`); this is the same guard where the same
    /// arithmetic happens. ADR-042.
    EntryRoundsToZero = 240,

    // -- fee, 230–239 -------------------------------------------------------
    /// Requested fee exceeds [`crate::MAX_FEE_BPS`].
    FeeTooHigh = 230,
    /// No fee change is queued.
    NoFeeChangeQueued = 231,
}

impl From<CommonError> for SwapRouterError {
    /// Code-preserving. Every arm maps to the variant carrying the same `u32`.
    fn from(e: CommonError) -> Self {
        match e {
            CommonError::AlreadyInitialized => SwapRouterError::AlreadyInitialized,
            CommonError::NotInitialized => SwapRouterError::NotInitialized,
            CommonError::NoPendingOwner => SwapRouterError::NoPendingOwner,
            CommonError::Paused => SwapRouterError::Paused,
            CommonError::NotPaused => SwapRouterError::NotPaused,
            CommonError::ActionAlreadyQueued => SwapRouterError::ActionAlreadyQueued,
            CommonError::NoActionQueued => SwapRouterError::NoActionQueued,
            CommonError::ActionHashMismatch => SwapRouterError::ActionHashMismatch,
            CommonError::TimelockNotElapsed => SwapRouterError::TimelockNotElapsed,
            CommonError::TimelockExpired => SwapRouterError::TimelockExpired,
            CommonError::DelayOutOfBounds => SwapRouterError::DelayOutOfBounds,
            CommonError::StorageVersionMismatch => SwapRouterError::StorageVersionMismatch,
            CommonError::MathOverflow => SwapRouterError::MathOverflow,
            CommonError::MathUnderflow => SwapRouterError::MathUnderflow,
            CommonError::DivideByZero => SwapRouterError::DivideByZero,
            CommonError::BpsOutOfRange => SwapRouterError::BpsOutOfRange,
            CommonError::BpsSumMismatch => SwapRouterError::BpsSumMismatch,
            CommonError::IntegerConversion => SwapRouterError::IntegerConversion,
            CommonError::NonPositiveAmount => SwapRouterError::NonPositiveAmount,
            CommonError::NegativeAmount => SwapRouterError::NegativeAmount,
            CommonError::ResidualBalance => SwapRouterError::ResidualBalance,
            CommonError::InvalidAddress => SwapRouterError::InvalidAddress,
            CommonError::DeadlineExpired => SwapRouterError::DeadlineExpired,
            CommonError::EmptyInput => SwapRouterError::EmptyInput,
            // fort-common's allowlist errors; the vault does not use that module,
            // so these are unreachable from here. Mapped rather than left to a
            // catch-all so adding a module cannot silently lose a code.
            CommonError::TargetNotAllowed => SwapRouterError::UnknownProtocol,
            CommonError::EntryPointNotAllowed => SwapRouterError::UnknownProtocol,
        }
    }
}
