//! Storage keys owned by `fort-vault`.
//!
//! The `Fv` prefix namespaces these away from `fort-common`'s `Fc` keys. A
//! `#[contracttype]` enum encodes to XDR by variant name, so two enums with a
//! same-named variant produce the same storage key.

// Same reasoning as fort-common::storage; the lint fires on the macro expansion.
#![allow(clippy::enum_variant_names)]

use soroban_sdk::contracttype;
use soroban_sdk::Symbol;

#[contracttype]
#[derive(Clone)]
pub enum VaultKey {
    /// Base asset the vault routes. `Address`. Instance: read by every deposit.
    FvBaseAsset,
    /// Registry key list. `Vec<Symbol>`. Persistent: grows with integrations.
    FvProtocols,
    /// One registry entry. `ProtocolInfo`. Persistent.
    FvProtocol(Symbol),
    /// Deposit fee in basis points. `u32`. Instance.
    FvFeeBps,
    /// Where fees are sent. `Address`. Instance.
    FvFeeRecipient,
    /// Fee value awaiting the timelock. `u32`. Instance.
    FvPendingFeeBps,
}
