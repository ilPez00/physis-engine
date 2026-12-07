//! `physis transaction` — the V-8 smallest slice (design:
//! `docs/plans/2026-12-06-agent-transaction-design.md`, slice spec:
//! `docs/plans/2026-12-07-transaction-v8-slice.md`).
//!
//! Drives the real binary against a temp fixture repo: start (lease) ->
//! advance without approval refuses -> approve -> advance edits ->
//! verify MISMATCH on the missed call site -> repair -> VERIFIED;
//! unauthorized write refused pre-apply; crash = process boundary between
//! verbs, resume reconstructs from the store; stale checkpoint refused
//! until re-observe. Approval is an observation; a refusal is a record.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn physis(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_physis"))
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

const PRICING: &str = r#""""Discount pricing. The parameter name is part of the call contract."""


def apply_discount(total, pct):
    if not 0 <= pct <= 100:
        raise ValueError(f"pct out of range: {pct}")
    return round(total * (100 - pct) / 100, 2)
"#;

const CHECKOUT: &str = r#""""Checkout. Forwards the discount percentage by keyword."""

from pricing import apply_discount


def checkout_total(prices, pct=0):
    return apply_discount(sum(prices), pct=pct)
"#;

const INVOICES: &str = r#""""Invoice totals. Calls the discount by keyword, like checkout."""

from pricing import apply_discount


def invoice_total(amount):
    return apply_discount(amount, pct=10)
"#;

const REPORTS: &str = r#""""Reports. Calls the discount positionally."""

from pricing import apply_discount


def report_total(prices):
    return apply_discount(sum(prices), 3)
"#;

const TESTS: &str = r#""""Contract tests written before the rename. They are the oracle."""

import unittest

from checkout import checkout_total
from invoices import invoice_total
from pricing import apply_discount
from reports import report_total


class Contract(unittest.TestCase):
    def test_pricing_positional(self):
        self.assertEqual(apply_discount(200, 25), 150.0)

    def test_invoice_keyword(self):
        self.assertEqual(invoice_total(200), 180.0)

    def test_checkout_keyword(self):
        self.assertEqual(checkout_total([100, 100], pct=25), 150.0)

    def test_report_positional(self):
        self.assertEqual(report_total([100, 100]), 194.0)

    def test_out_of_range_is_refused(self):
        with self.assertRaises(ValueError):
            apply_discount(100, 101)


if __name__ == "__main__":
    unittest.main()
"#;

fn write_fixture(root: &Path) {
    fs::write(root.join("pricing.py"), PRICING).unwrap();
    fs::write(root.join("checkout.py"), CHECKOUT).unwrap();
    fs::write(root.join("invoices.py"), INVOICES).unwrap();
    fs::write(root.join("reports.py"), REPORTS).unwrap();
    fs::write(root.join("test_contract.py"), TESTS).unwrap();
}

fn setup_observed_repo() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    write_fixture(root.path());
    git(root.path(), &["init", "-q", "-b", "main"]);
    git(root.path(), &["config", "user.email", "txn@test"]);
    git(root.path(), &["config", "user.name", "txn"]);
    git(root.path(), &["add", "-A"]);
    git(root.path(), &["commit", "-qm", "base"]);
    let observed = physis(root.path(), &["observe"]);
    assert!(observed.status.success(), "observe: {}", text(&observed));
    root
}

const ORACLE: &str = "python3 -m unittest -q test_contract";

fn advance(root: &Path, id: &str, file: &str, from: &str, to: &str) -> Output {
    physis(
        root,
        &[
            "transaction",
            "advance",
            id,
            "--edit",
            file,
            "--from",
            from,
            "--to",
            to,
        ],
    )
}

#[test]
fn transaction_lifecycle_refusals_resume_and_stale() {
    let root = setup_observed_repo();
    let path = root.path();

    // start: lease declared before anything moves
    let started = physis(
        path,
        &[
            "transaction",
            "start",
            "v8test",
            "--intent",
            "rename pct to percent",
            "--lease",
            "pricing.py,invoices.py,checkout.py",
            "--actor",
            "tester",
        ],
    );
    assert!(started.status.success(), "start: {}", text(&started));
    assert!(text(&started).contains("v8test"), "{}", text(&started));

    // advance without approval: refused, recorded, file untouched
    let refused = advance(path, "v8test", "pricing.py", "pct", "percent");
    assert!(
        !refused.status.success(),
        "advance without approval must refuse"
    );
    assert!(
        fs::read_to_string(path.join("pricing.py"))
            .unwrap()
            .contains("(total, pct)"),
        "pricing.py changed despite refusal"
    );
    let refusal = physis(path, &["subject", "txn:v8test:refusal", "--limit", "10"]);
    assert!(
        refusal.status.success(),
        "subject refusal: {}",
        text(&refusal)
    );
    assert!(text(&refusal).contains("REFUSED"), "{}", text(&refusal));

    // approve, then two of three edits land
    let approved = physis(
        path,
        &["transaction", "approve", "v8test", "--actor", "human"],
    );
    assert!(approved.status.success(), "approve: {}", text(&approved));
    for (file, from, to) in [
        ("pricing.py", "pct", "percent"),
        ("invoices.py", "pct=10", "percent=10"),
    ] {
        let out = advance(path, "v8test", file, from, to);
        assert!(out.status.success(), "advance {file}: {}", text(&out));
    }

    // verify: oracle red (checkout missed) -> MISMATCH, non-zero exit
    let mismatched = physis(
        path,
        &["transaction", "verify", "v8test", "--oracle", ORACLE],
    );
    assert!(
        !mismatched.status.success(),
        "verify must fail on red oracle"
    );
    assert!(
        text(&mismatched).contains("MISMATCH"),
        "{}",
        text(&mismatched)
    );

    // repair the missed call site; verify green -> VERIFIED
    let repaired = advance(path, "v8test", "checkout.py", "pct=pct", "percent=pct");
    assert!(repaired.status.success(), "repair: {}", text(&repaired));
    let verified = physis(
        path,
        &["transaction", "verify", "v8test", "--oracle", ORACLE],
    );
    assert!(
        verified.status.success(),
        "verify after repair: {}",
        text(&verified)
    );
    assert!(text(&verified).contains("VERIFIED"), "{}", text(&verified));

    // unauthorized write: outside the lease, refused pre-apply
    let started2 = physis(
        path,
        &[
            "transaction",
            "start",
            "v8test2",
            "--intent",
            "narrow rename",
            "--lease",
            "pricing.py",
            "--actor",
            "tester",
        ],
    );
    assert!(started2.status.success(), "start2: {}", text(&started2));
    let approved2 = physis(
        path,
        &["transaction", "approve", "v8test2", "--actor", "human"],
    );
    assert!(approved2.status.success(), "approve2: {}", text(&approved2));
    let unauth = advance(
        path,
        "v8test2",
        "reports.py",
        "report_total",
        "report_total_v2",
    );
    assert!(!unauth.status.success(), "unauthorized advance must refuse");
    let reports = fs::read_to_string(path.join("reports.py")).unwrap();
    assert!(
        reports.contains("def report_total(") && !reports.contains("_v2"),
        "reports.py changed despite refusal"
    );

    // reset the tree: each remaining scenario starts from the base commit
    git(path, &["checkout", "--", "."]);

    // crash = process boundary: one advance landed, resume reconstructs
    let started3 = physis(
        path,
        &[
            "transaction",
            "start",
            "v8test3",
            "--intent",
            "rename pct to percent",
            "--lease",
            "pricing.py,invoices.py,checkout.py",
            "--actor",
            "tester",
        ],
    );
    assert!(started3.status.success(), "start3: {}", text(&started3));
    let approved3 = physis(
        path,
        &["transaction", "approve", "v8test3", "--actor", "human"],
    );
    assert!(approved3.status.success(), "approve3: {}", text(&approved3));
    let step1 = advance(path, "v8test3", "pricing.py", "pct", "percent");
    assert!(step1.status.success(), "step1: {}", text(&step1));
    let resumed = physis(path, &["transaction", "resume", "v8test3"]);
    assert!(resumed.status.success(), "resume: {}", text(&resumed));
    assert!(
        text(&resumed).contains("invoices.py"),
        "resume must name pending work: {}",
        text(&resumed)
    );
    for (file, from, to) in [
        ("invoices.py", "pct=10", "percent=10"),
        ("checkout.py", "pct=pct", "percent=pct"),
    ] {
        let out = advance(path, "v8test3", file, from, to);
        assert!(
            out.status.success(),
            "resumed advance {file}: {}",
            text(&out)
        );
    }
    let verified3 = physis(
        path,
        &["transaction", "verify", "v8test3", "--oracle", ORACLE],
    );
    assert!(verified3.status.success(), "verify3: {}", text(&verified3));
    assert!(
        text(&verified3).contains("VERIFIED"),
        "{}",
        text(&verified3)
    );

    git(path, &["checkout", "--", "."]);

    // stale checkpoint: world moves past the checkpoint, resume refuses
    // until a re-observe lands a fresh checkpoint.
    let started4 = physis(
        path,
        &[
            "transaction",
            "start",
            "v8test4",
            "--intent",
            "rename pct to percent",
            "--lease",
            "pricing.py,invoices.py,checkout.py",
            "--actor",
            "tester",
        ],
    );
    assert!(started4.status.success(), "start4: {}", text(&started4));
    let approved4 = physis(
        path,
        &["transaction", "approve", "v8test4", "--actor", "human"],
    );
    assert!(approved4.status.success(), "approve4: {}", text(&approved4));
    let step4 = advance(path, "v8test4", "pricing.py", "pct", "percent");
    assert!(step4.status.success(), "step4: {}", text(&step4));
    // checkout.py was already repaired by v8test3, so pct=pct is gone from
    // the tree; the stale flow only needs the checkpoint mechanics.
    let bump = physis(
        path,
        &[
            "transaction",
            "start",
            "v8bump",
            "--intent",
            "advance the world seq",
            "--lease",
            "pricing.py",
            "--actor",
            "tester",
        ],
    );
    assert!(bump.status.success(), "bump: {}", text(&bump));
    let stale = physis(path, &["transaction", "resume", "v8test4"]);
    assert!(!stale.status.success(), "stale resume must refuse");
    assert!(
        text(&stale).to_lowercase().contains("stale"),
        "{}",
        text(&stale)
    );
    let reresumed = physis(path, &["transaction", "resume", "v8test4", "--reobserve"]);
    assert!(
        reresumed.status.success(),
        "re-observe resume: {}",
        text(&reresumed)
    );
}

#[test]
fn transaction_start_requires_observed_world() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("pricing.py"), PRICING).unwrap();
    let started = physis(
        root.path(),
        &[
            "transaction",
            "start",
            "v8test",
            "--intent",
            "rename pct to percent",
            "--lease",
            "pricing.py",
            "--actor",
            "tester",
        ],
    );
    assert!(
        !started.status.success(),
        "start without observe must refuse (no world revision)"
    );
}
