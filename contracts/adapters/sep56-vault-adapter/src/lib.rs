#![no_std]
//! `sep56-vault-adapter` — deposit into and redeem from any SEP-56 vault.
//!
//! Class A (DirectReceiver): `deposit(assets, receiver, from, operator)` names
//! the receiver, so shares reach the user without the adapter holding them.
//!
//! # One adapter, every SEP-56 vault
//!
//! Deliberately targets the **interface**, not a protocol. OpenZeppelin's
//! `FungibleVault` implements SEP-56 signature for signature, and Upshift's
//! `earnUSDC` and `earnXLM` are instances of it (RESEARCH.md §11.2). Anything
//! else built on the same base is reachable by allowlisting an address — no new
//! crate, no shared-enum change. See ADR-021, which supersedes ADR-008.
//!
//! # Both sides are tokens, and that is worth saying out loud
//!
//! Unlike the Blend adapters, every output here is a transferable token: a
//! deposit issues **shares**, a redeem returns the **underlying**. So both
//! directions report [`ValueKind::Token`] and both are verifiable by the
//! caller's own balance delta. ADR-023 did not make position venues the norm —
//! it made the difference explicit, and this adapter is the other side of it.
//!
//! # The vault is also the share token
//!
//! SEP-56 vaults carry the SEP-41 surface themselves, so the share token's
//! address *is* the vault's address. The adapter never takes a share-token
//! address as input; it would be a second, forgeable name for something it
//! already knows.
//!
//! # Two identity checks the caller does not get to skip
//!
//! `query_asset()` is read from the vault on every call and compared against the
//! asset actually being moved. A caller naming the wrong underlying would
//! otherwise deposit asset A into a vault denominated in asset B, and the first
//! symptom would be a redemption that returns something unexpected. The vault is
//! the authority on what it holds, not the caller.
//!
//! # Authorization
//!
//! The vault pulls the deposit with `transfer(from, vault, assets)` — a call made
//! by **the vault**, not by this adapter. Contract-invoker authorization covers
//! only direct invocations (RESEARCH.md §4), so the adapter authorizes that
//! sub-invocation explicitly, exactly as `blend-supply-adapter` does. That
//! adapter's `test_auth` proves the mechanism is load-bearing rather than
//! decorative.

// `FortAdapter::execute` takes eight arguments by design; the trait carries the
// same allow. The lint fires again on each macro-generated impl and client.
#![allow(clippy::too_many_arguments)]

use fort_common::{math, ownership};
use fort_interfaces::base;
use fort_interfaces::{
    Action, AdapterCaps, AdapterError, AdapterParams, AuthClass, FortAdapter, Outcome, ValueKind,
};
use soroban_sdk::auth::{ContractContext, InvokerContractAuthEntry, SubContractInvocation};
use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, vec, Address, Env, IntoVal, Symbol, Val, Vec};

/// The SEP-56 surface this adapter uses, as read from the deployed Upshift
/// vaults (RESEARCH.md §11.2).
///
/// `deposit` and `redeem` both return a figure, and both are ignored — the
/// adapter measures the beneficiary's balance itself (ADR-007). They are on the
/// trait because the client's generated signature has to match the contract's.
#[soroban_sdk::contractclient(name = "Sep56VaultClient")]
pub trait Sep56Vault {
    fn deposit(env: Env, assets: i128, receiver: Address, from: Address, operator: Address)
        -> i128;
    fn redeem(env: Env, shares: i128, receiver: Address, owner: Address, operator: Address)
        -> i128;
    /// The underlying asset this vault is denominated in.
    fn query_asset(env: Env) -> Address;
}

#[contract]
pub struct Sep56VaultAdapter;

#[contractimpl]
impl Sep56VaultAdapter {
    /// `caller` is the vault or executor this adapter serves; `owner`
    /// administers the allowlist of SEP-56 vaults it may touch.
    pub fn initialize(env: Env, owner: Address, caller: Address) -> Result<(), AdapterError> {
        base::init_caller(&env, &caller)?;
        ownership::initialize_owner(&env, &owner).map_err(|_| AdapterError::AlreadyInitialized)?;
        Ok(())
    }

    /// Owner-gated. Permits this adapter to interact with `vault`.
    ///
    /// The allowlist is what makes "any SEP-56 vault" safe: the interface is
    /// open, so anyone can deploy something that answers to it. Conforming to a
    /// standard is not a trust credential.
    pub fn allow_vault(env: Env, vault: Address) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        base::allow_venue(&env, &vault)
    }

    /// Owner-gated.
    pub fn revoke_vault(env: Env, vault: Address) -> Result<(), AdapterError> {
        Self::auth_owner(&env)?;
        base::revoke_venue(&env, &vault)
    }

    /// The one contract permitted to invoke this adapter.
    ///
    /// A view, added in Phase 11 for `scripts/verify_deployment.sh`. The binding
    /// is the single most error-prone fact in a deployment — a venue reachable
    /// from three contracts needs three adapter instances, and one bound to the
    /// wrong caller passes every other check and fails on the first user call.
    /// A deployment invariant that cannot be read cannot be verified.
    pub fn caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    /// The address that administers this adapter's allowlist.
    ///
    /// A view, added in Phase 11 alongside `caller()` and for the same reason
    /// (ADR-037): `scripts/verify_deployment.sh` has to read the owner off the
    /// chain rather than trust the deploy script's variable. The value was
    /// always stored — `initialize` takes it — but nothing exposed it, so the
    /// one check that would catch an adapter initialized by the wrong key was
    /// the one check that could not be made.
    pub fn owner(env: Env) -> Result<Address, AdapterError> {
        ownership::owner(&env).map_err(|_| AdapterError::NotInitialized)
    }

    pub fn vaults(env: Env) -> Vec<Address> {
        base::venues(&env)
    }

    pub fn authorized_caller(env: Env) -> Result<Address, AdapterError> {
        base::authorized_caller(&env)
    }

    fn auth_owner(env: &Env) -> Result<(), AdapterError> {
        let owner = ownership::owner(env).map_err(|_| AdapterError::NotInitialized)?;
        owner.require_auth();
        Ok(())
    }

    /// Authorizes the `transfer(adapter → vault, assets)` the **vault** makes on
    /// this adapter's behalf.
    ///
    /// Scoped to this token, this recipient and this amount, for this invocation
    /// only. No standing allowance means invariant I7 holds by construction
    /// rather than by remembering to revoke.
    fn authorize_pull(env: &Env, token: &Address, vault: &Address, amount: i128) {
        let args: Vec<Val> = vec![
            env,
            env.current_contract_address().into_val(env),
            vault.into_val(env),
            amount.into_val(env),
        ];
        env.authorize_as_current_contract(vec![
            env,
            InvokerContractAuthEntry::Contract(SubContractInvocation {
                context: ContractContext {
                    contract: token.clone(),
                    fn_name: Symbol::new(env, "transfer"),
                    args,
                },
                sub_invocations: vec![env],
            }),
        ]);
    }
}

#[contractimpl]
impl FortAdapter for Sep56VaultAdapter {
    fn caps(env: Env) -> AdapterCaps {
        AdapterCaps {
            auth_class: AuthClass::DirectReceiver,
            actions: vec![&env, Action::Supply, Action::Withdraw],
            version: 1,
        }
    }

    /// # Verification
    ///
    /// Both directions produce a token, so both are measured the same way: the
    /// beneficiary's balance of the output token, before and after. The vault's
    /// own return value is ignored (ADR-007) — a vault that overstates what it
    /// issued is caught by a balance that disagrees.
    ///
    /// `token_in` is checked against `query_asset()` on a deposit, and *is* the
    /// vault itself on a redeem, because a SEP-56 vault is its own share token.
    fn execute(
        env: Env,
        caller: Address,
        action: Action,
        token_in: Address,
        amount: i128,
        beneficiary: Address,
        min_out: i128,
        params: AdapterParams,
    ) -> Result<Outcome, AdapterError> {
        base::require_caller(&env, &caller)?;

        let vault = match params {
            AdapterParams::Sep56Vault(p) => p.vault,
            _ => return Err(AdapterError::WrongParams),
        };
        base::require_venue(&env, &vault)?;
        math::require_positive(amount).map_err(|_| AdapterError::AmountConversion)?;

        let client = Sep56VaultClient::new(&env, &vault);
        let here = env.current_contract_address();
        // The vault is the authority on what it holds. Read once and reuse.
        let underlying = client.query_asset();

        let (token_out, produced) = match action {
            Action::Supply => {
                if token_in != underlying {
                    // Depositing asset A into a vault denominated in asset B.
                    // The first symptom would otherwise be a redemption that
                    // returns something the caller never asked for.
                    return Err(AdapterError::WrongParams);
                }
                // Shares are the vault's own SEP-41 balance.
                let shares = TokenClient::new(&env, &vault);
                let before = shares.balance(&beneficiary);

                Self::authorize_pull(&env, &token_in, &vault, amount);
                client.deposit(
                    &amount,
                    &beneficiary, // receiver: shares go straight to the user
                    &here,        // from: this adapter holds the assets
                    &here,        // operator: and is the one acting
                );

                (
                    vault.clone(),
                    shares
                        .balance(&beneficiary)
                        .checked_sub(before)
                        .ok_or(AdapterError::ZeroOutput)?,
                )
            }
            Action::Withdraw => {
                if token_in != vault {
                    // A SEP-56 vault *is* its share token, so any other address
                    // here is a second, forgeable name for one the adapter
                    // already knows.
                    return Err(AdapterError::WrongParams);
                }
                let asset = TokenClient::new(&env, &underlying);
                let before = asset.balance(&beneficiary);

                client.redeem(
                    &amount,
                    &beneficiary, // receiver: the underlying goes to the user
                    &here,        // owner: the caller moved the shares here first
                    &here,        // operator
                );

                (
                    underlying.clone(),
                    asset
                        .balance(&beneficiary)
                        .checked_sub(before)
                        .ok_or(AdapterError::ZeroOutput)?,
                )
            }
            _ => return Err(AdapterError::UnsupportedAction),
        };

        if produced == 0 {
            return Err(AdapterError::ZeroOutput);
        }
        if produced < min_out {
            return Err(AdapterError::SlippageExceeded);
        }

        // Both the underlying and the shares: a partial redemption can leave
        // either behind, and the adapter is entitled to keep neither.
        base::assert_no_residual(&env, &vec![&env, underlying, vault.clone()])?;

        Executed {
            caller,
            beneficiary,
            vault,
            token_out: token_out.clone(),
            amount_in: amount,
            produced,
        }
        .publish(&env);

        Ok(Outcome {
            // Always a token here — shares out on a deposit, the underlying out
            // on a redeem. Stated explicitly rather than defaulted, so the
            // difference from the Blend adapters is visible at the call site
            // (ADR-023).
            kind: ValueKind::Token,
            token_out,
            amount_out: produced,
        })
    }
}

#[soroban_sdk::contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Executed {
    #[topic]
    pub caller: Address,
    #[topic]
    pub beneficiary: Address,
    pub vault: Address,
    pub token_out: Address,
    pub amount_in: i128,
    pub produced: i128,
}

#[cfg(test)]
mod test;
