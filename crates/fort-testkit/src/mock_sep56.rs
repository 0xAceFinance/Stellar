//! A mock SEP-56 vault.
//!
//! Faithful to the surface read from the deployed Upshift vaults in RESEARCH.md
//! §11.2 in the three respects an adapter can get wrong:
//!
//! 1. `deposit(assets, receiver, from, operator)` — `from` supplies the assets,
//!    `receiver` gets the shares, and they are allowed to differ. That
//!    separation is what makes the adapter Class A.
//! 2. **The vault is its own share token.** Shares are minted and burned against
//!    balances the vault itself holds, so the share token's address is the
//!    vault's address. An adapter that expects a separate share-token address is
//!    wrong about SEP-56.
//! 3. The asset pull is a real `transfer` from `from`, so an adapter acting as
//!    `from` must authorize that sub-invocation as the current contract —
//!    exactly as it must against a real OpenZeppelin `FungibleVault`.
//!
//! Share accounting is a local map rather than a real SEP-41 contract, so the
//! SEP-41 surface is implemented by hand: [`MockSep56Vault::balance`] and
//! [`MockSep56Vault::transfer`], with the same `from.require_auth()` a real
//! token performs. Both are load-bearing rather than decorative — a caller
//! redeeming through `sep56-vault-adapter` moves the shares to the adapter
//! first, and that transfer is made against **this** address because a SEP-56
//! vault is its own share token. A mock that answered `balance` but not
//! `transfer` would make that path untestable and would not be a SEP-41 token.
//!
//! What is still missing relative to the real surface: allowances, `burn`, and
//! metadata. Nothing in FORTRESS reaches them, and a mock that pretends to have
//! what it has not is worse than one that says which parts are absent.

use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, contracttype, Address, Env, Map};

#[contracttype]
#[derive(Clone)]
enum Key {
    Asset,
    Rate,
    Shares,
    Fail,
}

#[contract]
pub struct MockSep56Vault;

#[contractimpl]
impl MockSep56Vault {
    /// `rate_bps` scales shares issued against assets deposited, and assets
    /// returned against shares redeemed, so a test can make the vault
    /// under-deliver in either direction.
    pub fn init(env: Env, asset: Address, rate_bps: u32) {
        env.storage().instance().set(&Key::Asset, &asset);
        env.storage().instance().set(&Key::Rate, &rate_bps);
        env.storage().instance().set(&Key::Fail, &false);
        env.storage()
            .instance()
            .set(&Key::Shares, &Map::<Address, i128>::new(&env));
    }

    pub fn set_failing(env: Env, failing: bool) {
        env.storage().instance().set(&Key::Fail, &failing);
    }

    pub fn query_asset(env: Env) -> Address {
        env.storage().instance().get(&Key::Asset).unwrap()
    }

    /// The SEP-41 read the adapter uses to measure shares.
    pub fn balance(env: Env, id: Address) -> i128 {
        Self::shares(&env).get(id).unwrap_or(0)
    }

    /// The SEP-41 move a caller makes to hand shares to the adapter before a
    /// redeem. Authorized by `from`, exactly as a real token does it, and it
    /// fails on an insufficient balance rather than going negative.
    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        if amount < 0 {
            panic!("mock sep56 vault: negative transfer");
        }
        let mut shares = Self::shares(&env);
        let held = shares.get(from.clone()).unwrap_or(0);
        if held < amount {
            panic!("mock sep56 vault: insufficient share balance");
        }
        shares.set(from, held - amount);
        let credited = shares.get(to.clone()).unwrap_or(0);
        shares.set(to, credited + amount);
        Self::set_shares(&env, &shares);
    }

    fn shares(env: &Env) -> Map<Address, i128> {
        env.storage()
            .instance()
            .get(&Key::Shares)
            .unwrap_or_else(|| Map::new(env))
    }

    fn set_shares(env: &Env, map: &Map<Address, i128>) {
        env.storage().instance().set(&Key::Shares, map);
    }

    fn rate(env: &Env) -> i128 {
        i128::from(
            env.storage()
                .instance()
                .get::<_, u32>(&Key::Rate)
                .unwrap_or(10_000),
        )
    }

    fn guard(env: &Env) {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock sep56 vault: backend failure");
        }
    }

    pub fn deposit(
        env: Env,
        assets: i128,
        receiver: Address,
        from: Address,
        operator: Address,
    ) -> i128 {
        Self::guard(&env);
        operator.require_auth();
        if from != operator {
            from.require_auth();
        }

        let asset: Address = Self::query_asset(env.clone());
        // Pulls from `from`, not from the operator. This is the leg that needs
        // the adapter's invoker-contract authorization.
        let here = env.current_contract_address();
        TokenClient::new(&env, &asset).transfer(&from, &here, &assets);

        let issued = assets.saturating_mul(Self::rate(&env)) / 10_000;
        let mut shares = Self::shares(&env);
        let current = shares.get(receiver.clone()).unwrap_or(0);
        shares.set(receiver, current + issued);
        Self::set_shares(&env, &shares);
        issued
    }

    pub fn redeem(
        env: Env,
        shares_in: i128,
        receiver: Address,
        owner: Address,
        operator: Address,
    ) -> i128 {
        Self::guard(&env);
        operator.require_auth();
        if owner != operator {
            owner.require_auth();
        }

        let mut shares = Self::shares(&env);
        let held = shares.get(owner.clone()).unwrap_or(0);
        let burned = if shares_in > held { held } else { shares_in };
        shares.set(owner, held - burned);
        Self::set_shares(&env, &shares);

        let assets = burned.saturating_mul(Self::rate(&env)) / 10_000;
        if assets > 0 {
            let asset: Address = Self::query_asset(env.clone());
            // Paid to `receiver`, which is how the underlying reaches the user
            // without the adapter ever holding it.
            TokenClient::new(&env, &asset).transfer(
                &env.current_contract_address(),
                &receiver,
                &assets,
            );
        }
        assets
    }

    /// Credits shares directly, so a redeem test does not have to deposit first.
    pub fn seed_shares(env: Env, to: Address, amount: i128) {
        let mut shares = Self::shares(&env);
        let current = shares.get(to.clone()).unwrap_or(0);
        shares.set(to, current + amount);
        Self::set_shares(&env, &shares);
    }
}
