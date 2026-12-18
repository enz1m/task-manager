"""Run with the English CPU performance view open and at least one sample."""

import re
import unittest

import pyatspi


def descendants(node):
    yield node
    for child in node:
        yield from descendants(child)


class Performance(unittest.TestCase):
    def test_usage_readings_do_not_trigger_progress_announcements(self):
        windows = [
            window
            for app in pyatspi.Registry.getDesktop(0)
            for window in app
            if window.name == "Task Manager"
        ]
        self.assertEqual(len(windows), 1)
        nodes = [(n.getRoleName(), n.name) for n in descendants(windows[0])]
        labels = [name.strip("\u2068\u2069") for role, name in nodes if role == "label"]
        start = labels.index("Utilization per logical processor")
        self.assertIn("CPU", labels[:start])
        for readings in (labels[:start], labels[start + 1 :]):
            self.assertTrue(
                any(re.search(r"\d+%", name) for name in readings), readings
            )
        self.assertFalse([n for n in nodes if n[0] == "progress bar"])


if __name__ == "__main__":
    unittest.main()
