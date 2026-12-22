#!/usr/bin/env node
/**
 * Agensrc MCP server — wraps the `agensrc` CLI.
 * The begin → claim → evidence → land loop is mandatory when policy requires land.
 */
import { spawn } from "node:child_process";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
} from "@modelcontextprotocol/sdk/types.js";
import fs from "node:fs";
import path from "node:path";

const AGENSRC = process.env.AGENSRC_BIN || "agensrc";

// MCP tool annotations. `readOnlyHint` tools never change repo, index or coordination state
// beyond caches (map refreshes the local index). Mutating tools are the begin/claim/land loop.
const READ_ONLY = { readOnlyHint: true, destructiveHint: false, idempotentHint: true };
const MUTATING = { readOnlyHint: false, destructiveHint: false };
const DESTRUCTIVE = { readOnlyHint: false, destructiveHint: true };

function runAgensrc(args, cwd) {
  return new Promise((resolve, reject) => {
    const child = spawn(AGENSRC, ["--json", ...args], {
      cwd: cwd || process.cwd(),
      env: process.env,
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    child.on("error", reject);
    child.on("close", (code) => {
      if (code !== 0) {
        // On failure the CLI may still print structured JSON on stdout (e.g. a lease conflict).
        const parts = [stderr.trim(), stdout.trim()].filter(Boolean);
        const err = new Error(parts.join("\n") || `agensrc exited ${code}`);
        err.exitCode = code;
        reject(err);
      } else {
        resolve(stdout.trim() || "{}");
      }
    });
  });
}

function policyRequiresLand(cwd) {
  try {
    const p = path.join(cwd || process.cwd(), ".agensrc", "policy.toml");
    if (!fs.existsSync(p)) return true;
    const text = fs.readFileSync(p, "utf8");
    return /require_agensrc_land\s*=\s*true/.test(text);
  } catch {
    return true;
  }
}

const tools = [
  {
    name: "agensrc_init",
    annotations: MUTATING,
    description:
      "Initialize agensrc. Soft by default (map/ask, no hooks). Pass enforce=true for land policy + hooks.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string" },
        enforce: { type: "boolean", description: "Install hooks and turn on land policy" },
        codex: { type: "boolean", description: "Also write the Codex AGENTS.md block and project MCP config" },
      },
      additionalProperties: false,
    },
  },
  {
    name: "agensrc_map",
    annotations: READ_ONLY,
    description: "Refresh the code graph index. Prefer ask over blind grep.",
    inputSchema: {
      type: "object",
      properties: { repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_ask",
    annotations: READ_ONLY,
    description:
      "Query code graph (mandatory navigation): search|entity|callers|callees|references|imports|importers|owners|contracts|diagnostics|what-changed",
    inputSchema: {
      type: "object",
      properties: {
        kind: { type: "string" },
        query: { type: "string" },
        path: { type: "string" },
        intent: { type: "string" },
        repo: { type: "string" },
      },
      required: ["kind"],
    },
  },
  {
    name: "agensrc_begin",
    annotations: MUTATING,
    description: "Start an intent + session before editing (mandatory)",
    inputSchema: {
      type: "object",
      properties: {
        goal: { type: "string" },
        agent: { type: "string" },
        model: { type: "string" },
        harness: { type: "string", description: "codex | cursor | claude-code ..." },
        repo: { type: "string" },
      },
      required: ["goal"],
    },
  },
  {
    name: "agensrc_claim",
    annotations: MUTATING,
    description: "Claim path/symbol leases before editing (mandatory; fails on overlap)",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        intent: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
        symbols: { type: "array", items: { type: "string" } },
        mode: { type: "string", enum: ["exclusive_write", "shared_read"] },
        resource_kind: { type: "string" },
        reclaim_stale: {
          type: "boolean",
          description: "Take over leases whose holder is stale/orphaned (never an active holder)",
        },
        repo: { type: "string" },
      },
      required: ["agent", "intent", "paths"],
    },
  },
  {
    name: "agensrc_session_event",
    annotations: MUTATING,
    description: "Record a session event (explore|edit|tool|verify|note)",
    inputSchema: {
      type: "object",
      properties: {
        session: { type: "string" },
        kind: { type: "string" },
        detail: { type: "string" },
        path: { type: "string" },
        repo: { type: "string" },
      },
      required: ["session", "kind", "detail"],
    },
  },
  {
    name: "agensrc_merge_check",
    annotations: READ_ONLY,
    description: "Semantic + textual merge check before land (mandatory)",
    inputSchema: {
      type: "object",
      properties: {
        theirs: { type: "string" },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_evidence",
    annotations: MUTATING,
    description: "Run an evidence/gate command for an intent",
    inputSchema: {
      type: "object",
      properties: {
        intent: { type: "string" },
        command: { type: "string" },
        policy: { type: "boolean" },
        repo: { type: "string" },
      },
      required: ["intent"],
    },
  },
  {
    name: "agensrc_evidence_provider",
    annotations: MUTATING,
    description:
      "Run real Xcode or Gradle build/test/lint evidence bound to a source snapshot. Results that are not a verified pass (failed, unavailable toolchain, no tests run, stale) are returned with isError=true; an unavailable toolchain is never a success. Builds/tests can take minutes.",
    inputSchema: {
      type: "object",
      properties: {
        provider: { type: "string", enum: ["xcode", "gradle"] },
        kind: {
          type: "string",
          enum: ["build", "test", "analyze", "lint", "connected-test"],
          description: "xcode: build|test|analyze; gradle: build|test|lint|connected-test",
        },
        intent: { type: "string", description: "Defaults to the latest open intent" },
        no_record: { type: "boolean" },
        timeout_secs: { type: "number" },
        scheme: { type: "string" },
        workspace: { type: "string" },
        project: { type: "string" },
        destination: { type: "string" },
        configuration: { type: "string" },
        project_dir: { type: "string", description: "gradle project directory" },
        task: { type: "string", description: "gradle task override" },
        repo: { type: "string" },
      },
      required: ["provider", "kind"],
    },
  },
  {
    name: "agensrc_evidence_list",
    annotations: READ_ONLY,
    description: "Evidence for an intent with freshness against the current tree (fresh/stale) and a verified flag. Read-only.",
    inputSchema: {
      type: "object",
      properties: { intent: { type: "string" }, repo: { type: "string" } },
      required: ["intent"],
    },
  },
  {
    name: "agensrc_evidence_status",
    annotations: READ_ONLY,
    description: "Detect whether Xcode / Gradle (and simulators, JDK, Android SDK, devices) are available. Runs no build. Read-only.",
    inputSchema: {
      type: "object",
      properties: { provider: { type: "string", enum: ["xcode", "gradle"] }, repo: { type: "string" } },
      required: ["provider"],
    },
  },
  {
    name: "agensrc_schema_discover",
    annotations: READ_ONLY,
    description: "List JSON Schema files in the repository. Read-only.",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_schema_validate",
    annotations: READ_ONLY,
    description:
      "Check a JSON Schema document (and optionally JSON instances against it). Reports keywords it could not check (incomplete) instead of passing them. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        schema: { type: "string" },
        instances: { type: "array", items: { type: "string" } },
        repo: { type: "string" },
      },
      required: ["schema"],
    },
  },
  {
    name: "agensrc_schema_compatibility",
    annotations: READ_ONLY,
    description:
      "Compatibility verdict for a schema change (working tree vs --base, default HEAD): compatible | potentially_breaking | breaking | unsupported | unknown. Only `compatible` is a verified pass. direction: backward (old data under new schema), forward (new data read by old schema), full. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        path: { type: "string" },
        base: { type: "string" },
        direction: { type: "string", enum: ["backward", "forward", "full"] },
        repo: { type: "string" },
      },
      required: ["path"],
    },
  },
  {
    name: "agensrc_schema_impact",
    annotations: READ_ONLY,
    description: "Compatibility plus textual impact: files that mention the schema or changed properties. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        path: { type: "string" },
        base: { type: "string" },
        direction: { type: "string", enum: ["backward", "forward", "full"] },
        repo: { type: "string" },
      },
      required: ["path"],
    },
  },
  {
    name: "agensrc_parity_status",
    annotations: READ_ONLY,
    description:
      "Cross-platform feature parity from .agensrc/features.yaml: manifest claims checked against files on disk. `unverified` means implemented was claimed but no file backs it. Read-only.",
    inputSchema: { type: "object", properties: { feature: { type: "string" }, repo: { type: "string" } } },
  },
  {
    name: "agensrc_parity_check",
    annotations: READ_ONLY,
    description: "Parity gate: non-zero (isError) on manifest errors, and on warnings with strict=true. Read-only.",
    inputSchema: { type: "object", properties: { strict: { type: "boolean" }, repo: { type: "string" } } },
  },
  {
    name: "agensrc_parity_diff",
    annotations: READ_ONLY,
    description: "Manifest changes since a revision and features changed on some platforms but not others (drift). Read-only.",
    inputSchema: { type: "object", properties: { base: { type: "string" }, repo: { type: "string" } } },
  },
  {
    name: "agensrc_parity_report",
    annotations: READ_ONLY,
    description: "Parity report as markdown (for PR comments), terminal text or JSON. Read-only.",
    inputSchema: {
      type: "object",
      properties: { format: { type: "string", enum: ["terminal", "markdown", "json"] }, repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_parity_init",
    annotations: MUTATING,
    description: "Write a starter .agensrc/features.yaml. Refuses to overwrite an existing manifest.",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_policy_explain",
    annotations: READ_ONLY,
    description:
      "Evaluate the repo policy profile: [[impact]] rules (changed paths that require fresh passing evidence such as xcode:test) and the parity gate against the current working-tree changes. Non-zero (isError) when land would be blocked. Read-only.",
    inputSchema: { type: "object", properties: { intent: { type: "string" }, repo: { type: "string" } } },
  },
  {
    name: "agensrc_land",
    annotations: DESTRUCTIVE,
    description:
      "Land intent as a structured git commit. Do NOT use bare git commit — this is the only allowed land path.",
    inputSchema: {
      type: "object",
      properties: {
        intent: { type: "string" },
        session: { type: "string" },
        subject: { type: "string" },
        repo: { type: "string" },
      },
      required: ["intent", "session"],
    },
  },
  {
    name: "agensrc_verify",
    annotations: READ_ONLY,
    description: "Verify land trailers on a commit range",
    inputSchema: {
      type: "object",
      properties: {
        range: { type: "string" },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_blast_radius",
    annotations: READ_ONLY,
    description: "Compute blast radius for dirty paths",
    inputSchema: {
      type: "object",
      properties: {
        paths: { type: "array", items: { type: "string" } },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_history_status",
    annotations: READ_ONLY,
    description: "Check whether history ops are safe (shallow clone detection)",
    inputSchema: {
      type: "object",
      properties: { repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_serialize",
    annotations: READ_ONLY,
    description: "Check if agent can proceed or must wait on another lease",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
        repo: { type: "string" },
      },
      required: ["agent", "paths"],
    },
  },
  {
    name: "agensrc_commute_check",
    annotations: READ_ONLY,
    description: "Check if two path sets commute (expanded via code graph)",
    inputSchema: {
      type: "object",
      properties: {
        path_a: { type: "array", items: { type: "string" } },
        path_b: { type: "array", items: { type: "string" } },
        repo: { type: "string" },
      },
      required: ["path_a", "path_b"],
    },
  },
  {
    name: "agensrc_repair",
    annotations: READ_ONLY,
    description: "Get conflict repair advice",
    inputSchema: {
      type: "object",
      properties: {
        theirs: { type: "string" },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_languages",
    annotations: READ_ONLY,
    description: "Supported languages, parsers, and detected optional toolchains (Swift/Kotlin are syntax-level)",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_worktree_status",
    annotations: MUTATING,
    description:
      "Current git worktree: own leases, leases held from other worktrees, cross-worktree conflicts, hook/policy warnings",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_worktree_list",
    annotations: READ_ONLY,
    description: "All git worktrees of this repository with leases, agents and enforcement state",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_worktree_conflicts",
    annotations: READ_ONLY,
    description: "Overlapping leases and uncommitted edits across worktrees",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_leases_list",
    annotations: READ_ONLY,
    description: "Active leases across all worktrees, with holder status (active|stale|orphaned)",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        mine: { type: "boolean", description: "Only leases from this worktree" },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_agents_list",
    annotations: READ_ONLY,
    description: "Agents registered in the shared coordination store with heartbeat health",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_agents_heartbeat",
    annotations: MUTATING,
    description: "Refresh this agent's liveness and optionally extend its leases (call on long tasks)",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        intent: { type: "string" },
        extend_secs: { type: "number" },
        repo: { type: "string" },
      },
      required: ["agent"],
    },
  },
  {
    name: "agensrc_session_recover",
    annotations: MUTATING,
    description:
      "After an interruption: list unfinished intents (default, read-only). With resume=<intent> continue it; with abandon=<intent> release its leases. Never modifies working-tree files.",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        resume: { type: "string" },
        reclaim: { type: "boolean" },
        abandon: { type: "string" },
        rebuild: { type: "boolean", description: "Re-import sessions from .agensrc/sessions after index loss" },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_codex_status",
    annotations: READ_ONLY,
    description: "Codex integration status for this repo (AGENTS.md block, project MCP config). Read-only.",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_codex_doctor",
    annotations: READ_ONLY,
    description: "Read-only Codex setup checks (git, init, AGENTS.md, MCP config, hooks). Exit failure is returned as isError.",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_schema_diff",
    annotations: READ_ONLY,
    description: "Structural JSON Schema changes vs --base (default HEAD). Informational. Read-only.",
    inputSchema: {
      type: "object",
      properties: {
        path: { type: "string" },
        base: { type: "string" },
        direction: { type: "string" },
        repo: { type: "string" },
      },
      required: ["path"],
    },
  },
  {
    name: "agensrc_parity_list",
    annotations: READ_ONLY,
    description: "Features declared in .agensrc/features.yaml. No file checks. Read-only.",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
  {
    name: "agensrc_parity_feature",
    annotations: READ_ONLY,
    description: "One feature: status, drift and schema compatibility of its schemas. Read-only.",
    inputSchema: {
      type: "object",
      properties: { id: { type: "string" }, repo: { type: "string" } },
      required: ["id"],
    },
  },
  {
    name: "agensrc_worktree_register",
    annotations: MUTATING,
    description: "Record the current worktree in the shared coordination store.",
    inputSchema: {
      type: "object",
      properties: { bootstrap: { type: "boolean" }, repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_worktree_cleanup",
    annotations: MUTATING,
    description: "Remove dead coordination rows. Dry run unless apply=true. Never touches working-tree files.",
    inputSchema: {
      type: "object",
      properties: {
        apply: { type: "boolean" },
        include_stale: { type: "boolean" },
        repo: { type: "string" },
      },
    },
  },
  {
    name: "agensrc_agents_status",
    annotations: READ_ONLY,
    description: "Agent heartbeat health in the shared coordination store. Read-only.",
    inputSchema: {
      type: "object",
      properties: { agent: { type: "string" }, repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_status",
    annotations: MUTATING,
    description:
      "Project snapshot: worktree status, unfinished sessions, and effective policy. Registers the current worktree.",
    inputSchema: { type: "object", properties: { repo: { type: "string" } } },
  },
];

function withRepo(args, a) {
  if (a.repo) args.unshift("--repo", a.repo);
  return args;
}

function cwdFor(a) {
  return a.repo || process.cwd();
}

const server = new Server(
  { name: "agensrc", version: "0.2.0" },
  { capabilities: { tools: {} } }
);

server.setRequestHandler(ListToolsRequestSchema, async () => ({ tools }));

server.setRequestHandler(CallToolRequestSchema, async (req) => {
  const name = req.params.name;
  const a = req.params.arguments || {};
  const cwd = cwdFor(a);
  try {
    let out;
    switch (name) {
      case "agensrc_init": {
        const args = ["init"];
        if (a.enforce) args.push("--enforce");
        if (a.codex) args.push("--codex");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_map":
        out = await runAgensrc(withRepo(["map"], a), cwd);
        break;
      case "agensrc_ask": {
        const kind = a.kind;
        let args;
        if (kind === "search") args = ["ask", "search", a.query || ""];
        else if (kind === "entity") args = ["ask", "entity", a.query || ""];
        else if (kind === "callers") args = ["ask", "callers", a.query || ""];
        else if (kind === "callees") args = ["ask", "callees", a.query || ""];
        else if (kind === "references") args = ["ask", "references", a.query || ""];
        else if (kind === "imports") args = ["ask", "imports", a.query || ""];
        else if (kind === "importers") args = ["ask", "importers", a.query || ""];
        else if (kind === "owners") args = ["ask", "owners", a.path || ""];
        else if (kind === "contracts") args = ["ask", "contracts"];
        else if (kind === "diagnostics") {
          args = ["ask", "diagnostics"];
          if (a.path) args.push("--path", a.path);
        }
        else if (kind === "what-changed") {
          args = ["ask", "what-changed"];
          if (a.intent) args.push("--intent", a.intent);
        } else throw new Error(`unknown ask kind: ${kind}`);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_begin": {
        const args = ["begin", "--goal", a.goal, "--agent", a.agent || "agensrc/mcp"];
        if (a.model) args.push("--model", a.model);
        if (a.harness) args.push("--harness", a.harness);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_claim": {
        const args = ["claim", "--agent", a.agent, "--intent", a.intent];
        for (const p of a.paths || []) args.push("--path", p);
        for (const s of a.symbols || []) args.push("--symbol", s);
        if (a.mode) args.push("--mode", a.mode);
        if (a.resource_kind) args.push("--resource-kind", a.resource_kind);
        if (a.reclaim_stale) args.push("--reclaim-stale");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_session_event": {
        const args = [
          "session",
          "event",
          a.session,
          "--kind",
          a.kind,
          "--detail",
          a.detail,
        ];
        if (a.path) args.push("--path", a.path);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_merge_check": {
        const args = ["merge-check"];
        if (a.theirs) args.push("--theirs", a.theirs);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_evidence": {
        const args = ["evidence", "--intent", a.intent];
        if (a.policy) args.push("--policy");
        else if (a.command) args.push("--command", a.command);
        else throw new Error("--command or policy=true required");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_evidence_provider": {
        const xcodeKinds = ["build", "test", "analyze"];
        const gradleKinds = ["build", "test", "lint", "connected-test"];
        if (a.provider === "xcode" && !xcodeKinds.includes(a.kind))
          throw new Error(`xcode kind must be one of ${xcodeKinds.join("|")}`);
        if (a.provider === "gradle" && !gradleKinds.includes(a.kind))
          throw new Error(`gradle kind must be one of ${gradleKinds.join("|")}`);
        if (a.provider !== "xcode" && a.provider !== "gradle")
          throw new Error("provider must be xcode or gradle");
        const args = ["evidence", a.provider, a.kind];
        if (a.intent) args.push("--intent", a.intent);
        if (a.no_record) args.push("--no-record");
        if (a.timeout_secs) args.push("--timeout-secs", String(a.timeout_secs));
        if (a.provider === "xcode") {
          for (const [k, f] of [["scheme", "--scheme"], ["workspace", "--workspace"], ["project", "--project"], ["destination", "--destination"], ["configuration", "--configuration"]])
            if (a[k]) args.push(f, a[k]);
        } else {
          if (a.project_dir) args.push("--project-dir", a.project_dir);
          if (a.task) args.push("--task", a.task);
        }
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_evidence_list": {
        out = await runAgensrc(withRepo(["evidence", "list", "--intent", a.intent], a), cwd);
        break;
      }
      case "agensrc_evidence_status": {
        if (a.provider !== "xcode" && a.provider !== "gradle")
          throw new Error("provider must be xcode or gradle");
        out = await runAgensrc(withRepo(["evidence", a.provider, "status"], a), cwd);
        break;
      }
      case "agensrc_schema_discover": {
        out = await runAgensrc(withRepo(["schema", "discover"], a), cwd);
        break;
      }
      case "agensrc_schema_validate": {
        const args = ["schema", "validate", a.schema];
        for (const i of a.instances || []) args.push("--instance", i);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_schema_compatibility":
      case "agensrc_schema_impact": {
        const sub = name === "agensrc_schema_impact" ? "impact" : "compatibility";
        const args = ["schema", sub, "--path", a.path];
        if (a.base) args.push("--base", a.base);
        if (a.direction) args.push("--direction", a.direction);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_parity_status": {
        const args = ["parity", "status"];
        if (a.feature) args.push("--feature", a.feature);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_parity_check": {
        const args = ["parity", "check"];
        if (a.strict) args.push("--strict");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_parity_diff": {
        const args = ["parity", "diff"];
        if (a.base) args.push("--base", a.base);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_parity_report": {
        const fmt = a.format || "json";
        if (!["terminal", "markdown", "json"].includes(fmt)) throw new Error("format must be terminal, markdown or json");
        out = await runAgensrc(withRepo(["parity", "report", "--format", fmt], a), cwd);
        break;
      }
      case "agensrc_parity_init": {
        out = await runAgensrc(withRepo(["parity", "init"], a), cwd);
        break;
      }
      case "agensrc_policy_explain": {
        const args = ["policy", "explain"];
        if (a.intent) args.push("--intent", a.intent);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_land": {
        if (a.force && policyRequiresLand(cwd)) {
          throw new Error(
            "force is disabled when require_agensrc_land is true; fix merge-check/leases instead"
          );
        }
        const args = ["land", "--intent", a.intent, "--session", a.session];
        if (a.subject) args.push("--subject", a.subject);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_verify": {
        const args = ["verify", "--range", a.range || "HEAD"];
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_blast_radius": {
        const args = ["blast-radius"];
        for (const p of a.paths || []) args.push("--path", p);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_history_status":
        out = await runAgensrc(withRepo(["history", "status"], a), cwd);
        break;
      case "agensrc_serialize": {
        const args = ["serialize", "--agent", a.agent];
        for (const p of a.paths || []) args.push("--path", p);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_commute_check": {
        const args = ["commute-check"];
        for (const p of a.path_a || []) args.push("--path-a", p);
        for (const p of a.path_b || []) args.push("--path-b", p);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_repair": {
        const args = ["repair"];
        if (a.theirs) args.push("--theirs", a.theirs);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_languages":
        out = await runAgensrc(withRepo(["languages"], a), cwd);
        break;
      case "agensrc_worktree_status":
        out = await runAgensrc(withRepo(["worktree", "status"], a), cwd);
        break;
      case "agensrc_worktree_list":
        out = await runAgensrc(withRepo(["worktree", "list"], a), cwd);
        break;
      case "agensrc_worktree_conflicts":
        out = await runAgensrc(withRepo(["worktree", "conflicts"], a), cwd);
        break;
      case "agensrc_leases_list": {
        const args = ["leases", "list"];
        if (a.agent) args.push("--agent", a.agent);
        if (a.mine) args.push("--mine");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_agents_list":
        out = await runAgensrc(withRepo(["agents", "list"], a), cwd);
        break;
      case "agensrc_agents_heartbeat": {
        const args = ["agents", "heartbeat", "--agent", a.agent];
        if (a.intent) args.push("--intent", a.intent);
        if (a.extend_secs) args.push("--extend-secs", String(a.extend_secs));
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_session_recover": {
        if (a.resume && a.abandon) throw new Error("pass either resume or abandon, not both");
        const args = ["session", "recover"];
        if (a.agent) args.push("--agent", a.agent);
        if (a.resume) {
          args.push("--resume", a.resume);
          if (a.reclaim) args.push("--reclaim");
        }
        if (a.abandon) args.push("--abandon", a.abandon);
        if (a.rebuild) args.push("--rebuild");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_codex_status":
        out = await runAgensrc(withRepo(["codex", "status"], a), cwd);
        break;
      case "agensrc_codex_doctor":
        out = await runAgensrc(withRepo(["codex", "doctor"], a), cwd);
        break;
      case "agensrc_schema_diff": {
        const args = ["schema", "diff", "--path", a.path];
        if (a.base) args.push("--base", a.base);
        if (a.direction) args.push("--direction", a.direction);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_parity_list":
        out = await runAgensrc(withRepo(["parity", "list"], a), cwd);
        break;
      case "agensrc_parity_feature":
        out = await runAgensrc(withRepo(["parity", "feature", a.id], a), cwd);
        break;
      case "agensrc_worktree_register": {
        const args = ["worktree", "register"];
        if (a.bootstrap) args.push("--bootstrap");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_worktree_cleanup": {
        const args = ["worktree", "cleanup"];
        if (a.apply) args.push("--apply");
        if (a.include_stale) args.push("--include-stale");
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_agents_status": {
        const args = ["agents", "status"];
        if (a.agent) args.push("--agent", a.agent);
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_status": {
        const wt = await runAgensrc(withRepo(["worktree", "status"], a), cwd);
        const recover = await runAgensrc(withRepo(["session", "recover"], a), cwd);
        const policy = await runAgensrc(withRepo(["policy"], a), cwd);
        out = JSON.stringify({
          worktree: JSON.parse(wt),
          recover: JSON.parse(recover),
          policy: JSON.parse(policy),
        });
        break;
      }
      default:
        throw new Error(`unknown tool: ${name}`);
    }
    return { content: [{ type: "text", text: out }] };
  } catch (e) {
    return {
      content: [{ type: "text", text: String(e.message || e) }],
      isError: true,
    };
  }
});

const transport = new StdioServerTransport();
await server.connect(transport);
