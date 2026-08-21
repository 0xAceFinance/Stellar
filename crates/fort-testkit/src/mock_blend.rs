//! A mock Blend v2 pool.
//!
//! Faithful to the interface read from the deployed contract in RESEARCH.md
//! §6.1, in the two respects that matter for adapter correctness:
//!
//! 1. `submit(from, spender, to, requests)` — `from` takes on the position,
//!    `spender` supplies the tokens, `to` receives anything paid out.
//! 2. **Positions are internal accounting, not transferable tokens.** Supplying
//!    credits a balance readable only through `get_positions`. Nothing lands in
//!    the user's wallet. This is the fact that shapes how a Blend adapter has to
//!    verify its own work.
//!
//! The token pull is a real `transfer` from `spender`, so an adapter acting as
//! spender must authorize that sub-invocation as the current contract — exactly
//! as it must against the real pool.

use soroban_sdk::token::TokenClient;
use soroban_sdk::{contract, contractimpl, contracttype, Address, Env, Map, Vec};

/// Mirrors Blend's `FlashLoan`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FlashLoan {
    /// The contract that receives the asset and gets `exec_op`'d.
    pub contract: Address,
    pub asset: Address,
    pub amount: i128,
}

/// Blend's flash-loan callback, from `moderc3156` (RESEARCH.md §6.1).
#[soroban_sdk::contractclient(name = "FlashLoanClient")]
pub trait ModErc3156 {
    fn exec_op(env: Env, caller: Address, token: Address, amount: i128, fee: i128);
}

/// Blend `RequestType` discriminants, from the deployed enum.
pub const SUPPLY: u32 = 0;
pub const WITHDRAW: u32 = 1;
pub const SUPPLY_COLLATERAL: u32 = 2;
pub const WITHDRAW_COLLATERAL: u32 = 3;
pub const BORROW: u32 = 4;
pub const REPAY: u32 = 5;

/// Mirrors Blend's `Request`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub request_type: u32,
    pub address: Address,
    pub amount: i128,
}

/// A user's position in this pool.
///
/// The real `Positions` carries the same three maps keyed by **reserve index**.
/// Keyed by asset address here because that is what an adapter has to hand, and
/// the distinction does not change the adapter's logic — an adapter never sees
/// an index, it names assets.
///
/// All three maps are present because collateral and debt are what
/// `blend-strategy-adapter` operates on, and a mock that only modelled `supply`
/// would let a collateral bug pass.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Positions {
    pub supply: Map<Address, i128>,
    pub collateral: Map<Address, i128>,
    pub liabilities: Map<Address, i128>,
}

#[contracttype]
#[derive(Clone)]
enum Key {
    Positions(Address),
    Rate,
    Fail,
    MaxPositions,
    MaxLtv,
}

/// `max_positions` on the mainnet pool read in RESEARCH.md §10.1.
///
/// A hard protocol constraint, not a resource limit: a user may hold at most
/// this many positions counting supply, collateral and debt together, so an
/// iterative leverage loop is capped here long before the transaction limits in
/// §2 bite.
pub const DEFAULT_MAX_POSITIONS: u32 = 6;

/// Loan-to-value ceiling applied by the flash-loan health check.
///
/// Not read from a deployed pool — Blend's real limit is per-reserve and priced
/// by an oracle. A single ratio is enough to separate the two cases a flash-loan
/// test has to tell apart: a position backed by new collateral, and one that is
/// not backed by anything.
pub const DEFAULT_MAX_LTV_BPS: u32 = 9_000;

#[contract]
pub struct MockBlendPool;

#[contractimpl]
impl MockBlendPool {
    /// `rate_bps` scales credited position against tokens supplied, so a test can
    /// make the pool under-deliver.
    pub fn init(env: Env, rate_bps: u32) {
        env.storage().instance().set(&Key::Rate, &rate_bps);
        env.storage().instance().set(&Key::Fail, &false);
        env.storage()
            .instance()
            .set(&Key::MaxPositions, &DEFAULT_MAX_POSITIONS);
        env.storage()
            .instance()
            .set(&Key::MaxLtv, &DEFAULT_MAX_LTV_BPS);
    }

    /// Lowers the position cap so a test can reach it without opening six.
    pub fn set_max_positions(env: Env, max: u32) {
        env.storage().instance().set(&Key::MaxPositions, &max);
    }

    /// Tightens or loosens the flash-loan health check.
    pub fn set_max_ltv(env: Env, bps: u32) {
        env.storage().instance().set(&Key::MaxLtv, &bps);
    }

    /// Sum of a position map. Used only by the health check.
    fn total(m: &Map<Address, i128>) -> i128 {
        let mut sum: i128 = 0;
        for (_, v) in m.iter() {
            sum = sum.saturating_add(v);
        }
        sum
    }

    /// Makes every subsequent `submit` panic, standing in for a backend that
    /// reverts.
    pub fn set_failing(env: Env, failing: bool) {
        env.storage().instance().set(&Key::Fail, &failing);
    }

    pub fn get_positions(env: Env, address: Address) -> Positions {
        env.storage()
            .persistent()
            .get(&Key::Positions(address))
            .unwrap_or(Positions {
                supply: Map::new(&env),
                collateral: Map::new(&env),
                liabilities: Map::new(&env),
            })
    }

    /// Non-zero entries across all three maps — what `max_positions` counts.
    fn open_positions(p: &Positions) -> u32 {
        let mut n = 0;
        for m in [&p.supply, &p.collateral, &p.liabilities] {
            for (_, v) in m.iter() {
                if v != 0 {
                    n += 1;
                }
            }
        }
        n
    }

    /// `submit`, with the same argument roles as the real pool.
    pub fn submit(
        env: Env,
        from: Address,
        spender: Address,
        to: Address,
        requests: Vec<Request>,
    ) -> Positions {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock blend pool: backend failure");
        }

        // The real pool authorizes both. `from` owns the resulting position, so
        // its authorization is what stops a third party opening a position in
        // someone else's name.
        spender.require_auth();
        if from != spender {
            from.require_auth();
        }

        let rate: u32 = env.storage().instance().get(&Key::Rate).unwrap_or(10_000);
        let here = env.current_contract_address();
        let mut positions = Self::get_positions(env.clone(), from.clone());

        for req in requests.iter() {
            match req.request_type {
                SUPPLY => {
                    // Pulls from `spender`, not `from`. This is the leg that
                    // needs the adapter's invoker-contract authorization.
                    TokenClient::new(&env, &req.address).transfer(&spender, &here, &req.amount);

                    let credited = req.amount.saturating_mul(i128::from(rate)) / 10_000;
                    let current = positions.supply.get(req.address.clone()).unwrap_or(0);
                    positions
                        .supply
                        .set(req.address.clone(), current + credited);
                }
                WITHDRAW => {
                    let current = positions.supply.get(req.address.clone()).unwrap_or(0);
                    let taken = if req.amount > current {
                        current
                    } else {
                        req.amount
                    };
                    positions.supply.set(req.address.clone(), current - taken);

                    let paid = taken.saturating_mul(i128::from(rate)) / 10_000;
                    if paid > 0 {
                        // Paid to `to`, which is how output reaches the user
                        // without the adapter ever holding it.
                        TokenClient::new(&env, &req.address).transfer(&here, &to, &paid);
                    }
                }
                SUPPLY_COLLATERAL => {
                    // Same pull as a supply; the difference is which map it
                    // lands in, and therefore whether it can back a borrow.
                    TokenClient::new(&env, &req.address).transfer(&spender, &here, &req.amount);

                    let credited = req.amount.saturating_mul(i128::from(rate)) / 10_000;
                    let current = positions.collateral.get(req.address.clone()).unwrap_or(0);
                    positions
                        .collateral
                        .set(req.address.clone(), current + credited);
                }
                WITHDRAW_COLLATERAL => {
                    let current = positions.collateral.get(req.address.clone()).unwrap_or(0);
                    let taken = if req.amount > current {
                        current
                    } else {
                        req.amount
                    };
                    positions
                        .collateral
                        .set(req.address.clone(), current - taken);

                    let paid = taken.saturating_mul(i128::from(rate)) / 10_000;
                    if paid > 0 {
                        TokenClient::new(&env, &req.address).transfer(&here, &to, &paid);
                    }
                }
                BORROW => {
                    // Debt up, tokens out to `to`. The mock does no health
                    // check — solvency is the pool's business, and an adapter
                    // that depended on being stopped by one would be wrong.
                    let current = positions.liabilities.get(req.address.clone()).unwrap_or(0);
                    positions
                        .liabilities
                        .set(req.address.clone(), current + req.amount);
                    TokenClient::new(&env, &req.address).transfer(&here, &to, &req.amount);
                }
                REPAY => {
                    TokenClient::new(&env, &req.address).transfer(&spender, &here, &req.amount);

                    let current = positions.liabilities.get(req.address.clone()).unwrap_or(0);
                    let cleared = if req.amount > current {
                        current
                    } else {
                        req.amount
                    };
                    positions
                        .liabilities
                        .set(req.address.clone(), current - cleared);

                    // Overpayment is refunded rather than absorbed, so an
                    // adapter that sends too much still ends the call holding
                    // nothing only if it sweeps — which is worth testing.
                    let refund = req.amount - cleared;
                    if refund > 0 {
                        TokenClient::new(&env, &req.address).transfer(&here, &to, &refund);
                    }
                }
                _ => panic!("mock blend pool: unsupported request type"),
            }
        }

        let max: u32 = env
            .storage()
            .instance()
            .get(&Key::MaxPositions)
            .unwrap_or(DEFAULT_MAX_POSITIONS);
        if Self::open_positions(&positions) > max {
            panic!("mock blend pool: max_positions exceeded");
        }

        env.storage()
            .persistent()
            .set(&Key::Positions(from), &positions);
        positions
    }

    /// `flash_loan`, in the order read from `pool/src/pool/submit.rs`
    /// (RESEARCH.md §12.1). The order is the point of the mock:
    ///
    /// 1. the debt is recorded **before** anything moves,
    /// 2. the asset goes to `flash_loan.contract`,
    /// 3. `exec_op` runs — with the fee hardcoded to **zero**, exactly as Blend
    ///    does; the cost of a flash loan is ordinary borrow interest, not a fee,
    /// 4. the requests settle via `transfer_from`, which consumes a SEP-41
    ///    **allowance** granted by `from` to the pool.
    ///
    /// Step 4 is the one that distinguishes this path from every other Blend
    /// call: `authorize_as_current_contract` does not substitute for allowance
    /// state (ADR-025).
    pub fn flash_loan(
        env: Env,
        from: Address,
        flash_loan: FlashLoan,
        requests: Vec<Request>,
    ) -> Positions {
        if env.storage().instance().get(&Key::Fail).unwrap_or(false) {
            panic!("mock blend pool: backend failure");
        }
        if from == env.current_contract_address() {
            panic!("mock blend pool: bad request");
        }
        from.require_auth();

        let here = env.current_contract_address();
        let mut positions = Self::get_positions(env.clone(), from.clone());

        // 1. Debt first.
        let current = positions
            .liabilities
            .get(flash_loan.asset.clone())
            .unwrap_or(0);
        positions
            .liabilities
            .set(flash_loan.asset.clone(), current + flash_loan.amount);

        // 2. Asset out to the callback contract.
        TokenClient::new(&env, &flash_loan.asset).transfer(
            &here,
            &flash_loan.contract,
            &flash_loan.amount,
        );

        // 3. The callback. Fee is a literal zero in Blend v2.
        FlashLoanClient::new(&env, &flash_loan.contract).exec_op(
            &from,
            &flash_loan.asset,
            &flash_loan.amount,
            &0,
        );

        // 4. Settle the requests.
        //
        //    `handle_transfer_with_allowance(e, &actions, from, from)` nets every
        //    token **once, after the whole request list**, and only then moves
        //    value: `transfer_from` against `from`'s allowance when `from` owes
        //    the pool, a plain `transfer` back when the pool owes `from`.
        //
        //    Netting per token rather than per request is the property that makes
        //    `FlashMode::Close` possible at all — a withdraw and a repay of the
        //    same asset cancel, so no allowance is needed for that asset and the
        //    user never has to hold it. A mock that settled each request
        //    separately would demand an allowance the real pool does not.
        let mut net: Map<Address, i128> = Map::new(&env);
        let bump = |net: &mut Map<Address, i128>, asset: &Address, delta: i128| {
            let current = net.get(asset.clone()).unwrap_or(0);
            net.set(asset.clone(), current + delta);
        };

        for req in requests.iter() {
            match req.request_type {
                REPAY => {
                    let owed = positions.liabilities.get(req.address.clone()).unwrap_or(0);
                    let cleared = if req.amount > owed { owed } else { req.amount };
                    positions
                        .liabilities
                        .set(req.address.clone(), owed - cleared);
                    // Only what actually cleared is charged. The real pool nets
                    // the action, not the request, so an overpayment is not
                    // silently absorbed.
                    bump(&mut net, &req.address, -cleared);
                }
                SUPPLY_COLLATERAL => {
                    let c = positions.collateral.get(req.address.clone()).unwrap_or(0);
                    positions
                        .collateral
                        .set(req.address.clone(), c + req.amount);
                    bump(&mut net, &req.address, -req.amount);
                }
                SUPPLY => {
                    let s = positions.supply.get(req.address.clone()).unwrap_or(0);
                    positions.supply.set(req.address.clone(), s + req.amount);
                    bump(&mut net, &req.address, -req.amount);
                }
                WITHDRAW_COLLATERAL => {
                    let c = positions.collateral.get(req.address.clone()).unwrap_or(0);
                    let taken = if req.amount > c { c } else { req.amount };
                    positions.collateral.set(req.address.clone(), c - taken);
                    bump(&mut net, &req.address, taken);
                }
                WITHDRAW => {
                    let s = positions.supply.get(req.address.clone()).unwrap_or(0);
                    let taken = if req.amount > s { s } else { req.amount };
                    positions.supply.set(req.address.clone(), s - taken);
                    bump(&mut net, &req.address, taken);
                }
                BORROW => {
                    let l = positions.liabilities.get(req.address.clone()).unwrap_or(0);
                    positions
                        .liabilities
                        .set(req.address.clone(), l + req.amount);
                    bump(&mut net, &req.address, req.amount);
                }
                _ => panic!("mock blend pool: unsupported flash-loan request type"),
            }
        }

        for (asset, amount) in net.iter() {
            let token = TokenClient::new(&env, &asset);
            if amount < 0 {
                // The allowance leg. `authorize_as_current_contract` does not
                // substitute for this (ADR-025).
                token.transfer_from(&here, &from, &here, &-amount);
            } else if amount > 0 {
                token.transfer(&here, &from, &amount);
            }
        }

        // `validate_submit` — a **health** check, not a repayment check.
        //
        // This distinction is the whole of `FlashMode::Open`. The real pool never
        // requires a flash borrow to be repaid; it requires the account to be
        // solvent once the borrow is on the books. A flash loan whose proceeds
        // become collateral is therefore a legitimate, permanent position, and a
        // mock that asserted "repaid" would reject the one shape leverage needs.
        //
        // Prices are 1:1 across assets here. A mock with no oracle cannot do
        // better, and an adapter that depended on the ratio would be depending on
        // a number this contract invents.
        let ltv: u32 = env
            .storage()
            .instance()
            .get(&Key::MaxLtv)
            .unwrap_or(DEFAULT_MAX_LTV_BPS);
        let debt = Self::total(&positions.liabilities);
        let backing = Self::total(&positions.collateral).saturating_mul(i128::from(ltv)) / 10_000;
        if debt > backing {
            panic!("mock blend pool: position unhealthy after flash loan");
        }
        let _ = current;

        env.storage()
            .persistent()
            .set(&Key::Positions(from), &positions);
        positions
    }
}

/// A flash-loan borrower that tries to call the pool from inside the callback.
///
/// Exists to pin the constraint that shapes every Blend flash-loan design here:
/// the pool is **on the call stack** for the whole of `exec_op`, so
/// `pool.submit` from within the callback is a re-entry of the *pool* and fails
/// with `Error(Context, InvalidAction)` — the same host rule that stops a
/// contract receiving its own callback (RESEARCH.md §13).
///
/// That is why every lending leg rides in the `requests` vector passed to
/// `flash_loan` rather than being called from the callback.
#[contract]
pub struct ReentrantBorrower;

#[contractimpl]
impl ReentrantBorrower {
    pub fn init(env: Env, pool: Address) {
        env.storage().instance().set(&Key::Rate, &pool);
    }

    pub fn exec_op(env: Env, caller: Address, token: Address, amount: i128, _fee: i128) {
        let pool: Address = env.storage().instance().get(&Key::Rate).unwrap();
        MockBlendPoolClient::new(&env, &pool).submit(
            &caller,
            &env.current_contract_address(),
            &caller,
            &Vec::from_array(
                &env,
                [Request {
                    request_type: SUPPLY,
                    address: token,
                    amount,
                }],
            ),
        );
    }
}
