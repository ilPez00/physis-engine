# Golden snapshots — reference captures, not CI assertions

These files are **captured reference output** for the `--snapshot --view=`
forms (12 at last count), one file per view.

**They are not byte-asserted by `cargo test`.** `tests/snapshot.rs` asserts
*string containment* (`txt.contains("physis-kernel")`), not byte equality, so
a drifted score line cannot fail the build.

## Why they drift

The snapshot views render live observation state from the workspace:
BM25 scores, entity/relation counts, token budgets. Any commit in this
repository changes those numbers. `overview` in particular prints
`file:<path>` rows with a two-decimal score, so editing a file the default
query matches moves its score by ~0.01.

## Self-reference warning

The `context:`, `overview` and `agent:` captures can move when you rewrite the
golden file itself: the goldens live inside the workspace that the HUD
observes, and BM25 indexes file bodies, so a file whose content is a render
output becomes (weakly) an input to the next render. The renderer is stable —
two consecutive renders with no intervening write are byte-identical, asserted
— but a capture is not a fixed point. Refresh captures once; do not expect a
refreshed file to re-render identically to itself.

The string-containment tests in `snapshot.rs` are unaffected: they assert
structure (`SIGNATURE`, `DIRTY     false`, …), not scores.

## How to refresh

```bash
for v in overview modules setup graph \
         "entity:file:apps/physis-hud/src/main.rs" "notebook:physis" \
         "context:ContextPacket" "agent:opencode improve the budget" settings \
         "scale:file:crates/physis-search/src/context.rs" "editor:file:README.md" \
         "notebook-cells:default"; do
  safe_name=$(echo "$v" | tr -c 'a-zA-Z0-9_.-' '_' | sed 's/_$//')
  ./target/debug/physis-hud --snapshot --view="$v" --path . \
    > "apps/physis-hud/tests/goldens/${safe_name}.txt" 2>/dev/null
done
```

## The real parity gate

Behaviour preservation across a refactor is proven by a **binary-vs-binary
diff on one fixed workspace**, not by these files:

1. build the pre-refactor binary, keep a copy
2. apply the refactor, build again
3. run both against the *same* on-disk workspace
4. `diff` must be empty for all 9 views

That is what was done for PIM-A (S2). A parity test built this way is the
correct gate; these files are a convenience for eyeballing format drift.

## Which of these could ever be compared (measured 2026-10-04)

Checked each capture against a fresh render on this repo:

| Capture | Embeds | Byte-comparable? |
|---|---|---|
| `overview.txt` | observation count, entity/relation totals, revision id, per-crate byte sizes | no |
| `graph.txt` | live world-graph rows | no |
| `modules.txt` | the crate registry — had already gone stale because crates were added, not because rendering changed | no |
| `settings.txt` | whether `./.physis/config.json` exists on the developer's machine | no |
| `notebook_physis.txt` | the graph entries chosen for an ask prompt | no |
| `editor_file_README.md.txt` | one fixed file, deterministic | yes |
| `notebook-cells_default.txt` | the empty state | yes |

So a blanket comparison across all twelve would fail for reasons unrelated to
rendering. Two of them can hold today; the rest cannot, and adding them later
needs the embedding state removed first.

Rendering *behaviour* is covered elsewhere: `tests/snapshot.rs` asserts
structure by string containment, and
`a_goal_cell_renders_its_target_on_the_pane` in `src/tests/render.rs` asserts on
the rendered buffer — the goal's target and scope have to appear in the pane, not
merely in the cell handed to it. That test is proven to fail when the target is
dropped from the renderer.
