//! P12: agent exposes the federation registry as an object-kind tool.

#[test]
fn agent_tools_include_modules_catalog() {
    let names: Vec<&str> = physis_agent::TOOLS.iter().map(|(n, _)| *n).collect();
    assert!(
        names.contains(&"physis.modules"),
        "agent must expose physis.modules; got {names:?}"
    );
}

#[test]
fn agent_modules_lists_registry_organisms() {
    // No Runtime needed: registry is process-global. modules() is the same
    // shape agents would call.
    let reg = physis_registry::registry();
    let ids: Vec<&str> = reg.modules().map(|m| m.id.as_str()).collect();
    assert!(
        ids.contains(&"physis-world"),
        "missing world shell: {ids:?}"
    );
    assert!(
        ids.contains(&"physis-embeddings"),
        "missing quarry placeholder: {ids:?}"
    );
}

#[test]
fn agent_navigate_resolves_module_to_quarry_home() {
    use physis_agent::navigate;
    use physis_runtime::Runtime;
    // Runtime is required by the tool signature; registry is process-global,
    // so an empty throwaway snapshot is sufficient to exercise the lookup path.
    let rt = Runtime::load(std::path::Path::new(".")).expect("runtime loads");
    let res = navigate(&rt, "module:physis-world");
    assert_eq!(res.tool, "physis.navigate");
    assert!(
        res.items
            .iter()
            .any(|i| i.contains("quarry: @ https://github.com/ilPez00/physis-core")),
        "got: {res:?}"
    );
}
