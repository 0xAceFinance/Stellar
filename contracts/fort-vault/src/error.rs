use fort_common::CommonError;
use soroban_sdk::contracterror;

/// `fort-vault` errors.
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
/// agree. Codes 100–199 are the vault's own, per the map in
/// `fort_common::error`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum VaultError {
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

    // -- registry, 110–119 --------------------------------------------------
    /// No protocol registered under this key.
    UnknownProtocol = 110,
    /// A protocol is already registered under this key.
    ProtocolExists = 111,
    /// The protocol is registered but disabled.
    ProtocolDisabled = 112,

    // -- entries, 120–129 ---------------------------------------------------
    /// More entries than [`crate::MAX_ENTRIES`].
    TooManyEntries = 120,
    /// An entry named an amount that was zero or negative.
    NonPositiveEntryAmount = 121,
    /// The adapter reported a different output token than the entry declared.
    TokenOutMismatch = 122,
    /// The beneficiary's balance did not increase by at least `min_out`.
    ///
    /// Distinct from an adapter's own slippage error: this is the vault's
    /// independent balance-delta measurement, so it fires even when the adapter
    /// claims success.
    OutputBelowMinimum = 123,
    /// Source and target of a rebalance entry are the same protocol.
    RebalanceToSameProtocol = 124,
    /// A split produced fewer parts than there were entries. Unreachable unless
    /// `split_by_weights` breaks its own postcondition; present so the dispatch
    /// loop has no reason to index without checking.
    SplitLengthMismatch = 125,
    /// The adapter reported a different output *form* than the entry declared —
    /// a token where a position was expected, or the reverse.
    ///
    /// This is the check that stops an adapter opting itself out of measurement.
    /// A caller declaring `Token` gets the balance-delta check; an adapter that
    /// answers `Position` to skip it is refused instead of believed.
    OutputKindMismatch = 126,
    /// The entry declared a form this entry point cannot route — currently
    /// [`fort_interfaces::ValueKind::None`], which would mean paying in and
    /// verifying nothing.
    UnsupportedEntryKind = 127,
    /// A rebalance named a [`fort_interfaces::ValueKind::Position`] input.
    ///
    /// Out of scope, and refused up front rather than deep inside an adapter.
    ///
    /// A rebalance's redeem leg names the **vault** as beneficiary, because its
    /// proceeds fund the deposit leg and routing them via the user would need a
    /// second signature. A position-based venue reads that same argument as the
    /// *position owner* (ADR-004), so the redeem would ask the venue to debit an
    /// empty vault position. Both behaviours are correct on their own; one
    /// address cannot serve both roles.
    ///
    /// `withdraw` accepts a position input without difficulty, because there the
    /// beneficiary **is** the user and the two roles coincide. Only rebalance
    /// needs them to differ.
    ///
    /// Lifting this means a position-owner argument on `FortAdapter::execute`,
    /// which reaches every adapter. See ADR-028.
    RebalanceFromPositionUnsupported = 129,
    /// A position leg carried a `min_out` that was not positive.
    ///
    /// The vault cannot measure a position, so `min_out` is the only bound on
    /// the leg. Accepting zero would make the leg unbounded, and "the adapter
    /// said it worked" is not a bound.
    PositionRequiresMinOut = 128,

    // -- splits, 140–149 ------------------------------------------------------
    /// A split part rounded to zero.
    ///
    /// The caller's entry shares are weights, and the fee comes off the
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
    EntryRoundsToZero = 140,

    // -- fee, 130–139 -------------------------------------------------------
    /// Requested fee exceeds [`crate::MAX_FEE_BPS`].
    FeeTooHigh = 130,
    /// No fee change is queued.
    NoFeeChangeQueued = 131,
}

impl From<CommonError> for VaultError {
    /// Code-preserving. Every arm maps to the variant carrying the same `u32`.
    fn from(e: CommonError) -> Self {
        match e {
            CommonError::AlreadyInitialized => VaultError::AlreadyInitialized,
            CommonError::NotInitialized => VaultError::NotInitialized,
            CommonError::NoPendingOwner => VaultError::NoPendingOwner,
            CommonError::Paused => VaultError::Paused,
            CommonError::NotPaused => VaultError::NotPaused,
            CommonError::ActionAlreadyQueued => VaultError::ActionAlreadyQueued,
            CommonError::NoActionQueued => VaultError::NoActionQueued,
            CommonError::ActionHashMismatch => VaultError::ActionHashMismatch,
            CommonError::TimelockNotElapsed => VaultError::TimelockNotElapsed,
            CommonError::TimelockExpired => VaultError::TimelockExpired,
            CommonError::DelayOutOfBounds => VaultError::DelayOutOfBounds,
            CommonError::StorageVersionMismatch => VaultError::StorageVersionMismatch,
            CommonError::MathOverflow => VaultError::MathOverflow,
            CommonError::MathUnderflow => VaultError::MathUnderflow,
            CommonError::DivideByZero => VaultError::DivideByZero,
            CommonError::BpsOutOfRange => VaultError::BpsOutOfRange,
            CommonError::BpsSumMismatch => VaultError::BpsSumMismatch,
            CommonError::IntegerConversion => VaultError::IntegerConversion,
            CommonError::NonPositiveAmount => VaultError::NonPositiveAmount,
            CommonError::NegativeAmount => VaultError::NegativeAmount,
            CommonError::ResidualBalance => VaultError::ResidualBalance,
            CommonError::InvalidAddress => VaultError::InvalidAddress,
            CommonError::DeadlineExpired => VaultError::DeadlineExpired,
            CommonError::EmptyInput => VaultError::EmptyInput,
            // fort-common's allowlist errors; the vault does not use that module,
            // so these are unreachable from here. Mapped rather than left to a
            // catch-all so adding a module cannot silently lose a code.
            CommonError::TargetNotAllowed => VaultError::UnknownProtocol,
            CommonError::EntryPointNotAllowed => VaultError::UnknownProtocol,
        }
    }
}
