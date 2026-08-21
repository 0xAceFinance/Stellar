//! `fort-budget` — the resource measurement harness.
//!
//! No contract code. The measurements live in `tests/`, so they run under
//! `cargo test` like everything else and cannot drift from the numbers recorded
//! in `docs/resource-budget.md` without a test failing.
//!
//! Two suites use it:
//!
//! - `tests/step_cost.rs` (Phase 6) — what one *leg* of a multi-leg call costs,
//!   which is what the `MAX_STEPS` cap is derived from.
//! - `tests/entry_points.rs` (Phase 9, tier 5) — what one *call* costs, per
//!   entry point, against a committed ceiling.
//!
//! The types below belong to the second: a reading of the host's per-invocation
//! meter, a ceiling to hold it to, and a collector that measures everything
//! before failing so one run names every regression rather than the first.

use soroban_sdk::Env;

/// One reading of the host's meter for the **last top-level invocation**.
///
/// `Env::cost_estimate().resources()` is scoped to that last invocation, so a
/// fixture's setup calls do not contaminate the figure as long as the entry
/// point under measurement is the last thing called.
#[derive(Clone, Copy, Debug)]
pub struct Cost {
    pub instructions: i64,
    pub mem_bytes: i64,
    /// Entries restored from disk. Live Soroban state is in-memory, so this is
    /// normally 0 — a non-zero figure means something had archived.
    pub disk_read_entries: u32,
    pub memory_read_entries: u32,
    pub write_entries: u32,
    pub write_bytes: u32,
    pub contract_events_size_bytes: u32,
    pub persistent_entry_rent_bumps: u32,
    /// The SDK's fee estimate in stroops, at its snapshot of mainnet fee rates.
    /// Indicative only — it moves with network settings, so nothing asserts it.
    pub fee_stroops: i64,
}

impl Cost {
    /// Reads the meter. Call immediately after the invocation being measured.
    pub fn of(env: &Env) -> Self {
        let r = env.cost_estimate().resources();
        let f = env.cost_estimate().fee();
        Self {
            instructions: r.instructions,
            mem_bytes: r.mem_bytes,
            disk_read_entries: r.disk_read_entries,
            memory_read_entries: r.memory_read_entries,
            write_entries: r.write_entries,
            write_bytes: r.write_bytes,
            contract_events_size_bytes: r.contract_events_size_bytes,
            persistent_entry_rent_bumps: r.persistent_entry_rent_bumps,
            fee_stroops: f.total,
        }
    }

    /// The transaction footprint: every ledger entry the invocation touched,
    /// read or written.
    ///
    /// This is the figure the binding limit is expressed in
    /// (`tx_max_footprint_entries`, RESEARCH.md §2) and the one
    /// `docs/resource-budget.md` shows binds first.
    pub fn footprint(&self) -> u32 {
        self.disk_read_entries + self.memory_read_entries + self.write_entries
    }
}

/// What an entry point is allowed to cost.
///
/// Only the three figures that are either binding on-chain or accurately
/// measured here. `mem_bytes` and the fee are printed, never asserted: the
/// first has no fee attached and a generous limit, the second moves with
/// network settings this repository does not control.
#[derive(Clone, Copy, Debug)]
pub struct Ceiling {
    /// Footprint entries — the binding limit.
    pub footprint: u32,
    /// Written entries — the second limit, and the one that costs rent.
    pub write_entries: u32,
    /// Instructions. A **floor** on the real figure, because these contracts
    /// are registered natively rather than as Wasm (see `step_cost.rs`), so
    /// this ceiling carries deliberate headroom rather than sitting near the
    /// measurement.
    pub instructions: i64,
}

/// A measured entry point and the ceiling it is held to.
pub struct Row {
    pub name: &'static str,
    pub cost: Cost,
    pub ceiling: Ceiling,
}

impl Row {
    /// Every way this row is over budget, as sentences a reader can act on.
    pub fn breaches(&self) -> std::vec::Vec<std::string::String> {
        use std::format;
        let mut out = std::vec::Vec::new();
        if self.cost.footprint() > self.ceiling.footprint {
            out.push(format!(
                "{}: footprint {} > ceiling {}",
                self.name,
                self.cost.footprint(),
                self.ceiling.footprint
            ));
        }
        if self.cost.write_entries > self.ceiling.write_entries {
            out.push(format!(
                "{}: write_entries {} > ceiling {}",
                self.name, self.cost.write_entries, self.ceiling.write_entries
            ));
        }
        if self.cost.instructions > self.ceiling.instructions {
            out.push(format!(
                "{}: instructions {} > ceiling {}",
                self.name, self.cost.instructions, self.ceiling.instructions
            ));
        }
        out
    }
}

/// Measures every entry point, prints the table, and only then fails.
///
/// A budget suite that stopped at the first breach would hide the rest behind
/// it, and the table is what `docs/resource-budget.md` is regenerated from.
#[derive(Default)]
pub struct Table {
    rows: std::vec::Vec<Row>,
}

impl Table {
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `call`, reads the meter, and records the result against `ceiling`.
    pub fn measure<R>(
        &mut self,
        name: &'static str,
        env: &Env,
        ceiling: Ceiling,
        call: impl FnOnce() -> R,
    ) {
        let _ = call();
        self.rows.push(Row {
            name,
            cost: Cost::of(env),
            ceiling,
        });
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The markdown table `docs/resource-budget.md` carries, printed so it can
    /// be regenerated rather than retyped.
    pub fn print(&self) {
        std::println!(
            "\n| entry point | footprint | reads | writes | write_bytes | instructions | events B | rent bumps | fee (stroops) |"
        );
        std::println!("|---|---|---|---|---|---|---|---|---|");
        for r in &self.rows {
            std::println!(
                "| `{}` | {} | {} | {} | {} | {} | {} | {} | {} |",
                r.name,
                r.cost.footprint(),
                r.cost.memory_read_entries,
                r.cost.write_entries,
                r.cost.write_bytes,
                r.cost.instructions,
                r.cost.contract_events_size_bytes,
                r.cost.persistent_entry_rent_bumps,
                r.cost.fee_stroops
            );
        }
        std::println!();
    }

    /// Fails with every breach at once, or passes.
    pub fn assert_within_ceilings(&self) {
        let breaches: std::vec::Vec<std::string::String> =
            self.rows.iter().flat_map(Row::breaches).collect();
        assert!(
            breaches.is_empty(),
            "{} entry point(s) exceed their committed ceiling:\n  {}\n\n\
             A ceiling is raised deliberately, with a note in docs/resource-budget.md — \
             never as a side effect of a refactor.",
            breaches.len(),
            breaches.join("\n  ")
        );
    }
}
