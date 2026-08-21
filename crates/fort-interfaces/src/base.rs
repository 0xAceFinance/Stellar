//! Shared adapter scaffolding.
//!
//! Every adapter needs the same three guards, and every adapter that has to
//! re-implement them is a chance to get one wrong. They live here once:
//!
//! - **Authorized caller.** An adapter serves exactly one vault or executor.
//! - **Venue allowlist.** Which pool, market or vault this adapter may touch.
//! - **Residual assertion.** The adapter holds nothing when a call returns.
//!
//! Ownership, pause and TTL come from `fort_common`, unchanged.

use fort_common::ttl;
use soroban_sdk::token::TokenClient;
use soroban_sdk::{contracttype, Address, Env, Vec};

use crate::AdapterError;

/// Storage keys owned by the adapter base.
///
/// `Fa` prefix for the same reason `fort-common` uses `Fc`: a `#[contracttype]`
/// enum encodes to XDR by variant name, so unprefixed keys would collide with an
/// adapter's own key enum.
#[allow(clippy::enum_variant_names)]
#[contracttype]
#[derive(Clone)]
pub enum BaseKey {
    /// The single vault or executor permitted to call `execute`. `Address`.
    FaCaller,
    /// Permitted pools, markets or vaults. `Vec<Address>`.
    FaVenues,
}

/// Records the one address permitted to invoke this adapter.
pub fn init_caller(env: &Env, caller: &Address) -> Result<(), AdapterError> {
    if env.storage().instance().has(&BaseKey::FaCaller) {
        return Err(AdapterError::AlreadyInitialized);
    }
    env.storage().instance().set(&BaseKey::FaCaller, caller);
    ttl::extend_instance(env);
    Ok(())
}

/// The configured caller.
pub fn authorized_caller(env: &Env) -> Result<Address, AdapterError> {
    env.storage()
        .instance()
        .get(&BaseKey::FaCaller)
        .ok_or(AdapterError::NotInitialized)
}

/// Rejects any caller but the configured one, then requires its authorization.
///
/// Both halves matter. The equality check gives a typed error a caller can act
/// on; `require_auth` is what makes the claim true rather than asserted — a
/// third party could otherwise pass the vault's address as `caller` and be
/// believed.
pub fn require_caller(env: &Env, caller: &Address) -> Result<(), AdapterError> {
    let expected = authorized_caller(env)?;
    if *caller != expected {
        return Err(AdapterError::UnauthorizedCaller);
    }
    caller.require_auth();
    Ok(())
}

/// Owner-gated. Permits this adapter to interact with `venue`.
pub fn allow_venue(env: &Env, venue: &Address) -> Result<(), AdapterError> {
    let mut venues = venues(env);
    if !venues.contains(venue) {
        venues.push_back(venue.clone());
        env.storage().persistent().set(&BaseKey::FaVenues, &venues);
        ttl::extend_persistent(env, &BaseKey::FaVenues);
    }
    Ok(())
}

/// Owner-gated. Withdraws permission for `venue`.
pub fn revoke_venue(env: &Env, venue: &Address) -> Result<(), AdapterError> {
    let mut venues = venues(env);
    let idx = venues
        .first_index_of(venue)
        .ok_or(AdapterError::VenueNotAllowed)?;
    venues.remove(idx);
    env.storage().persistent().set(&BaseKey::FaVenues, &venues);
    ttl::extend_persistent(env, &BaseKey::FaVenues);
    Ok(())
}

/// The check every backend call must pass.
pub fn require_venue(env: &Env, venue: &Address) -> Result<(), AdapterError> {
    if !venues(env).contains(venue) {
        return Err(AdapterError::VenueNotAllowed);
    }
    Ok(())
}

/// Every permitted venue.
///
/// Extends the entry on the way past. This list is read by `require_venue` on
/// **every** adapter dispatch and written only by an owner operation, so without
/// a read-side extension it ages out under exactly the traffic that depends on
/// it — and the restoration then lands in some user's transaction (see
/// `ttl::touch_persistent`).
pub fn venues(env: &Env) -> Vec<Address> {
    let list = env
        .storage()
        .persistent()
        .get(&BaseKey::FaVenues)
        .unwrap_or_else(|| Vec::new(env));
    ttl::touch_persistent(env, &BaseKey::FaVenues);
    list
}

/// Asserts the adapter holds none of `tokens`.
///
/// Runs at the end of every `execute`. An adapter that keeps an input is the
/// EVM incomplete-sweep finding wearing different clothes, and a runtime check
/// catches it on token sets nobody thought to enumerate in a test.
pub fn assert_no_residual(env: &Env, tokens: &Vec<Address>) -> Result<(), AdapterError> {
    let here = env.current_contract_address();
    for token in tokens.iter() {
        if TokenClient::new(env, &token).balance(&here) != 0 {
            return Err(AdapterError::ResidualBalance);
        }
    }
    Ok(())
}
