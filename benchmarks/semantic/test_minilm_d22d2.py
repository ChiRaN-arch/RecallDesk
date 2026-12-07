"""Regression controls for the development-only MiniLM benchmark driver."""

import json
import math
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import benchmark as bench
import lexical_d22d1
import minilm_quality as quality


class MiniLmD22D2Tests(unittest.TestCase):
    def test_fingerprint_loader_never_opens_heldout_or_provenance(self):
        original = Path.read_bytes
        opened = []

        def guarded(path):
            opened.append(path)
            self.assertNotIn("acceptance", path.parts)
            self.assertNotEqual(path.name, "provenance.json")
            return original(path)

        with patch.object(Path, "read_bytes", guarded):
            rows, manifest = lexical_d22d1.load_development()
        self.assertEqual((len(rows["corpus"]), len(rows["queries"])), (144, 60))
        self.assertEqual(
            manifest["dataset_sha256"],
            "f312ab0d7651613afa77ca07d586314ad0acf7d27773d0c0fada1b7ef06e7727",
        )
        self.assertTrue(opened)

    def test_cache_requires_exact_engine_input_and_finite_unit_vector(self):
        vector = [1.0] + [0.0] * 383
        engine = {"dataset": "development", "binary": "v1"}
        row = {"id": "d-example", "text": "Some passage"}
        identity = quality.cache_identity(engine, "document", row)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "entry.json"
            quality.write_cache(path, identity, 8, vector)
            self.assertEqual(quality.read_cache(path, identity)["embedding"], vector)
            for altered in (
                quality.cache_identity(
                    {"dataset": "development", "binary": "v2"}, "document", row
                ),
                quality.cache_identity(
                    engine, "document", {"id": row["id"], "text": "Changed"}
                ),
            ):
                with self.assertRaises(bench.BenchmarkError):
                    quality.read_cache(path, altered)
            payload = json.loads(path.read_text(encoding="utf-8"))
            payload["embedding"][0] = math.nan
            path.write_text(json.dumps(payload), encoding="utf-8")
            with self.assertRaises(bench.BenchmarkError):
                quality.read_cache(path, identity)

    def test_cosine_order_and_limit_are_deterministic(self):
        vector = [1.0] + [0.0] * 383
        docs = {f"d-{i:03}": vector for i in reversed(range(60))}
        first = quality.cosine_rank(docs, vector)
        self.assertEqual(first, quality.cosine_rank(docs, vector))
        self.assertEqual(len(first), 50)
        self.assertEqual([row["document_id"] for row in first], sorted(docs)[:50])


if __name__ == "__main__":
    unittest.main()
