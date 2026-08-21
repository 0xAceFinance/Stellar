//! Caller-facing entry types.
//!
//! # Why every entry names a [`ValueKind`]
//!
//! The vault's verification is only as good as its knowledge of what it is
//! verifying. A leg into Soroswap yields a token it can diff on the
//! beneficiary's balance; a leg into Blend yields a position it cannot see at
//! all. Both used to be described by the same three fields, and the vault
//! applied the same check to both — which meant the Blend leg was checked
//! against a balance that never moved.
//!
//! So the caller declares the form each side takes, the adapter reports what it
//! actually produced, and the vault refuses the leg when the two disagree. See
//! ADR-023.

use fort_interfaces::{AdapterParams, ValueKind};
use soroban_sdk::{contracttype, Address, Symbol};

/// One leg of a split deposit.
///
/// `amount` is a **weight as well as an amount**: the deposit fee is taken off
/// the total, and the net is redistributed across entries in proportion to these
/// amounts, with the remainder assigned to the last entry (invariant I12). An
/// entry therefore receives slightly less than `amount` whenever a fee is set.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DepositEntry {
    /// Registry key of the target protocol.
    pub protocol: Symbol,
    /// Gross amount of the base asset intended for this entry.
    pub amount: i128,
    /// What this leg produces.
    ///
    /// [`ValueKind::Token`] — the vault measures the beneficiary's balance
    /// delta. [`ValueKind::Position`] — nothing lands in a wallet, so the vault
    /// skips the balance check entirely and `min_out` rests on the adapter's own
    /// measurement. [`ValueKind::None`] is rejected: a deposit leg that produces
    /// nothing has taken a fee for no delivery.
    pub output_kind: ValueKind,
    /// For a token output, the token the caller expects to receive, and the
    /// subject of the balance-delta measurement. For a position output, the
    /// asset the position is denominated in. Either way it is checked against
    /// what the adapter reports.
    pub token_out: Address,
    /// Minimum acceptable output. For a token output, the increase in the
    /// beneficiary's `token_out` balance. For a position output, the position
    /// delta the adapter reports — and it must be **positive**, because it is
    /// the only bound on a leg the vault cannot measure.
    pub min_out: i128,
    /// Protocol-specific parameters.
    pub params: AdapterParams,
}

/// One leg of a split withdrawal.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WithdrawEntry {
    pub protocol: Symbol,
    /// What is being redeemed.
    ///
    /// [`ValueKind::Token`] — a transferable position token (vault shares, LP
    /// tokens), which the vault moves from the user to the adapter before the
    /// call. [`ValueKind::Position`] — venue-internal accounting, which **the
    /// vault must not try to transfer**: there is no such token, and moving
    /// `token_in` would send the user's spendable balance to the adapter instead
    /// of redeeming anything. The backend debits the position itself, under the
    /// user's own authorization.
    pub input_kind: ValueKind,
    /// The position token for a token input; the asset the position is
    /// denominated in for a position input.
    pub token_in: Address,
    /// Amount of `token_in` to redeem, in the units implied by `input_kind`.
    pub amount: i128,
    /// What comes back. Normally [`ValueKind::Token`]; a redeem that lands in
    /// another position is expressible too.
    pub output_kind: ValueKind,
    /// Token the caller expects back.
    pub token_out: Address,
    pub min_out: i128,
    pub params: AdapterParams,
}

/// Move a position from one protocol to another in a single transaction.
///
/// Both legs carry a minimum. The EVM version omitted slippage on the second leg
/// at one point; the redeem leg's output is what funds the deposit leg, so a bad
/// price on either is a loss.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebalanceEntry {
    pub from_protocol: Symbol,
    pub to_protocol: Symbol,
    /// What is being redeemed out of `from_protocol`. Same meaning as
    /// [`WithdrawEntry::input_kind`].
    pub from_input_kind: ValueKind,
    /// Position token being redeemed out of `from_protocol`.
    pub token_in: Address,
    pub amount: i128,
    /// Minimum base asset the redeem leg must return to the vault.
    ///
    /// The redeem leg's output is pinned to [`ValueKind::Token`] and is not
    /// caller-declared: its proceeds fund the deposit leg, so it has to arrive
    /// as spendable base asset in the vault. An adapter reporting anything else
    /// here is rejected.
    pub min_intermediate: i128,
    /// What `to_protocol` produces. Same meaning as
    /// [`DepositEntry::output_kind`].
    pub to_output_kind: ValueKind,
    /// Token the caller expects from `to_protocol`.
    pub token_out: Address,
    /// Minimum increase in the beneficiary's `token_out` balance.
    pub min_out: i128,
    pub from_params: AdapterParams,
    pub to_params: AdapterParams,
}
