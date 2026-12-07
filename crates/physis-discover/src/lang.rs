use std::collections::BTreeSet;

use tree_sitter::{Node, Parser};

use physis_kernel::Observation;

use crate::scan::content_fingerprint;

/// Languages this module can parse, and the extensions that select each.
///
/// JavaScript is included deliberately, and it is not a rounding error: on a
/// real Express checkout, 214 of 214 source files are `.js`. A TypeScript-only
/// scanner reports zero coverage on one of the most widely depended-upon Node
/// codebases, which makes the language claim read as false. The TypeScript
/// grammar parses JavaScript, because JavaScript is the language TypeScript is
/// a superset of; what it cannot read it flags with ERROR nodes, and the
/// receipt rule below already makes an errored file safe (no receipt, so no
/// fabricated relationship removals).
///
/// `.tsx`/`.jsx` are listed separately from `.ts`/`.js` because JSX selects a
/// different grammar; parsing a JSX file with the plain TypeScript grammar
/// produces ERROR nodes, and a scanner that reads error recovery as structure
/// manufactures garbage callers.
const TS_EXTS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];
const PY_EXTS: &[&str] = &["py"];
const GO_EXTS: &[&str] = &["go"];

/// The language a path's extension selects, or `None` if this module has no
/// grammar for it.
///
/// Extension-based and case-sensitive on purpose: `.RS` is not something a
/// repository does, and guessing on an unknown extension would mean parsing a
/// file as a language it is not.
pub fn language_of(rel: &str) -> Option<Lang> {
    let ext = rel.rsplit_once('.').map(|(_, e)| e)?;
    if TS_EXTS.contains(&ext) {
        Some(Lang::TypeScript)
    } else if PY_EXTS.contains(&ext) {
        Some(Lang::Python)
    } else if GO_EXTS.contains(&ext) {
        Some(Lang::Go)
    } else {
        None
    }
}

/// A language this crate can parse structurally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    TypeScript,
    Python,
    Go,
}

impl Lang {
    /// The observation `source` for this language. Never `rust`: recording a
    /// TypeScript symbol as Rust would be a lie the world log, the graph fold
    /// and every downstream report would then repeat.
    pub fn source(&self) -> &'static str {
        match self {
            Lang::TypeScript => "typescript",
            Lang::Python => "python",
            Lang::Go => "go",
        }
    }

    /// Short label for the scanner actor name (`scan_ts`, `scan_py`), so an
    /// observation records which grammar produced it.
    fn label(&self) -> &'static str {
        match self {
            Lang::TypeScript => "ts",
            Lang::Python => "py",
            Lang::Go => "go",
        }
    }

    /// The grammar for this language.
    ///
    /// JSX extensions select the TSX grammar because JSX makes the plain
    /// TypeScript grammar emit ERROR nodes, and error recovery is exactly what
    /// turns a partial parse into fabricated structure.
    fn grammar(rel: &str) -> tree_sitter::Language {
        match Self::ext_class(rel) {
            Some(Lang::TypeScript) if rel.ends_with(".tsx") || rel.ends_with(".jsx") => {
                tree_sitter_typescript::LANGUAGE_TSX.into()
            }
            Some(Lang::TypeScript) => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Some(Lang::Python) => tree_sitter_python::LANGUAGE.into(),
            Some(Lang::Go) => tree_sitter_go::LANGUAGE.into(),
            // Unreachable in practice: `symbols` is only called after
            // `language_of` selected a grammar for this exact path. Falling
            // back to Python rather than panicking keeps a future caller from
            // turning a new extension into a crash.
            None => tree_sitter_python::LANGUAGE.into(),
        }
    }

    /// Which of this crate's languages `rel` is, or `None` if it is neither.
    fn ext_class(rel: &str) -> Option<Lang> {
        let ext = rel.rsplit_once('.').map(|(_, e)| e)?;
        if TS_EXTS.contains(&ext) {
            Some(Lang::TypeScript)
        } else if PY_EXTS.contains(&ext) {
            Some(Lang::Python)
        } else if GO_EXTS.contains(&ext) {
            Some(Lang::Go)
        } else {
            None
        }
    }

    /// Parse `text`, or `None` if the grammar is unavailable.
    ///
    /// A parse that runs but contains ERROR nodes is still returned: the walker
    /// skips error and missing nodes, so partial structure is kept and the
    /// unreadable part simply yields no edge. That mirrors Rust, where a failed
    /// `syn::parse_file` produces no edges and a stray brace produces fewer.
    ///
    /// Public so the span finder can walk the same tree the scanner walked.
    pub fn parse(&self, rel: &str, text: &str) -> Option<tree_sitter::Tree> {
        let mut parser = Parser::new();
        parser.set_language(&Self::grammar(rel)).ok()?;
        parser.parse(text, None)
    }
}

/// A definition found in a parsed file.
struct Def {
    lineno: usize,
    /// Subject kind token: `fn`, `class`, `interface`, `type`, `enum`.
    kind: &'static str,
    name: String,
    /// Byte range of the defining node, used to attribute each call to the
    /// innermost enclosing definition.
    start: usize,
    end: usize,
}
/// Parse one file and return its definitions, imports and call evidence.
///
/// An empty vector means "could not parse", which a caller must never read as
/// "this file contains nothing". The only completeness signal is the
/// `relations-scanned:` receipt, emitted after a parse that returned.
pub fn symbols(lang: Lang, rel: &str, text: &str) -> Vec<Observation> {
    let Some(tree) = lang.parse(rel, text) else {
        return Vec::new();
    };
    let src = lang.source();
    let actor = format!("scan_{}", lang.label());
    let bytes = text.as_bytes();
    let root = tree.root_node();
    let mut out = Vec::new();

    let defs = collect_defs(lang, rel, root, bytes);

    for d in &defs {
        out.push(
            Observation::new(src, format!("{rel}#{}:{} {}", d.lineno, d.kind, d.name))
                .with_body(format!("{} {}", d.kind, d.name))
                .by(actor.clone()),
        );
    }
    for m in collect_imports(lang, root, bytes) {
        out.push(
            Observation::new(src, format!("rel|IMPORTS|{rel}|{m}"))
                .with_body(format!("file imports {m}"))
                .by(actor.clone()),
        );
    }
    for b in collect_import_bindings(lang, root, bytes) {
        // Which local name came from which module. The module is what the
        // source wrote (`./util`, `react`); resolving it to a file or package
        // is the tree walker's job, because only it knows every file.
        out.push(
            Observation::new(
                src,
                format!("rel|IMPORTS_NAME|{rel}|{}::{}", b.module, b.local),
            )
            .with_body(
                serde_json::json!({
                    "module": b.module,
                    "local": b.local,
                    "exported": b.exported,
                    "kind": b.kind,
                    "reexport": b.reexport,
                })
                .to_string(),
            )
            .by(actor.clone()),
        );
    }
    out.extend(collect_calls(lang, root, bytes, rel, &defs, src, &actor));

    // Names this one file defines more than once: the world id is
    // `symbol:{file}::{name}` with no scope, so the derivation merges them.
    // Same signal as `scan_rust` emits for Rust — a reader of the world must be
    // able to see that the entity is a merge, not one known definition.
    let mut name_counts: std::collections::BTreeMap<&str, usize> = Default::default();
    for d in &defs {
        *name_counts.entry(d.name.as_str()).or_insert(0) += 1;
    }
    for (name, n) in name_counts.iter().filter(|(_, n)| **n > 1) {
        out.push(
            Observation::new(src, format!("ambiguous:{rel}::{name}"))
                .with_body(format!(
                    "{n} definitions in this file share the name `{name}`; \
                     symbol:{rel}::{name} is a merge of them"
                ))
                .by(actor.clone()),
        );
    }

    // The completeness receipt, and only for a file that parsed clean.
    //
    // tree-sitter does not fail the way `syn::parse_file` does: it recovers
    // from a syntax error and returns a tree with ERROR nodes in it. So
    // "the parser returned" is NOT evidence the file was fully read, and
    // emitting the receipt on that basis would let `ingest` conclude that
    // every relationship the recovery pass failed to see had been deleted.
    // Withholding it here keeps prior evidence live instead of fabricating
    // absences — the same asymmetry `scan.rs` keeps when a read fails.
    //
    // The structural facts collected above are still emitted: they came from
    // nodes the parser did understand, and dropping them would lose recall we
    // genuinely have.
    if !root.has_error() {
        out.push(
            Observation::new(src, format!("relations-scanned:{rel}"))
                .with_body(content_fingerprint(bytes))
                .by(actor),
        );
    }
    out
}

/// Walk the tree collecting definitions, ordered by position for stable output.
fn collect_defs(lang: Lang, rel: &str, root: Node<'_>, src: &[u8]) -> Vec<Def> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        // Skip subtrees the parser could not read; their contents are error
        // recovery guesses and a guess becomes a caller edge downstream.
        if node.is_error() || node.is_missing() {
            continue;
        }
        if let Some((kind, name)) = definition_of(lang, node, src) {
            // pytest definitions carry the `test` kind, which the snapshot
            // turns into `test:` entities: that is what `tests-for` lists and
            // what the architecture test count counts. Same file patterns
            // pytest collects from, so a helper named `test_…` outside a test
            // file stays an ordinary function.
            //
            // One marker beyond names: a Python class deriving `TestCase` is a
            // test wherever it sits — the base class is the unittest runner's
            // own marker, the same way `#[test]` marks a Rust test. Name rules
            // alone miss the repos that name unittest files with dashes and
            // their classes `SomethingTests` (`TimeoutCapTests` does not start
            // with "Test"), leaving the world with zero test entities for
            // exactly the suite the repo runs.
            let is_test = is_pytest_definition(lang, rel, kind, &name)
                || (lang == Lang::Python
                    && kind == "class"
                    && python_class_bases(node, src)
                        .iter()
                        .any(|b| b.ends_with("TestCase")));
            let kind = if is_test { "test" } else { kind };
            out.push(Def {
                lineno: node.start_position().row + 1,
                kind,
                name,
                start: node.start_byte(),
                end: node.end_byte(),
            });
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then(a.name.cmp(&b.name)));
    out
}

/// pytest's default collection rules, applied so a Python test is a test
/// entity the same way `#[test]` is in Rust: the file must match `test_*.py`
/// or `*_test.py`, and the definition must be a function named `test*` or a
/// class named `Test*` (`python_functions`/`python_classes` defaults). A
/// matching name in a non-test file is not collected by pytest either, so it
/// must not inflate the test count here.
///
/// One deliberate extension beyond pytest: files named `test-*.py` (dash).
/// pytest cannot collect those — dashes are invalid in module names — but
/// repositories run them as unittest entry points (`python3 test-add-card.py
/// TimeoutCapTests`), and a `Test*` class in a file the repo itself names a
/// test is a test regardless of which runner collects it. Without this the
/// world holds zero test entities for exactly the repo's own test suite.
fn is_pytest_definition(lang: Lang, rel: &str, kind: &str, name: &str) -> bool {
    if !matches!(lang, Lang::Python) {
        return false;
    }
    let file = rel.rsplit('/').next().unwrap_or(rel);
    let test_file = file.ends_with(".py")
        && (file.starts_with("test_") || file.ends_with("_test.py") || file.starts_with("test-"));
    if !test_file {
        return false;
    }
    match kind {
        "fn" => name.starts_with("test"),
        "class" => name.starts_with("Test"),
        _ => false,
    }
}

/// The base-class names of a Python `class_definition`, e.g.
/// `["unittest.TestCase"]` for `class Foo(unittest.TestCase):`. Dotted bases
/// keep their full path; the caller decides what suffix counts as a marker.
fn python_class_bases(node: Node<'_>, src: &[u8]) -> Vec<String> {
    // tree-sitter-python names the field `superclasses`, not `bases`.
    let Some(bases) = node.child_by_field_name("superclasses") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cursor = bases.walk();
    for child in bases.children(&mut cursor) {
        if matches!(child.kind(), "(" | ")" | ",") {
            continue;
        }
        let t = n_text(child, src);
        if !t.is_empty() {
            out.push(t);
        }
    }
    out
}

/// The name a node defines, or `None` if it defines nothing.
///
/// Public so the span finder can walk the same tree the scanner walked and ask
/// "is this node the definition I am looking for?" without re-deriving the
/// per-language field names.
pub fn definition_name(lang: Lang, node: Node<'_>, src: &[u8]) -> Option<String> {
    definition_of(lang, node, src).map(|(_, name)| name)
}

/// The kind token a node defines, or `None` if it defines nothing.
///
/// The kind comes from the node's own grammar, never from its name, so it
/// needs no source bytes — which is what lets a caller ask "what kind is
/// this?" before it has the text.
pub fn definition_kind_token(lang: Lang, node: Node<'_>) -> Option<&'static str> {
    let kind = match lang {
        Lang::TypeScript => match node.kind() {
            "function_declaration" | "generator_function_declaration" => "fn",
            "class_declaration" | "abstract_class_declaration" => "class",
            "interface_declaration" => "interface",
            "type_alias_declaration" => "type",
            "enum_declaration" => "enum",
            "method_definition" | "method_signature" | "abstract_method_signature" => "fn",
            "lexical_declaration" | "variable_declaration" => "fn",
            _ => return None,
        },
        Lang::Python => match node.kind() {
            "function_definition" => "fn",
            "class_definition" => "class",
            _ => return None,
        },
        Lang::Go => match node.kind() {
            "function_declaration" | "method_declaration" => "fn",
            "type_spec" | "type_alias" => "type",
            _ => return None,
        },
    };
    Some(kind)
}

/// The `(kind, name)` a node defines, or `None` if it defines nothing.
fn definition_of(lang: Lang, node: Node<'_>, src: &[u8]) -> Option<(&'static str, String)> {
    let text = |field: &str| node.child_by_field_name(field).map(|n| n_text(n, src));
    let name = |field: &str| node.child_by_field_name(field);
    match lang {
        Lang::TypeScript => match node.kind() {
            "function_declaration" | "generator_function_declaration" => {
                Some(("fn", text("name")?))
            }
            "class_declaration" | "abstract_class_declaration" => Some(("class", text("name")?)),
            "interface_declaration" => Some(("interface", text("name")?)),
            "type_alias_declaration" => Some(("type", text("name")?)),
            "enum_declaration" => Some(("enum", text("name")?)),
            "method_definition" | "method_signature" | "abstract_method_signature" => {
                let n = name("name")?;
                // `get x()` wraps the real name; a computed key has no stable
                // name to bind a caller to.
                match n.kind() {
                    "property_identifier" | "identifier" | "string" => Some(("fn", n_text(n, src))),
                    _ => None,
                }
            }
            // `const foo = () => {}` is a function to a caller even though the
            // grammar calls it a variable. Counting it is what makes an
            // exported arrow resolvable as a CALLS target.
            "lexical_declaration" | "variable_declaration" => arrow_function_name(node, src),
            _ => None,
        },
        Lang::Python => match node.kind() {
            "function_definition" => Some(("fn", text("name")?)),
            "class_definition" => Some(("class", text("name")?)),
            _ => None,
        },
        // A `function_declaration` or `method_declaration` is callable; a
        // `type_spec` names a type. Var/const decls are not definitions (they
        // hold values, not callable targets), so they are not emitted as defs.
        Lang::Go => match node.kind() {
            "function_declaration" | "method_declaration" => Some(("fn", text("name")?)),
            // `type_spec` (named type) and `type_alias` (`type X = Y`) both name a
            // type; record both so an alias is resolvable, not a phantom source.
            "type_spec" | "type_alias" => Some(("type", text("name")?)),
            _ => None,
        },
    }
}

/// `const|let|var name = <arrow|function>` → `(fn, name)`.
fn arrow_function_name(node: Node<'_>, src: &[u8]) -> Option<(&'static str, String)> {
    let mut cursor = node.walk();
    for decl in node.named_children(&mut cursor) {
        if decl.kind() != "variable_declarator" {
            continue;
        }
        let name = decl.child_by_field_name("name")?;
        if name.kind() != "identifier" {
            continue; // destructuring has no single callee name to bind
        }
        let value = decl.child_by_field_name("value")?;
        if matches!(
            value.kind(),
            "arrow_function" | "function_expression" | "function" | "generator_function"
        ) {
            return Some(("fn", n_text(name, src)));
        }
    }
    None
}

/// Module specifiers this file imports.
fn collect_imports(lang: Lang, root: Node<'_>, src: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        match lang {
            Lang::TypeScript if matches!(node.kind(), "import_statement" | "export_statement") => {
                if let Some(s) = node.child_by_field_name("source") {
                    out.push(unquote(&n_text(s, src)));
                }
            }
            // `import a.b.c`, `from a.b import c`, and `import x as y` all name
            // a module this file cannot work without.
            Lang::Python if node.kind() == "import_statement" => {
                let mut inner = node.walk();
                for child in node.named_children(&mut inner) {
                    if matches!(child.kind(), "dotted_name" | "aliased_import") {
                        out.push(n_text(child, src));
                    }
                }
                if let Some(n) = node.child_by_field_name("module_name") {
                    out.push(n_text(n, src));
                }
            }
            Lang::Python if node.kind() == "import_from_statement" => {
                if let Some(n) = node.child_by_field_name("module_name") {
                    out.push(n_text(n, src));
                }
            }
            // `import "fmt"`, `import ( "fmt" ; "os" )`, `import a "path"` and
            // `import . "path"` all name a module this file cannot work without;
            // `name` is the alias, `path` is the module (recorded, unquoted).
            Lang::Go if node.kind() == "import_spec" => {
                if let Some(p) = node.child_by_field_name("path") {
                    out.push(unquote(&n_text(p, src)));
                }
            }
            _ => {}
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// One binding an import/export statement introduces: a local name and the
/// module it came from.
///
/// `export { a } from "./x"` is a binding too, and it is marked `reexport`:
/// a caller reaching `a` through this file is reaching another file's
/// definition, which is a `MAY_CALL` rather than a certain edge.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportBinding {
    module: String,
    /// The name this file binds (the alias when there is one).
    local: String,
    /// The name the module exports (`*` for a namespace import).
    exported: String,
    kind: &'static str,
    reexport: bool,
}

/// TypeScript import/export bindings, in source order.
///
/// Type-only imports are skipped: `import type { X }` binds a type, and a
/// type is never a call target, so recording it would let a call to the same
/// name bind to whatever the type shares a name with.
fn collect_import_bindings(lang: Lang, root: Node<'_>, src: &[u8]) -> Vec<ImportBinding> {
    if lang == Lang::Python {
        // Python `from X import a, b as c` bindings: the local name and the
        // module it came from are exactly what bare-call resolution needs
        // (`resolve_imported` matches `symbol:{path}::{name}` with
        // `path == binding.target`, so the module is later re-pointed to the
        // resolved file by scan_resolve). Plain `import x` binds a MODULE
        // object, so it records a namespace binding (`exported: "*"`): the
        // uses are attribute calls (`pkg.f()`), which only resolve through a
        // namespace binding — not bare calls. `import *` binds nothing
        // nameable.
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if node.is_error() || node.is_missing() {
                continue;
            }
            if node.kind() == "import_statement" {
                // `import x`, `import x.y`, `import x as y`: every form binds
                // one local name to a module object.
                let mut inner = node.walk();
                for child in node.named_children(&mut inner) {
                    let (module, local) = match child.kind() {
                        "dotted_name" => {
                            let path = n_text(child, src);
                            let last = path.rsplit('.').next().unwrap_or(&path).to_string();
                            (path, last)
                        }
                        "aliased_import" => {
                            let (Some(name), Some(alias)) = (
                                child.child_by_field_name("name"),
                                child.child_by_field_name("alias"),
                            ) else {
                                continue;
                            };
                            (n_text(name, src), n_text(alias, src))
                        }
                        _ => continue,
                    };
                    out.push(ImportBinding {
                        module,
                        local,
                        exported: "*".to_string(),
                        kind: "namespace",
                        reexport: false,
                    });
                }
                continue;
            }
            if node.kind() == "import_from_statement" {
                let Some(mn) = node.child_by_field_name("module_name") else {
                    continue;
                };
                let module = n_text(mn, src);
                let mn_id = mn.id();
                let mut inner = node.walk();
                for child in node.named_children(&mut inner) {
                    if child.id() == mn_id {
                        continue;
                    }
                    match child.kind() {
                        "dotted_name" => out.push(ImportBinding {
                            module: module.clone(),
                            local: n_text(child, src),
                            exported: n_text(child, src),
                            kind: "named",
                            reexport: false,
                        }),
                        "aliased_import" => {
                            // `from x import a as b`: exports a, binds b.
                            if let Some(name) = child.child_by_field_name("name") {
                                let local = child
                                    .child_by_field_name("alias")
                                    .map(|a| n_text(a, src))
                                    .unwrap_or_else(|| n_text(name, src));
                                out.push(ImportBinding {
                                    module: module.clone(),
                                    local,
                                    exported: n_text(name, src),
                                    kind: "named",
                                    reexport: false,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                continue;
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                stack.push(child);
            }
        }
        return out;
    }
    if lang == Lang::Go {
        // A Go import binds the PACKAGE (`orders`, `auth`) — a namespace, not
        // a name in it — so its uses are `orders.Handle()`. The default local
        // name is the path's last segment; an explicit `import o "path"`
        // renames it. `.` and `_` bind nothing nameable: a dot import splices
        // the package's names into file scope (no single local name), and a
        // blank import exists only for its side effects.
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if node.is_error() || node.is_missing() {
                continue;
            }
            if node.kind() == "import_spec" {
                let Some(path) = node.child_by_field_name("path") else {
                    continue;
                };
                let module = unquote(&n_text(path, src));
                let last = module.rsplit('/').next().unwrap_or(&module).to_string();
                let local = match node.child_by_field_name("name") {
                    Some(n) if matches!(n.kind(), "package_identifier" | "identifier") => {
                        n_text(n, src)
                    }
                    Some(_) => continue, // `.` or `_`
                    None => last,
                };
                out.push(ImportBinding {
                    module,
                    local,
                    exported: "*".to_string(),
                    kind: "namespace",
                    reexport: false,
                });
                continue;
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                stack.push(child);
            }
        }
        return out;
    }
    if lang != Lang::TypeScript {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        let reexport = node.kind() == "export_statement";
        if node.kind() == "import_statement" || reexport {
            if is_type_only(node) {
                continue;
            }
            let Some(source) = node.child_by_field_name("source") else {
                continue;
            };
            let module = unquote(&n_text(source, src));
            let clause = node
                .named_children(&mut cursor)
                .find(|c| matches!(c.kind(), "import_clause" | "export_clause"));
            if let Some(clause) = clause {
                collect_clause_bindings(clause, &module, reexport, src, &mut out);
            }
            continue; // its children were read through the clause
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

/// `import type` / `export type` bind types only.
fn is_type_only(node: Node<'_>) -> bool {
    (0..node.child_count()).any(|i| node.child(i).is_some_and(|c| c.kind() == "type"))
}

fn collect_clause_bindings(
    clause: Node<'_>,
    module: &str,
    reexport: bool,
    src: &[u8],
    out: &mut Vec<ImportBinding>,
) {
    let mut cursor = clause.walk();
    let kids: Vec<_> = clause.named_children(&mut cursor).collect();
    for child in kids {
        match child.kind() {
            // `import def from "./x"` or `export { a as default } from "./x"`.
            "identifier" => out.push(ImportBinding {
                module: module.to_string(),
                local: n_text(child, src),
                exported: "default".to_string(),
                kind: "default",
                reexport,
            }),
            // `import * as ns from "./x"`.
            "namespace_import" => {
                if let Some(name) = child.named_child(0) {
                    out.push(ImportBinding {
                        module: module.to_string(),
                        local: n_text(name, src),
                        exported: "*".to_string(),
                        kind: "namespace",
                        reexport,
                    });
                }
            }
            // `import { a, b as c } from "./x"` — the specifiers live inside
            // `named_imports`. `export { a, b as c } from "./x"` has no such
            // wrapper: its specifiers are children of `export_clause` itself.
            "named_imports" => {
                let mut inner = child.walk();
                for spec in child.named_children(&mut inner) {
                    push_specifier(spec, module, reexport, src, out);
                }
            }
            // A specifier reached directly from `export_clause`.
            "import_specifier" | "export_specifier" => {
                push_specifier(child, module, reexport, src, out);
            }
            _ => {}
        }
    }
}

/// One `import_specifier`/`export_specifier` → a binding. `import_specifier`
/// exposes `name` + `alias`; the `export_specifier` grammar marks BOTH
/// identifiers as field `name`, so the alias is read positionally there
/// (first = exported, second = local).
fn push_specifier(
    spec: Node<'_>,
    module: &str,
    reexport: bool,
    src: &[u8],
    out: &mut Vec<ImportBinding>,
) {
    // `import { type X }` names a type, never a call target.
    if is_type_only(spec) {
        return;
    }
    let (exported, local) = if spec.kind() == "export_specifier" {
        let mut inner = spec.walk();
        let ids: Vec<String> = spec
            .named_children(&mut inner)
            .filter(|c| c.kind() == "identifier")
            .map(|c| n_text(c, src))
            .collect();
        match ids.as_slice() {
            [exported] => (exported.clone(), exported.clone()),
            [exported, local, ..] => (exported.clone(), local.clone()),
            [] => return,
        }
    } else {
        let Some(name) = spec.child_by_field_name("name") else {
            return;
        };
        let exported = n_text(name, src);
        let local = spec
            .child_by_field_name("alias")
            .map(|a| n_text(a, src))
            .unwrap_or_else(|| exported.clone());
        (exported, local)
    };
    out.push(ImportBinding {
        module: module.to_string(),
        local,
        exported,
        kind: "named",
        reexport,
    });
}

/// Call edges from each definition's body to callee names.
///
/// Only calls resolvable without a type checker become edges:
///
/// - a bare `foo()` binds to `foo` when this file defines it exactly once;
///   cross-file ambiguity is settled later by `resolve_pending_calls`, which
///   requires a unique owner, so this side only rules out local ambiguity;
/// - `ns.foo()` keeps the dotted path, mirroring Rust's `a::b` handling;
/// - `this.x()`, `super.x()`, `a.b.c()`, computed `a[i]()` and every call on a
///   typed receiver are dropped. Whether those reach a method, a prototype
///   entry, a closure-valued field or a test double is not decidable without a
///   type checker, and a wrong CALLS edge is reported to an agent as fact.
///
/// A call is attributed to the innermost definition whose byte range contains
/// it, so a nested function or closure owns its own calls rather than leaking
/// them onto its parent.
///
/// Callee names are emitted unresolved. Cross-file binding is
/// `resolve_pending_calls`' job, and it already requires a unique definition
/// workspace-wide before it creates an edge. Requiring the name to be defined
/// in *this* file, the way `rust_calls` does, would drop the ordinary
/// TypeScript case — a file calling something it imported from elsewhere —
/// which is most real callers.
fn collect_calls(
    lang: Lang,
    root: Node<'_>,
    src: &[u8],
    rel: &str,
    defs: &[Def],
    source: &'static str,
    actor: &str,
) -> Vec<Observation> {
    let call_kinds: &[&str] = match lang {
        Lang::TypeScript => &["call_expression"],
        Lang::Python => &["call"],
        Lang::Go => &["call_expression"],
    };
    // Names this file binds itself. A parameter or local shadows any
    // file-level definition, and binding a call to that definition would
    // manufacture an edge to a symbol that is not what runs.
    let locals = local_bindings(lang, root, src);

    let mut out = Vec::new();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        if call_kinds.contains(&node.kind()) {
            if let Some(callee) = callee_of(lang, node, src) {
                // A dotted callee is only a qualified call when its receiver is
                // something this file did not bind. `import * as ns` gives
                // `ns.helper()`; `const s = new Service()` gives `s.run()`,
                // which is dispatch on an instance and names no resolvable
                // symbol. The locals set separates those two cases.
                let shadowed = match callee.split_once('.') {
                    Some((receiver, _)) => locals.contains(receiver),
                    None => locals.contains(&callee),
                }
                    // A name we know belongs to the runtime or the test harness
                    // is not a caller of anything in this repository.
                    || is_global_callee(&callee)
                    || matches!(lang, Lang::Python) && is_python_builtin(&callee)
                    || matches!(lang, Lang::Go) && is_go_builtin(&callee);
                if !shadowed {
                    if let Some(owner) = enclosing_def(defs, node) {
                        out.push(
                            Observation::new(source, format!("rel|CALLS|{rel}::{owner}|{callee}"))
                                .with_body(format!("{owner} calls {callee}"))
                                .by(actor.to_string()),
                        );
                    }
                }
            }
            // Descend into the call's children: an argument may itself be a
            // call (`Response.json(list(x))`, `xs.map(x => <td>{fmt(x)}</td>)`),
            // and those are the enclosing definition's calls, not a separate
            // statement. Skipping them silently dropped every call nested in a
            // member-call argument — the ordinary Express/Next shape.
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out.sort_by(|a, b| a.subject.cmp(&b.subject));
    out.dedup_by(|a, b| a.subject == b.subject);
    out
}

/// Names bound as parameters or locals anywhere in the file.
///
/// Deliberately file-wide rather than scope-accurate. Over-suppressing costs
/// recall on a shadowed name that was not actually in scope; under-suppressing
/// invents a caller edge. Only one of those is a lie, so this errs toward the
/// first.
fn local_bindings(lang: Lang, root: Node<'_>, src: &[u8]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        match lang {
            // `const foo = …` / `let foo` binds a local.
            Lang::TypeScript if node.kind() == "variable_declarator" => {
                if let Some(name) = node.child_by_field_name("name") {
                    if name.kind() == "identifier" {
                        out.insert(n_text(name, src));
                    }
                }
            }
            // Python `x = …` inside a function body is a local.
            Lang::Python if node.kind() == "assignment" => {
                if let Some(left) = node.child_by_field_name("left") {
                    collect_identifiers(left, src, &mut out);
                }
            }
            // `s := f()` / `a, b := g()`: the lhs names are locals that shadow
            // any file-level definition; the rhs is deliberately not walked, or a
            // callee name would suppress a real call.
            Lang::Go if node.kind() == "short_var_declaration" => {
                if let Some(lhs) = node.child_by_field_name("left") {
                    collect_identifiers(lhs, src, &mut out);
                }
            }
            Lang::Go if matches!(node.kind(), "var_spec" | "const_spec") => {
                if let Some(name) = node.child_by_field_name("name") {
                    if name.kind() == "identifier" {
                        out.insert(n_text(name, src));
                    }
                }
            }
            _ => {}
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    // Parameters, from the parameter list of any function or method.
    let param_kinds: &[&str] = match lang {
        Lang::TypeScript => &["formal_parameters"],
        Lang::Python => &["parameters"],
        Lang::Go => &["parameter_list"],
    };
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
        if param_kinds.contains(&node.kind()) {
            let mut inner = node.walk();
            for p in node.named_children(&mut inner) {
                // Go params name their identifier in the `name` field; reading
                // only that field avoids leaking type identifiers (e.g. a param
                // typed `*Service`) into the shadow set, which would over-suppress
                // qualified calls like `pkg.Fn()`.
                if lang == Lang::Go {
                    if let Some(name) = p.child_by_field_name("name") {
                        if name.kind() == "identifier" {
                            out.insert(n_text(name, src));
                        }
                    }
                } else {
                    collect_identifiers(p, src, &mut out);
                }
            }
        }
    }
    out
}

/// Add every plain identifier inside `node`. Used for parameter lists and
/// assignment targets, where a destructuring pattern still binds each name.
fn collect_identifiers(node: Node<'_>, src: &[u8], out: &mut BTreeSet<String>) {
    if node.kind() == "identifier" {
        out.insert(n_text(node, src));
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_identifiers(child, src, out);
    }
}

/// The callee a call node refers to, or `None` when it is dispatch this
/// scanner refuses to guess at.
fn callee_of(lang: Lang, call: Node<'_>, src: &[u8]) -> Option<String> {
    let func = call.child_by_field_name("function")?;
    match lang {
        Lang::TypeScript => match func.kind() {
            "identifier" => Some(n_text(func, src)),
            "member_expression" => {
                let obj = func.child_by_field_name("object")?;
                // `this.x()` and `a.b.c()` have no resolvable receiver here.
                if obj.kind() != "identifier" || is_reserved_receiver(&n_text(obj, src)) {
                    return None;
                }
                let prop = func.child_by_field_name("property")?;
                if !matches!(prop.kind(), "property_identifier" | "identifier") {
                    return None;
                }
                Some(format!("{}.{}", n_text(obj, src), n_text(prop, src)))
            }
            // `(f)()`, `f<T>()`, `imported()` and `new C()` are all ambiguous.
            _ => None,
        },
        Lang::Python => match func.kind() {
            "identifier" => Some(n_text(func, src)),
            "attribute" => {
                let obj = func.child_by_field_name("object")?;
                if obj.kind() != "identifier" || is_reserved_receiver(&n_text(obj, src)) {
                    return None; // self.x(), a.b.c()
                }
                let attr = func.child_by_field_name("attribute")?;
                if attr.kind() != "identifier" {
                    return None;
                }
                Some(format!("{}.{}", n_text(obj, src), n_text(attr, src)))
            }
            _ => None,
        },
        Lang::Go => match func.kind() {
            "identifier" => Some(n_text(func, src)),
            // `pkg.Fn()`: `operand` is the package identifier (never a reserved
            // receiver, never a local var), so this is a qualified call and is
            // kept. `obj.Method()` on a local receiver is dropped by the
            // `locals` shadow gate below, so it never reaches here as `Some`.
            "selector_expression" => {
                let obj = func.child_by_field_name("operand")?;
                // The receiver is a repo local (an `identifier`) for method
                // dispatch — dropped by the `locals` shadow gate — or an imported
                // package (`package_identifier`) for a qualified call, which is
                // kept. Anything else (`this`/reserved, or a non-name operand) is
                // not decidable here.
                if !matches!(obj.kind(), "identifier" | "package_identifier")
                    || is_reserved_receiver(&n_text(obj, src))
                {
                    return None;
                }
                // Go labels the method name as `field_identifier`, not
                // `identifier`; accepting both is what keeps `pkg.Fn()` while
                // still dropping `s.run()` via the shadow gate below.
                let field = func.child_by_field_name("field")?;
                if !matches!(field.kind(), "identifier" | "field_identifier") {
                    return None;
                }
                Some(format!("{}.{}", n_text(obj, src), n_text(field, src)))
            }
            _ => None,
        },
    }
}

/// Receivers that are never a module or namespace, so `x.y()` on them is
/// dispatch rather than a resolvable qualified call.
fn is_reserved_receiver(name: &str) -> bool {
    if matches!(
        name,
        "this" | "self" | "cls" | "super" | "global" | "window" | "globalThis"
    ) {
        return true;
    }
    // Standard-library and host globals. Measured on Express: of 22 emitted
    // call edges, most were `console.log`, `require`, `JSON.parse`,
    // `Buffer.from`, `Object.create`, `setImmediate` — calls into the runtime,
    // not into the repository. They can never resolve to a repo symbol, so
    // emitting them pads the edge count with facts that are always false. This
    // is the same withholding rule as `this`: a name we know is not a repo
    // binding is not a caller.
    matches!(
        name,
        "console"
            | "JSON"
            | "Object"
            | "Array"
            | "String"
            | "Number"
            | "Boolean"
            | "Math"
            | "Date"
            | "RegExp"
            | "Map"
            | "Set"
            | "WeakMap"
            | "WeakSet"
            | "Promise"
            | "Symbol"
            | "Proxy"
            | "Reflect"
            | "Error"
            | "TypeError"
            | "RangeError"
            | "Buffer"
            | "process"
            | "module"
            | "exports"
            | "__dirname"
            | "arguments"
    )
}

/// Bare callees that are runtime or test-harness facilities rather than
/// repository definitions.
///
/// Same reasoning as [`is_reserved_receiver`]: `require('x')`, `describe(…)` and
/// `setTimeout(…)` name the platform, not this codebase, and an edge to them
/// resolves to nothing while reading as a caller that was found.
fn is_global_callee(name: &str) -> bool {
    matches!(
        name,
        "require"
            | "setTimeout"
            | "setInterval"
            | "setImmediate"
            | "clearTimeout"
            | "clearInterval"
            | "queueMicrotask"
            | "structuredClone"
            | "describe"
            | "it"
            | "expect"
            | "beforeEach"
            | "afterEach"
            | "beforeAll"
            | "afterAll"
    )
}

/// Go's predeclared identifiers: the closed, checkable list of names the
/// language defines. Emitting a callee that is one of these as a repository
/// caller would fabricate edges to a symbol that cannot exist here (`len`,
/// `make`, `append`, `int`, `error`, `nil`…). Split from [`is_global_callee`]
/// for the same reason Python builtins are split out: these are names the
/// language itself defines, so the list is closed.
fn is_go_builtin(name: &str) -> bool {
    matches!(
        name,
        "append"
            | "bool"
            | "byte"
            | "cap"
            | "close"
            | "complex"
            | "complex64"
            | "complex128"
            | "copy"
            | "delete"
            | "error"
            | "false"
            | "float32"
            | "float64"
            | "imag"
            | "int"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "len"
            | "make"
            | "max"
            | "min"
            | "new"
            | "nil"
            | "panic"
            | "print"
            | "println"
            | "real"
            | "recover"
            | "rune"
            | "string"
            | "true"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
            | "any"
            | "comparable"
            | "iota"
    )
}

/// Python builtins.
///
/// Split from [`is_global_callee`] because the list is a different kind of
/// claim: these are names the language itself defines, so the list is closed
/// and checkable. Measured on Click, `isinstance`, `len`, `repr`, `getattr`,
/// `open`, `RuntimeError` and `TypeError` among others accounted for roughly
/// 200 call sites that could never resolve to a repository symbol.
///
/// `type` and `id` are here because Python defines them; note that suppresses
/// a repo function of the same name. That trade is deliberate and cheap —
/// these are short names that are overwhelmingly the builtin.
fn is_python_builtin(name: &str) -> bool {
    matches!(
        name,
        "abs"
            | "all"
            | "any"
            | "ascii"
            | "bin"
            | "bool"
            | "bytearray"
            | "bytes"
            | "callable"
            | "chr"
            | "classmethod"
            | "compile"
            | "complex"
            | "delattr"
            | "dict"
            | "dir"
            | "divmod"
            | "enumerate"
            | "eval"
            | "exec"
            | "filter"
            | "float"
            | "format"
            | "frozenset"
            | "getattr"
            | "globals"
            | "hasattr"
            | "hash"
            | "hex"
            | "id"
            | "input"
            | "int"
            | "isinstance"
            | "issubclass"
            | "iter"
            | "len"
            | "list"
            | "locals"
            | "map"
            | "max"
            | "memoryview"
            | "min"
            | "next"
            | "object"
            | "oct"
            | "open"
            | "ord"
            | "pow"
            | "print"
            | "property"
            | "range"
            | "repr"
            | "reversed"
            | "round"
            | "set"
            | "setattr"
            | "slice"
            | "sorted"
            | "staticmethod"
            | "str"
            | "sum"
            | "super"
            | "tuple"
            | "type"
            | "vars"
            | "zip"
            | "Exception"
            | "ArithmeticError"
            | "AssertionError"
            | "AttributeError"
            | "BaseException"
            | "DeprecationWarning"
            | "EOFError"
            | "FileNotFoundError"
            | "ImportError"
            | "IndexError"
            | "KeyError"
            | "KeyboardInterrupt"
            | "LookupError"
            | "MemoryError"
            | "NameError"
            | "NotImplementedError"
            | "OSError"
            | "OverflowError"
            | "RecursionError"
            | "ReferenceError"
            | "RuntimeError"
            | "StopIteration"
            | "SyntaxError"
            | "TypeError"
            | "ValueError"
            | "ZeroDivisionError"
    )
}

/// Node text. Source is read as UTF-8 before parsing, so this cannot split a
/// character, and a failed decode degrades to empty rather than panicking.
fn n_text(node: Node<'_>, src: &[u8]) -> String {
    node.utf8_text(src).unwrap_or_default().trim().to_string()
}

/// Strip quotes from an import specifier so the recorded value is the module,
/// not the source literal.
fn unquote(raw: &str) -> String {
    raw.trim_matches(['"', '\'', '`']).to_string()
}

/// The innermost definition whose byte range contains `node`.
///
/// Narrowest range wins, so a method inside a class inside a file resolves to
/// the method, never the class. An arrow function assigned to a variable is
/// recorded as a `fn` definition, so its body's calls belong to it.
fn enclosing_def<'a>(defs: &'a [Def], node: Node<'_>) -> Option<&'a str> {
    let at = node.start_byte();
    defs.iter()
        .filter(|d| d.start <= at && at < d.end)
        // Narrowest enclosing range: the longest would be an outer class.
        .min_by_key(|d| d.end - d.start)
        .map(|d| d.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Subjects of observations with source `src`, for readable asserts.
    fn subjects(obs: &[Observation], src: &str) -> Vec<String> {
        let mut v: Vec<String> = obs
            .iter()
            .filter(|o| o.source.0 == src)
            .map(|o| o.subject.clone())
            .collect();
        v.sort();
        v
    }

    fn calls(obs: &[Observation], src: &str) -> Vec<String> {
        subjects(obs, src)
            .into_iter()
            .filter(|s| s.starts_with("rel|CALLS|"))
            .collect()
    }

    #[test]
    fn language_of_selects_by_extension() {
        assert_eq!(language_of("src/a.ts"), Some(Lang::TypeScript));
        assert_eq!(language_of("src/a.tsx"), Some(Lang::TypeScript));
        assert_eq!(language_of("src/a.mts"), Some(Lang::TypeScript));
        assert_eq!(language_of("pkg/b.py"), Some(Lang::Python));
        assert_eq!(language_of("src/a.rs"), None);
        assert_eq!(language_of("README.md"), None);
        assert_eq!(language_of("Makefile"), None);
    }

    #[test]
    fn typescript_finds_functions_classes_and_interfaces() {
        let text = r#"
export function alpha(x: number): number { return x + 1; }
export class Beta {
  gamma(): void {}
}
export interface Delta { epsilon: string }
export const zeta = () => 42;
type Eta = { theta: number };
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let s = subjects(&obs, "typescript");
        assert!(s.iter().any(|x| x.ends_with(":fn alpha")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":class Beta")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":fn gamma")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":interface Delta")), "{s:?}");
        // An arrow function is a callable target, not just a variable.
        assert!(s.iter().any(|x| x.ends_with(":fn zeta")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":type Eta")), "{s:?}");
    }

    #[test]
    fn typescript_records_imports_and_bare_calls() {
        let text = r#"
import { helper } from "./util";
import def from "./default";
export function caller(): void {
  helper();
  def();
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let s = subjects(&obs, "typescript");
        assert!(
            s.contains(&"rel|IMPORTS|src/a.ts|./util".to_string()),
            "{s:?}"
        );
        assert!(
            s.contains(&"rel|IMPORTS|src/a.ts|./default".to_string()),
            "{s:?}"
        );
        assert!(
            calls(&obs, "typescript").contains(&"rel|CALLS|src/a.ts::caller|helper".to_string()),
            "{:?}",
            calls(&obs, "typescript")
        );
    }

    /// Bindings: which local name came from which module, including aliases,
    /// default and namespace imports, and re-exports. The body carries the
    /// exported name so a resolver can tell `{ a as b }` from `{ b }`.
    #[test]
    fn typescript_records_import_bindings() {
        let text = r#"
import { helper, other as renamed } from "./util";
import def from "./default";
import * as ns from "./ns";
import type { JustAType } from "./types";
import { type Another } from "./types2";
export { helper as re } from "../shared";
export * from "../star";
import "./side-effect";
export function body(): void { helper(); renamed(); }
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let binds = |local: &str| -> Option<serde_json::Value> {
            obs.iter()
                .find(|o| {
                    o.subject
                        .strip_prefix("rel|IMPORTS_NAME|src/a.ts|")
                        .is_some_and(|rest| rest.ends_with(&format!("::{local}")))
                })
                .map(|o| serde_json::from_str(&o.body).unwrap())
        };
        let helper = binds("helper").expect("named import");
        assert_eq!(helper["module"], "./util");
        assert_eq!(helper["kind"], "named");
        assert_eq!(helper["reexport"], false);
        let renamed = binds("renamed").expect("aliased import binds the alias");
        assert_eq!(renamed["exported"], "other");
        let def = binds("def").expect("default import");
        assert_eq!(def["kind"], "default");
        assert_eq!(def["exported"], "default");
        let ns = binds("ns").expect("namespace import");
        assert_eq!(ns["kind"], "namespace");
        assert_eq!(ns["exported"], "*");
        let re = binds("re").expect("re-export binds the alias");
        assert_eq!(re["reexport"], true);
        assert_eq!(re["module"], "../shared");
        // Type-only imports bind types, never call targets.
        assert!(binds("JustAType").is_none(), "import type must not bind");
        assert!(
            binds("Another").is_none(),
            "inline type specifier must not bind"
        );
        // `import "./side-effect"` binds no name; the module edge still exists.
        assert!(subjects(&obs, "typescript")
            .contains(&"rel|IMPORTS|src/a.ts|./side-effect".to_string()));
    }

    /// Python `from X import a` records a binding for the NAME; plain
    /// `import x` binds a module object, so it records a NAMESPACE binding
    /// (`exported: "*"`) — the form a dotted call (`x.f()`) resolves through.
    /// Go records the same shape for a package.
    #[test]
    fn python_from_imports_bind_names_and_plain_imports_bind_namespaces() {
        let py = symbols(
            Lang::Python,
            "pkg/b.py",
            "import os\nfrom .helpers import assist, build as make\n",
        );
        let binds: Vec<&str> = py
            .iter()
            .filter_map(|o| o.subject.strip_prefix("rel|IMPORTS_NAME|pkg/b.py|"))
            .collect();
        assert!(
            binds.contains(&".helpers::assist"),
            "a from-import binds its name: {binds:?}"
        );
        assert!(
            binds.contains(&".helpers::make"),
            "an aliased from-import binds the alias: {binds:?}"
        );
        assert!(
            binds.contains(&"os::os"),
            "plain `import os` binds the module under its own name: {binds:?}"
        );
        assert_eq!(binds.len(), 3, "one binding per imported name: {binds:?}");
        let os = py
            .iter()
            .find(|o| o.subject == "rel|IMPORTS_NAME|pkg/b.py|os::os")
            .expect("namespace binding present");
        let meta: serde_json::Value = serde_json::from_str(&os.body).unwrap();
        assert_eq!(meta["exported"], "*", "a module import binds a namespace");
        let make = py
            .iter()
            .find(|o| o.subject == "rel|IMPORTS_NAME|pkg/b.py|.helpers::make")
            .expect("aliased binding present");
        let meta: serde_json::Value = serde_json::from_str(&make.body).unwrap();
        assert_eq!(meta["exported"], "build", "the alias exports `build`");
        assert_eq!(meta["local"], "make");
        let go = symbols(
            Lang::Go,
            "file.go",
            "package main\nimport (\n\t\"fmt\"\n\tjo \"os\"\n\t_ \"net/http/pprof\"\n)\n",
        );
        let binds: Vec<&str> = go
            .iter()
            .filter_map(|o| o.subject.strip_prefix("rel|IMPORTS_NAME|file.go|"))
            .collect();
        assert!(
            binds.contains(&"fmt::fmt"),
            "a Go package binds its last path segment: {binds:?}"
        );
        assert!(
            binds.contains(&"os::jo"),
            "an aliased Go import binds the alias: {binds:?}"
        );
        assert_eq!(binds.len(), 2, "a blank import binds nothing: {binds:?}");
    }

    #[test]
    fn export_from_is_an_import_edge() {
        // `export … from` depends on that module exactly as `import` does.
        let text = "export { thing } from \"./thing\";\n";
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert!(subjects(&obs, "typescript").contains(&"rel|IMPORTS|src/a.ts|./thing".to_string()));
    }

    #[test]
    fn method_dispatch_is_withheld() {
        // `this.x()` may be a method, a prototype entry, a closure-valued field
        // or a mock. Without a type checker none of that is decidable, so no
        // edge is emitted rather than a wrong one.
        let text = r#"
class Service {
  run(): void {
    this.helper();
    this.cache.reset();
  }
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert_eq!(calls(&obs, "typescript"), Vec::<String>::new());
        // Definitions are still recorded; only the edges are withheld.
        assert!(subjects(&obs, "typescript")
            .iter()
            .any(|s| s.ends_with(":class Service")));
    }

    #[test]
    fn deep_receiver_paths_are_withheld() {
        let text = r#"
function caller(): void {
  a.b.c();
  ns.helper();
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let c = calls(&obs, "typescript");
        assert!(!c.iter().any(|x| x.ends_with("|a.b.c")), "{c:?}");
        assert!(
            c.contains(&"rel|CALLS|src/a.ts::caller|ns.helper".to_string()),
            "{c:?}"
        );
    }

    #[test]
    fn method_call_on_a_local_instance_is_not_a_qualified_call() {
        // `s` is bound here, so `s.run()` is dispatch on an instance and names
        // no resolvable symbol. Keeping it would fill the graph with edges that
        // resolve to nothing and read as missed callers.
        let text = r#"
class Service {
  run(): void {}
}

export function caller(): void {
  const s = new Service();
  s.run();
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let c = calls(&obs, "typescript");
        assert!(
            !c.iter().any(|x| x.ends_with("|s.run")),
            "instance dispatch must not become a CALLS edge: {c:?}"
        );
    }

    #[test]
    fn a_call_on_an_imported_namespace_is_kept() {
        // The counterpart: `ns` is not a local, so `ns.helper()` is a qualified
        // call and stays. Over-suppressing here would lose real cross-module
        // callers, which is the case this whole change exists to serve.
        let text = "import * as util from \"./util\";\nexport function caller(): void {\n  util.helper();\n}\n";
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert!(
            calls(&obs, "typescript")
                .contains(&"rel|CALLS|src/a.ts::caller|util.helper".to_string()),
            "{:?}",
            calls(&obs, "typescript")
        );
    }

    #[test]
    fn runtime_globals_are_not_callers() {
        // Measured on Express: most emitted edges were `console.log`,
        // `require`, `JSON.parse`, `Buffer.from`. None can resolve to a repo
        // symbol, so emitting them only inflates the edge count with facts
        // that are always false.
        let text = r#"
export function caller(): void {
  console.log("x");
  JSON.parse("{}");
  Buffer.from("y");
  setTimeout(run, 1);
  require("./other");
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert_eq!(calls(&obs, "typescript"), Vec::<String>::new());
        // The definition itself is still recorded.
        assert!(subjects(&obs, "typescript")
            .iter()
            .any(|s| s.ends_with(":fn caller")));
    }

    #[test]
    fn python_builtins_are_not_callers() {
        let text = "def caller(x):\n    if isinstance(x, str):\n        print(len(x))\n    raise ValueError(x)\n";
        let obs = symbols(Lang::Python, "pkg/b.py", text);
        assert_eq!(calls(&obs, "python"), Vec::<String>::new());
    }

    #[test]
    fn a_python_repo_call_is_not_mistaken_for_a_builtin() {
        // The suppression list must not swallow a repository definition of its
        // own name. `scale` is not a builtin and must keep its caller edge.
        let text = "def scale(x):\n    return x\n\ndef caller():\n    return scale(2)\n";
        let obs = symbols(Lang::Python, "pkg/b.py", text);
        assert!(
            calls(&obs, "python").contains(&"rel|CALLS|pkg/b.py::caller|scale".to_string()),
            "{:?}",
            calls(&obs, "python")
        );
    }

    #[test]
    fn shadowed_local_produces_no_edge() {
        // A parameter named like a file-level definition is a different symbol.
        let text = r#"
function target(): void {}
function caller(target: () => void): void {
  target();
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert_eq!(calls(&obs, "typescript"), Vec::<String>::new());
    }

    #[test]
    fn nested_function_owns_its_own_calls() {
        // A closure's call belongs to the closure, not the enclosing function,
        // or `outer` would gain a caller it never had.
        let text = r#"
function helper(): void {}
export function outer(): void {
  const inner = () => {
    helper();
  };
  inner();
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let c = calls(&obs, "typescript");
        assert!(
            c.contains(&"rel|CALLS|src/a.ts::inner|helper".to_string()),
            "{c:?}"
        );
        assert!(
            !c.contains(&"rel|CALLS|src/a.ts::outer|helper".to_string()),
            "{c:?}"
        );
    }

    #[test]
    fn a_call_nested_in_a_member_call_argument_is_recorded() {
        // `JSON.stringify(list(x))` is the ordinary Next/Express response
        // shape. The outer callee is a global; the repository call is the
        // argument, and a traversal that skipped a call's children dropped it.
        let text = r#"
export function list(x: number): number[] { return [x]; }
export function GET(x: number): unknown {
  return JSON.stringify(list(x));
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert!(
            calls(&obs, "typescript").contains(&"rel|CALLS|src/a.ts::GET|list".to_string()),
            "{:?}",
            calls(&obs, "typescript")
        );
    }

    #[test]
    fn a_call_inside_a_map_callback_in_jsx_is_recorded() {
        let text = r#"
export function money(c: number): string { return String(c); }
export function Table({ xs }: { xs: number[] }) {
  return <div>{xs.map((c) => <b>{money(c)}</b>)}</div>;
}
"#;
        let obs = symbols(Lang::TypeScript, "src/T.tsx", text);
        assert!(
            calls(&obs, "typescript").contains(&"rel|CALLS|src/T.tsx::Table|money".to_string()),
            "{:?}",
            calls(&obs, "typescript")
        );
    }

    #[test]
    fn a_call_nested_in_an_argument_is_recorded_in_python() {
        let text = "def scale(x):\n    return x\n\ndef caller(x):\n    return str(scale(x))\n";
        let obs = symbols(Lang::Python, "pkg/b.py", text);
        assert!(
            calls(&obs, "python").contains(&"rel|CALLS|pkg/b.py::caller|scale".to_string()),
            "{:?}",
            calls(&obs, "python")
        );
    }

    #[test]
    fn a_call_nested_in_an_argument_is_recorded_in_go() {
        let text = "package p\nfunc wrap(n int) int { return n }\nfunc load() int { return 1 }\nfunc caller() int { return wrap(load()) }\n";
        let obs = symbols(Lang::Go, "p/a.go", text);
        let c = calls(&obs, "go");
        assert!(
            c.contains(&"rel|CALLS|p/a.go::caller|load".to_string()),
            "{c:?}"
        );
        assert!(
            c.contains(&"rel|CALLS|p/a.go::caller|wrap".to_string()),
            "{c:?}"
        );
    }

    #[test]
    fn method_call_inside_class_attributes_to_the_method() {
        let text = r#"
class Service {
  run(): void {
    helper();
  }
}
"#;
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert!(
            calls(&obs, "typescript").contains(&"rel|CALLS|src/a.ts::run|helper".to_string()),
            "{:?}",
            calls(&obs, "typescript")
        );
    }

    #[test]
    fn tsx_jsx_does_not_become_structure() {
        let text = r#"
export function App(): unknown {
  const el = <div className="x">hello</div>;
  return el;
}
"#;
        let obs = symbols(Lang::TypeScript, "src/App.tsx", text);
        assert!(
            subjects(&obs, "typescript")
                .iter()
                .any(|s| s.ends_with(":fn App")),
            "{:?}",
            subjects(&obs, "typescript")
        );
    }

    #[test]
    fn python_finds_functions_classes_and_imports() {
        let text = r#"
import os
from collections import OrderedDict

def alpha(x):
    return x

class Beta:
    def gamma(self):
        alpha(1)
"#;
        let obs = symbols(Lang::Python, "pkg/b.py", text);
        let s = subjects(&obs, "python");
        assert!(s.iter().any(|x| x.ends_with(":fn alpha")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":class Beta")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":fn gamma")), "{s:?}");
        assert!(s.iter().any(|x| x == "rel|IMPORTS|pkg/b.py|os"), "{s:?}");
        assert!(
            s.contains(&"rel|IMPORTS|pkg/b.py|collections".to_string()),
            "{s:?}"
        );
        assert!(
            calls(&obs, "python").contains(&"rel|CALLS|pkg/b.py::gamma|alpha".to_string()),
            "{:?}",
            calls(&obs, "python")
        );
    }

    #[test]
    fn python_test_functions_and_classes_in_test_files_are_test_entities() {
        let text = r#"
def helper():
    return 1

def test_login():
    assert helper() == 1

class TestAuth:
    def test_logout(self):
        assert True
"#;
        let obs = symbols(Lang::Python, "backend/tests/test_auth.py", text);
        let s = subjects(&obs, "python");
        assert!(s.iter().any(|x| x.ends_with(":test test_login")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":test TestAuth")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":test test_logout")), "{s:?}");
        assert!(
            s.iter().any(|x| x.ends_with(":fn helper")),
            "a helper is not a test, whatever the file is: {s:?}"
        );
    }

    #[test]
    fn python_test_names_outside_test_files_stay_functions() {
        // pytest does not collect from `app/main.py`, so a name that looks
        // like a test there must not inflate the architecture test count or
        // the `tests-for` answer.
        let text = "def test_helper():\n    return 1\n";
        let obs = symbols(Lang::Python, "backend/app/main.py", text);
        let s = subjects(&obs, "python");
        assert!(s.iter().any(|x| x.ends_with(":fn test_helper")), "{s:?}");
        assert!(!s.iter().any(|x| x.contains(":test ")), "{s:?}");
    }

    #[test]
    fn python_dash_named_test_files_classify_their_test_classes() {
        // Repositories name unittest files with dashes — `test-add-card.py`
        // in physis-next itself — and run them via `python3 file.py
        // ClassName`, not pytest collection. A `Test*` class in a file named
        // `test-*.py` is a test by any reading of the file's name; classifying
        // it as an ordinary class leaves the world with zero test entities for
        // the repo's own test suite, so `related_tests` and the packet's
        // RELATED TESTS section answer empty about files that are all tests.
        let text = r#"
class TimeoutCapTests(unittest.TestCase):
    def test_cap(self):
        self.fail()

class Plain:
    pass

if __name__ == "__main__":
    unittest.main()
"#;
        let obs = symbols(Lang::Python, "scripts/test-add-card.py", text);
        let s = subjects(&obs, "python");
        assert!(
            s.iter().any(|x| x.ends_with(":test TimeoutCapTests")),
            "a TestCase-derived class must be a test entity even though its\n             name does not start with 'Test': {s:?}"
        );
        assert!(
            s.iter().any(|x| x.ends_with(":test test_cap")),
            "its test* methods must be test entities too: {s:?}"
        );
        assert!(
            s.iter().any(|x| x.ends_with(":class Plain")),
            "a class with no TestCase base and no Test* name stays ordinary: {s:?}"
        );
    }

    #[test]
    fn python_testcase_base_marks_a_test_wherever_the_file_sits() {
        // The base class is the unittest runner's own marker — the same way
        // `#[test]` marks a Rust test — so it classifies outside test-named
        // files too, where the pytest name rules deliberately do not reach.
        let text = "class HelperChecks(unittest.TestCase):\n    def test_x(self):\n        pass\n";
        let obs = symbols(Lang::Python, "backend/app/main.py", text);
        let s = subjects(&obs, "python");
        assert!(
            s.iter().any(|x| x.ends_with(":test HelperChecks")),
            "a TestCase base is a test marker wherever the file sits: {s:?}"
        );
    }

    #[test]
    fn python_self_calls_are_withheld() {
        let text = "class Beta:\n    def gamma(self):\n        self.helper()\n";
        let obs = symbols(Lang::Python, "pkg/b.py", text);
        assert_eq!(calls(&obs, "python"), Vec::<String>::new());
    }

    #[test]
    fn python_local_assignment_shadows() {
        let text =
            "def alpha():\n    return 1\n\ndef caller():\n    alpha = 5\n    return alpha()\n";
        let obs = symbols(Lang::Python, "pkg/b.py", text);
        assert_eq!(calls(&obs, "python"), Vec::<String>::new());
    }

    #[test]
    fn relations_scanned_receipt_is_always_emitted() {
        // This receipt is what licenses relationship tombstones; without it a
        // later re-observation can never conclude an edge disappeared.
        for (lang, rel, text) in [
            (Lang::TypeScript, "src/a.ts", "function f(): void {}\n"),
            (Lang::Python, "pkg/b.py", "def f():\n    pass\n"),
        ] {
            let obs = symbols(lang, rel, text);
            assert!(
                subjects(&obs, lang.source()).contains(&format!("relations-scanned:{rel}")),
                "{:?}",
                subjects(&obs, lang.source())
            );
        }
    }

    #[test]
    fn receipt_body_is_the_content_fingerprint() {
        // Matches `scan.rs`: the receipt body is what a freshness check
        // compares against disk.
        let text = "function f(): void {}\n";
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        let receipt = obs
            .iter()
            .find(|o| o.subject == "relations-scanned:src/a.ts")
            .expect("receipt");
        assert_eq!(receipt.body, content_fingerprint(text.as_bytes()));
    }

    #[test]
    fn source_never_claims_rust() {
        // The point of a separate source: a TypeScript symbol recorded as
        // `rust` would be a lie every downstream report would repeat.
        let obs = symbols(Lang::TypeScript, "src/a.ts", "function f(): void {}\n");
        assert!(obs.iter().all(|o| o.source.0 == "typescript"));
        let obs = symbols(Lang::Python, "pkg/b.py", "def f():\n    pass\n");
        assert!(obs.iter().all(|o| o.source.0 == "python"));
    }

    #[test]
    fn unparsable_source_yields_no_evidence_and_no_receipt() {
        // Broken input must not look like "this file is empty": the missing
        // receipt is exactly how a caller tells those apart.
        let obs = symbols(Lang::TypeScript, "src/a.ts", "function ((( {");
        assert_eq!(calls(&obs, "typescript"), Vec::<String>::new());
        assert!(!subjects(&obs, "typescript").contains(&"relations-scanned:src/a.ts".to_string()));
    }

    #[test]
    fn duplicate_calls_collapse() {
        let text = "function helper(): void {}\nexport function caller(): void {\n  helper();\n  helper();\n  helper();\n}\n";
        let obs = symbols(Lang::TypeScript, "src/a.ts", text);
        assert_eq!(
            calls(&obs, "typescript"),
            vec!["rel|CALLS|src/a.ts::caller|helper".to_string()]
        );
    }

    #[test]
    fn go_records_functions_types_imports_calls_and_withholds() {
        // The compact: definitions (`fn`/`type`), imports (`fmt`, `errors`),
        // bare repo calls (`helper`), qualified import calls (`fmt.Println`,
        // `errors.New`) — plus the two withholdings a type-checker would need:
        // method dispatch on a local receiver (`s.run`) and language builtins
        // (`len`). A `type` statement that is only an alias still names a type.
        let text = r#"package main

import "fmt"
import "errors"

func helper() {}
func (s service) run() {}
type service struct{}
type result = int

func caller() {
    s := service{}
    s.run()
    helper()
    fmt.Println("x")
    errors.New("boom")
    len([]int{1})
}
"#;
        let obs = symbols(Lang::Go, "file.go", text);
        let s = subjects(&obs, "go");
        assert!(s.iter().any(|x| x.ends_with(":fn helper")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":fn run")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":type service")), "{s:?}");
        assert!(s.iter().any(|x| x.ends_with(":type result")), "{s:?}");
        assert!(s.contains(&"rel|IMPORTS|file.go|fmt".to_string()), "{s:?}");
        assert!(
            s.contains(&"rel|IMPORTS|file.go|errors".to_string()),
            "{s:?}"
        );
        let c = calls(&obs, "go");
        assert!(
            c.contains(&"rel|CALLS|file.go::caller|helper".to_string()),
            "{c:?}"
        );
        assert!(
            c.contains(&"rel|CALLS|file.go::caller|fmt.Println".to_string()),
            "{c:?}"
        );
        assert!(
            c.contains(&"rel|CALLS|file.go::caller|errors.New".to_string()),
            "{c:?}"
        );
        // Method dispatch on a local receiver and a builtin are NOT repo callers.
        assert!(!c.iter().any(|x| x.ends_with("|s.run")), "{c:?}");
        assert!(!c.iter().any(|x| x.ends_with("|len")), "{c:?}");
    }

    #[test]
    fn go_language_of_and_source() {
        assert_eq!(language_of("svc/main.go"), Some(Lang::Go));
        assert_eq!(language_of("main.rs"), None);
        assert_eq!(Lang::Go.source(), "go");
    }
}

/// Comment-derived knowledge facts for a tree-sitter-parsed file.
///
/// Walks `comment` / `line_comment` / `block_comment` / `doc_comment` nodes and
/// emits one `doc:{rel}::{lineno}` observation per comment. These project to
/// `document:` entities (see `physis_query::engine`) — a lower grade than
/// `symbol:`, so doc-derived knowledge is retrievable but never treated as a
/// definition. Only invoked when `DiscoverConfig::doc_comments` opts in; the
/// default scan is unchanged, so the HUD `graph.txt` golden is unaffected.
pub fn docs(lang: Lang, rel: &str, text: &str) -> Vec<Observation> {
    let Some(tree) = lang.parse(rel, text) else {
        return Vec::new();
    };
    let actor = format!("scan_{}_docs", lang.label());
    let bytes = text.as_bytes();
    let root = tree.root_node();
    let mut out = Vec::new();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            continue;
        }
        if is_comment_node(node.kind()) {
            let lineno = node.start_position().row + 1;
            out.push(
                Observation::new("doc", format!("doc:{rel}::{lineno}"))
                    .with_body(strip_comment_text(&n_text(node, bytes)))
                    .by(actor.clone()),
            );
        }
        for child in node.children(&mut cursor) {
            stack.push(child);
        }
    }
    out.sort_by(|a, b| a.subject.cmp(&b.subject));
    out
}

/// True for any comment node kind across the TS/Python/Go grammars.
fn is_comment_node(kind: &str) -> bool {
    kind.contains("comment")
}

/// Drop the leading `//`, `#`, `/* */` or `*` of a comment into plain prose.
fn strip_comment_text(raw: &str) -> String {
    let t = raw.trim();
    let inner = t
        .strip_prefix("/*")
        .and_then(|r| r.strip_suffix("*/"))
        .or_else(|| t.strip_prefix("//"))
        .or_else(|| t.strip_prefix('#'))
        .unwrap_or(t);
    let inner = inner.strip_prefix('*').unwrap_or(inner);
    inner
        .strip_prefix(' ')
        .unwrap_or(inner)
        .trim_end()
        .to_string()
}

#[cfg(test)]
mod doc_tests {
    use super::*;

    const TS: &str = "// a line comment\n\
/* a block comment */\n\
function f() {}\n\
// trailing\n";

    #[test]
    fn ts_docs_emits_one_fact_per_comment_node() {
        let docs = docs(Lang::TypeScript, "src/a.ts", TS);
        let subjects: Vec<&str> = docs.iter().map(|o| o.subject.as_str()).collect();
        assert_eq!(
            subjects,
            &["doc:src/a.ts::1", "doc:src/a.ts::2", "doc:src/a.ts::4"],
            "one doc observation per comment, keyed by start line"
        );
        // `function f() {}` is a def, not a comment — no spurious doc fact.
        assert!(!subjects.iter().any(|s| s.ends_with("::3")));
        assert_eq!(docs[0].body, "a line comment");
        assert_eq!(docs[1].body, "a block comment");
    }

    #[test]
    fn py_docs_emits_comment_facts() {
        let code = "# module-level comment\n\ndef f():\n    pass\n";
        let docs = docs(Lang::Python, "src/a.py", code);
        let subjects: Vec<&str> = docs.iter().map(|o| o.subject.as_str()).collect();
        assert_eq!(
            subjects,
            &["doc:src/a.py::1"],
            "only the `#` comment becomes a doc fact"
        );
        assert_eq!(docs[0].body, "module-level comment");
    }

    #[test]
    fn go_docs_emits_comment_facts() {
        let code = "// a doc comment in Go\npackage main\n";
        let docs = docs(Lang::Go, "src/a.go", code);
        assert_eq!(
            docs.iter().map(|o| o.subject.as_str()).collect::<Vec<_>>(),
            &["doc:src/a.go::1"]
        );
        assert!(docs.iter().all(|o| o.source.0 == "doc"));
    }

    #[test]
    fn docs_never_panics_on_garbage_input() {
        // A non-program still parses structurally; the contract is: no panic,
        // and every emitted fact is labelled `doc` (never leaked into a real
        // language source).
        let docs = docs(Lang::Go, "x.go", "totally not go { {");
        assert!(docs.iter().all(|o| o.source.0 == "doc"));
    }
}
