#![no_std]
//! `fort-common` — the shared security substrate.
//!
//! Every cross-cutting primitive the contracts depend on lives here, so a
//! guarantee is implemented once and audited once rather than re-derived per
//! contract. The EVM audit's recurring finding classes — incomplete sweeps,
//! missing entry-point checks on allowlists, absolute-balance comparisons,
//! unbounded admin power — are all cases of a primitive that existed in some
//! contracts and not others.
//!
//! # Rules this crate holds itself to
//!
//! - No `unwrap`, `expect`, panicking indexing, or unchecked arithmetic.
//! - Every failure is a typed [`CommonError`], never an untyped panic, except
//!   where Soroban itself traps — `require_auth` being the notable case.
//! - Every state change emits an event.
//! - Every storage write extends the appropriate TTL.
//!
//! # One owner-gated primitive per entry point
//!
//! Soroban permits `require_auth` for a given address **at most once per
//! invocation frame**. A second call in the same frame fails with
//! `Error(Auth, ExistingValue)`.
//!
//! Every owner-gated function here authorizes internally, so a contract entry
//! point may call **at most one** of them:
//!
//! `ownership::{propose_owner, accept_owner, cancel_proposal, require_owner}`,
//! `pause::{pause, unpause}`,
//! `timelock::{queue, cancel, set_delay}`,
//! `allowlist::{allow, revoke, revoke_target}`,
//! `upgrade::{queue_upgrade, execute_upgrade, cancel_upgrade, migrate}`.
//!
//! An entry point needing two admin effects exposes two entry points, or queues
//! the pair as one timelocked action. This fails at runtime rather than at
//! compile time, so it is an audit-checklist item. See DECISIONS.md ADR-017 for
//! the alternatives considered and why they were worse.
//!
//! Read-only helpers — `owner`, `pending_owner`, `is_paused`, `when_not_paused`,
//! `require_allowed`, `is_allowed`, `targets`, `entry_points`, `ready_at`,
//! `queued_hash`, `storage_version`, `check`, `check_upgrade_ready` — do not
//! authorize and compose freely.

pub mod allowlist;
pub mod deadline;
pub mod events;
pub mod math;
pub mod ownership;
pub mod pause;
pub mod storage;
pub mod sweep;
pub mod timelock;
pub mod ttl;
pub mod upgrade;

mod error;
pub use error::CommonError;
pub use storage::{CommonKey, QueuedAction};

#[cfg(test)]
mod test;
