//! SEP-41 token helpers.

use soroban_sdk::token::{StellarAssetClient, TokenClient};
use soroban_sdk::{Address, Env};

/// Registers a Stellar Asset Contract and returns its address.
///
/// Classic Stellar assets use 7 decimals (RESEARCH.md §5, read on-chain), and
/// the SAC is what USDC actually is on this network, so tests exercise the real
/// token implementation rather than a hand-rolled stand-in.
pub fn register_token(env: &Env, admin: &Address) -> Address {
    env.register_stellar_asset_contract_v2(admin.clone())
        .address()
}

/// Mints `amount` of `token` to `to`. Requires mocked auth.
pub fn mint(env: &Env, token: &Address, to: &Address, amount: i128) {
    StellarAssetClient::new(env, token).mint(to, &amount);
}

/// Balance of `token` held by `of`.
pub fn balance(env: &Env, token: &Address, of: &Address) -> i128 {
    TokenClient::new(env, token).balance(of)
}
