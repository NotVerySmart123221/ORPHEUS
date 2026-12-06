"""Validation tests for sprint/rifle wire write contracts."""

import sys
import unittest
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))
from check_sprint_wire import validate_writes


class ValidateWritesTests(unittest.TestCase):
    def test_boolean_value_is_rejected(self):
        observed = [(1, 37, (True, ()), 0)]
        with self.assertRaisesRegex(ValueError, "^699 type or bindings$"):
            validate_writes(observed, 1, 37, [(1, ())])

    def test_non_empty_bindings_are_rejected(self):
        observed = [(1, 37, (1, (1,)), 0)]
        with self.assertRaisesRegex(ValueError, "^699 type or bindings$"):
            validate_writes(observed, 1, 37, [(1, (1,))])

    def test_rifle_reload_requires_boolean_not_integer(self):
        with self.assertRaisesRegex(ValueError, "^51 type or bindings$"):
            validate_writes([(1, 0x254, (1, ()), 0)], 1, 0x254, [(True, ())], 51, bool)

    def test_rifle_missing_ammo_write_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "^53 writes$"):
            validate_writes([], 1, 0x254, [(29, ())], 53, int)

    def test_rifle_duplicate_reload_write_is_rejected(self):
        observed = [(1, 0x254, (True, ()), 0), (1, 0x254, (False, ()), 7)]
        with self.assertRaisesRegex(ValueError, "^duplicate 51 write$"):
            validate_writes(observed, 1, 0x254, [(True, ())], 51, bool)


if __name__ == "__main__":
    unittest.main()
