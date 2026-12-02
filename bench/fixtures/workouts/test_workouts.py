import unittest

import workouts


class AddTest(unittest.TestCase):
    def test_add_keeps_the_minutes_as_a_number(self):
        self.assertEqual(workouts.add([], "running", "30", "2026-01-05")[0]["minutes"], 30)


if __name__ == "__main__":
    unittest.main()
