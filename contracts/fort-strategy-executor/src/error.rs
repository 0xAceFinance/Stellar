use fort_common::CommonError;
use soroban_sdk::contracterror;

/// `fort-strategy-executor` errors.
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
/// agree. Codes 300–399 are this contract's own, per the map in
/// `fort_common::error`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ExecutorError {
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

    // -- registry, 310–319 --------------------------------------------------
    /// No protocol registered under this key.
    UnknownProtocol = 310,
    /// A protocol is already registered under this key.
    ProtocolExists = 311,
    /// The protocol is registered but disabled.
    ProtocolDisabled = 312,

    // -- steps, 320–339 -----------------------------------------------------
    /// More steps than [`crate::MAX_STEPS`].
    TooManySteps = 320,
    /// The adapter reported a different output token than the step declared.
    TokenOutMismatch = 321,
    /// The output did not reach the step's minimum, measured by the executor.
    OutputBelowMinimum = 322,
    /// The adapter reported a different output *form* than the step declared.
    OutputKindMismatch = 323,
    /// The step declared a form this contract cannot route.
    UnsupportedStepKind = 324,
    /// A position step carried a `min_out` that was not positive.
    PositionRequiresMinOut = 325,
    /// A position step named the executor as its output target. The user owns
    /// the position, never this contract — ADR-004.
    PositionMustTargetUser = 326,
    /// A step asked for more of a token than the executor holds.
    InsufficientStepBalance = 327,
    /// A step resolved to a non-positive amount.
    NonPositiveStepAmount = 328,
    /// More tokens across the strategy than [`crate::MAX_TOKENS`].
    TooManyTokens = 329,
    /// The executor still held a token after the final sweep. Unreachable
    /// unless the sweep set is incomplete; present so the guarantee is a
    /// runtime check rather than a belief.
    IncompleteSweep = 330,
}

impl From<CommonError> for ExecutorError {
    /// Code-preserving. Every arm maps to the variant carrying the same `u32`.
    fn from(e: CommonError) -> Self {
        match e {
            CommonError::AlreadyInitialized => ExecutorError::AlreadyInitialized,
            CommonError::NotInitialized => ExecutorError::NotInitialized,
            CommonError::NoPendingOwner => ExecutorError::NoPendingOwner,
            CommonError::Paused => ExecutorError::Paused,
            CommonError::NotPaused => ExecutorError::NotPaused,
            CommonError::ActionAlreadyQueued => ExecutorError::ActionAlreadyQueued,
            CommonError::NoActionQueued => ExecutorError::NoActionQueued,
            CommonError::ActionHashMismatch => ExecutorError::ActionHashMismatch,
            CommonError::TimelockNotElapsed => ExecutorError::TimelockNotElapsed,
            CommonError::TimelockExpired => ExecutorError::TimelockExpired,
            CommonError::DelayOutOfBounds => ExecutorError::DelayOutOfBounds,
            CommonError::StorageVersionMismatch => ExecutorError::StorageVersionMismatch,
            CommonError::MathOverflow => ExecutorError::MathOverflow,
            CommonError::MathUnderflow => ExecutorError::MathUnderflow,
            CommonError::DivideByZero => ExecutorError::DivideByZero,
            CommonError::BpsOutOfRange => ExecutorError::BpsOutOfRange,
            CommonError::BpsSumMismatch => ExecutorError::BpsSumMismatch,
            CommonError::IntegerConversion => ExecutorError::IntegerConversion,
            CommonError::NonPositiveAmount => ExecutorError::NonPositiveAmount,
            CommonError::NegativeAmount => ExecutorError::NegativeAmount,
            CommonError::ResidualBalance => ExecutorError::ResidualBalance,
            CommonError::InvalidAddress => ExecutorError::InvalidAddress,
            CommonError::DeadlineExpired => ExecutorError::DeadlineExpired,
            CommonError::EmptyInput => ExecutorError::EmptyInput,
            // fort-common's allowlist errors; the vault does not use that module,
            // so these are unreachable from here. Mapped rather than left to a
            // catch-all so adding a module cannot silently lose a code.
            CommonError::TargetNotAllowed => ExecutorError::UnknownProtocol,
            CommonError::EntryPointNotAllowed => ExecutorError::UnknownProtocol,
        }
    }
}
