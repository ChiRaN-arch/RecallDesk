# D.2.2.C English retrieval benchmark V2

Version `rd-english-retrieval-v2.0.0` freezes 300 original synthetic passages, 120 queries and 222 positive judgments. Each passage was written as a short desktop document excerpt, such as a receipt, field note, transcript, proof correction or shift handover. The text is stored literally. There is no entity-expansion step. Fixture validation passed before any V2 retrieval run. Retrieval quality is unmeasured.

## Candidate sets

| Domain    | Development families          | Held-out acceptance families |
| --------- | ----------------------------- | ---------------------------- |
| Household | Laundry room, balcony growing | Flat handover                |
| Software  | Audio export                  | Label printer, sensor import |
| Travel    | Ferry crossing, camp permit   | Sleeper train                |
| Study     | Clay kiln                     | Oral history, survey methods |
| Community | Repair café, choir concert    | Allotment ballot             |
| Finance   | Rail claim                    | Studio invoices, club dues   |
| Creative  | Bookbinding, quilt layout     | Darkroom                     |
| Workplace | Cafeteria shift               | Archive move, print room     |

All documents, versions, queries and judgments for a topic stay together. Each family has five queries. Development contains 144 passages and 60 queries. Acceptance contains 156 passages and 60 queries. Each query searches every passage in its split, including other families and domains. The held-out designation is procedural. Both splits are visible in this repository.

Consumers read only `corpus.jsonl` and `queries.jsonl` in the chosen directory. Each row contains an opaque ID and text. Score the text verbatim. The evaluator joins `metadata.jsonl` for reporting. Family IDs, categories, exact-identifier annotations, negatives and qrels belong only to review and evaluation.

## Relevance review

The fixture author made a second, score-blind pass over the queries and passage text, with the draft grades omitted from the review view. The pass considered competing interpretations, requests for proof versus instructions, and records that mention an identifier while answering a different question. Each split includes one specifically reviewed exclusion and reason per query. Positive grades follow the rubric in the protocol.

- For “Who ended up with my old keys?”, both the agent's receipt and the neighbour's gas-key records earn full credit. Either interpretation can explain the search.
- For the move-out deduction, the deposit statement answers the request. The cleaner's invoice carries the identical statement number beside a phone number and receives zero.
- For the cover scuff, both the unstitched sheets and the count of covers discarded before stitching directly establish when the damage occurred. The feed-wheel experiment corroborates the cause.
- For boarding the ferry with a dead phone, the reprint instruction answers the question directly. The confirmation also earns limited credit for locating the separate cycle code. The hire bike's removable battery is a reviewed exclusion.

This was a single-assessor review. Independent second-assessor agreement and exhaustive judgments across all 18,000 within-split query/passage pairs are unavailable. Unlisted pairs score zero under the evaluator. An omitted alternative could therefore affect recall and nDCG. Retain this version if a later review revises a judgment.

## Fixture audit

| Measure                                 |     Development |      Acceptance |
| --------------------------------------- | --------------: | --------------: |
| Positive judgments (grades 1 / 2 / 3)   |    12 / 28 / 74 |     6 / 27 / 75 |
| Queries with 1 / 2 / 3 / 4 positives    | 22 / 26 / 8 / 4 | 22 / 29 / 8 / 1 |
| Passages relevant to at least one query |              87 |              90 |
| Reviewed exclusions                     |              60 |              60 |
| Paraphrase / exact identifier           |         12 / 12 |         11 / 12 |
| Technical / version distinction         |         10 / 11 |          9 / 12 |
| Hard negative / ambiguous               |           7 / 8 |          12 / 4 |

Across both splits, masking declared identifiers, capitalized tokens, numeric tokens and compound symbols leaves **300 distinct passage forms and 120 distinct query forms**. Maximum pairwise Jaccard similarity of masked word trigram sets is 0.0500 for passages and 0.0833 for queries. For inputs under three tokens the audit uses the whole token tuple. Zero pairs reach 0.50 within either collection, including across the split boundary. These checks detect lexical repetition. Distinct wording can still express similar tasks.

Queries have 103 distinct two-token openings. Length ranges from 2 to 17 tokens with a median of 10. Of the 120 queries, 67 end in a question mark. No complete tokenized query occurs in any passage. There are zero shared family IDs, shared record IDs or mentions of an exact query identifier in the other split. The corpus deliberately retains near-miss IDs and related document versions inside a family.

## Frozen evaluation contract

The manifest pins the raw UTF-8/LF bytes of both splits and the protocol. Each split fingerprint also binds the version, split name and protocol hash. The V2 driver verifies the manifest digest before loading an input. Each split uses the existing dataset/run/report wire schemas. The generator version identifies this separately authored dataset and the seed is null.

Use the four existing English thresholds on the held-out acceptance groups. Paraphrase requires dense nDCG@10 of at least 0.70 and an absolute gain of at least 0.10 over literal-AND FTS5. Exact identifiers require hybrid Recall@10 of at least 0.95 and hybrid nDCG@10 within 0.02 of FTS5 or better. All four conditions must hold. Version distinctions also appear in the hard-negative acceptance group. Technical and ambiguous queries have separate reporting groups. Only 11 paraphrases and 12 exact queries contribute to the thresholded slices, so individual judgments can have a substantial effect. See the [frozen protocol](protocol.json) and [split fingerprints](manifest.json).

Run from the repository root with the Python standard library.

The adjudicated label revision is frozen separately as
[`rd-english-retrieval-v2.1.0`](../v2.1/README.md). This V2.0 fixture and its
historical results remain unchanged.

```powershell
python -B benchmarks/semantic/fixture_v2.py audit
python -B -m unittest discover -s benchmarks/semantic -p test_fixture_v2.py -v
```

To score an existing run, supply its split fingerprint in the existing run schema. Choose a new report path. The driver calls the shared evaluator, which includes every declared query and assigns zero to missing rankings.

```powershell
python -B benchmarks/semantic/fixture_v2.py evaluate --split acceptance --run run.json --output report.json
```
