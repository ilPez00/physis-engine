"""Unit tests for the workspace contract mirror (no terminal, no engine)."""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

import workspace


class WorkspaceSpecTests(unittest.TestCase):
    def test_canonical_machine_spec_validates_and_orders_panes(self) -> None:
        spec = workspace.machine_investigation()
        self.assertEqual(spec.validate(), [])
        self.assertEqual(
            spec.pane_views(),
            [
                "geography",
                "machine.inspector",
                "machine.dependencies",
                "evidence.timeline",
                "operations.available",
            ],
        )

    def test_unknown_view_refuses_the_spec_and_names_it(self) -> None:
        spec = workspace.machine_investigation()
        broken = workspace.WorkspaceSpec(
            id=spec.id,
            title=spec.title,
            focus_source=spec.focus_source,
            root=workspace.Split(
                direction="vertical",
                ratio_permille=500,
                children=(workspace.Pane("mindmeld", "focus"),
                          workspace.Pane("geography", "focus")),
            ),
            dock=spec.dock,
        )
        refusals = broken.validate()
        self.assertTrue(any("mindmeld" in r for r in refusals), refusals)

    def test_every_offender_is_reported_at_once(self) -> None:
        spec = workspace.WorkspaceSpec(
            id="  ",
            title="x",
            focus_source="",
            root=workspace.Split(
                direction="horizontal",
                ratio_permille=0,
                children=(workspace.Pane("geography", "focus"),),
            ),
        )
        refusals = spec.validate()
        self.assertTrue(any("workspace id" in r for r in refusals), refusals)
        self.assertTrue(any("focus source" in r for r in refusals), refusals)
        self.assertTrue(any("ratio 0" in r for r in refusals), refusals)
        self.assertTrue(any("fewer than two" in r for r in refusals), refusals)

    def test_empty_binding_is_refused(self) -> None:
        spec = workspace.WorkspaceSpec(
            id="x", title="x", focus_source="focus",
            root=workspace.Split(
                direction="horizontal", ratio_permille=500,
                children=(workspace.Pane("geography", "  "),
                          workspace.Pane("machine.inspector", "focus")),
            ),
        )
        self.assertTrue(any("empty binding" in r for r in spec.validate()))

    def test_json_round_trip_is_stable(self) -> None:
        spec = workspace.machine_investigation()
        again = workspace.WorkspaceSpec.from_json(json.loads(json.dumps(spec.to_json())))
        self.assertEqual(again, spec)

    def test_instance_restores_selection_and_drops_unknown_focus(self) -> None:
        spec = workspace.machine_investigation()
        inst = workspace.WorkspaceInstance.restore(
            spec, ["machine:omo"], focused_pane="nope", world_revision="rev-42")
        self.assertEqual(inst.spec_id, "machine-investigation")
        self.assertEqual(inst.selection, ("machine:omo",))
        self.assertIsNone(inst.focused_pane)
        self.assertEqual(inst.world_revision, "rev-42")

    def test_instance_save_and_load(self) -> None:
        spec = workspace.machine_investigation()
        inst = workspace.WorkspaceInstance.restore(spec, ["machine:air"],
                                                   "machine.inspector", "rev-7")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "workspace.json"
            workspace.save_instance(path, inst)
            loaded = workspace.WorkspaceInstance.from_json(json.loads(path.read_text()))
        self.assertEqual(loaded, inst)


class SubscriptionVocabularyTests(unittest.TestCase):
    """The workspace-contract slice: bindings and behaviours are refused,
    never silently rendered wrong; focus derives from selection or says
    UNVERIFIABLE."""

    def test_canonical_bindings_all_inside_the_vocabulary(self) -> None:
        spec = workspace.machine_investigation()
        # the canonical spec must keep validating after the vocabulary landed
        self.assertEqual(spec.validate(), [])

    def test_unknown_binding_refuses_and_names_it(self) -> None:
        spec = workspace.machine_investigation()
        broken = workspace.WorkspaceSpec(
            id=spec.id, title=spec.title, focus_source=spec.focus_source,
            root=workspace.Pane(view="geography", binding="focsu"), dock=())
        refusals = spec_validate(broken)
        self.assertEqual(len(refusals), 1, refusals)
        self.assertIn("binds to `focsu`", refusals[0])
        self.assertIn("subscription vocabulary", refusals[0])

    def test_focus_dot_alone_binds_to_nothing(self) -> None:
        self.assertFalse(workspace.binding_is_known("focus."))
        self.assertTrue(workspace.binding_is_known("focus.location"))
        self.assertTrue(workspace.binding_is_known("focus"))
        self.assertTrue(workspace.binding_is_known("selection"))
        self.assertTrue(workspace.binding_is_known("world"))
        self.assertFalse(workspace.binding_is_known(""))

    def test_unknown_behaviour_refuses_with_the_set(self) -> None:
        spec = workspace.machine_investigation()
        broken = workspace.WorkspaceSpec(
            id=spec.id, title=spec.title, focus_source=spec.focus_source,
            root=workspace.Pane(
                view="geography", binding="focus.location",
                behaviour="folow"), dock=())
        refusals = spec_validate(broken)
        self.assertEqual(len(refusals), 1, refusals)
        self.assertIn("behaviour `folow`", refusals[0])
        self.assertIn("follow", refusals[0])

    def test_behaviour_round_trips_through_json(self) -> None:
        spec = workspace.machine_investigation()
        pinned = workspace.WorkspaceSpec(
            id=spec.id, title=spec.title, focus_source=spec.focus_source,
            root=spec.root,
            dock=(workspace.PaneBinding(
                view="evidence.timeline", binding="focus",
                behaviour="pinned"),))
        again = workspace.WorkspaceSpec.from_json(
            json.loads(json.dumps(pinned.to_json())))
        self.assertEqual(again, pinned)
        self.assertEqual(again.dock[0].behaviour, "pinned")
        # default stays follow when the field is absent (older specs read)
        legacy = {"view": "evidence.timeline", "binding": "focus"}
        from_json = workspace.WorkspaceSpec.from_json(
            {"id": "w", "title": "t", "focus_source": "current_selection",
             "root": {"node": "pane", **legacy}, "dock": []})
        self.assertEqual(from_json.root.behaviour, "follow")


class FocusResolutionTests(unittest.TestCase):
    def test_focus_is_the_first_selection_element(self) -> None:
        spec = workspace.machine_investigation()
        inst = workspace.WorkspaceInstance.restore(
            spec, ["machine:air", "machine:omo"])
        self.assertEqual(inst.resolve_focus(spec), "machine:air")

    def test_empty_selection_is_unverifiable_not_fabricated(self) -> None:
        spec = workspace.machine_investigation()
        inst = workspace.WorkspaceInstance.restore(spec, [])
        focus = inst.resolve_focus(spec)
        self.assertIn("UNVERIFIABLE", focus)
        self.assertIn("no selection", focus)

    def test_unknown_focus_source_is_unverifiable(self) -> None:
        spec = workspace.machine_investigation()
        odd = workspace.WorkspaceSpec(
            id=spec.id, title=spec.title, focus_source="vibes", root=spec.root,
            dock=spec.dock)
        inst = workspace.WorkspaceInstance.restore(odd, ["machine:air"])
        self.assertIn("UNVERIFIABLE", inst.resolve_focus(odd))
        self.assertIn("vibes", inst.resolve_focus(odd))


def spec_validate(spec: workspace.WorkspaceSpec) -> list[str]:
    return spec.validate()


if __name__ == "__main__":
    unittest.main()
