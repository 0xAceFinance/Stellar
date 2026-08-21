//! Per-step resource measurement — Phase 6, task 1.
//!
//! Run with output:
//!
//! ```text
//! cargo test -p fort-budget --test step_cost -- --nocapture
//! ```
//!
//! # What a "step" is here
//!
//! One leg of a multi-leg transaction: a registry read, the input transfer, an
//! adapter dispatch, the adapter's own before/after measurement, and the
//! backend's storage access. Measured through `fort-vault`, driving the **real**
//! `blend-supply-adapter` against the faithful `MockBlendPool`, because that is
//! the deepest real step in the workspace — a Blend `submit` touches the pool
//! instance, the user's positions and a reserve entry.
//!
//! The marginal cost of a step is `resources(n+1) - resources(n)`, which cancels
//! the fixed per-transaction overhead.
//!
//! # Two honest caveats, both load-bearing
//!
//! 1. **These contracts are registered natively, not as Wasm.** The SDK
//!    documents that a native test contract misses "all the costs related to VM
//!    instantiation and execution, as well as Wasm reads/rent bumps". So the
//!    **instruction counts here are a floor, not a true figure** — real
//!    on-chain CPU is higher by an amount this harness cannot see.
//! 2. **The ledger-entry counts are trustworthy.** Reads and writes are real
//!    storage accesses against the test host's ledger, and they are what the
//!    binding limits are expressed in (RESEARCH.md §2). The step cap is derived
//!    from those, not from instructions.
//!
//! Numbers land in `docs/resource-budget.md`, and `budget_ceilings_hold` fails
//! if a step gets more expensive than what is recorded there.

use blend_supply_adapter::{BlendSupplyAdapter, BlendSupplyAdapterClient};
use fort_interfaces::{AdapterParams, PoolParams, ValueKind};
use fort_testkit::{mint, register_token, MockBlendPool, MockBlendPoolClient};
use fort_vault::{DepositEntry, FortVault, FortVaultClient};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{symbol_short, Address, Env, Symbol, Vec};

/// What one leg costs, and what a transaction costs before any legs.
struct Measured {
    instructions: i64,
    mem_bytes: i64,
    memory_read_entries: u32,
    write_entries: u32,
}

fn measure(legs: u32) -> Measured {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let user = Address::generate(&env);
    let fee_recipient = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let pool = env.register(MockBlendPool, ());
    MockBlendPoolClient::new(&env, &pool).init(&10_000);

    let vault = env.register(FortVault, ());
    let client = FortVaultClient::new(&env, &vault);
    client.initialize(&owner, &usdc, &fee_recipient);

    let adapter = env.register(BlendSupplyAdapter, ());
    let ac = BlendSupplyAdapterClient::new(&env, &adapter);
    ac.initialize(&owner, &vault);
    ac.allow_pool(&pool);
    client.register_protocol(&symbol_short!("blend"), &adapter);

    let total = i128::from(legs) * 1_000;
    mint(&env, &usdc, &user, total);

    let mut entries = Vec::<DepositEntry>::new(&env);
    for _ in 0..legs {
        entries.push_back(DepositEntry {
            protocol: symbol_short!("blend"),
            amount: 1_000,
            output_kind: ValueKind::Position,
            token_out: usdc.clone(),
            min_out: 1,
            params: AdapterParams::BlendSupply(PoolParams { pool: pool.clone() }),
        });
    }

    client.deposit(&user, &entries, &u64::MAX);

    let r = env.cost_estimate().resources();
    Measured {
        instructions: r.instructions,
        mem_bytes: r.mem_bytes,
        memory_read_entries: r.memory_read_entries,
        write_entries: r.write_entries,
    }
}

/// The same shape, but every leg goes to a **different pool through a different
/// adapter**.
///
/// This is the measurement that matters. Ledger entries are counted once per
/// distinct entry, not once per access, so legs sharing a venue share their
/// footprint. Fanning out is what actually consumes the budget.
fn measure_distinct(legs: u32) -> Measured {
    let env = Env::default();
    env.mock_all_auths_allowing_non_root_auth();

    let admin = Address::generate(&env);
    let owner = Address::generate(&env);
    let user = Address::generate(&env);
    let fee_recipient = Address::generate(&env);
    let usdc = register_token(&env, &admin);

    let vault = env.register(FortVault, ());
    let client = FortVaultClient::new(&env, &vault);
    client.initialize(&owner, &usdc, &fee_recipient);

    let keys = [
        symbol_short!("p0"),
        symbol_short!("p1"),
        symbol_short!("p2"),
        symbol_short!("p3"),
        symbol_short!("p4"),
        symbol_short!("p5"),
    ];

    let mut entries = Vec::<DepositEntry>::new(&env);
    for i in 0..legs {
        let pool = env.register(MockBlendPool, ());
        MockBlendPoolClient::new(&env, &pool).init(&10_000);

        let adapter = env.register(BlendSupplyAdapter, ());
        let ac = BlendSupplyAdapterClient::new(&env, &adapter);
        ac.initialize(&owner, &vault);
        ac.allow_pool(&pool);

        let key: Symbol = keys[i as usize].clone();
        client.register_protocol(&key, &adapter);

        entries.push_back(DepositEntry {
            protocol: key,
            amount: 1_000,
            output_kind: ValueKind::Position,
            token_out: usdc.clone(),
            min_out: 1,
            params: AdapterParams::BlendSupply(PoolParams { pool: pool.clone() }),
        });
    }

    mint(&env, &usdc, &user, i128::from(legs) * 1_000);
    client.deposit(&user, &entries, &u64::MAX);

    let r = env.cost_estimate().resources();
    Measured {
        instructions: r.instructions,
        mem_bytes: r.mem_bytes,
        memory_read_entries: r.memory_read_entries,
        write_entries: r.write_entries,
    }
}

/// Prints the table that `docs/resource-budget.md` records.
///
/// Not an assertion — the assertions are in `per_step_cost_is_linear` and
/// `budget_ceilings_hold`. This exists so the numbers in the document can be
/// regenerated rather than retyped.
#[test]
fn print_step_cost_table() {
    std::println!("\n legs |    instructions |    mem_bytes | mem_read_entries | write_entries");
    std::println!("------|-----------------|--------------|------------------|--------------");
    let mut prev: Option<Measured> = None;
    for n in [1u32, 2, 3, 4, 5, 6] {
        let m = measure(n);
        std::println!(
            "  {n:>3} | {:>15} | {:>12} | {:>16} | {:>13}",
            m.instructions,
            m.mem_bytes,
            m.memory_read_entries,
            m.write_entries
        );
        if let Some(p) = prev {
            std::println!(
                "      | marginal {:>6} | {:>12} | {:>16} | {:>13}",
                m.instructions - p.instructions,
                m.mem_bytes - p.mem_bytes,
                m.memory_read_entries - p.memory_read_entries,
                m.write_entries - p.write_entries
            );
        }
        prev = Some(m);
    }
    std::println!();

    // Five, not six. At six distinct venues the *test host's auth recorder*
    // exhausts its own budget (auth.rs:1810, Error(Budget, ExceededLimit)) —
    // a harness cost with no on-chain counterpart, first hit in Phase 3. The
    // per-leg deltas are constant well before that, so the extrapolation does
    // not need the sixth point.
    std::println!(" DISTINCT venue per leg — the case that actually costs footprint\n");
    std::println!(" legs |    instructions |    mem_bytes | mem_read_entries | write_entries");
    std::println!("------|-----------------|--------------|------------------|--------------");
    let mut prev: Option<Measured> = None;
    for n in [1u32, 2, 3, 4, 5] {
        let m = measure_distinct(n);
        std::println!(
            "  {n:>3} | {:>15} | {:>12} | {:>16} | {:>13}",
            m.instructions,
            m.mem_bytes,
            m.memory_read_entries,
            m.write_entries
        );
        if let Some(p) = prev {
            std::println!(
                "      | marginal {:>6} | {:>12} | {:>16} | {:>13}",
                m.instructions - p.instructions,
                m.mem_bytes - p.mem_bytes,
                m.memory_read_entries - p.memory_read_entries,
                m.write_entries - p.write_entries
            );
        }
        prev = Some(m);
    }
    std::println!();
}

/// The marginal cost of a step must not grow with the number of steps.
///
/// If it did, the step cap could not be derived by division and the whole
/// budget model would be wrong.
#[test]
fn per_step_cost_is_linear() {
    let one = measure_distinct(1);
    let three = measure_distinct(3);
    let five = measure_distinct(5);

    let early = (three.memory_read_entries - one.memory_read_entries) / 2;
    let late = (five.memory_read_entries - three.memory_read_entries) / 2;
    assert_eq!(
        early, late,
        "entry reads per step must be constant: {early} early vs {late} late"
    );

    let early_w = (three.write_entries - one.write_entries) / 2;
    let late_w = (five.write_entries - three.write_entries) / 2;
    assert_eq!(
        early_w, late_w,
        "entry writes per step must be constant: {early_w} early vs {late_w} late"
    );
}

// ---------------------------------------------------------------- ceilings
//
// Recorded in docs/resource-budget.md. Raising one is a deliberate act with a
// note in that document, not something a refactor does quietly.

/// Ledger entries read per additional step.
pub const CEILING_READ_ENTRIES_PER_STEP: u32 = 8;
/// Ledger entries written per additional step.
pub const CEILING_WRITE_ENTRIES_PER_STEP: u32 = 6;
/// Instructions per additional step. A **floor** on the real figure — see the
/// module docs — so the ceiling carries headroom for what native testing misses.
pub const CEILING_INSTRUCTIONS_PER_STEP: i64 = 2_000_000;

#[test]
fn budget_ceilings_hold() {
    let one = measure_distinct(1);
    let five = measure_distinct(5);
    let steps = 4i64;

    let read = (five.memory_read_entries - one.memory_read_entries) / 4;
    let write = (five.write_entries - one.write_entries) / 4;
    let cpu = (five.instructions - one.instructions) / steps;

    assert!(
        read <= CEILING_READ_ENTRIES_PER_STEP,
        "reads per step {read} exceeds the recorded ceiling {CEILING_READ_ENTRIES_PER_STEP}; \
         update docs/resource-budget.md deliberately or make the step cheaper"
    );
    assert!(
        write <= CEILING_WRITE_ENTRIES_PER_STEP,
        "writes per step {write} exceeds the recorded ceiling {CEILING_WRITE_ENTRIES_PER_STEP}"
    );
    assert!(
        cpu <= CEILING_INSTRUCTIONS_PER_STEP,
        "instructions per step {cpu} exceeds the recorded ceiling {CEILING_INSTRUCTIONS_PER_STEP}"
    );
}
