"""Focused D.3.A rank fusion and selection boundary tests."""

import math
import unittest

import benchmark as bench
import hybrid_d22d3a as hybrid


class HybridD22D3ATests(unittest.TestCase):
    def test_normalizes_duplicate_scores_ties_and_missing_queries(self):
        run = {
            "schema_version": bench.RUN_SCHEMA,
            "dataset_sha256": "fixture",
            "system": "branch",
            "rankings": [
                {
                    "query_id": "q-a",
                    "results": [
                        {"document_id": "d-b", "score": 0.1},
                        {"document_id": "d-b", "score": 0.8},
                        {"document_id": "d-a", "score": 0.8},
                    ],
                }
            ],
        }
        normalized, duplicates = hybrid.normalize_run(
            run, {"q-a", "q-b"}, {"d-a", "d-b"}, "fixture"
        )
        self.assertEqual(duplicates, 1)
        self.assertEqual(normalized["q-a"], [("d-a", 0.8), ("d-b", 0.8)])
        self.assertEqual(normalized["q-b"], [])
        run["rankings"][0]["results"][0]["score"] = math.inf
        with self.assertRaises(bench.BenchmarkError):
            hybrid.normalize_run(run, {"q-a"}, {"d-a", "d-b"}, "fixture")

    def test_rrf_union_missing_branch_and_deterministic_ties(self):
        lexical = [("d-b", 1.0)]
        semantic = [("d-a", 1.0)]
        self.assertEqual(
            hybrid.fuse(lexical, semantic, 1, 1),
            [("d-a", 1 / 61), ("d-b", 1 / 61)],
        )
        self.assertEqual(hybrid.fuse([], semantic, 1, 2), [("d-a", 2 / 61)])
        self.assertEqual(hybrid.fuse([], [], 1, 1), [])

    def test_identifier_guard_uses_query_text_and_empty_fallback(self):
        lexical = [("d-literal", 1.0)]
        semantic = [("d-semantic", 1.0)]
        self.assertEqual(
            hybrid.guarded_fuse("RC-56 washer", lexical, semantic, 1, 2, True),
            lexical,
        )
        self.assertEqual(
            hybrid.guarded_fuse("washer placement", lexical, semantic, 1, 2, True),
            hybrid.fuse(lexical, semantic, 1, 2),
        )
        self.assertEqual(
            hybrid.guarded_fuse("RC-56 washer", [], semantic, 1, 2, True),
            hybrid.fuse([], semantic, 1, 2),
        )

    def test_all_predeclared_configs_have_unique_names(self):
        names = [
            f"rrf_{left}_{right}" + ("_identifier_guard" if guard else "")
            for left, right in hybrid.GRID
            for guard in hybrid.GUARDS
        ]
        self.assertEqual(len(names), 8)
        self.assertEqual(len(set(names)), len(names))
        self.assertEqual(names[0], "rrf_1_1")


if __name__ == "__main__":
    unittest.main()
