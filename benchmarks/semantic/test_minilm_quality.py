"""Cache/ranking controls only; the quality run uses actual contained vectors."""

import copy
import math
from pathlib import Path
import tempfile
import unittest

import benchmark as bench
import minilm_quality as quality


def axis(index=0, magnitude=1.0):
    values = [0.0] * quality.DIMENSIONS
    values[index] = magnitude
    return values


class CacheTests(unittest.TestCase):
    def test_rebuilt_worker_identity_cannot_reuse_d2_entry(self):
        baseline = bench.load(bench.ROOT / "results/minilm-d2-20261207.json")
        doc = bench.generate()[0][0]
        old = quality.cache_identity(baseline["engine"], "document", doc)
        rebuilt = copy.deepcopy(baseline["engine"])
        rebuilt["artifacts_sha256"]["worker_binary"] = "0" * 64
        new = quality.cache_identity(rebuilt, "document", doc)
        self.assertNotEqual(old, new)
        with tempfile.TemporaryDirectory(prefix="recalldesk-cache-identity-") as temp:
            path = Path(temp) / "old.json"
            quality.write_cache(path, old, 3, axis())
            with self.assertRaises(bench.BenchmarkError):
                quality.read_cache(path, new)

    def test_identity_covers_model_tokenizer_corpus_query_and_input(self):
        engine = {
            "model": "model-v1",
            "tokenizer": "tokenizer-v1",
            "corpus_sha256": "corpus-v1",
            "queries_sha256": "queries-v1",
        }
        row = {"id": "d-one", "text": "synthetic input"}
        base = quality.cache_identity(engine, "document", row)
        for field in engine:
            other = dict(engine, **{field: "different"})
            self.assertNotEqual(quality.cache_identity(other, "document", row), base)
        self.assertNotEqual(quality.cache_identity(engine, "query", row), base)
        self.assertNotEqual(
            quality.cache_identity(engine, "document", dict(row, text="changed")), base
        )
        self.assertNotEqual(
            quality.cache_identity(engine, "document", dict(row, id="d-two")), base
        )

    def test_cache_roundtrip_and_resumable_atomic_final_file(self):
        identity = quality.cache_identity(
            {"model": "fixed"}, "document", {"id": "one", "text": "text"}
        )
        with tempfile.TemporaryDirectory(prefix="recalldesk-cache-test-") as temp:
            path = Path(temp) / "owned.json"
            quality.write_cache(path, identity, 7, axis())
            self.assertEqual(quality.read_cache(path, identity)["embedding"], axis())
            # An interrupted subsequent write cannot replace a complete record.
            path.with_suffix(".tmp").write_text("partial", encoding="utf-8")
            self.assertEqual(quality.read_cache(path, identity)["token_count"], 7)
            with self.assertRaises(bench.BenchmarkError):
                quality.read_cache(path, dict(identity, input_sha256="wrong"))
            path.write_text("not json", encoding="utf-8")
            with self.assertRaises(ValueError):
                quality.read_cache(path, identity)
            quality.write_cache(path, identity, 8, axis(1))
            self.assertEqual(quality.read_cache(path, identity)["embedding"], axis(1))

    def test_invalid_dimensions_nonfinite_values_and_norms_rejected(self):
        invalid = [
            [],
            axis()[:-1],
            axis() + [0],
            axis(magnitude=0),
            axis(magnitude=2),
            axis(magnitude=float("nan")),
            axis(magnitude=float("inf")),
            axis(magnitude=10**1000),
            axis(magnitude=True),
        ]
        for values in invalid:
            with self.subTest(values=repr(values)[:40]), self.assertRaises(
                bench.BenchmarkError
            ):
                quality.validate_vector(values)

    def test_cache_record_shape_and_token_count_rejected(self):
        with tempfile.TemporaryDirectory(prefix="recalldesk-cache-test-") as temp:
            path = Path(temp) / "owned.json"
            identity = {"input_id": "one"}
            for tokens in (0, 129, True, 2.0):
                path.write_bytes(
                    bench.canonical(
                        {
                            "identity": identity,
                            "token_count": tokens,
                            "embedding": axis(),
                        }
                    )
                )
                with self.subTest(tokens=tokens), self.assertRaises(
                    bench.BenchmarkError
                ):
                    quality.read_cache(path, identity)
            path.write_bytes(
                bench.canonical(
                    {
                        "identity": identity,
                        "token_count": 2,
                        "embedding": axis(),
                        "unexpected": True,
                    }
                )
            )
            with self.assertRaises(bench.BenchmarkError):
                quality.read_cache(path, identity)


class RankingTests(unittest.TestCase):
    def test_exact_cosine_known_angles_real_norm_and_stable_ties(self):
        docs = {
            "z": axis(),
            "a": axis(magnitude=1.005),
            "orthogonal": axis(1),
            "negative": axis(magnitude=-1),
        }
        result = quality.cosine_rank(docs, axis())
        self.assertEqual(
            [hit["document_id"] for hit in result], ["a", "z", "orthogonal", "negative"]
        )
        self.assertAlmostEqual(result[0]["score"], 1)
        self.assertEqual(result[-1]["score"], -1)

    def test_rrf_fixed_parameters_known_fusion_and_score_independence(self):
        lexical = [
            {"document_id": "a", "score": 99},
            {"document_id": "b", "score": -99},
        ]
        dense = [{"document_id": "b", "score": 0.9}, {"document_id": "a", "score": 0.1}]
        fused = quality.rrf_rank(lexical, dense)
        self.assertEqual(quality.RRF_K, 60)
        self.assertEqual([hit["document_id"] for hit in fused], ["a", "b"])
        self.assertAlmostEqual(fused[0]["score"], 1 / 61 + 1 / 62)
        altered = copy.deepcopy(lexical)
        for hit in altered:
            hit["score"] *= 10000
        self.assertEqual(quality.rrf_rank(altered, dense), fused)
        with self.assertRaises(bench.BenchmarkError):
            quality.rrf_rank(lexical + lexical, dense)

    def test_rrf_empty_branch_and_depth_and_tie_policy(self):
        self.assertEqual(quality.rrf_rank([], []), [])
        branch = [{"document_id": f"d-{i:03}", "score": 1} for i in range(105)]
        self.assertEqual(len(quality.rrf_rank(branch, [])), 50)
        self.assertEqual(quality.rrf_rank(branch, [])[0]["document_id"], "d-000")
        self.assertEqual(
            [hit["document_id"] for hit in quality.ordered_hits({"z": 0, "a": -0.0})],
            ["a", "z"],
        )

    def test_judgments_are_not_inputs_to_ranking(self):
        # Public ranking functions accept only vectors or branch rankings.
        import inspect

        self.assertEqual(
            tuple(inspect.signature(quality.cosine_rank).parameters),
            ("documents", "query"),
        )
        self.assertEqual(
            tuple(inspect.signature(quality.rrf_rank).parameters), ("lexical", "dense")
        )


class NativePreflightTests(unittest.TestCase):
    def test_pinned_reference_tokenizer_edges_and_all_baseline_inputs(self):
        from audit_minilm_d2 import reference_tokenization
        if not (quality.WORKSPACE / "target/debug/examples/semantic_tokenizer_audit.exe").exists():
            self.skipTest("build the developer-only tokenizer adapter first")
        cases = ["[MASK]", "a[MASK]b", "[mask]", "[CLS] [SEP] [UNK] [PAD]",
                 "«hello»", "‹hello›", "“hello”", "¡hello!", "¿hello?",
                 "a\u200bb", "a\u200cb", "a\u200db", "a\ufeffb", "a\u2060b",
                 "a\u00adb", "a\u200eb", "a\u200fb", "hello\tworld"]
        items = [{"id": str(i), "text": value} for i, value in enumerate(cases)]
        items.extend(bench.generate()[0:2][0] + bench.generate()[0:2][1])
        result = reference_tokenization(items)
        self.assertEqual(result["version"], "0.22.2")
        self.assertEqual(result["checked"], 840 + len(cases))
        self.assertEqual(result["mismatches"], [])

    def test_actual_tokenizer_rejects_overlength_without_truncation(self):
        if not (
            quality.WORKSPACE / "target/debug/examples/semantic_embeddings.exe"
        ).exists():
            self.skipTest("build the developer-only Windows adapter first")
        with tempfile.TemporaryFile() as log:
            adapter = quality.Adapter(log)
            try:
                status, count, values = adapter.request(b"P", "the " * 1000)
                self.assertEqual((status, count, values), ("overlength", 0, []))
                status, count, values = adapter.request(b"P", "Short synthetic input")
                self.assertEqual(status, "preflight")
                self.assertGreater(count, 2)
                self.assertLessEqual(count, 128)
                self.assertEqual(values, [])
            finally:
                adapter.close()

    def test_existing_fts5_adapter_candidate_membership_and_literal_query(self):
        if not (
            quality.WORKSPACE / "target/debug/examples/semantic_lexical.exe"
        ).exists():
            self.skipTest("build the benchmark-only lexical adapter first")
        docs = bench.generate()[0]
        # Nine scenario passages name the entity; the ID-only decoy does not.
        entity = docs[0]["title"].split()[0]
        self.assertTrue(entity.startswith("Velnora-"))
        queries = [
            {"id": "entity-control", "text": entity},
            {"id": "literal-control", "text": "root:arbitrary OR hidden:true"},
        ]
        with tempfile.TemporaryDirectory(prefix="recalldesk-lexical-test-") as temp:
            rankings = quality.lexical_rankings(docs, queries, Path(temp))
        self.assertEqual(len(rankings["entity-control"]), 9)
        ids = {doc["id"] for doc in docs}
        self.assertTrue(
            all(hit["document_id"] in ids for hit in rankings["entity-control"])
        )
        self.assertEqual(rankings["literal-control"], [])


if __name__ == "__main__":
    unittest.main()
