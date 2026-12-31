import unittest
from slug import slugify
class H(unittest.TestCase):
    def test(self):
        self.assertEqual(slugify("  Hello,  World! "), "hello-world")
        self.assertEqual(slugify("Ünïcödé text"), "unicode-text")
        self.assertEqual(slugify("a--b__c"), "a-b-c")
        self.assertEqual(slugify("---"), "")
