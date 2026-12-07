"""Focused tests for D.3.B frozen acceptance boundaries and gates."""

from pathlib import Path
import tempfile
import unittest

import benchmark as bench
import minilm_d22d3b as acceptance
import minilm_quality as quality


class MiniLmD22D3BTests(unittest.TestCase):
    def test_selected_configuration_is_frozen_semantic_only(self):
        selection, plan_sha, selection_sha = acceptance.verify_selection()
        self.assertEqual(selection["selected_system"], "semantic_only")
        self.assertEqual(selection["selected_configuration"], {"semantic_only": True})
        self.assertEqual(plan_sha, acceptance.PLAN_SHA256)
        self.assertEqual(selection_sha, acceptance.SELECTION_SHA256)

    def test_retrieval_loader_excludes_metadata_and_judgments(self):
        selection, _, selection_sha = acceptance.verify_selection()
        rows, entry, _, fingerprints = acceptance.load_acceptance_inputs(selection_sha)
        self.assertEqual(set(rows), {"corpus", "queries"})
        self.assertEqual((len(rows["corpus"]), len(rows["queries"])), (156, 60))
        self.assertNotIn("qrels", rows)
        self.assertNotIn("metadata", rows)
        self.assertEqual(fingerprints["dataset_sha256"], entry["dataset_sha256"])
        self.assertEqual(selection["selected_system"], "semantic_only")

    def test_fixed_fts_reference_accepts_only_the_frozen_acceptance_fixture(self):
        _, _, selection_sha = acceptance.verify_selection()
        rows, _, _, _ = acceptance.load_acceptance_inputs(selection_sha)
        document_ids = {row["id"] for row in rows["corpus"]}
        query_ids = {row["id"] for row in rows["queries"]}
        with tempfile.TemporaryDirectory() as directory:
            rankings = quality.lexical_rankings(
                rows["corpus"], rows["queries"], Path(directory)
            )
        self.assertEqual(set(rankings), query_ids)
        self.assertTrue(
            all(
                len(ranking) <= quality.RETRIEVAL_DEPTH
                and all(hit["document_id"] in document_ids for hit in ranking)
                for ranking in rankings.values()
            )
        )

    def test_query_metadata_join_excludes_passage_metadata(self):
        queries = [{"id": "q-one", "text": "query"}]
        metadata = [
            {"id": "d-one", "domain": "passage-only"},
            {"id": "q-one", "domain": "query-domain", "query_type": "paraphrase"},
        ]
        result = acceptance.query_rows(queries, metadata)
        self.assertEqual(
            result,
            [
                {
                    "id": "q-one",
                    "text": "query",
                    "domain": "query-domain",
                    "query_type": "paraphrase",
                }
            ],
        )
        with self.assertRaisesRegex(bench.BenchmarkError, "metadata join"):
            acceptance.query_rows(
                queries,
                metadata + [{"id": "q-one", "query_type": "exact_identifier"}],
            )

    def test_judgments_cannot_load_before_final_ranking_fingerprint(self):
        _, _, selection_sha = acceptance.verify_selection()
        _, entry, _, _ = acceptance.load_acceptance_inputs(selection_sha)
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(
                bench.BenchmarkError, "before ranking fingerprint"
            ):
                acceptance.load_acceptance_labels(
                    Path(directory), entry, {"selected": {}}
                )

    def test_all_protocol_gates_return_explicit_verdicts(self):
        protocol = bench.load(acceptance.ROOT / "v2.1/protocol.json")
        metrics = {
            "ndcg_at_10": 0.75,
            "recall_at_10": 0.96,
        }
        report = {
            "by": {
                "query_type": {
                    "paraphrase": {"metrics": metrics},
                    "exact_identifier": {"metrics": metrics},
                }
            }
        }
        lexical = {
            "by": {
                "query_type": {
                    "paraphrase": {"metrics": {"ndcg_at_10": 0.60}},
                    "exact_identifier": {"metrics": {"ndcg_at_10": 0.76}},
                }
            }
        }
        verdict = acceptance.gate_verdict(report, lexical, protocol)
        self.assertEqual(len(verdict["gates"]), 4)
        self.assertTrue(verdict["all_gates_passed"])
        metrics["recall_at_10"] = 0.94
        failed = acceptance.gate_verdict(report, lexical, protocol)
        self.assertFalse(
            failed["gates"]["exact_identifier_selected_candidate_recall_at_10_min"][
                "passed"
            ]
        )


if __name__ == "__main__":
    unittest.main()
