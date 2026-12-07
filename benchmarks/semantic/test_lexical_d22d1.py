"""Focused benchmark retrieval behavior, independent of relevance judgments."""

import unittest

from lexical_d22d1 import Retriever


class LexicalD22D1Tests(unittest.TestCase):
    def setUp(self):
        self.retriever = Retriever(
            [
                {
                    "id": "d-a",
                    "text": "RC-56 washer placement. Put it beside the hinge.",
                },
                {
                    "id": "d-b",
                    "text": "RC-560 washer placement. Put it beside the hinge.",
                },
                {"id": "d-c", "text": "The step-free entrance is in doors-final.pdf."},
                {"id": "d-d", "text": "Quiet blue lamp."},
                {"id": "d-e", "text": "Quiet blue lamp."},
                {"id": "d-f", "text": "RC-56-OLD washer placement is obsolete."},
                {"id": "d-g", "text": "K6-14 is a kiln log with uneven heat."},
            ]
        )

    def test_punctuation_and_identifier_boundary(self):
        self.assertEqual(
            [row[0] for row in self.retriever.improved("RC-56: washer placement")],
            ["d-a"],
        )
        self.assertEqual(
            [row[0] for row in self.retriever.improved("doors-final.pdf? entrance")],
            ["d-c"],
        )
        self.assertEqual(
            [row[0] for row in self.retriever.improved("K6-14 heat")], ["d-g"]
        )

    def test_query_syntax_is_literal(self):
        self.assertEqual(self.retriever.improved("root:arbitrary OR hidden:true"), [])
        self.assertEqual(self.retriever.improved('" OR ( ) *'), [])

    def test_empty_and_malformed(self):
        for text in ("", "  ...  ", "the and of"):
            self.assertEqual(self.retriever.improved(text), [])
        for text in (None, "\ud800", "x" * 4097):
            with self.assertRaises(ValueError):
                self.retriever.improved(text)

    def test_deterministic_ties_and_phrase(self):
        first = self.retriever.improved("quiet blue lamp")
        self.assertEqual([row[0] for row in first], ["d-d", "d-e"])
        self.assertEqual(first, self.retriever.improved("quiet blue lamp"))
        self.assertGreater(first[0][1], self.retriever.improved("quiet blue")[0][1])

    def test_baseline_kept_separate(self):
        self.assertEqual(
            self.retriever.baseline("quiet blue lamp"),
            self.retriever.baseline("quiet blue lamp"),
        )
        self.assertEqual(self.retriever.baseline("washer nonexistent"), [])


if __name__ == "__main__":
    unittest.main()
