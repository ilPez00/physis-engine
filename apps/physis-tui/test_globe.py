"""Unit tests for the Braille globe (no terminal, no engine)."""

from __future__ import annotations

import unittest

import globe


def feature(subject: str, lat, lon, kind: str = "machine") -> globe.Feature:
    return globe.Feature(subject=subject, kind=kind, lat=lat, lon=lon)


class ProjectionTests(unittest.TestCase):
    def test_center_of_empty_globe_is_visible_at_origin(self) -> None:
        x, y, z = globe.orthographic(0, 0)
        self.assertAlmostEqual(x, 0.0, places=6)
        self.assertAlmostEqual(y, 0.0, places=6)
        self.assertAlmostEqual(z, 1.0, places=6)

    def test_east_point_moves_right_and_rotates_away(self) -> None:
        x, _, z = globe.orthographic(0, 90)
        self.assertGreater(x, 0.99)
        self.assertAlmostEqual(z, 0.0, places=6)
        _, _, hidden = globe.orthographic(0, 0, yaw_deg=180)
        self.assertLess(hidden, 0.0)

    def test_pitch_centres_a_northern_point(self) -> None:
        _, y, _ = globe.orthographic(45, 0)
        self.assertGreater(y, 0.0)
        # Pitch 45 puts 45N/0E at the centre of the visible disc.
        x, tilted, z = globe.orthographic(45, 0, pitch_deg=45)
        self.assertAlmostEqual(x, 0.0, places=6)
        self.assertAlmostEqual(tilted, 0.0, places=6)
        self.assertAlmostEqual(z, 1.0, places=6)


class FeatureTests(unittest.TestCase):
    def test_project_payload_keeps_coordinates_and_counts_unmapped(self) -> None:
        features, unmapped = globe.features_from_project({"features": [
            {"subject": "machine:air", "kind": "machine", "lat": 45.4, "lon": 9.2},
            {"subject": "machine:omo", "kind": "machine", "lat": None, "lon": None},
            {"subject": "machine:bad", "kind": "machine", "lat": 999, "lon": 0},
        ]})
        self.assertEqual(len(features), 3)
        self.assertEqual(unmapped, 2)
        self.assertTrue(features[0].placed)
        self.assertFalse(features[1].placed)


class RenderTests(unittest.TestCase):
    def test_globe_renders_braille_and_selected_marker(self) -> None:
        text = globe.render_globe(
            [feature("machine:air", 45.4, 9.2), feature("machine:omo", None, None)],
            unmapped=1, width=80, height=24, selected="machine:air")
        self.assertIn("mapped 1/2", text)
        self.assertIn("selected: machine:air", text)
        self.assertIn("unmapped (1)", text)
        self.assertTrue(any("\u2800" <= ch <= "\u28ff" for ch in text), text)

    def test_small_terminal_degrades_to_a_table(self) -> None:
        text = globe.render_globe([feature("machine:air", 45.4, 9.2)], unmapped=0,
                                  width=30, height=10)
        self.assertIn("geography table", text)
        self.assertIn("machine:air", text)
        self.assertNotIn("\u28ff", text)

    def test_empty_world_is_honest_not_blank(self) -> None:
        text = globe.render_globe([], unmapped=0, width=70, height=20)
        self.assertIn("mapped 0/0", text)
        self.assertIn("selected: none", text)

    def test_nothing_is_placed_without_a_coordinate(self) -> None:
        text = globe.render_globe([feature("machine:omo", None, None)], unmapped=1,
                                  width=70, height=20, selected="machine:omo")
        self.assertIn("no coordinate", text)


if __name__ == "__main__":
    unittest.main()
