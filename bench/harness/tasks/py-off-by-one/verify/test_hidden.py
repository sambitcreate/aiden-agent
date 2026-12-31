import unittest
from pager import paginate, page_count

class Hidden(unittest.TestCase):
    def test_pages(self):
        xs = list(range(10))
        self.assertEqual(paginate(xs, 1, 3), [0, 1, 2])
        self.assertEqual(paginate(xs, 2, 3), [3, 4, 5])
        self.assertEqual(paginate(xs, 4, 3), [9])
        self.assertEqual(paginate(xs, 5, 3), [])
    def test_count(self):
        self.assertEqual(page_count(list(range(10)), 3), 4)
        self.assertEqual(page_count([], 3), 0)
    def test_errors(self):
        with self.assertRaises(ValueError):
            paginate([1], 0, 1)
