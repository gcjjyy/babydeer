"""Run with python3 -B scripts/interop/test_corpus.py."""
import os
from pathlib import Path
import tempfile
import unittest

from corpus import tree, verify_tree, write_tree


class ReaderOutput(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / "case"
        self.expected = tree("egg-store")
        write_tree(self.root, self.expected)
        self.marker = self.root / "아기사슴" / "case.txt"

    def reject(self):
        with self.assertRaises(ValueError):
            verify_tree(self.root, self.expected)

    def test_files_are_bound_to_the_case(self):
        verify_tree(self.root, self.expected)
        self.marker.write_bytes(b"alz-store\n")
        self.reject()

    def test_missing_empty_folder(self):
        (self.root / "아기사슴" / "빈 폴더").rmdir()
        self.reject()

    def test_extra_file(self):
        (self.root / "unexpected").touch()
        self.reject()

    def test_symlink_to_an_identical_tree(self):
        other = self.root.parent / "outside"
        (self.root / "아기사슴").rename(other)
        try:
            (self.root / "아기사슴").symlink_to(other, target_is_directory=True)
        except OSError as error:
            self.skipTest(str(error))
        self.reject()

    def test_hard_link_to_an_identical_file(self):
        try:
            os.link(self.marker, self.root.parent / "outside")
        except OSError as error:
            self.skipTest(str(error))
        self.reject()


if __name__ == "__main__":
    unittest.main()
