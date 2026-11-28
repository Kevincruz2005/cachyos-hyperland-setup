# SPDX-License-Identifier: MIT
"""Synthetic image/controller checks; never capture a screen or write a clipboard."""
import ast
from math import floor, ceil, atan2, cos, sin, pi
import os
import shutil
from datetime import datetime
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

try:
    import cairo
except ImportError:
    cairo = None

ROOT = Path(__file__).resolve().parents[1]
SOURCE = (ROOT / "tools/hypr-screenshot-python").read_text()
tree = ast.parse(SOURCE)
scope = dict(cairo=cairo, floor=floor, ceil=ceil, atan2=atan2, cos=cos, sin=sin,
             pi=pi, os=os, shutil=shutil, datetime=datetime)
import subprocess
scope["subprocess"] = subprocess
keys = ("f", "F", "e", "E", "c", "C", "o", "O", "Return", "KP_Enter", "Escape",
        "z", "Z", "p", "a", "r", "b", "x")
scope["Gdk"] = SimpleNamespace(**{"KEY_" + key: ord(key) if len(key) == 1 else 1000 + i
                                  for i, key in enumerate(keys)},
                                  ModifierType=SimpleNamespace(CONTROL_MASK=1, ALT_MASK=2),
                                  keyval_to_lower=lambda key: ord(chr(key).lower()) if key < 1000 else key)
nodes = [n for n in tree.body if isinstance(n, ast.ClassDef) and
         n.name in ("AnnotationImage", "ScreenshotEditor", "ScreenshotApp")]
exec(compile(ast.Module(body=nodes, type_ignores=[]), "screenshot-editor-tests", "exec"), scope)
AnnotationImage = scope["AnnotationImage"]
ScreenshotApp = scope["ScreenshotApp"]
ScreenshotEditor = scope["ScreenshotEditor"]


@unittest.skipIf(cairo is None, "Raster checks require the desktop's existing python-cairo")
class RasterEdits(unittest.TestCase):
    def fixture(self, width=120, height=80):
        surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, width, height)
        cr = cairo.Context(surface)
        cr.set_source_rgb(1, 1, 1)
        cr.paint()
        for x in range(0, width, 4):
            cr.set_source_rgb(0, 0, 0)
            cr.rectangle(x, 0, 2, height)
            cr.fill()
        return surface

    def data(self, surface):
        surface.flush()
        return bytes(surface.get_data())

    def pixel(self, surface, x, y):
        surface.flush()
        offset = y * surface.get_stride() + x * 4
        return bytes(surface.get_data()[offset:offset + 4])

    def test_edits_leave_original_and_outside_pixels_unchanged_and_undo_exactly(self):
        for tool in ("pen", "arrow", "rectangle", "blur", "cover"):
            with self.subTest(tool=tool):
                source = self.fixture()
                before = self.data(source)
                image = AnnotationImage(source)
                self.assertTrue(image.apply(tool, [(30, 25), (70, 50)]))
                self.assertEqual(self.data(source), before)
                self.assertNotEqual(self.data(image.surface), before)
                self.assertEqual(self.pixel(image.surface, 0, 0), self.pixel(source, 0, 0))
                self.assertTrue(image.undo())
                self.assertEqual(self.data(image.surface), before)
                self.assertEqual(image.history_bytes, 0)
                self.assertFalse(image.undo())

    def test_cover_is_opaque_and_has_no_side_effect_outside_selected_rectangle(self):
        source = self.fixture()
        image = AnnotationImage(source)
        image.apply("cover", [(20, 10), (60, 40)])
        for y in range(80):
            for x in range(120):
                expected = b"\0\0\0\xff" if 20 <= x < 60 and 10 <= y < 40 else self.pixel(source, x, y)
                self.assertEqual(self.pixel(image.surface, x, y), expected)

    def test_blur_softens_high_frequency_detail_without_adding_transparency(self):
        image = AnnotationImage(self.fixture())
        image.apply("blur", [(20, 10), (100, 70)])
        samples = [self.pixel(image.surface, x, 40) for x in range(25, 95)]
        self.assertTrue(all(pixel[3] == 255 for pixel in samples))
        self.assertLess(max(p[0] for p in samples) - min(p[0] for p in samples), 100)
        self.assertTrue(any(30 < pixel[0] < 225 for pixel in samples))

    def test_multiple_steps_undo_in_order(self):
        image = AnnotationImage(self.fixture())
        original = self.data(image.surface)
        image.apply("cover", [(20, 20), (40, 40)])
        first = self.data(image.surface)
        image.apply("arrow", [(50, 25), (90, 55)])
        image.undo()
        self.assertEqual(self.data(image.surface), first)
        image.undo()
        self.assertEqual(self.data(image.surface), original)

    def test_reverse_drag_clamps_to_image_and_zero_area_is_ignored(self):
        image = AnnotationImage(self.fixture())
        self.assertTrue(image.apply("cover", [(60, 40), (-30, -10)]))
        self.assertEqual(self.pixel(image.surface, 1, 1), b"\0\0\0\xff")
        self.assertFalse(image.apply("blur", [(50, 50), (50, 50)]))
        self.assertFalse(image.apply("unknown", [(1, 1), (10, 10)]))

    def test_undo_memory_and_count_are_bounded(self):
        image = AnnotationImage(self.fixture())
        image.HISTORY_BYTES = 3200
        image.HISTORY_COUNT = 3
        for _ in range(25):
            image.apply("cover", [(10, 10), (30, 30)])
            self.assertLessEqual(image.history_bytes, image.HISTORY_BYTES)
            self.assertLessEqual(len(image.history), image.HISTORY_COUNT)
        before = self.data(image.surface)
        with self.assertRaises(ValueError):
            image.apply("cover", [(0, 0), (120, 80)])
        self.assertEqual(self.data(image.surface), before)

    def test_flattened_png_preserves_full_resolution(self):
        image = AnnotationImage(self.fixture(1920, 1080))
        image.apply("pen", [(1500, 900), (1850, 1000)])
        with tempfile.TemporaryDirectory() as root:
            dest = Path(root) / "edited.png"
            image.surface.write_to_png(str(dest))
            loaded = cairo.ImageSurface.create_from_png(str(dest))
            self.assertEqual((loaded.get_width(), loaded.get_height()), (1920, 1080))
            self.assertEqual(self.data(loaded), self.data(image.surface))


class EditorControls(unittest.TestCase):
    def test_coordinate_mapping_includes_letterboxing_and_fractional_scale(self):
        editor = ScreenshotEditor.__new__(ScreenshotEditor)
        editor.image = SimpleNamespace(width=1920, height=1080)
        editor.area = Mock()
        editor.area.get_width.return_value = 1000
        editor.area.get_height.return_value = 500
        scale, ox, oy = editor.geometry()
        self.assertIsNone(editor.image_point(0, 200))
        self.assertEqual(editor.image_point(ox, oy), (0, 0))
        x, y = editor.image_point(ox + 1920 * scale, oy + 1080 * scale)
        self.assertAlmostEqual(x, 1920)
        self.assertAlmostEqual(y, 1080)
        self.assertEqual(editor.image_point(-100, 1000, clamp=True), (0, 1080))

    def app(self, phase="EDIT"):
        app = ScreenshotApp.__new__(ScreenshotApp)
        app.phase = phase
        app.editor = Mock()
        app.start_edit = Mock()
        app.finish_edit = Mock()
        app.action_save = Mock()
        app.action_copy = Mock()
        return app

    def test_edit_shortcut_only_starts_after_capture(self):
        for phase in ("CROP", "DECIDE"):
            app = self.app(phase)
            app.on_key_pressed(None, scope["Gdk"].KEY_e, 0, 0)
            self.assertEqual(app.start_edit.call_count, int(phase == "DECIDE"))

    def test_edit_enter_applies_without_saving_and_escape_only_discards_edits(self):
        app = self.app()
        app.on_key_pressed(None, scope["Gdk"].KEY_Return, 0, 0)
        app.finish_edit.assert_called_once_with(True)
        app.action_save.assert_not_called()
        app.finish_edit.reset_mock()
        app.on_key_pressed(None, scope["Gdk"].KEY_Escape, 0, 0)
        app.finish_edit.assert_called_once_with(False)

    def test_keyboard_tools_and_ctrl_z(self):
        app = self.app()
        for key, tool in (("p", "pen"), ("a", "arrow"), ("r", "rectangle"),
                          ("b", "blur"), ("x", "cover")):
            self.assertTrue(app.on_key_pressed(None, scope["Gdk"].__dict__["KEY_" + key], 0, 0))
            app.editor.set_tool.assert_called_with(tool)
        self.assertTrue(app.on_key_pressed(None, scope["Gdk"].KEY_z, 0, 1))
        app.editor.undo.assert_called_once()

    @unittest.skipIf(cairo is None, "PNG route fixtures require python-cairo")
    def test_copy_and_save_use_flattened_edited_image(self):
        for action in ("action_copy", "action_save"):
            with tempfile.TemporaryDirectory() as root:
                app = self.app("DECIDE")
                delattr(app, action)
                app.crop_w, app.crop_h = 120, 80
                app.cropped_png = str(Path(root) / "edited.png")
                app.notify = Mock()
                app.cleanup_and_quit = Mock()
                image = AnnotationImage(RasterEdits().fixture())
                image.apply("cover", [(10, 10), (70, 50)])
                image.surface.write_to_png(app.cropped_png)
                expected = Path(app.cropped_png).read_bytes()
                copies = []
                def copy(args, **kwargs):
                    self.assertEqual(args, ["wl-copy", "--type", "image/png"])
                    copies.append(kwargs["stdin"].read())
                save_dir = Path(root) / "saved"
                with patch.object(subprocess, "run", side_effect=copy), \
                        patch.object(os.path, "expanduser", return_value=str(save_dir)):
                    getattr(app, action)()
                self.assertEqual(copies, [expected])
                if action == "action_save":
                    saved = list(save_dir.glob("*.png"))
                    self.assertEqual(len(saved), 1)
                    self.assertEqual(saved[0].read_bytes(), expected)
                app.cleanup_and_quit.assert_called_once()

    @unittest.skipIf(cairo is None, "Atomic PNG fixture requires python-cairo")
    def test_failed_apply_retains_original_and_editor_for_retry(self):
        with tempfile.TemporaryDirectory() as root:
            app = self.app()
            del app.finish_edit
            app.cropped_png = str(Path(root) / "capture.png")
            Path(app.cropped_png).write_bytes(b"original fixture")
            app.editor.image.surface.write_to_png.side_effect = OSError("Disk full")
            app.finish_edit(True)
            self.assertEqual(Path(app.cropped_png).read_bytes(), b"original fixture")
            self.assertEqual(app.phase, "EDIT")
            self.assertIsNotNone(app.editor)
            app.editor.status.set_label.assert_called_once()

    @unittest.skipIf(cairo is None, "Atomic PNG fixture requires python-cairo")
    def test_discard_does_not_write_and_apply_writes_exact_edited_pixels(self):
        for apply in (False, True):
            with tempfile.TemporaryDirectory() as root:
                app = self.app()
                # Exercise the real finish_edit method, not the mock on this fixture.
                del app.finish_edit
                image = AnnotationImage(RasterEdits().fixture())
                app.cropped_png = str(Path(root) / "capture.png")
                image.surface.write_to_png(app.cropped_png)
                before = Path(app.cropped_png).read_bytes()
                image.apply("cover", [(10, 10), (60, 50)])
                app.editor.image = image
                app.overlay = Mock()
                app.decision_card = Mock()
                app.show_decision_card = Mock()
                app.finish_edit(apply)
                self.assertEqual(app.phase, "DECIDE")
                self.assertIsNone(app.editor)
                self.assertEqual(Path(app.cropped_png).read_bytes() == before, not apply)
                self.assertFalse(Path(app.cropped_png + ".pending").exists())
                app.show_decision_card.assert_called_once()


if __name__ == "__main__":
    unittest.main()
