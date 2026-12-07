//! Equality reasoning on a bounded symbolic domain (M4 — PROMETHEUS).
//!
//! Small e-graph with union-find + congruence closure + rewrite saturation.
//! Applies only where valid equivalence rules exist; never merges entities.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Expr {
    Var(String),
    Const(String),
    App(String, Vec<Expr>),
}

#[derive(Debug, Clone)]
pub struct Rewrite {
    pub name: String,
    pub lhs: Expr,
    pub rhs: Expr,
}

#[derive(Debug, Default)]
pub struct EGraph {
    nodes: Vec<ENode>,
    parent: Vec<usize>,
    classes: BTreeMap<usize, BTreeSet<usize>>,
    memo: BTreeMap<ENode, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ENode {
    Var(String),
    Const(String),
    App(String, Vec<usize>),
}

type Bindings = BTreeMap<String, usize>;

impl EGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, e: Expr) -> usize {
        let node = match e {
            Expr::Var(name) => ENode::Var(name),
            Expr::Const(name) => ENode::Const(name),
            Expr::App(op, args) => {
                ENode::App(op, args.into_iter().map(|arg| self.add(arg)).collect())
            }
        };
        self.intern(node, usize::MAX).expect("unbounded add")
    }

    fn canonical(&mut self, node: ENode) -> ENode {
        match node {
            ENode::App(op, args) => {
                ENode::App(op, args.into_iter().map(|id| self.find(id)).collect())
            }
            other => other,
        }
    }

    fn intern(&mut self, node: ENode, max_nodes: usize) -> Option<usize> {
        // A union invalidates signatures containing the old child representative.
        if self.memo.is_empty() && !self.nodes.is_empty() {
            for id in 0..self.nodes.len() {
                let key = self.canonical(self.nodes[id].clone());
                self.memo.insert(key, id);
            }
        }
        let node = self.canonical(node);
        if let Some(&id) = self.memo.get(&node) {
            return Some(self.find(id));
        }
        if self.nodes.len() >= max_nodes {
            return None;
        }
        let id = self.nodes.len();
        self.nodes.push(node.clone());
        self.parent.push(id);
        self.classes.entry(id).or_default().insert(id);
        self.memo.insert(node, id);
        Some(id)
    }

    pub fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    pub fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        let (small, large) = if self.classes[&ra].len() <= self.classes[&rb].len() {
            (ra, rb)
        } else {
            (rb, ra)
        };
        self.parent[small] = large;
        let members = self.classes.remove(&small).expect("root class exists");
        self.classes.entry(large).or_default().extend(members);
        self.memo.clear();
    }

    /// Congruence closure: if two nodes have same operator and congruent args, union them.
    pub fn congruence(&mut self) {
        loop {
            let mut changed = false;
            let mut signatures = BTreeMap::new();
            for i in 0..self.nodes.len() {
                let key = self.canonical(self.nodes[i].clone());
                if let Some(&j) = signatures.get(&key) {
                    if self.find(i) != self.find(j) {
                        self.union(i, j);
                        changed = true;
                    }
                } else {
                    signatures.insert(key, i);
                }
            }
            if !changed {
                self.memo = signatures;
                break;
            }
        }
    }

    /// Apply trusted equivalences for at most `limit` rounds. Pattern variables
    /// bind e-classes; matches with unbound RHS variables are ignored.
    /// Stops adding nodes at 1,024 total nodes or stops matching after 16,384
    /// steps per call; this is sound but incomplete when a budget is exhausted.
    /// An unfinished RHS may intern subterms, but never asserts its equality.
    /// Explicit `add` is not capped, and existing nodes are never discarded.
    pub fn saturate(&mut self, rules: &[Rewrite], limit: usize) {
        const MAX_NODES: usize = 1_024;
        let mut work = 16_384;
        for _ in 0..limit {
            let before = (self.nodes.len(), self.classes.len());
            self.congruence();
            for r in rules {
                let roots: Vec<_> = self.classes.keys().copied().collect();
                for root in roots {
                    for bindings in self.matches(&r.lhs, root, &Bindings::new(), &mut work) {
                        if Self::bound(&r.rhs, &bindings) {
                            let Some(rhs) = self.instantiate(&r.rhs, &bindings, MAX_NODES) else {
                                self.congruence();
                                return;
                            };
                            self.union(root, rhs);
                        }
                    }
                    if work == 0 {
                        self.congruence();
                        return;
                    }
                }
            }
            self.congruence();
            if before == (self.nodes.len(), self.classes.len()) {
                break;
            }
        }
    }

    fn matches(
        &mut self,
        pat: &Expr,
        class: usize,
        bindings: &Bindings,
        work: &mut usize,
    ) -> Vec<Bindings> {
        if *work == 0 {
            return Vec::new();
        }
        *work -= 1;
        let class = self.find(class);
        if let Expr::Var(name) = pat {
            if let Some(&id) = bindings.get(name) {
                return if self.find(id) == class {
                    vec![bindings.clone()]
                } else {
                    Vec::new()
                };
            }
            let mut next = bindings.clone();
            next.insert(name.clone(), class);
            return vec![next];
        }
        let members: Vec<_> = self.classes[&class].iter().copied().collect();
        let mut result = BTreeSet::new();
        for id in members {
            if *work == 0 {
                break;
            }
            *work -= 1;
            match (pat, self.nodes[id].clone()) {
                (Expr::Const(a), ENode::Const(b)) if *a == b => {
                    result.insert(bindings.clone());
                }
                (Expr::App(op, args), ENode::App(other, children))
                    if *op == other && args.len() == children.len() =>
                {
                    let mut candidates = vec![bindings.clone()];
                    for (arg, child) in args.iter().zip(children) {
                        let mut next = BTreeSet::new();
                        for candidate in candidates {
                            next.extend(self.matches(arg, child, &candidate, work));
                        }
                        candidates = next.into_iter().collect();
                        if candidates.is_empty() {
                            break;
                        }
                    }
                    result.extend(candidates);
                }
                _ => {}
            }
        }
        result.into_iter().collect()
    }

    fn bound(expr: &Expr, bindings: &Bindings) -> bool {
        match expr {
            Expr::Var(name) => bindings.contains_key(name),
            Expr::Const(_) => true,
            Expr::App(_, args) => args.iter().all(|arg| Self::bound(arg, bindings)),
        }
    }

    fn instantiate(&mut self, expr: &Expr, bindings: &Bindings, cap: usize) -> Option<usize> {
        let node = match expr {
            Expr::Var(name) => return bindings.get(name).copied(),
            Expr::Const(name) => ENode::Const(name.clone()),
            Expr::App(op, args) => ENode::App(
                op.clone(),
                args.iter()
                    .map(|arg| self.instantiate(arg, bindings, cap))
                    .collect::<Option<Vec<_>>>()?,
            ),
        };
        self.intern(node, cap)
    }

    pub fn equiv(&mut self, a: usize, b: usize) -> bool {
        self.find(a) == self.find(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str) -> Expr {
        Expr::Const(name.into())
    }

    fn v(name: &str) -> Expr {
        Expr::Var(name.into())
    }

    fn app(name: &str, args: Vec<Expr>) -> Expr {
        Expr::App(name.into(), args)
    }

    fn rule(lhs: Expr, rhs: Expr) -> Rewrite {
        Rewrite {
            name: "test".into(),
            lhs,
            rhs,
        }
    }

    #[test]
    fn different_arguments_are_not_congruent() {
        let mut g = EGraph::new();
        let fa = g.add(app("f", vec![c("a")]));
        let fb = g.add(app("f", vec![c("b")]));
        g.congruence();
        assert!(!g.equiv(fa, fb));
    }

    #[test]
    fn constant_argument_pattern_is_respected() {
        let mut g = EGraph::new();
        let fc = g.add(app("f", vec![c("c")]));
        let b = g.add(c("b"));
        g.saturate(&[rule(app("f", vec![c("a")]), c("b"))], 5);
        assert!(!g.equiv(fc, b));
    }

    #[test]
    fn repeated_variables_require_equivalent_arguments() {
        let mut g = EGraph::new();
        let fab = g.add(app("f", vec![c("a"), c("b")]));
        let faa = g.add(app("f", vec![c("a"), c("a")]));
        let yes = g.add(c("yes"));
        let rules = [rule(app("f", vec![v("x"), v("x")]), c("yes"))];
        g.saturate(&rules, 5);
        assert!(!g.equiv(fab, yes));
        assert!(g.equiv(faa, yes));
        let a = g.add(c("a"));
        let b = g.add(c("b"));
        g.union(a, b);
        g.saturate(&rules, 5);
        assert!(g.equiv(fab, yes));
    }

    #[test]
    fn child_equalities_propagate_through_nested_apps() {
        let mut g = EGraph::new();
        let fa = g.add(app("g", vec![app("f", vec![c("a")])]));
        let fb = g.add(app("g", vec![app("f", vec![c("b")])]));
        let a = g.add(c("a"));
        let b = g.add(c("b"));
        g.union(a, b);
        g.congruence();
        assert!(g.equiv(fa, fb));
    }

    #[test]
    fn rhs_variables_are_substituted() {
        let mut g = EGraph::new();
        let fa = g.add(app("f", vec![c("a")]));
        let ga = g.add(app("g", vec![c("a")]));
        let gb = g.add(app("g", vec![c("b")]));
        g.saturate(&[rule(app("f", vec![v("x")]), app("g", vec![v("x")]))], 5);
        assert!(g.equiv(fa, ga));
        assert!(!g.equiv(fa, gb));
    }

    #[test]
    fn matching_backtracks_over_class_alternatives() {
        let mut g = EGraph::new();
        let ga = g.add(app("g", vec![c("a")]));
        let gb = g.add(app("g", vec![c("b")]));
        let root = g.add(app("f", vec![app("g", vec![c("a")]), c("b")]));
        let yes = g.add(c("yes"));
        let lhs = app("f", vec![app("g", vec![v("x")]), v("x")]);
        let rules = [rule(lhs, c("yes"))];
        g.saturate(&rules, 5);
        assert!(!g.equiv(root, yes));
        g.union(ga, gb);
        g.saturate(&rules, 5);
        assert!(g.equiv(root, yes));
    }

    #[test]
    fn canonical_interning_survives_child_unions() {
        let mut g = EGraph::new();
        let fa = g.add(app("f", vec![c("a")]));
        let a = g.add(c("a"));
        let b = g.add(c("b"));
        g.union(a, b);
        let before = g.nodes.len();
        let fb = g.add(app("f", vec![c("b")]));
        assert_eq!(g.nodes.len(), before);
        assert!(g.equiv(fa, fb));
    }

    #[test]
    fn matching_budget_never_accepts_partial_arguments() {
        let mut g = EGraph::new();
        let root = g.add(app("f", vec![c("a"), c("b")]));
        let pattern = app("f", vec![v("x"), v("y")]);
        let mut work = 3;
        assert!(g
            .matches(&pattern, root, &Bindings::new(), &mut work)
            .is_empty());
        assert_eq!(work, 0);
        let mut work = 4;
        assert_eq!(
            g.matches(&pattern, root, &Bindings::new(), &mut work).len(),
            1
        );
    }

    #[test]
    fn node_budget_stops_without_asserting_partial_rhs_equality() {
        let mut g = EGraph::new();
        let start = g.add(c("start"));
        let rhs = app("wide", (0..1_100).map(|i| c(&i.to_string())).collect());
        let rules = [rule(c("start"), rhs)];
        g.saturate(&rules, 5);
        assert_eq!(g.nodes.len(), 1_024);
        assert_eq!(g.classes.len(), 1_024);
        let child = g.add(c("0"));
        assert!(!g.equiv(start, child));
        g.saturate(&rules, 5);
        assert_eq!(g.nodes.len(), 1_024);
        let extra = g.add(c("explicit-add-is-uncapped"));
        assert_eq!(g.nodes.len(), 1_025);
        assert!(!g.equiv(start, extra));
    }

    #[test]
    fn saturation_round_limit_is_respected() {
        let mut g = EGraph::new();
        let a = g.add(c("a"));
        let rules = [rule(c("b"), c("c")), rule(c("a"), c("b"))];
        g.saturate(&rules, 0);
        assert_eq!(g.nodes.len(), 1);
        g.saturate(&rules, 1);
        let b = g.add(c("b"));
        let c_id = g.add(c("c"));
        assert!(g.equiv(a, b));
        assert!(!g.equiv(a, c_id));
        g.saturate(&rules, 1);
        assert!(g.equiv(a, c_id));
    }

    #[test]
    fn unbound_rhs_variable_does_not_create_nodes() {
        let mut g = EGraph::new();
        g.add(c("a"));
        let before = g.nodes.len();
        g.saturate(&[rule(c("a"), app("f", vec![c("b"), v("missing")]))], 5);
        assert_eq!(g.nodes.len(), before);
    }

    #[test]
    fn identical_add_and_noop_saturation_do_not_grow() {
        let mut g = EGraph::new();
        let expr = app("f", vec![c("a")]);
        let a = g.add(expr.clone());
        let b = g.add(expr.clone());
        assert_eq!(a, b);
        let before = g.nodes.len();
        let rules = [rule(expr.clone(), expr)];
        for _ in 0..10 {
            g.saturate(&rules, 100);
        }
        assert_eq!(g.nodes.len(), before);
    }

    #[test]
    fn repeated_saturation_reuses_instantiated_rhs() {
        let mut g = EGraph::new();
        g.add(app("f", vec![c("a")]));
        let rules = [rule(app("f", vec![v("x")]), app("g", vec![v("x")]))];
        g.saturate(&rules, 5);
        let before = g.nodes.len();
        g.saturate(&rules, 100);
        assert_eq!(g.nodes.len(), before);
    }

    #[test]
    fn cyclic_class_saturation_is_idempotent() {
        let mut g = EGraph::new();
        let a = g.add(c("a"));
        let rules = [rule(v("x"), app("f", vec![v("x")]))];
        for _ in 0..10 {
            g.saturate(&rules, 100);
        }
        assert_eq!(g.nodes.len(), 2);
        let nested = g.add(app("f", vec![app("f", vec![c("a")])]));
        assert!(g.equiv(a, nested));
        assert_eq!(g.nodes.len(), 2);
    }

    #[test]
    fn basic_union() {
        let mut g = EGraph::new();
        let a = g.add(Expr::Const("x".into()));
        let b = g.add(Expr::Const("x".into()));
        g.union(a, b);
        assert!(g.equiv(a, b));
    }

    #[test]
    fn rewrite_saturates() {
        let mut g = EGraph::new();
        let a = g.add(Expr::Const("a".into()));
        let rules = vec![Rewrite {
            name: "a->b".into(),
            lhs: Expr::Const("a".into()),
            rhs: Expr::Const("b".into()),
        }];
        g.saturate(&rules, 5);
        // a should be equivalent to a b node
        let b = g.add(c("b"));
        assert!(g.equiv(a, b));
    }
}
