# Upstream proposals for git / forges

Once agensrc is dogfooded, these are the high-leverage ideas to propose to the git community and forges (GitHub, GitLab, Origin). We stay under the git umbrella — these extend git, they do not replace it.

## 1. Standard agent commit trailers

Document a conventional trailer set (already used by `agensrc land`):

```
Intent: <goal>
Status: achieved|abandoned
Session: sha256:<id>
Evidence: <summary>
Blast-Radius: <n> entities / <m> packages
Leases: <paths>
Agents: <agent-id>
```

Ask forges to index/display these in PR UI (similar to `Signed-off-by`).

## 2. Honest shallow / partial clone signals for agents

Agents treat `git blame` / `git log` as ground truth. Depth-1 shallow clones **silently lie**.

Proposal:

- `git history-safety` (or machine-readable `git rev-parse --is-shallow-repository` + depth) with exit codes agents can gate on
- Optional `advice.shallowHistoryDanger=true` warning on blame when at boundary commit (`^`)

Agensrc implements this client-side today via `agensrc history status|blame|log`.

## 3. Server-side query RPCs (Scion lesson, git-compatible)

Anthropic’s Scion showed always-online clients benefit from server-side diff/blame/ancestry without full clones.

Proposal for git forges / smart HTTP:

- Standardized RPCs: `diff`, `blame`, `merge-base`, `path-history` over partial object sets
- Compose sparse + shallow correctly without wrong history answers

Agensrc’s query API shape (`ask`, history wrappers) is designed to map onto such RPCs later.

## 4. Notes namespace for agent provenance

Encourage `refs/notes/agensrc` (or `refs/notes/agents`) as a forge-visible place for session JSON without rewriting commits.

## 5. What we will not ask git to become

- Intent graph / LLM session store inside git core  
- Semantic AST merge as a required git feature  

Those stay in layers like agensrc, with git as the durable byte + forge substrate.
