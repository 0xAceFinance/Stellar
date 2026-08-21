//! Caller-facing entry types.

use fort_interfaces::{AdapterParams, ValueKind};
use soroban_sdk::{contracttype, Address, Symbol};

/// The swap that funds everything downstream.
///
/// Its output is **pinned** to the router's base asset and to
/// [`ValueKind::Token`], and neither is caller-declared: the split entries spend
/// the proceeds, so they have to arrive as a spendable balance the router holds.
/// A position credited to the router would fund nothing, and the balance delta
/// that measures the swap would read zero while the adapter reported success.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwapLeg {
    /// Registry key of the swap adapter.
    pub protocol: Symbol,
    /// Minimum base asset the swap must deliver to the router.
    ///
    /// The floor on the whole operation. Everything downstream is a proportion
    /// of it, so this is the only place a bad price can be caught before it has
    /// been split eight ways.
    pub min_out: i128,
    pub params: AdapterParams,
}

/// One destination for a share of the swapped proceeds.
///
/// `bps` is a share of the **net** — the swap output after the fee — and the
/// shares must sum to exactly 10000. Unlike the vault's `DepositEntry`, which
/// carries an amount that doubles as a weight, this is a pure proportion,
/// because the total is not known until the swap returns.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SplitEntry {
    pub protocol: Symbol,
    /// Share of the net proceeds, in basis points.
    pub bps: u32,
    /// What this leg produces. See ADR-023; [`ValueKind::None`] is rejected.
    pub output_kind: ValueKind,
    pub token_out: Address,
    pub min_out: i128,
    pub params: AdapterParams,
}
