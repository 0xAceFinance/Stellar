//! Storage keys owned by `fort-strategy-executor`.
//!
//! The `Fe` prefix namespaces these away from `fort-common`'s `Fc`, the vault's
//! `Fv`, the swap router's `Fs`, the adapter base's `Fa` and the bridge
//! adapter's `Fb`. A `#[contracttype]` enum encodes to XDR by variant name, so
//! two enums sharing a variant name would share a storage key.

// Same reasoning as fort-common::storage; the lint fires on the macro expansion.
#![allow(clippy::enum_variant_names)]

use soroban_sdk::contracttype;
use soroban_sdk::Symbol;

#[contracttype]
#[derive(Clone)]
pub enum ExecKey {
    /// Registry key list. `Vec<Symbol>`. Persistent.
    FeProtocols,
    /// One registry entry. `ProtocolInfo`. Persistent.
    FeProtocol(Symbol),
}
