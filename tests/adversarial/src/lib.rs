//! The adversarial tier — Phase 9, tier 8.
//!
//! # The seat this suite is written from
//!
//! Every other tier asks "does the protocol do what it says". This one asks
//! "can I take something from it", and the difference shows up in what counts
//! as a pass. A call that reverts is not automatically a success here: the
//! question is always *where the value ended up*, and a defence that reverts
//! while leaving a user's funds in a contract has failed even though the error
//! looks right.
//!
//! So every test in this crate ends with a claim about balances, not only about
//! a `Result`.
//!
//! # The attackers
//!
//! | Seat | Where it lives | What it can do |
//! |---|---|---|
//! | hostile token | `tests/tokens.rs` | fail a transfer, fail the *second* one, move nothing while returning cleanly, lie about a balance |
//! | hostile venue | `tests/allowlists.rs` | a pool/router/vault the owner never allowlisted, and a venue that fails mid-call |
//! | griefing keeper | `tests/keeper.rs` | lock a withdrawal and never fulfil it, fulfil with dust, fail a deposit and sit on it |
//! | outsider and rogue owner | `tests/admin.rs` | every admin entry point on every contract, plus a rescue aimed at accounted user funds |
//!
//! The hostile *adapter* seat is deliberately not here: each contract already
//! drives `fort_testkit::hostile_adapter` in its own unit tier, against the
//! delta checks that exist for it, and moving those would separate the defence
//! from the test that proves it works.
//!
//! # The fixture
//!
//! [`Hostile`] is a vault whose **base asset is a token the attacker controls**,
//! routing into a SEP-56 venue through the real `sep56-vault-adapter`. That is
//! the shape that makes token misbehaviour reachable: the vault pulls the base
//! asset, hands it to an adapter, the adapter hands it to a venue, and the venue
//! issues shares — four places a lying token can be believed.

pub mod escrow;

use fort_interfaces::{AdapterParams, ValueKind, VaultParams};
use fort_testkit::{HostileToken, HostileTokenClient, MockSep56Vault, MockSep56VaultClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{Address, Env, Symbol};

/// Deadline far enough out that no test here is about deadlines.
pub const FOREVER: u64 = u64::MAX;

/// A vault whose base asset is hostile.
pub struct Hostile {
    pub env: Env,
    pub owner: Address,
    pub user: Address,
    pub attacker: Address,
    pub fee_recipient: Address,

    /// The base asset — a token the attacker controls.
    pub token: Address,
    pub token_client: HostileTokenClient<'static>,

    pub sep56: Address,
    pub vault: Address,
    pub adapter: Address,
}

impl Hostile {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let attacker = Address::generate(&env);
        let fee_recipient = Address::generate(&env);

        let token = env.register(HostileToken, ());
        let token_client = HostileTokenClient::new(&env, &token);
        // Honest to begin with: the fixture has to be fundable, and a token
        // that lies during setup would be testing the setup.
        token_client.init(&fort_testkit::TokenBehaviour::Honest);

        let sep56 = env.register(MockSep56Vault, ());
        MockSep56VaultClient::new(&env, &sep56).init(&token, &10_000);

        let vault = env.register(fort_vault::FortVault, ());
        let vc = fort_vault::FortVaultClient::new(&env, &vault);
        vc.initialize(&owner, &token, &fee_recipient);

        let adapter = env.register(sep56_vault_adapter::Sep56VaultAdapter, ());
        let ac = sep56_vault_adapter::Sep56VaultAdapterClient::new(&env, &adapter);
        ac.initialize(&owner, &vault);
        ac.allow_vault(&sep56);
        vc.register_protocol(&Symbol::new(&env, "sep56"), &adapter);

        Self {
            env,
            owner,
            user,
            attacker,
            fee_recipient,
            token,
            token_client,
            sep56,
            vault,
            adapter,
        }
    }

    pub fn vault_client(&self) -> fort_vault::FortVaultClient<'static> {
        fort_vault::FortVaultClient::new(&self.env, &self.vault)
    }

    pub fn key(&self) -> Symbol {
        Symbol::new(&self.env, "sep56")
    }

    pub fn params(&self) -> AdapterParams {
        AdapterParams::Sep56Vault(VaultParams {
            vault: self.sep56.clone(),
        })
    }

    pub fn entry(&self, amount: i128, min_out: i128) -> fort_vault::DepositEntry {
        fort_vault::DepositEntry {
            protocol: self.key(),
            amount,
            output_kind: ValueKind::Token,
            token_out: self.sep56.clone(),
            min_out,
            params: self.params(),
        }
    }

    pub fn fund(&self, to: &Address, amount: i128) {
        self.token_client.mint(to, &amount);
    }

    /// The **real** balance, read past whatever the token is reporting.
    ///
    /// Every claim about where value ended up uses this. Reading `balance`
    /// instead would let a token that lies about balances also decide whether
    /// the test passed.
    pub fn truth(&self, of: &Address) -> i128 {
        self.token_client.truth(of)
    }

    pub fn shares(&self, of: &Address) -> i128 {
        MockSep56VaultClient::new(&self.env, &self.sep56).balance(of)
    }

    /// Nothing of the user's stayed in any FORTRESS contract.
    pub fn assert_nothing_stranded(&self, what: &str) {
        for holder in [&self.vault, &self.adapter] {
            let held = self.truth(holder);
            assert_eq!(
                held, 0,
                "{what}: {holder:?} kept {held} of the base asset — \
                 an attacker's token must not be able to park value in a FORTRESS contract"
            );
        }
    }
}

impl Default for Hostile {
    fn default() -> Self {
        Self::new()
    }
}

/// A swap router whose **caller-supplied input token** is hostile.
///
/// # Why this fixture exists separately from [`Hostile`]
///
/// The two contracts trust their input tokens differently, and the difference
/// is deliberate:
///
/// - `fort-vault`'s base asset is **owner-configured** at `initialize`. A
///   hostile base asset means a hostile or compromised owner, which is a
///   different threat (and one `THREAT-MODEL.md` bounds with the timelock).
/// - `fort-swap-router`'s `token_in` is **whatever the caller passes**. Any
///   address at all, chosen per call, with no owner in the loop — so the router
///   re-reads its own balance after pulling (`let held = in_token.balance(&here)`)
///   and swaps the measured figure rather than the requested one.
///
/// This fixture is what makes that second claim testable: a token that returns
/// cleanly from `transfer` and moves nothing must produce a measured pull of
/// zero, and the call must not proceed as though value had arrived.
pub struct HostileInput {
    pub env: Env,
    pub owner: Address,
    pub user: Address,

    /// The router's base asset — an ordinary Stellar asset.
    pub base: Address,
    /// The caller-supplied input — a token the attacker controls.
    pub token_in: Address,
    pub token_in_client: HostileTokenClient<'static>,

    pub dex: Address,
    pub sep56: Address,
    pub router: Address,
    pub swap_adapter: Address,
    pub sep56_adapter: Address,
}

impl HostileInput {
    pub fn new() -> Self {
        let env = Env::default();
        env.mock_all_auths_allowing_non_root_auth();

        let owner = Address::generate(&env);
        let user = Address::generate(&env);
        let fee_recipient = Address::generate(&env);
        let pair = Address::generate(&env);

        // The DEX mock pays a swap by minting, so it administers the base asset.
        let dex = env.register(fort_testkit::MockSoroswapRouter, ());
        let base = fort_testkit::register_token(&env, &dex);
        fort_testkit::MockSoroswapRouterClient::new(&env, &dex).init(&10_000, &pair);

        let token_in = env.register(HostileToken, ());
        let token_in_client = HostileTokenClient::new(&env, &token_in);
        token_in_client.init(&fort_testkit::TokenBehaviour::Honest);

        let sep56 = env.register(MockSep56Vault, ());
        MockSep56VaultClient::new(&env, &sep56).init(&base, &10_000);

        let router = env.register(fort_swap_router::FortSwapRouter, ());
        let rc = fort_swap_router::FortSwapRouterClient::new(&env, &router);
        rc.initialize(&owner, &base, &fee_recipient);

        let swap_adapter = env.register(soroswap_adapter::SoroswapAdapter, ());
        let sc = soroswap_adapter::SoroswapAdapterClient::new(&env, &swap_adapter);
        sc.initialize(&owner, &router);
        sc.allow_router(&dex);
        rc.register_protocol(&Symbol::new(&env, "soroswap"), &swap_adapter);

        let sep56_adapter = env.register(sep56_vault_adapter::Sep56VaultAdapter, ());
        let ac = sep56_vault_adapter::Sep56VaultAdapterClient::new(&env, &sep56_adapter);
        ac.initialize(&owner, &router);
        ac.allow_vault(&sep56);
        rc.register_protocol(&Symbol::new(&env, "sep56"), &sep56_adapter);

        Self {
            env,
            owner,
            user,
            base,
            token_in,
            token_in_client,
            dex,
            sep56,
            router,
            swap_adapter,
            sep56_adapter,
        }
    }

    pub fn router_client(&self) -> fort_swap_router::FortSwapRouterClient<'static> {
        fort_swap_router::FortSwapRouterClient::new(&self.env, &self.router)
    }

    pub fn swap_leg(&self, min_out: i128) -> fort_swap_router::SwapLeg {
        fort_swap_router::SwapLeg {
            protocol: Symbol::new(&self.env, "soroswap"),
            min_out,
            params: AdapterParams::Soroswap(fort_interfaces::SoroswapParams {
                router: self.dex.clone(),
                path: soroban_sdk::vec![&self.env, self.token_in.clone(), self.base.clone()],
                deadline: FOREVER,
            }),
        }
    }

    pub fn split(&self) -> soroban_sdk::Vec<fort_swap_router::SplitEntry> {
        soroban_sdk::vec![
            &self.env,
            fort_swap_router::SplitEntry {
                protocol: Symbol::new(&self.env, "sep56"),
                bps: 10_000,
                output_kind: ValueKind::Token,
                token_out: self.sep56.clone(),
                min_out: 1,
                params: AdapterParams::Sep56Vault(VaultParams {
                    vault: self.sep56.clone(),
                }),
            }
        ]
    }

    pub fn truth(&self, of: &Address) -> i128 {
        self.token_in_client.truth(of)
    }

    pub fn shares(&self, of: &Address) -> i128 {
        MockSep56VaultClient::new(&self.env, &self.sep56).balance(of)
    }
}

impl Default for HostileInput {
    fn default() -> Self {
        Self::new()
    }
}
