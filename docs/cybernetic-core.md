# Entity: Second-Order Cybernetic Core

**Status:** canonical architecture · **Adopted:** 2026-12-15. Companion to [CANON.md](CANON.md).

## 1. The Core Inversion: One Organism, Zero App Silos

Traditional software forces the human to act as a manual router across separate databases (Notes, Bookmarks, Kanban, Docs, Chat, Photos). By Ashby's Law of Requisite Variety, human life always outgrows hand-coded schemas and folder trees.

Entity inverts this into a **second-order cybernetic organism** (von Foerster, Maturana & Varela, Beer, Friston):

```text
   ALL CHANNELS = ONE SENSORY MANIFOLD
   (Notes · T3 · Docs · Messages · Chrome · Calendar · Photos · Future Voice/Room)
                         │
                         ▼   Immutable raw traces (zero fixed ontology)
             ┌───────────────────────┐
             │   RAW REALITY (L2)    │◄─────────────────────────┐
             └───────────┬───────────┘                          │
                         │  continuous reflection               │ provenance
                         ▼                                      │ anchor
             ┌───────────────────────┐                          │
             │  LIVING MODEL OF YOU  │──────────────────────────┘
             │  (Emergent Eigenforms │   active attractors, tensions,
             │   — not rigid tables) │   unresolved loops, trajectory
             └───────────┬───────────┘
                         │
          ┌──────────────┴──────────────┐
          ▼                             ▼
  [ ON-DEMAND LENSES ]          [ SECOND-ORDER PULSE ]
  • Kanban / Board lens         • Internal reversible work executes now
  • Timeline / Day lens         • Irreversible external work stages at ✓
  • Domain Sheet / Brief        • Reaches back ONLY when 1 question
                                  maximizes epistemic clarity
```

## 2. Five Non-Negotiable Principles

1. **One Perturbation Loop, Zero Upfront Buckets.**
   - Do not force the user to sort inputs into `Drop` vs `Notes` or `Actualize` vs `Rest` vs `Gate`.
   - Every trace is a perturbation $\Delta$ that updates the organism's Living Model. One policy decides the highest-EV response: research, draft, connect patterns, stage behind `✓`, or `NO_REPLY`.
2. **Emergent Eigenforms Over Fixed Ontologies (Bitter Lesson).**
   - Never hard-code rigid entity/goal/emotion graph schemas that rot within 30 days.
   - Store lossless, immutable raw traces underneath. Recurring attractors, projects, health protocols, and tensions emerge recursively as *eigenforms* and automatically sharpen as frontier models improve.
3. **Views Are Projections (Lenses), Not Apps.**
   - There is no manually maintained Kanban database or rigid folder tree.
   - A Kanban board, daily timeline, health protocol, or project map is rendered on demand from the Living Model + raw traces.
4. **Actuator Physics, Not Permission Categories.**
   - Reversibility is a physical property of an action at the actuator boundary, not a bucket of thought.
   - Internal/reversible moves execute autonomously; irreversible external commitments (send, spend, publish, delete originals) stage ready behind an explicit human `✓`.
5. **Dual-Speed Cybernetic Split (System 1 vs System 2).**
   - **System 1 (Fast Face, `<300 ms`):** reads cached Living Model + active lenses for instant voice/visual/Pencil interaction and filters continuous streams.
   - **System 2 (Deep Orchestrator, async):** wakes on salient deltas, updates the Living Model, dispatches isolated workers, and uses hard `NO_REPLY` exits to prevent wake loops.

## 3. Anti-Collapse Guardrails (Witness Above the Mirror)

Second-order coupled loops have two known failure modes; both are structural invariants:

| Failure Mode | Mechanism | Mandatory Guardrail |
|---|---|---|
| **Hall of Mirrors** *(self-referential drift)* | Model reads its own past summaries as ground truth; small misreadings compound into caricature | **Provenance & Decay:** Every claim in the Living Model cites raw trace IDs + dates, expires when unconfirmed, and remains human-readable and editable |
| **Agency Atrophy** *(over-control)* | Constant nudging/optimization narrows human autonomy | **Von Foerster's Imperative:** *"Always act so as to increase the number of choices."* Prefer silence (`NO_REPLY`) unless an action clears real friction or one question collapses major uncertainty |

## 4. Pareto-Frontier Memory & Semiotic Stack (Bitter-Lesson Minimal)

Grounded in computational semiotics (Peirce), hippocampal indexing (neuroscience), and the Bitter Lesson — zero fixed ontologies, zero graph DBs, zero local rerankers, zero redundant vector servers:

| Layer | Neuroscience / Semiotic Role | Concrete Engineering Primitive |
|---|---|---|
| **L2 · Signifier Ground** | Immutable physical trace (Peirce's *index*) | Plain files on Backdesk `~/Mac-Live/01–06`, raw DBs (`NoteStore`, `chat.db`, `knowledgeC`), Git repos, immutable logs. Never destroyed at write time. |
| **L1 · Hippocampal Index** *(Unified `entity recall`)* | Dual-route binding: **symbolic** + **cross-modal associative manifold** | 1. **Symbolic:** SQLite FTS5 + read-only SQL over text, code, 3,222 PDFs, 1,106 Office docs, Mail archives, AI chats, Notes, and **X Bookmarks (`birdclaw`)**.<br>2. **Associative Manifold:** Selective **Gemini Embedding 2** (`768d int8`, Batch API ~$2 one-time) over visuals (31,738 Immich thumbs + PDF pages) + short human thoughts (Notes, X Bookmarks) — one native frontier space for text/image/audio/PDF, searched via exact `int8` SIMD cosine (`10–18 ms`) fused with FTS5 via RRF.<br>3. **OCR:** macOS Vision ANE on screenshots/scans into FTS5.<br>4. **Deep PDFs (`>15p`):** On-demand PageIndex ToC traversal only after FTS5 locates the file. |
| **L0 · Generative World Model** | Predictive coding / Friston free-energy minimization | Bounded (~120 lines), provenance-cited `_state/MODEL.md` + deterministic `_state/STATE.md` (strictly outside git). Updated on prediction error ($\Delta$) or idle `/auto-dream` passes. |

**Explicitly Rejected (Anti-Bloat Invariants):**
- No Neo4j / Graphiti / Mem0 / Supermemory SaaS lock-in (steal only bi-temporal `valid_from` / `superseded_at` columns in SQLite).
- No embedding all 265k raw text/code files (FTS5 + frontier SQL beats text RAG at 10×–73× lower cost).
- No tiny local reranker second-guessing a frontier caller (return top 15–20 RRF hits straight to the frontier model).

## 5. Living Model Format (`_state/MODEL.md` — Private, Never Committed)

The Living Model stays bounded (~120 lines max), plain Markdown, stored strictly outside git (e.g., `~/Cloud/Documents/_state/MODEL.md`):

- **Active Attractors (3–6):** Recurring domains/projects currently pulling real energy, each anchored to `[source · YYYY-MM-DD]`.
- **Open Loops & Deadlines:** Unresolved external/internal commitments with exact dates and provenance.
- **Active Tensions / Bottlenecks:** Cross-source contradictions or friction patterns observed across ≥2 traces.
- **Recent Trajectory (7d):** What visibly shifted this week vs. what stalled.
- **High-Epistemic-Value Question (0 or 1):** The single question (if any) whose answer resolves the highest uncertainty across multiple attractors.

**Mandatory Promotion & Anti-Nag Invariants:**
- **Salience Over Volume:** Weight high-stakes, deadline-bound, or irreversible deltas over chatty routine noise.
- **Deterministic Promotion Gate:** Never overwrite `MODEL.md` blindly. Reject any candidate exceeding 120 lines, missing `[uri · YYYY-MM-DD]` provenance from the current input bundle, or containing expired past dates under `Hard Deadlines`. Append every tick diff to `~/.entity/dream-log.jsonl`.
- **48-Hour Question TTL:** Track asked questions in `~/.entity/dream-log.jsonl` and expire/suppress repeated unanswered questions after 48 hours so fresh sessions never nag.
- **Conditional Load:** Read `MODEL.md` on cross-project planning, catch-up, or personal synthesis — never force-inject personal notes into isolated coding threads.
