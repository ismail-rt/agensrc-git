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
        reject(new Error(stderr || stdout || `agensrc exited ${code}`));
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
    description:
      "Initialize agensrc. Soft by default (map/ask, no hooks). Pass enforce=true for land policy + hooks.",
    inputSchema: {
      type: "object",
      properties: {
        repo: { type: "string" },
        enforce: { type: "boolean", description: "Install hooks and turn on land policy" },
      },
      additionalProperties: false,
    },
  },
  {
    name: "agensrc_map",
    description: "Refresh the code graph index. Prefer ask over blind grep.",
    inputSchema: {
      type: "object",
      properties: { repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_ask",
    description:
      "Query code graph (mandatory navigation): search|entity|callers|callees|references|imports|importers|owners|contracts|what-changed",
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
    description: "Start an intent + session before editing (mandatory)",
    inputSchema: {
      type: "object",
      properties: {
        goal: { type: "string" },
        agent: { type: "string" },
        model: { type: "string" },
        repo: { type: "string" },
      },
      required: ["goal"],
    },
  },
  {
    name: "agensrc_claim",
    description: "Claim path/symbol leases before editing (mandatory; fails on overlap)",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        intent: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
        symbols: { type: "array", items: { type: "string" } },
        repo: { type: "string" },
      },
      required: ["agent", "intent", "paths"],
    },
  },
  {
    name: "agensrc_session_event",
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
    name: "agensrc_land",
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
    description: "Check whether history ops are safe (shallow clone detection)",
    inputSchema: {
      type: "object",
      properties: { repo: { type: "string" } },
    },
  },
  {
    name: "agensrc_serialize",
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
    description: "Get conflict repair advice",
    inputSchema: {
      type: "object",
      properties: {
        theirs: { type: "string" },
        repo: { type: "string" },
      },
    },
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
  { name: "agensrc", version: "0.1.0" },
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
        out = await runAgensrc(withRepo(args, a), cwd);
        break;
      }
      case "agensrc_claim": {
        const args = ["claim", "--agent", a.agent, "--intent", a.intent];
        for (const p of a.paths || []) args.push("--path", p);
        for (const s of a.symbols || []) args.push("--symbol", s);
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
