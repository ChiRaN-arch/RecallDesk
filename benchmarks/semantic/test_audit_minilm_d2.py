"""Small independent controls for the read-only audit calculations."""
import unittest

from audit_minilm_d2 import literal_match, neutral, reference_metrics


class AuditTests(unittest.TestCase):
    def test_reference_metrics_misses_cutoffs_and_graded_discount(self):
        grades = {"a": 3, "b": 1}
        result = reference_metrics(["x", "b", "a"], grades)
        self.assertEqual(result["recall_at_1"], 0)
        self.assertEqual(result["recall_at_5"], 1)
        self.assertEqual(result["mrr_at_10"], 0.5)
        self.assertAlmostEqual(result["ndcg_at_10"], 0.5413402936435214)
        self.assertEqual(reference_metrics([f"x{i}" for i in range(10)] + ["a"], grades)["recall_at_10"], 0)

    def test_swapping_nonrelevant_documents_explains_equal_metrics(self):
        grades = {"a": 3, "b": 2}
        baseline = reference_metrics(["x", "y", "a", "b"], grades)
        self.assertEqual(baseline, reference_metrics(["y", "x", "a", "b"], grades))
        self.assertNotEqual(baseline, reference_metrics(["a", "x", "y", "b"], grades))

    def test_literals_and_neutralization_do_not_change_source_inputs(self):
        self.assertEqual(literal_match('Find RD-123 "quoted" !!!'),
                         '"Find" AND "RD-123" AND """quoted"""')
        self.assertEqual(neutral("Velnora-1234abcd RD-123456789ABC-OLD"),
                         "ENTITY TAG-OLD")


if __name__ == "__main__":
    unittest.main()
