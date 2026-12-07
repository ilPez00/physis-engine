#!/usr/bin/env python3
"""physis reranker — bi-encoder cosine rerank over MCP tool candidates.

CLM-style: embed query (state) and candidates (actions), rank by cosine.
Model: multi-qa-mpnet-base-dot-v1 (6/6 tool-selection accuracy, 8 candidates).
Usage: echo '{"query": "...", "candidates": ["tool: desc", ...]}' | python3 rerank.py
Output: JSON array of {candidate, score}, sorted desc.
Requires: omo (sentence-transformers installed). Local box lacks the dep.
"""
import json, sys, numpy as np
from sentence_transformers import SentenceTransformer

MODEL = "multi-qa-mpnet-base-dot-v1"  # 6/6 tool-selection accuracy on 8-candidate bench

def main():
    req = json.load(sys.stdin)
    q, cands = req["query"], req["candidates"]
    m = SentenceTransformer(MODEL)
    q_emb = m.encode(q)
    c_embs = m.encode(cands)
    qn = np.linalg.norm(q_emb)
    cn = np.linalg.norm(c_embs, axis=1)
    scores = np.dot(c_embs, q_emb) / (cn * qn)
    ranked = sorted(
        [{"candidate": c, "score": round(float(s), 4)} for c, s in zip(cands, scores)],
        key=lambda x: -x["score"],
    )
    print(json.dumps(ranked, indent=2))

if __name__ == "__main__":
    main()
