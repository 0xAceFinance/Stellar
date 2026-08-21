//! Storage keys owned by `fort-swap-router`.
//!
//! The `Fs` prefix namespaces these away from `fort-common`'s `Fc`, the vault's
//! `Fv`, the adapter base's `Fa` and the bridge adapter's `Fb`. A
//! `#[contracttype]` enum encodes to XDR by variant name, so two enums sharing a
//! variant name would share a storage key.

// Same reasoning as fort-common::storage; the lint fires on the macro expansion.
#![allow(clippy::enum_variant_names)]

use soroban_sdk::contracttype;
use soroban_sdk::Symbol;

#[contracttype]
#[derive(Clone)]
pub enum SwapKey {
    /// Asset every split entry is funded in — what the swap must produce.
    /// `Address`. Instance: read by every call.
    FsBaseAsset,
    /// Registry key list. `Vec<Symbol>`. Persistent.
    FsProtocols,
    /// One registry entry. `ProtocolInfo`. Persistent.
    FsProtocol(Symbol),
    /// Fee in basis points. `u32`. Instance.
    FsFeeBps,
    /// Where fees are sent. `Address`. Instance.
    FsFeeRecipient,
    /// Fee value awaiting the timelock. `u32`. Instance.
    FsPendingFeeBps,
}
