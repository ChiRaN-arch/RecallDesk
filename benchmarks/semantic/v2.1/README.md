# D.2.2.C.2 adjudicated English retrieval benchmark V2.1

Version `rd-english-retrieval-v2.1.0` is a separately frozen label revision
of V2. It preserves all 300 passages, 120 queries, identifiers, split
membership, metadata, reviewed negatives, protocol acceptance thresholds and
the V2 fixture in place. Only 11 qrel grades change, as authorized by all 87
pair-level records in
[`independent-v2-adjudication.json`](../reviews/v2/independent-v2-adjudication.json).
V2.0 and its results remain unchanged.

## Exact label delta

| Split | Query | Passage | V2.0 | V2.1 | Adjudication |
|---|---|---|---:|---:|---|
| development | `q-55db7359` | `d-7a574a58` | 3 | 2 | version_scope |
| development | `q-5f498d59` | `d-2fa8eb6f` | 3 | 2 | subjective_grade |
| development | `q-7352d4bf` | `d-187258d8` | 3 | 2 | subjective_scope |
| development | `q-b12a3c65` | `d-b3430d61` | 2 | 1 | subjective_grade |
| development | `q-ca29b751` | `d-d5a77635` | 2 | 1 | subjective_grade |
| development | `q-ec364028` | `d-ba1d0d03` | 2 | 3 | subjective_grade |
| acceptance | `q-3578af35` | `d-846729da` | 2 | 1 | subjective_relevance |
| acceptance | `q-50436256` | `d-f8eede59` | 0 | 1 | subjective_relevance |
| acceptance | `q-80e7c148` | `d-6f37a6d6` | 2 | 3 | subjective_relevance |
| acceptance | `q-9c672a5c` | `d-cad557fd` | 1 | 0 | objective_frozen_label_error |
| acceptance | `q-a2f487e2` | `d-6afe5c40` | 3 | 2 | subjective_grade |

The full pair-level evidence, source fingerprints, corrected agreement
statistics and parent fixture provenance are frozen in
[`provenance.json`](provenance.json). The adjudication SHA-256 is
`61c77301fbda8f3fc5a9770bfd0ab3a8b10f09948097b31deaf57c64829bad06`.

## Counts and review consistency

| Measure | Development | Acceptance | Total |
|---|---:|---:|---:|
| Passages | 144 | 156 | 300 |
| Queries | 60 | 60 | 120 |
| Positive judgments | 114 | 108 | 222 |
| Reviewed exclusions | 60 | 60 | 120 |
| Passages with at least one positive |  |  | 177 |

Every query retains positive coverage. Reviewed exclusions remain disjoint
from positives. The protocol is identical to V2 except for the separately
versioned fixture identifier; all acceptance thresholds are unchanged.
V2.1 does not contain retrieval results or claim retrieval performance.

## Corrected pre-adjudication agreement

Agreement compares the independent first-pass judgments with frozen V2.0
labels over every eligible within-split query-passage pair, before applying
the adjudication. Exact agreement is 17,913 / 18,000 (0.9951666667), and
quadratic weighted Cohen's κ is 0.9213369622. By split:

| Split | Pairs | Exact agreement | Rate | Quadratic weighted κ |
|---|---:|---:|---:|---:|
| Development | 8,640 | 8,590 | 0.9942129630 | 0.8968333572 |
| Acceptance | 9,360 | 9,323 | 0.9960470085 | 0.9448052941 |

The original comparison artifact's stored κ values do not match recomputation
(15 mismatches including overall); the corrected values above are used here.
Corrected values for each split/query-type group are recorded in
[`provenance.json`](provenance.json).

## Validation

From the repository root, using the Python standard library:

```powershell
python -B benchmarks/semantic/fixture_v21.py audit
python -B -m unittest discover -s benchmarks/semantic -p test_fixture_v21.py -v
```

The freezer validates V2 checksums, source artifact hashes, all 87
disagreements, the exact 11 authorized updates and the shared evaluator
contracts before writing. It refuses to overwrite an existing V2.1 directory.
The loader verifies the V2.1 manifest, protocol, provenance, split files and
split fingerprints.
