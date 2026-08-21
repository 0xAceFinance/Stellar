//! Caller-facing step types.

use fort_interfaces::{Action, AdapterParams, ValueKind};
use soroban_sdk::{contracttype, Address, Symbol};

/// One token + amount the executor pulls from the user at the start.
///
/// Used by `execute_strategy_multi_seed` to fund the executor with multiple
/// tokens before any step runs. A constant-product LP deposit needs both pool
/// tokens present, and the executor can only pull them from the user upfront.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Seed {
    pub token: Address,
    pub amount: i128,
}

/// How a step derives the amount it hands to its adapter.
///
/// This is what "chain steps by live balance reads" means concretely: a step
/// does not name a number the previous step was supposed to produce, it reads
/// what is actually there. A quote that came in low therefore shrinks every
/// downstream leg instead of failing one of them for insufficient balance.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepAmount {
    /// Everything the executor currently holds of `token_in`.
    Full,
    /// A basis-point fraction of the executor's live balance of `token_in`.
    Bps(u32),
    /// A fixed amount.
    ///
    /// Still checked against the live balance — a step asking for more than the
    /// executor holds is a typed error, never a partial fill. Permitted because
    /// the funds are the user's own and the user signs the whole strategy;
    /// invariant I6 is about amounts reaching a *backend* unchecked, and this
    /// one is bounded by a balance the executor measured itself.
    Fixed(i128),
}

/// Where a step's output goes.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputTarget {
    /// Stays with the executor, to fund a later step. Intermediate legs.
    Executor,
    /// Goes to the user. Terminal legs, and **mandatory** for anything that
    /// produces a position.
    User,
}

/// One leg of a strategy.
///
/// # Two divergences from the port prompt's shape, both deliberate
///
/// The prompt specifies `Step { adapter, action, token_in, amount_fixed, bps,
/// data: Bytes }`.
///
/// - `data: Bytes` becomes [`AdapterParams`]. ADR-006: a closed
///   `#[contracttype]` enum is validated by the host at the XDR boundary, so
///   there is no decode step and therefore no panic path. An opaque blob would
///   reintroduce the entire "fallible decode of caller-supplied bytes" finding
///   class that the rest of this codebase does not have.
/// - `amount_fixed` plus `bps` becomes one [`StepAmount`]. Two fields encoding
///   one choice invites the state where both are set, and every caller then has
///   to know which wins.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    /// Registry key of the adapter this step dispatches to.
    pub protocol: Symbol,
    pub action: Action,
    /// Token handed to the adapter. Ignored for output-only actions, which take
    /// no input transfer.
    pub token_in: Address,
    pub amount: StepAmount,
    /// What this step produces. See ADR-023.
    pub output_kind: ValueKind,
    pub token_out: Address,
    /// Minimum output, measured by the executor for a token and taken from the
    /// adapter for a position.
    pub min_out: i128,
    /// Where the output lands. A [`ValueKind::Position`] step must name
    /// [`OutputTarget::User`] — see ADR-004.
    pub output_to: OutputTarget,
    pub params: AdapterParams,
}
