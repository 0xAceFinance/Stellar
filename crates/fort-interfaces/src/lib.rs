#![no_std]
//! `fort-interfaces` — the single adapter interface shared by every integration.
//!
//! One trait, one `execute()`, no dual dispatch path. Soroban has no vault
//! standard in production (RESEARCH.md §6.5), so the EVM design's ERC-4626 fast
//! path has nothing to be fast about and is not ported.
//!
//! Design rationale lives in DECISIONS.md ADR-002 through ADR-007.
//!
//! # Variants, and how each was settled
//!
//! - `Soroswap` targets the **router**, not the aggregator, and the adapter is
//!   Class B — `to` funds the swap as well as receiving it. Both facts were read
//!   from `soroswap/core`, and both contradict what was first written down. See
//!   ADR-024 and RESEARCH.md §12.2.
//! - `Sep56Vault` was `DefindexVault` until ADR-021 found a live SEP-56
//!   deployment; the adapter now targets the interface rather than one protocol.
//! - `Sushi` is a second adapter behind `Action::Swap` (ADR-022). It carries no
//!   router address — the one thing about Sushi still on RESEARCH.md's
//!   `## UNVERIFIED` list — because the pool is resolved through the factory,
//!   which is verified. Nothing here is written against an unverified value.

pub mod base;

use soroban_sdk::{contractclient, contracterror, contracttype, Address, BytesN, Env, Vec, U256};

/// Whether a backend lets the caller name a receiver, or pays whoever acts.
///
/// Not a dispatch switch. The adapter interface is identical either way; this
/// declares whether the adapter must sweep on the way out. See ADR-003.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthClass {
    /// Backend takes a receiver parameter. Output goes straight to the user.
    /// Blend `submit(from, spender, to)`, Soroswap `swap(..., to, ...)`.
    DirectReceiver,
    /// No receiver parameter — the actor is also the recipient. The adapter acts
    /// as itself, then transfers to the beneficiary.
    /// Aquarius `deposit(user, …)`, Allbridge `swap_and_bridge(sender, …)`,
    /// DeFindex `deposit(…, from, …)`.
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
    /// Borrow and repay within one call via a flash loan.
    FlashLoan,
    /// Add liquidity to an AMM pool.
    AddLiquidity,
    /// Remove liquidity from an AMM pool.
    RemoveLiquidity,
    /// Claim accrued incentives. Takes no input transfer.
    ClaimRewards,
    /// Send value to another chain.
    Bridge,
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
/// backend. The adapter computes every amount from the protocol-supplied
/// `amount` argument. See ADR-005.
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
    /// Matches Blend's `RequestType` discriminant (RESEARCH.md §6.1).
    pub request_type: u32,
    pub asset: Address,
    pub amount: AmountSource,
}

/// Protocol-specific parameters, one variant per adapter.
///
/// A closed `#[contracttype]` enum rather than opaque `Bytes`: the host
/// validates it at the XDR boundary, so there is no decode step and therefore no
/// panic path. This deletes the entire "fallible decode of caller-supplied
/// bytes" finding class. See ADR-006.
///
/// Variants are single-field tuples wrapping named structs, because
/// `#[contracttype]` does not support named-field enum variants. The wrapper
/// structs are worth having regardless: each is a nameable type an adapter can
/// accept directly.
// Boxing is not available: a `#[contracttype]` field must convert to a host
// `Val`, and `Box` does not. The size clippy is measuring is a Rust stack
// figure, not what crosses the XDR boundary — the host encodes each variant as
// exactly the fields it carries.
#[allow(clippy::large_enum_variant)]
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdapterParams {
    /// No protocol-specific parameters. Used by mocks and by adapters whose
    /// backend needs nothing beyond the common arguments.
    None,
    /// A Soroswap router swap. See ADR-024.
    Soroswap(SoroswapParams),
    /// Blend supply or withdraw against a named pool.
    BlendSupply(PoolParams),
    /// Blend collateral and debt operations.
    BlendStrategy(BlendStrategyParams),
    /// Blend flash loan.
    BlendFlash(BlendFlashParams),
    /// Any SEP-56 vault, addressed by contract id. See ADR-021.
    Sep56Vault(VaultParams),
    /// Sushi v3 concentrated-liquidity pool. See ADR-022.
    Sushi(SushiParams),
    /// Aquarius pool.
    AquaLp(AquaLpParams),
    /// Allbridge Core.
    Bridge(BridgeParams),
}

/// A Soroswap router swap. The amount is never taken from here.
///
/// A single `path` rather than a distribution across venues: ADR-024 routes
/// through the Soroswap **router** directly instead of the aggregator, because
/// authorizing the aggregator's token pull would mean reproducing its internal
/// split arithmetic exactly, and staying bug-compatible with it across their
/// upgrades. The trade is multi-venue routing, recorded there as a real loss.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoroswapParams {
    /// The router contract. Allowlisted by address **and** entry point (I5).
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

/// A backend identified by a single vault address.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultParams {
    pub vault: Address,
}

/// Blend collateral and debt operations against one pool.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlendStrategyParams {
    pub pool: Address,
    pub ops: Vec<BlendOp>,
}

/// Which of the two flash-loan shapes a call is.
///
/// There are exactly two, and neither is a generalisation of the other, because
/// **which asset gets flashed differs**. See ADR-026.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlashMode {
    /// Flash the **debt** asset, convert it together with the user's equity, and
    /// supply the result as collateral. The flash borrow is never repaid — it
    /// *becomes* the position's debt, which is what makes this one call instead
    /// of a borrow-swap-supply loop.
    Open,
    /// Flash the **collateral** asset, convert it to the debt asset, repay the
    /// debt in full, withdraw the collateral, and repay the flash with it.
    ///
    /// Flashing the collateral rather than the debt is not a preference. Blend
    /// settles a flash-loan batch by netting **once, per token, after the
    /// callback** (RESEARCH.md §12.1). A close that flashed the debt asset would
    /// need the withdrawn collateral converted *before* that settlement, and the
    /// collateral does not exist until the settlement happens. Flashing the
    /// collateral inverts the dependency: the conversion input is in hand at
    /// callback time, and the collateral leg nets to exactly zero.
    Close,
}

/// The one conversion a flash callback is permitted to perform.
///
/// Deliberately a single leg against a single venue rather than a step list. The
/// receiver runs inside a callback with the pool on the call stack, which is the
/// least inspectable place in the system; a general execution engine there would
/// be a second strategy executor with none of the second one's guards.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlashSwap {
    /// A `soroswap-adapter` instance whose authorized caller is the **receiver**.
    /// A separate deployment from the one an executor drives, because
    /// [`base::init_caller`] binds an adapter to exactly one caller.
    pub adapter: Address,
    pub params: SoroswapParams,
}

/// Blend flash loan parameters.
///
/// # No `i128` here either
///
/// The open size is basis points of the equity the protocol itself passed to
/// `execute`, and the close size is read from the position. Invariant I6 holds
/// the same way it does everywhere else: a caller describes shape, never
/// magnitude. `flash_bps` may exceed 10_000 — 20_000 is 2× equity — and the
/// adapter caps it.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlendFlashParams {
    pub pool: Address,
    pub mode: FlashMode,
    /// The asset the position's debt is denominated in.
    pub debt_asset: Address,
    /// The asset held as collateral.
    pub collateral_asset: Address,
    /// [`FlashMode::Open`] only: flash size as basis points of the equity passed
    /// to `execute`. Ignored for [`FlashMode::Close`], whose size is the
    /// collateral the position actually holds.
    pub flash_bps: u32,
    pub swap: FlashConversion,
}

/// Whether the callback converts, and how.
///
/// A two-variant enum rather than `Option<FlashSwap>`: `#[contracttype]` only
/// admits `Option` over types that convert straight to `ScVal`, and a closed enum
/// is what the rest of this crate uses anyway (ADR-006).
// See the note on `AdapterParams`.
#[allow(clippy::large_enum_variant)]
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FlashConversion {
    /// Debt and collateral are the same asset — a pure looping position needs no
    /// conversion, and the callback forwards what it borrowed untouched.
    None,
    /// One swap, described by [`FlashSwap`].
    Swap(FlashSwap),
}

/// A Sushi v3 swap.
///
/// # No pool address
///
/// The pool is **resolved through the factory**, not named here. Sushi's
/// `get_pool(token_a, token_b, fee)` is a genuine identity — unlike Aquarius's
/// `pool_index`, which is a configuration hash (ADR-014) — so the adapter
/// allowlists the factory and derives the pool from it. A caller cannot point
/// this adapter at an address of its choosing.
///
/// # `sqrt_price_limit_x96` is a bound, not an amount
///
/// Sushi's `swap` has neither `min_out` nor `deadline`. Slippage is expressed
/// the Uniswap v3 way, as a price limit. It is accepted from the caller for the
/// same reason `min_out` and [`SoroswapParams::deadline`] are — it bounds a
/// trade rather than sizing one, so invariant I6 is untouched. The real
/// protection is the adapter's own balance delta against `min_out`; a
/// mis-specified limit costs a failed or worse-priced swap, never a loss.
///
/// The alternative was hardcoding Uniswap's `MIN_SQRT_RATIO` / `MAX_SQRT_RATIO`
/// constants, which have not been verified against this port. RESEARCH.md's
/// standing rule is that no code is written against unverified values.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SushiParams {
    /// The Sushi v3 factory. Allowlisted by address **and** entry point (I5).
    pub factory: Address,
    /// The token being bought. With `token_in` this selects the pool.
    pub token_out: Address,
    /// Fee tier in hundredths of a basis point — 500, 3000, 10000. Part of pool
    /// identity: the same pair exists at several tiers.
    pub fee: u32,
    /// Uniswap v3 price bound for this swap.
    pub sqrt_price_limit_x96: U256,
}

/// Aquarius pool identity.
///
/// Both fields are required. `pool_index` alone is a configuration hash shared
/// across token pairs, not an identity — see ADR-014. `tokens` must be sorted by
/// contract address or the router rejects the call with its error 2002.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AquaLpParams {
    pub pool_index: BytesN<32>,
    pub tokens: Vec<Address>,
    /// The token this call is measured and bounded on.
    ///
    /// Needed because an Aquarius pool is multi-asset while [`Outcome`] names one
    /// token. A withdrawal pays out *every* token in the pool and the adapter
    /// sweeps all of them to the beneficiary; this says which one `min_out`
    /// bounds and `Outcome` reports.
    ///
    /// - `RemoveLiquidity` — the underlying token to measure.
    /// - `ClaimRewards` — the token rewards are paid in.
    /// - `AddLiquidity` — **ignored.** The measured token there is the pool's
    ///   share token, which the adapter derives from `share_id` rather than
    ///   accepting from a caller.
    pub measured: Address,
}

/// Allbridge Core destination.
///
/// **No nonce field, deliberately.** `swap_and_bridge` takes `nonce: U256` from
/// its caller, which is a replay and id-collision surface — the EVM audit's
/// NM-004 / NM-010 class. The adapter derives it instead, so there is nowhere
/// for a caller to put one. See ADR-011.
///
/// `gas` and `fee` are described rather than supplied for the same reason
/// [`AmountSource`] exists at all: invariant I6 says no caller `i128` reaches a
/// backend. Both are denominated against the amount being bridged.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BridgeParams {
    pub bridge: Address,
    pub dest_chain: u32,
    pub recipient: BytesN<32>,
    pub receive_token: BytesN<32>,
    /// Destination-chain gas the bridge is asked to cover.
    pub gas: AmountSource,
    /// The bridge's own fee, taken in the bridged token.
    pub fee: AmountSource,
}

/// One leg of a multi-venue swap route.
///
/// Unused while ADR-024 stands — nothing routes through the Soroswap aggregator
/// today. Kept because re-integrating it is a contained change if routing
/// quality later justifies carrying the aggregator's split arithmetic, and
/// because the shape (`protocol_id`, `path`, `parts`) is read from its
/// `DexDistribution` rather than invented.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwapHop {
    /// Backend-specific venue discriminant.
    pub protocol_id: u32,
    /// Token path for this leg. First element is the input, last the output.
    pub path: Vec<Address>,
    /// Share of the total routed through this leg, relative to the sum of all
    /// `parts` in the route.
    pub parts: u32,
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
///
/// This exists because **not every backend yields a transferable token**. Blend
/// credits a supply to internal accounting read through `get_positions`; no
/// bToken reaches the user's wallet, so there is no balance for a caller to
/// diff. A caller that applies one uniform balance-delta check to every backend
/// is not being strict — it is measuring the wrong quantity and calling the
/// result verification.
///
/// Carrying the distinction in the type is what lets a caller pick a
/// verification strategy per leg, and lets it know when it has none. See
/// ADR-023.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueKind {
    /// A transferable token. The caller can measure it by balance delta and owes
    /// the adapter no trust (ADR-007).
    Token,
    /// Venue-internal accounting — a Blend position, a lending balance. Invisible
    /// from outside the venue. The **adapter** measures it; the caller cannot
    /// re-derive it and is trusting the adapter to have measured honestly.
    Position,
    /// Nothing moves on this side of the call. Repay, and the outbound leg of a
    /// bridge, produce nothing on this chain.
    None,
}

/// What an adapter reports having produced.
///
/// For a [`ValueKind::Token`] output this is a hint and nothing more — the
/// caller re-measures by balance delta and a lie is caught (ADR-007). For a
/// [`ValueKind::Position`] output it is the adapter's own measurement of the
/// position delta, and there is no independent check available to the caller.
/// The trust anchor there is the registry that admitted the adapter, not the
/// measurement. ADR-023 says so out loud rather than letting the difference hide
/// behind a field that looks the same in both cases.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    /// Which of the two paragraphs above applies.
    pub kind: ValueKind,
    /// For `Token`, the token delivered to the beneficiary. For `Position`, the
    /// asset the position is denominated in — **nothing was delivered**. Ignored
    /// for `None`.
    pub token_out: Address,
    /// Amount produced, in the units implied by `kind`.
    pub amount_out: i128,
}

/// Shared adapter errors. Codes 600–699, per the map in `fort-common`.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum AdapterError {
    /// Caller is not the address this adapter was configured to serve.
    UnauthorizedCaller = 600,
    /// The adapter does not implement the requested action.
    UnsupportedAction = 601,
    /// `params` is the wrong variant for this adapter or this action.
    WrongParams = 602,
    /// The backend produced less than `min_out`.
    SlippageExceeded = 603,
    /// The backend produced nothing.
    ZeroOutput = 604,
    /// The named pool, market or vault is not allowlisted.
    VenueNotAllowed = 605,
    /// Adapter has not been initialised.
    NotInitialized = 606,
    /// Adapter is already initialised.
    AlreadyInitialized = 607,
    /// An amount could not be represented in the backend's integer width.
    AmountConversion = 608,
    /// The adapter retained a balance it should have swept.
    ResidualBalance = 609,
}

/// The one interface every integration implements.
///
/// `#[contractclient]` generates `FortAdapterClient`, which is how the vault and
/// executor call an adapter without linking its crate.
#[contractclient(name = "FortAdapterClient")]
pub trait FortAdapter {
    /// What this adapter supports. Read by callers that need to know whether a
    /// sweep is required, or whether an action is available at all.
    fn caps(env: Env) -> AdapterCaps;

    /// Perform one action.
    ///
    /// # Contract
    ///
    /// - `caller` must be the configured vault or executor; the adapter calls
    ///   `require_auth` on it.
    /// - For actions where [`Action::takes_input`] is true **and the input is a
    ///   transferable token**, the caller has already transferred `amount` of
    ///   `token_in` to the adapter. Against a position-based venue there is
    ///   nothing to transfer: the backend debits the beneficiary's position
    ///   directly, and `amount` is denominated in that position.
    /// - Any *token* output is delivered to `beneficiary`, either by naming it as
    ///   the backend's receiver or by sweeping afterwards. A *position* output
    ///   is credited to the beneficiary by the venue and never passes through
    ///   the adapter.
    /// - The adapter holds zero of every token it touched when this returns.
    /// - The adapter must report [`Outcome::kind`] truthfully. It is the one
    ///   field the caller cannot always re-derive, and it is what tells the
    ///   caller which of its checks apply.
    /// - `min_out` is enforced against whatever `kind` says was produced. For a
    ///   position output the adapter is the **only** thing enforcing it, so it
    ///   must measure the position before and after rather than trusting the
    ///   backend's return value.
    /// - The returned `amount_out` is advisory for a token output; the caller
    ///   re-verifies.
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
    /// Contract implementing [`FortAdapter`].
    pub adapter: Address,
    /// Disabled protocols stay in the registry but reject new dispatches, so an
    /// operator can stop the bleeding without losing the configuration.
    pub enabled: bool,
}

// Registry keys are a bare `Symbol`, deliberately, and there is no `ProtocolKey`
// alias for them.
//
// `Symbol` rather than `BytesN<32>`: cheaper, and it appears legibly in event
// topics, which matters more than it sounds when reading an incident timeline.
// Soroban limits a `Symbol` to 32 characters.
//
// The alias that used to live here was `pub type ProtocolKey = Symbol`, and it
// made every contract that mentioned it uninvocable through the CLI. A Rust
// alias is invisible to `#[contracttype]` and `#[contractimpl]`: the macros
// record the token they are handed, so the spec referenced a UDT named
// `ProtocolKey` that nothing ever defined, and `stellar contract invoke` failed
// with `Missing Entry ProtocolKey` on *every* entry point — including ones that
// take no key at all. Nothing in the test suite could see it, because the
// in-process host never reads the spec. ADR-038.
//
// The rule the absence encodes: a type that appears in a macro-visible position
// must be a concrete SDK type or a `#[contracttype]` of our own. Never an alias.
