use soroban_sdk::contracterror;

/// Reserved contract-error code ranges.
///
/// Codes are a public interface: an integrator matching on `Error(Contract, #N)`
/// relies on N never being reused for something else. Each crate owns a block and
/// never allocates outside it.
///
/// | Range | Owner |
/// |---|---|
/// | 1–99 | `fort-common` (this crate) |
/// | 100–199 | `fort-vault` |
/// | 200–299 | `fort-swap-router` |
/// | 300–399 | `fort-strategy-executor` |
/// | 400–499 | `fort-cross-chain-router` |
/// | 500–549 | `leverage-executor` |
/// | 550–599 | `exit-executor` |
/// | 600–699 | `fort-interfaces` (shared adapter errors) |
/// | 700–709 | `soroswap-adapter` |
/// | 710–719 | `blend-supply-adapter` |
/// | 720–729 | `blend-strategy-adapter` |
/// | 730–739 | `blend-flashloan-adapter` |
/// | 740–749 | `defindex-vault-adapter` |
/// | 750–759 | `aqua-lp-adapter` |
/// | 760–769 | `bridge-adapter` |
/// | 770–779 | `blend-flash-receiver` |
/// | 900–999 | reserved for future shared modules |
///
/// # What is deliberately absent
///
/// There is no `NotOwner` variant. Authorization failures are raised by
/// `Address::require_auth`, which traps with a host auth error rather than
/// returning. Inventing a typed error for a case that cannot reach the return
/// path would be documentation of a control flow that does not exist.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum CommonError {
    // -- ownership ---------------------------------------------------------
    /// Owner is already set; initialisation may not run twice.
    AlreadyInitialized = 10,
    /// Contract has not been initialised.
    NotInitialized = 11,
    /// No ownership transfer is currently proposed.
    NoPendingOwner = 12,

    // -- pause -------------------------------------------------------------
    /// Entry point is disabled while the contract is paused.
    Paused = 20,
    /// Contract is not paused.
    NotPaused = 21,

    // -- timelock ----------------------------------------------------------
    /// An action is already queued; only one may be pending at a time.
    ActionAlreadyQueued = 30,
    /// No action is queued.
    NoActionQueued = 31,
    /// The presented action hash does not match the queued one.
    ActionHashMismatch = 32,
    /// The configured delay has not yet elapsed.
    TimelockNotElapsed = 33,
    /// The execution window closed; the queued action has expired.
    TimelockExpired = 34,
    /// Requested delay falls outside the configured minimum and maximum.
    DelayOutOfBounds = 35,

    // -- upgrade -----------------------------------------------------------
    /// Stored storage version is not one this build knows how to migrate from.
    StorageVersionMismatch = 40,

    // -- allowlist ---------------------------------------------------------
    /// Target address is not allowlisted.
    TargetNotAllowed = 50,
    /// Target is allowlisted but this entry point on it is not.
    EntryPointNotAllowed = 51,

    // -- math --------------------------------------------------------------
    /// Checked arithmetic overflowed.
    MathOverflow = 60,
    /// Checked arithmetic underflowed.
    MathUnderflow = 61,
    /// Division by zero.
    DivideByZero = 62,
    /// A basis-points value exceeded 10_000.
    BpsOutOfRange = 63,
    /// A set of basis-points values did not sum to exactly 10_000.
    BpsSumMismatch = 64,
    /// A conversion between integer widths would have changed the value.
    /// Guards the `u128` surfaces on Aquarius and Allbridge.
    IntegerConversion = 65,
    /// A value that must be strictly positive was zero or negative.
    NonPositiveAmount = 66,
    /// A value that must not be negative was negative. Distinct from
    /// [`CommonError::NonPositiveAmount`] because zero is legitimate for a
    /// proportional split and is not for a transfer.
    NegativeAmount = 67,

    // -- sweep -------------------------------------------------------------
    /// A residual balance remained after a sweep that should have emptied it.
    /// Invariant I1 asserted at runtime, not merely in tests.
    ResidualBalance = 70,

    // -- validation --------------------------------------------------------
    /// An address argument was not acceptable in this position.
    InvalidAddress = 80,
    /// A caller-supplied deadline has already passed.
    DeadlineExpired = 81,
    /// A collection argument was empty where at least one element is required.
    EmptyInput = 82,
}
