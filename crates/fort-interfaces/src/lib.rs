#![no_std]
//! `fort-interfaces` — the single adapter interface shared by every integration.
//!
//! One trait, one `execute()`, no dual dispatch path.
//!
//! Stripped to only the variants actually deployed:
//! - Soroswap (swap)
//! - Blend Supply/Withdraw
//! - Blend Strategy (collateral/borrow/repay)
//! - Aquarius LP (add/remove liquidity, claim)

pub mod base;

use soroban_sdk::{contractclient, contracterror, contracttype, Address, BytesN, Env, Vec};

/// Whether a backend lets the caller name a receiver, or pays whoever acts.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthClass {
    /// Backend takes a receiver parameter. Output goes straight to the user.
    DirectReceiver,
    /// No receiver parameter — the actor is also the recipient. The adapter acts
    /// as itself, then transfers to the beneficiary.
    ActorOnly,
}

/// What an adapter is being asked to do.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Convert `token_in` to another token.
    Swap,
    /// Supply to a yield venue.
    Supply,
    /// Redeem from a yield venue.
    Withdraw,
    /// Supply as borrowable collateral.
    SupplyCollateral,
    /// Withdraw collateral.
    WithdrawCollateral,
    /// Borrow against collateral. Takes no input transfer.
    Borrow,
    /// Repay debt.
    Repay,
    /// Add liquidity to an AMM pool.
    AddLiquidity,
    /// Remove liquidity from an AMM pool.
    RemoveLiquidity,
    /// Claim accrued incentives. Takes no input transfer.
    ClaimRewards,
}

impl Action {
    /// Whether this action consumes an input token transfer.
    ///
    /// Output-only actions — borrow, withdraw collateral, claim — receive
    /// nothing from the caller, so the caller must not transfer to the adapter
    /// before invoking them.
    pub fn takes_input(&self) -> bool {
        !matches!(
            self,
            Action::Borrow | Action::WithdrawCollateral | Action::ClaimRewards
        )
    }
}

/// How an adapter should derive an amount it passes to a backend.
///
/// Invariant I6 encoded in the type system: no caller-supplied `i128` reaches a
/// backend. See ADR-005.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AmountSource {
    /// The full `amount` passed to `execute`.
    FromInput,
    /// A basis-point fraction of `amount`.
    Bps(u32),
    /// The adapter's entire balance of the relevant token.
    Full,
}

/// One Blend request, with the amount described rather than supplied.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlendOp {
    /// Matches Blend's `RequestType` discriminant.
    pub request_type: u32,
    pub asset: Address,
    pub amount: AmountSource,
}

/// Protocol-specific parameters, one variant per adapter.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdapterParams {
    /// No protocol-specific parameters.
    None,
    /// A Soroswap router swap.
    Soroswap(SoroswapParams),
    /// Blend supply or withdraw against a named pool.
    BlendSupply(PoolParams),
    /// Blend collateral and debt operations.
    BlendStrategy(BlendStrategyParams),
    /// Aquarius pool.
    AquaLp(AquaLpParams),
}

/// A Soroswap router swap.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoroswapParams {
    /// The router contract.
    pub router: Address,
    /// Token path. First element is the input, last the output.
    pub path: Vec<Address>,
    pub deadline: u64,
}

/// A backend identified by a single pool address.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolParams {
    pub pool: Address,
}

/// Blend collateral and debt operations against one pool.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlendStrategyParams {
    pub pool: Address,
    pub ops: Vec<BlendOp>,
}

/// Aquarius pool identity.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AquaLpParams {
    pub pool_index: BytesN<32>,
    pub tokens: Vec<Address>,
    /// The token this call is measured and bounded on.
    pub measured: Address,
}

/// What an adapter declares about itself.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterCaps {
    pub auth_class: AuthClass,
    pub actions: Vec<Action>,
    pub version: u32,
}

/// The form value takes on one side of an adapter call.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueKind {
    /// A transferable token. The caller can measure it by balance delta.
    Token,
    /// Venue-internal accounting — a Blend position, a lending balance.
    Position,
    /// Nothing moves on this side of the call.
    None,
}

/// What an adapter reports having produced.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub kind: ValueKind,
    pub token_out: Address,
    pub amount_out: i128,
}

/// Shared adapter errors. Codes 600–699.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum AdapterError {
    UnauthorizedCaller = 600,
    UnsupportedAction = 601,
    WrongParams = 602,
    SlippageExceeded = 603,
    ZeroOutput = 604,
    VenueNotAllowed = 605,
    NotInitialized = 606,
    AlreadyInitialized = 607,
    AmountConversion = 608,
    ResidualBalance = 609,
}

/// The one interface every integration implements.
#[contractclient(name = "FortAdapterClient")]
pub trait FortAdapter {
    fn caps(env: Env) -> AdapterCaps;

    #[allow(clippy::too_many_arguments)]
    fn execute(
        env: Env,
        caller: Address,
        action: Action,
        token_in: Address,
        amount: i128,
        beneficiary: Address,
        min_out: i128,
        params: AdapterParams,
    ) -> Result<Outcome, AdapterError>;
}

/// Registry entry naming an adapter.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolInfo {
    pub adapter: Address,
    pub enabled: bool,
}
