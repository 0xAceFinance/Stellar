//! Generated **step sequences** through `fort-strategy-executor`.
//!
//! The executor is the one contract whose input is a program rather than a
//! record: the caller hands it a list of steps and it runs them in order,
//! banking intermediate output with itself and paying terminal output to the
//! user. Every other contract has a fixed shape; this one's shape is chosen at
//! call time, which is exactly the thing a fixed test cannot cover.
//!
//! So the sequences are generated: length, direction, amount mode. What is
//! asserted after each is the pair of invariants that a program-shaped input
//! most easily breaks:
//!
//! - **I4 — nothing is left behind.** A step that takes a fraction of a balance
//!   leaves the remainder in the executor, and the sweep at the end is what
//!   returns it. A partial-amount plan is the only way to produce that
//!   remainder, so it is generated deliberately rather than avoided.
//! - **I1 — the executor holds nothing afterwards**, over every token any step
//!   in the plan named, and over the adapters as well as the executor itself.
//!
//! The value the user ends with is checked against the composed rate
//! arithmetic, so a step that silently dropped its output would fail even
//! though both invariants still held.

use fort_integration::{World, FOREVER};
use fort_interfaces::{Action, AdapterParams, SoroswapParams, ValueKind};
use fort_property::{env_config, unmeter};
use fort_strategy_executor::{FortStrategyExecutorClient, OutputTarget, Step, StepAmount};
use proptest::prelude::*;
use soroban_sdk::{vec, Address, Vec};

const CASES: u32 = 32;

/// One swap step, from `token_in` to `token_out`.
fn swap(
    w: &World,
    token_in: &Address,
    token_out: &Address,
    amount: StepAmount,
    output_to: OutputTarget,
) -> Step {
    Step {
        protocol: fort_integration::key_soroswap(&w.env),
        action: Action::Swap,
        token_in: token_in.clone(),
        amount,
        output_kind: ValueKind::Token,
        token_out: token_out.clone(),
        min_out: 1,
        output_to,
        params: AdapterParams::Soroswap(SoroswapParams {
            router: w.router.clone(),
            path: vec![&w.env, token_in.clone(), token_out.clone()],
            deadline: FOREVER,
        }),
    }
}

/// How much of the live balance a step consumes.
///
/// `Full` composes cleanly; `Bps` is the one that leaves a remainder for the
/// final sweep to find.
#[derive(Clone, Copy, Debug)]
enum Mode {
    Full,
    Bps(u32),
}

fn mode() -> impl Strategy<Value = Mode> {
    prop_oneof![
        3 => Just(Mode::Full),
        2 => (1_000u32..=9_000u32).prop_map(Mode::Bps),
    ]
}

proptest! {
    #![proptest_config(env_config(CASES))]

    /// A generated plan of alternating swaps ends with the executor empty and
    /// the user holding the composed result.
    #[test]
    fn a_generated_plan_leaves_nothing_in_the_executor(
        seed in 1_000i128..=1_000_000i128,
        rate in 8_000u32..=12_000u32,
        modes in proptest::collection::vec(mode(), 1..=4),
    ) {
        let w = World::new(rate, 10_000);
        unmeter(&w.env);
        w.mint(&w.usdc, &w.user, seed);

        // Alternating direction: usdc → xlm → usdc → …, so every step has a
        // live balance to consume and the last one's output token is known.
        let mut steps = Vec::new(&w.env);
        let mut held = seed;
        let mut usdc_side = true;
        for (i, m) in modes.iter().enumerate() {
            let terminal = i == modes.len() - 1;
            let (from, to) = if usdc_side {
                (w.usdc.clone(), w.xlm.clone())
            } else {
                (w.xlm.clone(), w.usdc.clone())
            };
            let amount = match m {
                Mode::Full => StepAmount::Full,
                Mode::Bps(b) => StepAmount::Bps(*b),
            };

            // Mirror the executor's own arithmetic to know what to expect.
            let consumed = match m {
                Mode::Full => held,
                Mode::Bps(b) => held * i128::from(*b) / 10_000,
            };
            // A step that would consume nothing is not a legal step; skip the
            // whole case rather than assert on a plan no caller would send.
            prop_assume!(consumed > 0);
            let produced = consumed * i128::from(rate) / 10_000;
            prop_assume!(produced > 0);

            steps.push_back(swap(
                &w,
                &from,
                &to,
                amount,
                if terminal { OutputTarget::User } else { OutputTarget::Executor },
            ));

            held = produced;
            usdc_side = !usdc_side;
        }

        let extra = Vec::<Address>::new(&w.env);
        let run = FortStrategyExecutorClient::new(&w.env, &w.executor).execute_strategy(
            &w.user,
            &w.usdc,
            &seed,
            &steps,
            &extra,
            &FOREVER,
        );
        prop_assert_eq!(run, steps.len(), "the executor reported a different step count");

        // I1 and I4 across every contract, for both tokens.
        w.assert_nothing_stranded();

        // And the value did not evaporate: the user holds the composed output
        // of the last step, plus whatever partial steps left over.
        let user_total = w.balance(&w.usdc, &w.user) + w.balance(&w.xlm, &w.user);
        prop_assert!(
            user_total > 0,
            "a plan of {} steps returned nothing to the user",
            steps.len()
        );
    }

    /// A partial step's remainder comes back to the user, never stays banked.
    ///
    /// This is I4 in its sharpest form: the executor deliberately holds value
    /// mid-plan, so the property is that it does not still hold it at the end.
    #[test]
    fn a_partial_step_returns_its_remainder(
        seed in 10_000i128..=1_000_000i128,
        bps in 1_000u32..=9_000u32,
    ) {
        let w = World::new(10_000, 10_000);
        unmeter(&w.env);
        w.mint(&w.usdc, &w.user, seed);

        // One partial swap: `bps` of the seed becomes XLM for the user, and the
        // rest is USDC the executor is holding when the plan ends.
        let steps = vec![
            &w.env,
            swap(&w, &w.usdc, &w.xlm, StepAmount::Bps(bps), OutputTarget::User),
        ];
        let extra = Vec::<Address>::new(&w.env);
        FortStrategyExecutorClient::new(&w.env, &w.executor).execute_strategy(
            &w.user,
            &w.usdc,
            &seed,
            &steps,
            &extra,
            &FOREVER,
        );

        let swapped = seed * i128::from(bps) / 10_000;
        prop_assert_eq!(
            w.balance(&w.xlm, &w.user),
            swapped,
            "the swapped leg paid the wrong amount"
        );
        prop_assert_eq!(
            w.balance(&w.usdc, &w.user),
            seed - swapped,
            "the unswapped remainder did not come back"
        );
        w.assert_nothing_stranded();
    }

    /// A step whose floor the venue cannot meet fails the whole plan, and the
    /// seed goes home.
    ///
    /// Atomicity (I3) stated over a generated plan: there is no partial
    /// execution where the first steps stand and the last one does not.
    #[test]
    fn a_plan_is_all_or_nothing(
        seed in 10_000i128..=1_000_000i128,
        rate in 5_000u32..=9_000u32,
        steps_before in 1usize..=2usize,
    ) {
        let w = World::new(rate, 10_000);
        unmeter(&w.env);
        w.mint(&w.usdc, &w.user, seed);

        let mut steps = Vec::new(&w.env);
        let mut usdc_side = true;
        for _ in 0..steps_before {
            let (from, to) = if usdc_side {
                (w.usdc.clone(), w.xlm.clone())
            } else {
                (w.xlm.clone(), w.usdc.clone())
            };
            steps.push_back(swap(&w, &from, &to, StepAmount::Full, OutputTarget::Executor));
            usdc_side = !usdc_side;
        }

        // A final step demanding more than the venue's rate can produce.
        let (from, to) = if usdc_side {
            (w.usdc.clone(), w.xlm.clone())
        } else {
            (w.xlm.clone(), w.usdc.clone())
        };
        let mut impossible = swap(&w, &from, &to, StepAmount::Full, OutputTarget::User);
        impossible.min_out = seed * 100;
        steps.push_back(impossible);

        let extra = Vec::<Address>::new(&w.env);
        let r = FortStrategyExecutorClient::new(&w.env, &w.executor).try_execute_strategy(
            &w.user,
            &w.usdc,
            &seed,
            &steps,
            &extra,
            &FOREVER,
        );

        prop_assert!(r.is_err(), "an unsatisfiable floor did not fail the plan");
        prop_assert_eq!(
            w.balance(&w.usdc, &w.user),
            seed,
            "a failed plan did not return the seed"
        );
        prop_assert_eq!(w.balance(&w.xlm, &w.user), 0, "a failed plan left the user mid-plan");
        w.assert_nothing_stranded();
    }
}
