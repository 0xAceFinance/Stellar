//! The authorization tier — Phase 9, tier 3.
//!
//! # What this tier is for
//!
//! Every other tier runs with authorization mocked away, because logic tests are
//! not the place to assert who signed what. That is the right trade, and it
//! leaves a hole exactly the size of Soroban's auth model: under
//! `mock_all_auths`, a contract that asks for the wrong address's signature, or
//! for none at all, behaves identically to one that asks correctly.
//!
//! `blend-supply-adapter`'s `test_auth` proved that concretely — an adapter with
//! `authorize_as_current_contract` deleted passes the entire mocked suite and
//! fails the moment real signatures are required. This crate does for every
//! user-facing entry point what that file did for one adapter.
//!
//! # What each entry point is held to
//!
//! Four questions, and a test for each wherever the answer is not trivially
//! "n/a":
//!
//! 1. **Shape.** With mocking off and only the signatures a real caller would
//!    supply, does the call go through? This is the auth tree in
//!    `docs/auth-model.md`, asserted rather than described.
//! 2. **Necessity.** Remove one required sub-invocation from that tree: the call
//!    must fail. A signature nobody needs is a signature the user should not be
//!    asked for; a signature that is needed but unasserted is a test that proves
//!    nothing.
//! 3. **Substitution.** Can a third party sign in place of the address whose
//!    value moves? The `user` argument on every entry point is *authorized*, not
//!    asserted, and this is what proves it.
//! 4. **Role.** For admin and keeper paths: is the authorizer the owner, the
//!    keeper or the recorded party — and does anybody else's signature fail?
//!
//! # How the fixture works
//!
//! [`Strict::new`] wires the whole protocol — real contracts, real adapters,
//! venue mocks — with authorization mocked, because minting fixtures and
//! registering adapters has nothing to do with what is being asserted. Then it
//! calls `env.set_auths(&[])`, and from that point **no signature is supplied
//! unless a test supplies it**.

use fort_interfaces::{
    Action, AdapterParams, AmountSource, BridgeParams, PoolParams, SoroswapParams, ValueKind,
    VaultParams,
};
use fort_testkit::{
    register_token, MockBlendPool, MockBlendPoolClient, MockBridge, MockBridgeClient,
    MockSep56Vault, MockSep56VaultClient, MockSoroswapRouter, MockSoroswapRouterClient,
};
use soroban_sdk::testutils::{Address as _, AuthorizedFunction, AuthorizedInvocation};
use soroban_sdk::token::StellarAssetClient;
use soroban_sdk::{vec, Address, BytesN, Env, Symbol, Vec};

/// A deadline far enough out that no test is about deadlines.
pub const FOREVER: u64 = u64::MAX;

/// Registry keys, shared so every contract names the same protocol.
pub fn key_blend(env: &Env) -> Symbol {
    Symbol::new(env, "blend")
}
pub fn key_soroswap(env: &Env) -> Symbol {
    Symbol::new(env, "soroswap")
}
pub fn key_sep56(env: &Env) -> Symbol {
    Symbol::new(env, "sep56")
}

/// The whole protocol, wired and then left **unauthorized**.
pub struct Strict {
    pub env: Env,

    pub owner: Address,
    pub user: Address,
    pub keeper: Address,
    /// Someone with no role at all, who nonetheless signs things.
    pub attacker: Address,
    pub fee_recipient: Address,

    pub usdc: Address,
    pub xlm: Address,

    // ---- venues (mocks: not ours to deploy) ----
    pub pool: Address,
    pub dex: Address,
    pub dex_pair: Address,
    pub sep56: Address,
    pub bridge: Address,

    // ---- FORTRESS contracts ----
    pub vault: Address,
    pub swap_router: Address,
    pub executor: Address,
    pub ccr: Address,

    // ---- adapters, one instance per caller ----
    pub vault_blend: Address,
    pub vault_sep56: Address,
    pub swap_soroswap: Address,
    pub swap_sep56: Address,
    pub exec_soroswap: Address,
    pub exec_blend: Address,
    pub ccr_bridge: Address,
}

impl Strict {
    pub fn new() -> Self {
        let env = Env::default();
        // Setup only. Turned off at the bottom of this function.
        env.mock_all_auths_allowing_non_root_auth();

        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let keeper = Address::generate(&env);
        let attacker = Address::generate(&env);
        let fee_recipient = Address::generate(&env);

        let dex_pair = Address::generate(&env);
        let dex = env.register(MockSoroswapRouter, ());

        // The DEX mock pays a swap by minting, so it is the tokens' SAC admin:
        // a mint it makes is then authorized by contract-invoker rules and no
        // signature for it appears in the user's tree. With a keypair admin
        // instead, every strict swap test would have to supply an unrelated
        // third party's signature, and the tree under assertion would stop
        // being the tree a real caller signs.
        let usdc = register_token(&env, &dex);
        let xlm = register_token(&env, &dex);

        MockSoroswapRouterClient::new(&env, &dex).init(&10_000, &dex_pair);

        let pool = env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&env, &pool).init(&10_000);

        let sep56 = env.register(MockSep56Vault, ());
        MockSep56VaultClient::new(&env, &sep56).init(&usdc, &10_000);

        let bridge = env.register(MockBridge, ());
        MockBridgeClient::new(&env, &bridge).init();

        let vault = env.register(fort_vault::FortVault, ());
        let swap_router = env.register(fort_swap_router::FortSwapRouter, ());
        let executor = env.register(fort_strategy_executor::FortStrategyExecutor, ());
        let ccr = env.register(fort_cross_chain_router::FortCrossChainRouter, ());

        let mk_blend = |caller: &Address| {
            let id = env.register(blend_supply_adapter::BlendSupplyAdapter, ());
            let c = blend_supply_adapter::BlendSupplyAdapterClient::new(&env, &id);
            c.initialize(&owner, caller);
            c.allow_pool(&pool);
            id
        };
        let mk_sep56 = |caller: &Address| {
            let id = env.register(sep56_vault_adapter::Sep56VaultAdapter, ());
            let c = sep56_vault_adapter::Sep56VaultAdapterClient::new(&env, &id);
            c.initialize(&owner, caller);
            c.allow_vault(&sep56);
            id
        };
        let mk_soroswap = |caller: &Address| {
            let id = env.register(soroswap_adapter::SoroswapAdapter, ());
            let c = soroswap_adapter::SoroswapAdapterClient::new(&env, &id);
            c.initialize(&owner, caller);
            c.allow_router(&dex);
            id
        };

        let vault_blend = mk_blend(&vault);
        let vault_sep56 = mk_sep56(&vault);
        let swap_soroswap = mk_soroswap(&swap_router);
        let swap_sep56 = mk_sep56(&swap_router);
        let exec_soroswap = mk_soroswap(&executor);
        let exec_blend = mk_blend(&executor);

        let ccr_bridge = env.register(bridge_adapter::BridgeAdapter, ());
        let bc = bridge_adapter::BridgeAdapterClient::new(&env, &ccr_bridge);
        bc.initialize(&owner, &ccr);
        bc.allow_bridge(&bridge);

        let v = fort_vault::FortVaultClient::new(&env, &vault);
        v.initialize(&owner, &usdc, &fee_recipient);
        v.register_protocol(&key_blend(&env), &vault_blend);
        v.register_protocol(&key_sep56(&env), &vault_sep56);

        let sr = fort_swap_router::FortSwapRouterClient::new(&env, &swap_router);
        sr.initialize(&owner, &usdc, &fee_recipient);
        sr.register_protocol(&key_soroswap(&env), &swap_soroswap);
        sr.register_protocol(&key_sep56(&env), &swap_sep56);

        let ex = fort_strategy_executor::FortStrategyExecutorClient::new(&env, &executor);
        ex.initialize(&owner);
        ex.register_protocol(&key_soroswap(&env), &exec_soroswap);
        ex.register_protocol(&key_blend(&env), &exec_blend);

        fort_cross_chain_router::FortCrossChainRouterClient::new(&env, &ccr).initialize(
            &owner,
            &keeper,
            &ccr_bridge,
        );

        // The venues pay out of their own holdings.
        StellarAssetClient::new(&env, &usdc).mint(&pool, &1_000_000);
        StellarAssetClient::new(&env, &usdc).mint(&sep56, &1_000_000);

        // ---- from here on, nothing is authorized unless a test authorizes it.
        env.set_auths(&[]);

        Self {
            env,
            owner,
            user,
            keeper,
            attacker,
            fee_recipient,
            usdc,
            xlm,
            pool,
            dex,
            dex_pair,
            sep56,
            bridge,
            vault,
            swap_router,
            executor,
            ccr,
            vault_blend,
            vault_sep56,
            swap_soroswap,
            swap_sep56,
            exec_soroswap,
            exec_blend,
            ccr_bridge,
        }
    }

    /// Runs `f` with authorization **mocked** and returns the tree the host
    /// recorded, then restores strict mode.
    ///
    /// Two different questions need two different modes, and conflating them is
    /// how an auth suite ends up proving nothing:
    ///
    /// - *Is this signature required?* — strict mode. Supply exactly one set of
    ///   signatures and see whether the call goes through. A call that succeeds
    ///   on a given set has proven no signature outside that set is needed.
    /// - *What is the user asked to sign?* — recorded mode, here. `env.auths()`
    ///   is only populated when the host is generating the signatures itself, so
    ///   an absence claim ("the user is never asked for X") has to be read from
    ///   a recorded run.
    pub fn record<R>(&self, f: impl FnOnce() -> R) -> Tree {
        self.env.mock_all_auths_allowing_non_root_auth();
        let _ = f();
        let tree = self.env.auths();
        self.env.set_auths(&[]);
        tree
    }

    /// Mints without any signature of the fixture's own being required later:
    /// the SAC admin's authorization is supplied here and nowhere else.
    pub fn fund(&self, token: &Address, to: &Address, amount: i128) {
        self.env.mock_all_auths();
        StellarAssetClient::new(&self.env, token).mint(to, &amount);
        self.env.set_auths(&[]);
    }

    /// Credits SEP-56 shares directly, for tests about redeeming them.
    pub fn seed_shares(&self, to: &Address, amount: i128) {
        self.env.mock_all_auths();
        MockSep56VaultClient::new(&self.env, &self.sep56).seed_shares(to, &amount);
        self.env.set_auths(&[]);
    }

    /// Opens a Blend position owned by `who`, so a withdraw test has one to
    /// redeem. Runs mocked: the position is the fixture, not the assertion.
    pub fn seed_blend_position(&self, who: &Address, amount: i128) {
        self.env.mock_all_auths();
        self.fund_mocked(&self.usdc, who, amount);
        fort_vault::FortVaultClient::new(&self.env, &self.vault).deposit(
            who,
            &vec![&self.env, self.blend_entry(amount, amount)],
            &FOREVER,
        );
        self.env.set_auths(&[]);
    }

    fn fund_mocked(&self, token: &Address, to: &Address, amount: i128) {
        StellarAssetClient::new(&self.env, token).mint(to, &amount);
    }

    pub fn balance(&self, token: &Address, of: &Address) -> i128 {
        soroban_sdk::token::TokenClient::new(&self.env, token).balance(of)
    }

    pub fn shares(&self, of: &Address) -> i128 {
        MockSep56VaultClient::new(&self.env, &self.sep56).balance(of)
    }

    pub fn blend_supply(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .supply
            .get(self.usdc.clone())
            .unwrap_or(0)
    }

    // ---- parameter and entry builders -----------------------------------

    pub fn sep56_params(&self) -> AdapterParams {
        AdapterParams::Sep56Vault(VaultParams {
            vault: self.sep56.clone(),
        })
    }

    pub fn blend_params(&self) -> AdapterParams {
        AdapterParams::BlendSupply(PoolParams {
            pool: self.pool.clone(),
        })
    }

    pub fn soroswap_params(&self, from: &Address, to: &Address) -> AdapterParams {
        AdapterParams::Soroswap(SoroswapParams {
            router: self.dex.clone(),
            path: vec![&self.env, from.clone(), to.clone()],
            deadline: FOREVER,
        })
    }

    /// The destination a cross-chain deposit names, mirroring
    /// [`Self::bridge_params`] — the two must agree since NM-101.
    pub fn recipient(&self) -> BytesN<32> {
        BytesN::from_array(&self.env, &[9u8; 32])
    }

    pub fn receive_token(&self) -> BytesN<32> {
        BytesN::from_array(&self.env, &[8u8; 32])
    }

    pub fn bridge_params(&self) -> BridgeParams {
        BridgeParams {
            bridge: self.bridge.clone(),
            dest_chain: 2,
            recipient: BytesN::from_array(&self.env, &[9u8; 32]),
            receive_token: BytesN::from_array(&self.env, &[8u8; 32]),
            gas: AmountSource::Bps(0),
            fee: AmountSource::Bps(0),
        }
    }

    /// A deposit leg into the SEP-56 venue: shares out, so a token output.
    pub fn sep56_entry(&self, amount: i128, min_out: i128) -> fort_vault::DepositEntry {
        fort_vault::DepositEntry {
            protocol: key_sep56(&self.env),
            amount,
            output_kind: ValueKind::Token,
            token_out: self.sep56.clone(),
            min_out,
            params: self.sep56_params(),
        }
    }

    /// A deposit leg into Blend: a position, denominated in the base asset.
    pub fn blend_entry(&self, amount: i128, min_out: i128) -> fort_vault::DepositEntry {
        fort_vault::DepositEntry {
            protocol: key_blend(&self.env),
            amount,
            output_kind: ValueKind::Position,
            token_out: self.usdc.clone(),
            min_out,
            params: self.blend_params(),
        }
    }

    /// A swap step through the DEX, banked with the executor.
    pub fn swap_step(
        &self,
        token_in: &Address,
        token_out: &Address,
        amount: fort_strategy_executor::StepAmount,
        min_out: i128,
        output_to: fort_strategy_executor::OutputTarget,
    ) -> fort_strategy_executor::Step {
        fort_strategy_executor::Step {
            protocol: key_soroswap(&self.env),
            action: Action::Swap,
            token_in: token_in.clone(),
            amount,
            output_kind: ValueKind::Token,
            token_out: token_out.clone(),
            min_out,
            output_to,
            params: self.soroswap_params(token_in, token_out),
        }
    }

    /// A Blend supply step. Position output, so it must target the user
    /// (ADR-004) — which is exactly why the **user** has to sign the pool call.
    pub fn blend_step(
        &self,
        amount: fort_strategy_executor::StepAmount,
        min_out: i128,
    ) -> fort_strategy_executor::Step {
        fort_strategy_executor::Step {
            protocol: key_blend(&self.env),
            action: Action::Supply,
            token_in: self.usdc.clone(),
            amount,
            output_kind: ValueKind::Position,
            token_out: self.usdc.clone(),
            min_out,
            output_to: fort_strategy_executor::OutputTarget::User,
            params: self.blend_params(),
        }
    }
}

impl Default for Strict {
    fn default() -> Self {
        Self::new()
    }
}

/// The leverage and exit executors, wired against a Blend flash loan.
///
/// Kept separate from [`Strict`]: these two are the only contracts that ask a
/// user to sign an **`approve`**, because Blend settles a flash loan by pulling
/// from the position owner (ADR-025), and that is a different question from
/// everything in the main fixture.
pub struct Levered {
    pub env: Env,
    pub owner: Address,
    pub user: Address,
    pub attacker: Address,

    /// Debt asset — what is flash-borrowed and what the position owes.
    pub usdc: Address,
    /// Collateral asset.
    pub xlm: Address,

    pub pool: Address,
    pub dex: Address,

    pub open_exec: Address,
    pub exit_exec: Address,
    pub flash_adapter: Address,
    pub exit_adapter: Address,
    pub receiver: Address,
    pub exit_receiver: Address,
}

impl Levered {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let attacker = Address::generate(&env);
        let pair = Address::generate(&env);

        let dex = env.register(MockSoroswapRouter, ());
        let usdc = register_token(&env, &dex);
        let xlm = register_token(&env, &dex);
        MockSoroswapRouterClient::new(&env, &dex).init(&10_000, &pair);

        let pool = env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&env, &pool).init(&10_000);

        // Registered before initialization so the receiver and the adapter can
        // each name the other without a cycle.
        let mk_leg = |executor: &Address| {
            let receiver = env.register(blend_flash_receiver::BlendFlashReceiver, ());
            let adapter = env.register(blend_flashloan_adapter::BlendFlashloanAdapter, ());

            let swap = env.register(soroswap_adapter::SoroswapAdapter, ());
            let sc = soroswap_adapter::SoroswapAdapterClient::new(&env, &swap);
            sc.initialize(&owner, &receiver);
            sc.allow_router(&dex);

            let rc = blend_flash_receiver::BlendFlashReceiverClient::new(&env, &receiver);
            rc.initialize(&owner, &adapter);
            rc.allow(&pool, &Symbol::new(&env, "flash_loan"));
            rc.allow(&swap, &Symbol::new(&env, "execute"));

            let ac = blend_flashloan_adapter::BlendFlashloanAdapterClient::new(&env, &adapter);
            ac.initialize(&owner, executor, &receiver);
            ac.allow_pool(&pool);

            (adapter, receiver, swap)
        };

        let open_exec = env.register(leverage_executor::LeverageExecutor, ());
        let exit_exec = env.register(exit_executor::ExitExecutor, ());

        let (flash_adapter, receiver, _open_swap) = mk_leg(&open_exec);
        let (exit_adapter, exit_receiver, _exit_swap) = mk_leg(&exit_exec);

        leverage_executor::LeverageExecutorClient::new(&env, &open_exec)
            .initialize(&owner, &flash_adapter);
        exit_executor::ExitExecutorClient::new(&env, &exit_exec).initialize(&owner, &exit_adapter);

        // Liquidity for the flash loan and for the swap legs.
        StellarAssetClient::new(&env, &usdc).mint(&pool, &1_000_000);
        StellarAssetClient::new(&env, &xlm).mint(&pool, &1_000_000);

        env.set_auths(&[]);

        Self {
            env,
            owner,
            user,
            attacker,
            usdc,
            xlm,
            pool,
            dex,
            open_exec,
            exit_exec,
            flash_adapter,
            exit_adapter,
            receiver,
            exit_receiver,
        }
    }

    pub fn fund(&self, token: &Address, to: &Address, amount: i128) {
        self.env.mock_all_auths();
        StellarAssetClient::new(&self.env, token).mint(to, &amount);
        self.env.set_auths(&[]);
    }

    pub fn record<R>(&self, f: impl FnOnce() -> R) -> Tree {
        self.env.mock_all_auths_allowing_non_root_auth();
        let _ = f();
        let tree = self.env.auths();
        self.env.set_auths(&[]);
        tree
    }

    pub fn balance(&self, token: &Address, of: &Address) -> i128 {
        soroban_sdk::token::TokenClient::new(&self.env, token).balance(of)
    }

    pub fn collateral(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .collateral
            .get(self.xlm.clone())
            .unwrap_or(0)
    }

    pub fn debt(&self, of: &Address) -> i128 {
        MockBlendPoolClient::new(&self.env, &self.pool)
            .get_positions(of)
            .liabilities
            .get(self.usdc.clone())
            .unwrap_or(0)
    }

    /// Flash parameters for opening: borrow USDC, swap into XLM collateral.
    pub fn open_params(&self, flash_bps: u32) -> fort_interfaces::BlendFlashParams {
        self.params(
            fort_interfaces::FlashMode::Open,
            flash_bps,
            &self.usdc,
            &self.xlm,
        )
    }

    /// And for closing: the swap runs the other way.
    pub fn close_params(&self) -> fort_interfaces::BlendFlashParams {
        self.params(fort_interfaces::FlashMode::Close, 0, &self.xlm, &self.usdc)
    }

    fn params(
        &self,
        mode: fort_interfaces::FlashMode,
        flash_bps: u32,
        swap_from: &Address,
        swap_to: &Address,
    ) -> fort_interfaces::BlendFlashParams {
        let swap_adapter = match mode {
            fort_interfaces::FlashMode::Open => self.swap_of(&self.receiver),
            _ => self.swap_of(&self.exit_receiver),
        };
        fort_interfaces::BlendFlashParams {
            pool: self.pool.clone(),
            mode,
            debt_asset: self.usdc.clone(),
            collateral_asset: self.xlm.clone(),
            flash_bps,
            swap: fort_interfaces::FlashConversion::Swap(fort_interfaces::FlashSwap {
                adapter: swap_adapter,
                params: SoroswapParams {
                    router: self.dex.clone(),
                    path: vec![&self.env, swap_from.clone(), swap_to.clone()],
                    deadline: FOREVER,
                },
            }),
        }
    }

    /// The swap adapter a receiver is allowed to call, read back from the
    /// receiver's own allowlist rather than remembered separately.
    fn swap_of(&self, receiver: &Address) -> Address {
        blend_flash_receiver::BlendFlashReceiverClient::new(&self.env, receiver)
            .allowed_targets()
            .iter()
            .find(|target| target != &self.pool)
            .expect("the receiver has a swap adapter allowlisted")
    }
}

impl Default for Levered {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- tree reads

/// The recorded tree after a call, as `(authorizer, root invocation)` pairs.
pub type Tree = std::vec::Vec<(Address, AuthorizedInvocation)>;

/// The root node `who` authorized in a recorded tree (see [`Strict::record`]),
/// or a panic naming who authorized what instead.
pub fn root_of(tree: &Tree, who: &Address) -> AuthorizedInvocation {
    let auths = tree;
    for (addr, invocation) in auths.iter() {
        if addr == who {
            return invocation.clone();
        }
    }
    panic!(
        "{who:?} authorized nothing; the tree was {:?}",
        auths
            .iter()
            .map(|(a, _)| a.clone())
            .collect::<std::vec::Vec<_>>()
    );
}

/// Asserts `who` signed `contract::fn_name` **at the root** — not somewhere
/// beneath it. A signature buried in a sub-invocation is a different promise
/// from one at the root: only the root binds the whole tree under it.
pub fn assert_root(env: &Env, tree: &Tree, who: &Address, contract: &Address, fn_name: &str) {
    let root = root_of(tree, who);
    match &root.function {
        AuthorizedFunction::Contract((c, f, _)) => {
            assert_eq!(c, contract, "root invocation is on the wrong contract");
            assert_eq!(
                f,
                &Symbol::new(env, fn_name),
                "root invocation is the wrong function"
            );
        }
        other => panic!("expected a contract invocation at the root, got {other:?}"),
    }
}

/// Whether `contract::fn_name` appears anywhere at or below `node`.
pub fn contains(env: &Env, node: &AuthorizedInvocation, contract: &Address, fn_name: &str) -> bool {
    if let AuthorizedFunction::Contract((c, f, _)) = &node.function {
        if c == contract && f == &Symbol::new(env, fn_name) {
            return true;
        }
    }
    node.sub_invocations
        .iter()
        .any(|child| contains(env, child, contract, fn_name))
}

/// The same, asserted, with the tree printed on failure.
pub fn assert_contains(
    env: &Env,
    node: &AuthorizedInvocation,
    contract: &Address,
    fn_name: &str,
    why: &str,
) {
    assert!(
        contains(env, node, contract, fn_name),
        "{why}: expected `{fn_name}` on {contract:?} in the signed tree, which was:\n{}",
        render(env, node, 1)
    );
}

/// And the negative: a signature the user must **not** be asked for.
pub fn assert_absent(
    env: &Env,
    node: &AuthorizedInvocation,
    contract: &Address,
    fn_name: &str,
    why: &str,
) {
    assert!(
        !contains(env, node, contract, fn_name),
        "{why}: `{fn_name}` on {contract:?} must not be in the signed tree, which was:\n{}",
        render(env, node, 1)
    );
}

/// Every node in the tree, flattened — for counting and for messages.
pub fn render(env: &Env, node: &AuthorizedInvocation, depth: usize) -> std::string::String {
    use std::fmt::Write as _;
    let _ = env;
    let mut out = std::string::String::new();
    let pad = "  ".repeat(depth);
    match &node.function {
        AuthorizedFunction::Contract((c, f, _)) => {
            let _ = writeln!(out, "{pad}{f:?} on {c:?}");
        }
        other => {
            let _ = writeln!(out, "{pad}{other:?}");
        }
    }
    for child in node.sub_invocations.iter() {
        out.push_str(&render(env, child, depth + 1));
    }
    out
}

/// Number of invocations in a tree, root included.
pub fn size(node: &AuthorizedInvocation) -> usize {
    1 + node.sub_invocations.iter().map(size).sum::<usize>()
}

/// Convenience: turn a tuple into the `Vec<Val>` a `MockAuthInvoke` wants.
#[macro_export]
macro_rules! args {
    ($env:expr, $($arg:expr),* $(,)?) => {
        soroban_sdk::IntoVal::<soroban_sdk::Env, soroban_sdk::Vec<soroban_sdk::Val>>::into_val(
            &($($arg,)*), $env)
    };
}

/// The `Vec<Val>` for a token transfer, the sub-invocation that appears in
/// nearly every user tree.
pub fn transfer_args(
    env: &Env,
    from: &Address,
    to: &Address,
    amount: i128,
) -> Vec<soroban_sdk::Val> {
    use soroban_sdk::IntoVal;
    (from.clone(), to.clone(), amount).into_val(env)
}
