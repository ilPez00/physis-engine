//! plutos — the economic machine.
//!
//! Grounding: Aristotle's *chrematistics*, use-value against exchange-value. The
//! primitive is not a single transaction but a **value flow**: a *recurring*
//! directed exchange between two parties. A one-off spend is noise. Composing
//! flows gives each party a balance; the finding is the drain nobody noticed and
//! the party that is bleeding.

use std::collections::HashMap;

use physis_kernel::Observation;

use crate::{primitive, Coherence};

/// One directed transfer of value (payer → payee). `from`/`to` may be people,
/// accounts, or categories.
#[derive(Debug, Clone)]
pub struct Transaction {
    pub from: String,
    pub to: String,
    pub amount: f32,
}

/// A recurring directed exchange.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    pub from: String,
    pub to: String,
    pub total: f32,
    pub count: usize,
    pub mean: f32,
}

/// A party's net position across all flows.
#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    pub party: String,
    pub inflow: f32,
    pub outflow: f32,
    pub net: f32,
}

/// Nothing recurring below this total is worth a finding.
pub const TRIVIAL: f32 = 1.0;

/// Reduce transactions to recurring flows; a one-off is noise.
pub fn detect_flows(txns: &[Transaction], min_count: usize) -> Vec<Flow> {
    let min = min_count.max(1);
    let mut agg: HashMap<(String, String), (f32, usize)> = HashMap::new();
    for t in txns {
        if t.amount <= 0.0 {
            continue;
        }
        let e = agg
            .entry((t.from.clone(), t.to.clone()))
            .or_insert((0.0, 0));
        e.0 += t.amount;
        e.1 += 1;
    }
    let mut out: Vec<Flow> = agg
        .into_iter()
        .filter(|(_, (_, count))| *count >= min)
        .map(|((from, to), (total, count))| Flow {
            from,
            to,
            total,
            count,
            mean: total / count as f32,
        })
        .collect();
    out.sort_by(|a, b| {
        b.total
            .partial_cmp(&a.total)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// The largest recurring outflows — the costs worth seeing.
pub fn drains(flows: &[Flow], min_total: f32) -> Vec<&Flow> {
    flows.iter().filter(|f| f.total >= min_total).collect()
}

/// Per-party net position, most-bleeding first.
pub fn balances(flows: &[Flow]) -> Vec<Balance> {
    let mut io: HashMap<String, (f32, f32)> = HashMap::new();
    for f in flows {
        io.entry(f.from.clone()).or_insert((0.0, 0.0)).1 += f.total; // outflow
        io.entry(f.to.clone()).or_insert((0.0, 0.0)).0 += f.total; // inflow
    }
    let mut out: Vec<Balance> = io
        .into_iter()
        .map(|(party, (inflow, outflow))| Balance {
            party,
            inflow,
            outflow,
            net: inflow - outflow,
        })
        .collect();
    out.sort_by(|a, b| {
        a.net
            .partial_cmp(&b.net)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Parties whose net is negative — bleeding value.
pub fn breaches(balances: &[Balance]) -> Vec<&Balance> {
    balances.iter().filter(|b| b.net < 0.0).collect()
}

/// One observation per recurring flow. A flow that repeats is a fact; a party
/// bleeding is the coherence loss, reported on the flow that drains it.
pub fn observations(flows: &[Flow], min_total: f32) -> Vec<Observation> {
    let balances = balances(flows);
    let drained: std::collections::HashSet<&str> = breaches(&balances)
        .iter()
        .map(|b| b.party.as_str())
        .collect();
    flows
        .iter()
        .map(|f| {
            let coherence: Coherence = if drained.contains(f.from.as_str()) {
                -1
            } else {
                1
            };
            let trivial = if f.total < min_total {
                " (trivial)"
            } else {
                ""
            };
            primitive(
                "plutos",
                "flow",
                &format!("{}>{}", f.from, f.to),
                coherence,
                format!(
                    "flow: {} → {} ({:.0} over {} ×{} mean{trivial})",
                    f.from, f.to, f.total, f.count, f.mean
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(from: &str, to: &str, amount: f32) -> Transaction {
        Transaction {
            from: from.into(),
            to: to.into(),
            amount,
        }
    }

    #[test]
    fn a_recurring_flow_is_a_primitive_and_a_one_off_is_noise() {
        let txns = vec![
            t("me", "rent", 1000.0),
            t("me", "rent", 1000.0),
            t("me", "rent", 1000.0),
            t("me", "gift", 50.0),
            t("salary", "me", 2500.0),
            t("salary", "me", 2500.0),
        ];
        let flows = detect_flows(&txns, 2);
        assert!(flows
            .iter()
            .any(|f| f.from == "me" && f.to == "rent" && f.count == 3 && f.total == 3000.0));
        assert!(!flows.iter().any(|f| f.to == "gift"), "one-off rejected");
    }

    #[test]
    fn the_party_with_a_negative_net_is_the_breach() {
        let flows = detect_flows(&[t("me", "rent", 1000.0), t("me", "rent", 1000.0)], 2);
        let b = balances(&flows);
        assert_eq!(breaches(&b).len(), 1);
        assert_eq!(breaches(&b)[0].party, "me");
        assert_eq!(breaches(&b)[0].net, -2000.0);
        assert_eq!(
            observations(&flows, TRIVIAL)[0].get("coherence"),
            Some("-1")
        );
    }
}
