//! Sound, deliberately small Rust information-flow analysis.
//!
//! This module handles only straight-line, pure `u32` functions in one Rust
//! file. Anything outside that fragment returns `UNKNOWN`; a name match is
//! never treated as a call or data-flow fact.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use proc_macro2::Span;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use syn::spanned::Spanned;
use syn::{Expr, FnArg, Item, ItemFn, Lit, Pat, PathArguments, ReturnType, Stmt, Type};

pub const ANALYZER_VERSION: &str = "physis-rust-noninterference-v1";

const ASSUMPTIONS: &[&str] = &[
    "The analyzed Rust file type-checks; analyzed inputs and returns are u32.",
    "The property covers return-value behavior, not timing or other side channels.",
    "Only same-file direct calls in the supported pure fragment are modeled.",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Verdict {
    Proved,
    Violated,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceSpan {
    pub source_id: String,
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CallEdge {
    pub caller: String,
    pub callee: String,
    pub evidence: SourceSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionDependency {
    pub symbol: String,
    pub content_hash: String,
    pub evidence: SourceSpan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counterexample {
    pub public: u32,
    pub secret_a: u32,
    pub secret_b: u32,
    pub output_a: u32,
    pub output_b: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    pub analyzer_version: String,
    pub property: String,
    pub target: String,
    pub secret_param: String,
    pub public_param: String,
    pub source_id: String,
    /// Full-file identity. The analysis key below uses only the transitive
    /// function slice, so unrelated edits need not invalidate this result.
    pub source_hash: String,
    pub analysis_id: String,
    pub verdict: Verdict,
    /// Inputs with a statically observed path to the target return.
    pub data_dependencies: Vec<String>,
    /// Exact same-file calls reached by the analysis.
    pub call_edges: Vec<CallEdge>,
    /// Function bodies whose content and locations determine this result.
    pub dependencies: Vec<FunctionDependency>,
    pub assumptions: Vec<String>,
    pub reason: Option<String>,
    pub counterexample: Option<Counterexample>,
    pub evidence: Option<SourceSpan>,
}

impl Analysis {
    /// Small result for a person or agent; full provenance remains in the
    /// serialized fields above.
    pub fn render(&self) -> String {
        let verdict = match self.verdict {
            Verdict::Proved => "PROVED",
            Verdict::Violated => "VIOLATED",
            Verdict::Unknown => "UNKNOWN",
        };
        let mut out = format!(
            "TARGET: {}\nPROPERTY: {}\nVERDICT: {verdict}\nREVISION: {}\n",
            self.target, self.property, self.source_hash
        );
        if let Some(witness) = &self.counterexample {
            out.push_str(&format!(
                "WITNESS: public={} secret_a={} -> {} secret_b={} -> {}\n",
                witness.public,
                witness.secret_a,
                witness.output_a,
                witness.secret_b,
                witness.output_b
            ));
        }
        if let Some(evidence) = &self.evidence {
            out.push_str(&format!(
                "EVIDENCE: {}:{}:{}\n",
                evidence.source_id, evidence.start_line, evidence.start_column
            ));
        }
        if !self.data_dependencies.is_empty() {
            out.push_str(&format!(
                "DATA DEPENDENCIES: {}\n",
                self.data_dependencies.join(", ")
            ));
        }
        if !self.call_edges.is_empty() {
            let calls = self
                .call_edges
                .iter()
                .map(|edge| format!("{} -> {}", edge.caller, edge.callee))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!("CALLS: {calls}\n"));
        }
        if let Some(reason) = &self.reason {
            out.push_str(&format!("UNKNOWN REASON: {reason}\n"));
        }
        out.push_str(&format!("ASSUMPTIONS: {}", self.assumptions.join("; ")));
        out
    }
}

pub struct NoninterferenceRequest<'a> {
    pub source_id: &'a str,
    pub source: &'a str,
    /// A function name or canonical `symbol:<name>` id.
    pub target: &'a str,
    pub secret_param: &'a str,
    pub public_param: &'a str,
}

/// Analyze whether changing `secret_param` alone can change the `u32` return
/// value of `target`, holding `public_param` fixed.
pub fn analyze_noninterference(request: NoninterferenceRequest<'_>) -> Analysis {
    let target_name = request
        .target
        .strip_prefix("symbol:")
        .unwrap_or(request.target);
    let mut result = Analysis {
        analyzer_version: ANALYZER_VERSION.into(),
        property: "noninterference".into(),
        target: request.target.into(),
        secret_param: request.secret_param.into(),
        public_param: request.public_param.into(),
        source_id: request.source_id.into(),
        source_hash: digest(&[request.source]),
        analysis_id: String::new(),
        verdict: Verdict::Unknown,
        data_dependencies: Vec::new(),
        call_edges: Vec::new(),
        dependencies: Vec::new(),
        assumptions: ASSUMPTIONS.iter().map(|s| (*s).into()).collect(),
        reason: None,
        counterexample: None,
        evidence: None,
    };

    let syntax = match syn::parse_file(request.source) {
        Ok(syntax) => syntax,
        Err(error) => {
            result.reason = Some(format!("Rust parse failed: {error}"));
            finalize(&mut result);
            return result;
        }
    };
    let mut functions: HashMap<String, Vec<&ItemFn>> = HashMap::new();
    for item in &syntax.items {
        if let Item::Fn(function) = item {
            functions
                .entry(function.sig.ident.to_string())
                .or_default()
                .push(function);
        }
    }

    let Some(target_function) = unique_function(&functions, target_name) else {
        result.reason = Some(format!(
            "target {target_name:?} is absent or ambiguous in this file"
        ));
        finalize(&mut result);
        return result;
    };
    let parameters = match function_parameters(target_function) {
        Ok(parameters) => parameters,
        Err(reason) => {
            result.reason = Some(reason);
            finalize(&mut result);
            return result;
        }
    };
    if parameters.len() != 2
        || !parameters.iter().any(|p| p == request.secret_param)
        || !parameters.iter().any(|p| p == request.public_param)
        || request.secret_param == request.public_param
    {
        result.reason =
            Some("target must have exactly the named secret and public u32 parameters".into());
        finalize(&mut result);
        return result;
    }

    let mut analyzer = Analyzer {
        source_id: request.source_id,
        source: request.source,
        functions,
        dependencies: BTreeMap::new(),
        call_edges: BTreeSet::new(),
        stack: Vec::new(),
    };
    let args = parameters
        .iter()
        .map(|name| AbstractValue {
            dependencies: if name == request.secret_param || name == request.public_param {
                BTreeSet::from([name.clone()])
            } else {
                BTreeSet::new()
            },
            evidence: None,
        })
        .collect();
    match analyzer.abstract_function(target_name, args, None) {
        Ok(value) => {
            result.data_dependencies = value.dependencies.iter().cloned().collect();
            result.evidence = value.evidence;
            if value.dependencies.contains(request.secret_param) {
                if let Some(counterexample) = analyzer.find_counterexample(
                    target_name,
                    request.secret_param,
                    request.public_param,
                ) {
                    result.verdict = Verdict::Violated;
                    result.counterexample = Some(counterexample);
                } else {
                    result.reason = Some(
                        "secret reaches the return, but bounded concrete search found no witness"
                            .into(),
                    );
                }
            } else {
                result.verdict = Verdict::Proved;
            }
        }
        Err(reason) => result.reason = Some(reason),
    }
    result.call_edges = analyzer.call_edges.into_iter().collect();
    result.dependencies = analyzer.dependencies.into_values().collect();
    finalize(&mut result);
    result
}

fn finalize(result: &mut Analysis) {
    let dependency_slice = result
        .dependencies
        .iter()
        .map(|dependency| {
            format!(
                "{}:{}:{}:{}:{}:{}",
                dependency.symbol,
                dependency.content_hash,
                dependency.evidence.start_line,
                dependency.evidence.start_column,
                dependency.evidence.end_line,
                dependency.evidence.end_column
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    // Missing/ambiguous targets have no function slice, so bind those unknown
    // results to the whole source rather than reusing them after an edit.
    let content_identity = if result.dependencies.is_empty() {
        &result.source_hash
    } else {
        &dependency_slice
    };
    result.analysis_id = digest(&[
        ANALYZER_VERSION,
        &result.property,
        &result.target,
        &result.secret_param,
        &result.public_param,
        &result.source_id,
        content_identity,
        result.reason.as_deref().unwrap_or(""),
    ]);
}

fn digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

fn unique_function<'a>(
    functions: &HashMap<String, Vec<&'a ItemFn>>,
    name: &str,
) -> Option<&'a ItemFn> {
    let matches = functions.get(name)?;
    (matches.len() == 1).then(|| matches[0])
}

fn is_u32(ty: &Type) -> bool {
    matches!(ty, Type::Path(path)
        if path.qself.is_none()
            && path.path.segments.len() == 1
            && path.path.segments[0].ident == "u32")
}

fn function_parameters(function: &ItemFn) -> Result<Vec<String>, String> {
    let signature = &function.sig;
    if signature.constness.is_some()
        || signature.asyncness.is_some()
        || signature.unsafety.is_some()
        || signature.abi.is_some()
        || !signature.generics.params.is_empty()
        || signature.generics.where_clause.is_some()
    {
        return Err(format!(
            "{} uses a function feature outside the supported fragment",
            signature.ident
        ));
    }
    if function
        .attrs
        .iter()
        .any(|attr| !attr.path().is_ident("doc"))
    {
        return Err(format!(
            "{} has an attribute that may alter compiled behavior",
            signature.ident
        ));
    }
    if !matches!(&signature.output, ReturnType::Type(_, ty) if is_u32(ty)) {
        return Err(format!("{} must return u32", signature.ident));
    }
    signature
        .inputs
        .iter()
        .map(|input| match input {
            FnArg::Typed(argument) if is_u32(&argument.ty) => match &*argument.pat {
                Pat::Ident(pattern)
                    if pattern.by_ref.is_none()
                        && pattern.mutability.is_none()
                        && pattern.subpat.is_none() =>
                {
                    Ok(pattern.ident.to_string())
                }
                _ => Err(format!(
                    "{} has a parameter pattern outside the supported fragment",
                    signature.ident
                )),
            },
            _ => Err(format!(
                "{} parameters must be named u32 values",
                signature.ident
            )),
        })
        .collect()
}

#[derive(Clone)]
struct AbstractValue {
    dependencies: BTreeSet<String>,
    evidence: Option<SourceSpan>,
}

struct Analyzer<'a> {
    source_id: &'a str,
    source: &'a str,
    functions: HashMap<String, Vec<&'a ItemFn>>,
    dependencies: BTreeMap<String, FunctionDependency>,
    call_edges: BTreeSet<CallEdge>,
    stack: Vec<String>,
}

impl Analyzer<'_> {
    fn abstract_function(
        &mut self,
        name: &str,
        arguments: Vec<AbstractValue>,
        call_site: Option<(&str, SourceSpan)>,
    ) -> Result<AbstractValue, String> {
        let function = unique_function(&self.functions, name)
            .ok_or_else(|| format!("unresolved call to {name}"))?;
        if self.stack.iter().any(|item| item == name) {
            return Err(format!("recursive call to {name} is unsupported"));
        }
        let params = function_parameters(function)?;
        if params.len() != arguments.len() {
            return Err(format!("call to {name} has an unsupported argument count"));
        }
        let function_span = source_span(self.source_id, function.span());
        let source_fragment = span_text(self.source, function.span());
        self.dependencies.insert(
            name.to_string(),
            FunctionDependency {
                symbol: format!("{}::{name}", self.source_id),
                content_hash: digest(&[&source_fragment]),
                evidence: function_span,
            },
        );
        if let Some((caller, evidence)) = call_site {
            self.call_edges.insert(CallEdge {
                caller: caller.into(),
                callee: name.into(),
                evidence,
            });
        }

        let mut environment: BTreeMap<String, AbstractValue> =
            params.into_iter().zip(arguments).collect();
        self.stack.push(name.into());
        let value = self.abstract_block(name, &function.block, &mut environment);
        self.stack.pop();
        value
    }

    fn abstract_block(
        &mut self,
        caller: &str,
        block: &syn::Block,
        environment: &mut BTreeMap<String, AbstractValue>,
    ) -> Result<AbstractValue, String> {
        for (index, statement) in block.stmts.iter().enumerate() {
            let is_last = index + 1 == block.stmts.len();
            match statement {
                Stmt::Local(local) if !is_last => {
                    let Pat::Ident(pattern) = &local.pat else {
                        return Err("only simple immutable local bindings are supported".into());
                    };
                    if pattern.mutability.is_some()
                        || pattern.by_ref.is_some()
                        || pattern.subpat.is_some()
                    {
                        return Err("mutable or destructured bindings are unsupported".into());
                    }
                    let Some(initializer) = &local.init else {
                        return Err("uninitialized bindings are unsupported".into());
                    };
                    if initializer.diverge.is_some() {
                        return Err("let-else control flow is unsupported".into());
                    }
                    if local
                        .attrs
                        .iter()
                        .any(|attribute| !attribute.path().is_ident("doc"))
                    {
                        return Err("attributed local bindings are unsupported".into());
                    }
                    let value = self.abstract_expr(caller, &initializer.expr, environment)?;
                    environment.insert(pattern.ident.to_string(), value);
                }
                Stmt::Expr(expression, None) if is_last => {
                    return self.abstract_expr(caller, expression, environment);
                }
                Stmt::Local(_) => return Err("tail local binding has no return expression".into()),
                Stmt::Expr(_, _) => {
                    return Err("standalone expression statements are unsupported".into())
                }
                _ => return Err("items and macros in function bodies are unsupported".into()),
            }
        }
        Err("function has no supported tail return expression".into())
    }

    fn abstract_expr(
        &mut self,
        caller: &str,
        expression: &Expr,
        environment: &BTreeMap<String, AbstractValue>,
    ) -> Result<AbstractValue, String> {
        let span = source_span(self.source_id, expression.span());
        match expression {
            Expr::Lit(literal) => {
                integer_literal(&literal.lit)?;
                Ok(AbstractValue {
                    dependencies: BTreeSet::new(),
                    evidence: Some(span),
                })
            }
            Expr::Path(path) if path.qself.is_none() && path.path.segments.len() == 1 => {
                let name = path.path.segments[0].ident.to_string();
                let mut value = environment
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| format!("unresolved value {name}"))?;
                value.evidence = Some(span);
                Ok(value)
            }
            Expr::Paren(paren) => self.abstract_expr(caller, &paren.expr, environment),
            Expr::Group(group) => self.abstract_expr(caller, &group.expr, environment),
            Expr::Binary(binary) => {
                let left = self.abstract_expr(caller, &binary.left, environment)?;
                let right = self.abstract_expr(caller, &binary.right, environment)?;
                match &binary.op {
                    syn::BinOp::BitAnd(_) | syn::BinOp::BitXor(_) => Ok(combine(left, right, span)),
                    syn::BinOp::Rem(_) if constant_nonzero_u32(&binary.right).is_some() => {
                        Ok(combine(left, right, span))
                    }
                    syn::BinOp::Rem(_) => {
                        Err("remainder divisor is not a known nonzero u32 literal".into())
                    }
                    _ => Err("arithmetic operator is outside the supported fragment".into()),
                }
            }
            Expr::MethodCall(method)
                if matches!(
                    method.method.to_string().as_str(),
                    "wrapping_add" | "wrapping_sub" | "wrapping_mul"
                ) && method.args.len() == 1
                    && method.turbofish.is_none() =>
            {
                let receiver = self.abstract_expr(caller, &method.receiver, environment)?;
                let argument = self.abstract_expr(caller, &method.args[0], environment)?;
                Ok(combine(receiver, argument, span))
            }
            Expr::Call(call) => {
                let Expr::Path(path) = &*call.func else {
                    return Err("only direct same-file function calls are supported".into());
                };
                if path.qself.is_some()
                    || path.path.segments.len() != 1
                    || !matches!(path.path.segments[0].arguments, PathArguments::None)
                {
                    return Err("only unqualified direct function calls are supported".into());
                }
                let callee = path.path.segments[0].ident.to_string();
                let arguments = call
                    .args
                    .iter()
                    .map(|argument| self.abstract_expr(caller, argument, environment))
                    .collect::<Result<Vec<_>, _>>()?;
                self.abstract_function(&callee, arguments, Some((caller, span)))
            }
            Expr::If(_) | Expr::Match(_) | Expr::Loop(_) | Expr::While(_) | Expr::ForLoop(_) => {
                Err("control flow is outside the supported fragment".into())
            }
            _ => Err("expression is outside the supported pure u32 fragment".into()),
        }
    }

    fn find_counterexample(
        &self,
        target: &str,
        secret_param: &str,
        public_param: &str,
    ) -> Option<Counterexample> {
        const SAMPLES: [u32; 8] = [0, 1, 2, 3, 7, 15, 31, u32::MAX];
        for public in SAMPLES {
            for secret_a in SAMPLES {
                for secret_b in SAMPLES {
                    if secret_a == secret_b {
                        continue;
                    }
                    let output_a =
                        self.concrete_target(target, secret_param, public_param, secret_a, public)?;
                    let output_b =
                        self.concrete_target(target, secret_param, public_param, secret_b, public)?;
                    if output_a != output_b {
                        return Some(Counterexample {
                            public,
                            secret_a,
                            secret_b,
                            output_a,
                            output_b,
                        });
                    }
                }
            }
        }
        None
    }

    fn concrete_target(
        &self,
        target: &str,
        secret_param: &str,
        public_param: &str,
        secret: u32,
        public: u32,
    ) -> Option<u32> {
        let function = unique_function(&self.functions, target)?;
        let params = function_parameters(function).ok()?;
        let mut environment = BTreeMap::new();
        for param in params {
            let value = if param == secret_param {
                secret
            } else if param == public_param {
                public
            } else {
                return None;
            };
            environment.insert(param, value);
        }
        self.concrete_function(target, environment, &mut BTreeSet::new())
    }

    fn concrete_function(
        &self,
        name: &str,
        mut environment: BTreeMap<String, u32>,
        stack: &mut BTreeSet<String>,
    ) -> Option<u32> {
        if !stack.insert(name.to_string()) {
            return None;
        }
        let function = unique_function(&self.functions, name)?;
        let value = self.concrete_block(&function.block, &mut environment, stack);
        stack.remove(name);
        value
    }

    fn concrete_block(
        &self,
        block: &syn::Block,
        environment: &mut BTreeMap<String, u32>,
        stack: &mut BTreeSet<String>,
    ) -> Option<u32> {
        for (index, statement) in block.stmts.iter().enumerate() {
            let is_last = index + 1 == block.stmts.len();
            match statement {
                Stmt::Local(local) if !is_last => {
                    let Pat::Ident(pattern) = &local.pat else {
                        return None;
                    };
                    let initializer = local.init.as_ref()?;
                    let value = self.concrete_expr(&initializer.expr, environment, stack)?;
                    environment.insert(pattern.ident.to_string(), value);
                }
                Stmt::Expr(expression, None) if is_last => {
                    return self.concrete_expr(expression, environment, stack)
                }
                _ => return None,
            }
        }
        None
    }

    fn concrete_expr(
        &self,
        expression: &Expr,
        environment: &BTreeMap<String, u32>,
        stack: &mut BTreeSet<String>,
    ) -> Option<u32> {
        match expression {
            Expr::Lit(literal) => integer_literal(&literal.lit).ok(),
            Expr::Path(path) if path.qself.is_none() && path.path.segments.len() == 1 => {
                environment
                    .get(&path.path.segments[0].ident.to_string())
                    .copied()
            }
            Expr::Paren(paren) => self.concrete_expr(&paren.expr, environment, stack),
            Expr::Group(group) => self.concrete_expr(&group.expr, environment, stack),
            Expr::Binary(binary) => {
                let left = self.concrete_expr(&binary.left, environment, stack)?;
                let right = self.concrete_expr(&binary.right, environment, stack)?;
                match &binary.op {
                    syn::BinOp::BitAnd(_) => Some(left & right),
                    syn::BinOp::BitXor(_) => Some(left ^ right),
                    syn::BinOp::Rem(_) => left.checked_rem(right),
                    _ => None,
                }
            }
            Expr::MethodCall(method) if method.args.len() == 1 => {
                let receiver = self.concrete_expr(&method.receiver, environment, stack)?;
                let argument = self.concrete_expr(&method.args[0], environment, stack)?;
                match method.method.to_string().as_str() {
                    "wrapping_add" => Some(receiver.wrapping_add(argument)),
                    "wrapping_sub" => Some(receiver.wrapping_sub(argument)),
                    "wrapping_mul" => Some(receiver.wrapping_mul(argument)),
                    _ => None,
                }
            }
            Expr::Call(call) => {
                let Expr::Path(path) = &*call.func else {
                    return None;
                };
                if path.qself.is_some() || path.path.segments.len() != 1 {
                    return None;
                }
                let name = path.path.segments[0].ident.to_string();
                let function = unique_function(&self.functions, &name)?;
                let params = function_parameters(function).ok()?;
                let values = call
                    .args
                    .iter()
                    .map(|argument| self.concrete_expr(argument, environment, stack))
                    .collect::<Option<Vec<_>>>()?;
                if params.len() != values.len() {
                    return None;
                }
                self.concrete_function(&name, params.into_iter().zip(values).collect(), stack)
            }
            _ => None,
        }
    }
}

fn combine(left: AbstractValue, right: AbstractValue, evidence: SourceSpan) -> AbstractValue {
    AbstractValue {
        dependencies: left
            .dependencies
            .union(&right.dependencies)
            .cloned()
            .collect(),
        evidence: Some(evidence),
    }
}

fn integer_literal(literal: &Lit) -> Result<u32, String> {
    let Lit::Int(value) = literal else {
        return Err("only u32 integer literals are supported".into());
    };
    if !matches!(value.suffix(), "" | "u32") {
        return Err("only u32 integer literals are supported".into());
    }
    value
        .base10_parse::<u32>()
        .map_err(|_| "integer literal is outside u32".into())
}

fn constant_nonzero_u32(expression: &Expr) -> Option<u32> {
    match expression {
        Expr::Lit(literal) => integer_literal(&literal.lit)
            .ok()
            .filter(|value| *value != 0),
        Expr::Paren(paren) => constant_nonzero_u32(&paren.expr),
        Expr::Group(group) => constant_nonzero_u32(&group.expr),
        _ => None,
    }
}

fn source_span(source_id: &str, span: Span) -> SourceSpan {
    let start = span.start();
    let end = span.end();
    SourceSpan {
        source_id: source_id.into(),
        start_line: start.line,
        start_column: start.column,
        end_line: end.line,
        end_column: end.column,
    }
}

fn span_text(source: &str, span: Span) -> String {
    let start = span.start().line.saturating_sub(1);
    let end = span.end().line.min(source.lines().count());
    source
        .lines()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect::<Vec<_>>()
        .join("\n")
}
