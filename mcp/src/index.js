#!/usr/bin/env node
/**
 * Agensrc MCP server — wraps the `agensrc` CLI so agents use the protocol by default.
 */
import { spawn } from "node:child_process";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
} from "@modelcontextprotocol/sdk/types.js";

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

const tools = [
  {
    name: "agensrc_init",
    description: "Initialize agensrc in the current git repo",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "agensrc_map",
    description: "Refresh the code graph index",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "agensrc_ask",
    description: "Query code graph: search|entity|callers|owners|contracts|what-changed",
    inputSchema: {
      type: "object",
      properties: {
        kind: { type: "string" },
        query: { type: "string" },
        path: { type: "string" },
        intent: { type: "string" },
      },
      required: ["kind"],
    },
  },
  {
    name: "agensrc_begin",
    description: "Start an intent + session before editing",
    inputSchema: {
      type: "object",
      properties: {
        goal: { type: "string" },
        agent: { type: "string" },
        model: { type: "string" },
      },
      required: ["goal"],
    },
  },
  {
    name: "agensrc_claim",
    description: "Claim path/symbol leases before editing (fail on overlap)",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        intent: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
        symbols: { type: "array", items: { type: "string" } },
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
      },
      required: ["session", "kind", "detail"],
    },
  },
  {
    name: "agensrc_merge_check",
    description: "Semantic + textual merge check before land",
    inputSchema: {
      type: "object",
      properties: {
        theirs: { type: "string" },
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
      },
      required: ["intent", "command"],
    },
  },
  {
    name: "agensrc_land",
    description: "Land intent as a structured git commit (preferred over bare git commit)",
    inputSchema: {
      type: "object",
      properties: {
        intent: { type: "string" },
        session: { type: "string" },
        subject: { type: "string" },
        force: { type: "boolean" },
      },
      required: ["intent", "session"],
    },
  },
  {
    name: "agensrc_history_status",
    description: "Check whether history ops are safe (shallow clone detection)",
    inputSchema: { type: "object", properties: {} },
  },
  {
    name: "agensrc_serialize",
    description: "Check if agent can proceed or must wait on another lease",
    inputSchema: {
      type: "object",
      properties: {
        agent: { type: "string" },
        paths: { type: "array", items: { type: "string" } },
      },
      required: ["agent", "paths"],
    },
  },
  {
    name: "agensrc_commute_check",
    description: "Check if two path sets commute (independent)",
    inputSchema: {
      type: "object",
      properties: {
        path_a: { type: "array", items: { type: "string" } },
        path_b: { type: "array", items: { type: "string" } },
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
      },
    },
  },
];

const server = new Server(
  { name: "agensrc", version: "0.1.0" },
  { capabilities: { tools: {} } }
);

server.setRequestHandler(ListToolsRequestSchema, async () => ({ tools }));

server.setRequestHandler(CallToolRequestSchema, async (req) => {
  const name = req.params.name;
  const a = req.params.arguments || {};
  try {
    let out;
    switch (name) {
      case "agensrc_init":
        out = await runAgensrc(["init"]);
        break;
      case "agensrc_map":
        out = await runAgensrc(["map"]);
        break;
      case "agensrc_ask": {
        const kind = a.kind;
        if (kind === "search") out = await runAgensrc(["ask", "search", a.query || ""]);
        else if (kind === "entity") out = await runAgensrc(["ask", "entity", a.query || ""]);
        else if (kind === "callers") out = await runAgensrc(["ask", "callers", a.query || ""]);
        else if (kind === "owners") out = await runAgensrc(["ask", "owners", a.path || ""]);
        else if (kind === "contracts") out = await runAgensrc(["ask", "contracts"]);
        else if (kind === "what-changed")
          out = await runAgensrc(["ask", "what-changed", "--intent", a.intent || ""]);
        else throw new Error(`unknown ask kind: ${kind}`);
        break;
      }
      case "agensrc_begin": {
        const args = ["begin", "--goal", a.goal, "--agent", a.agent || "agensrc/mcp"];
        if (a.model) args.push("--model", a.model);
        out = await runAgensrc(args);
        break;
      }
      case "agensrc_claim": {
        const args = ["claim", "--agent", a.agent, "--intent", a.intent];
        for (const p of a.paths || []) args.push("--path", p);
        for (const s of a.symbols || []) args.push("--symbol", s);
        out = await runAgensrc(args);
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
        out = await runAgensrc(args);
        break;
      }
      case "agensrc_merge_check": {
        const args = ["merge-check"];
        if (a.theirs) args.push("--theirs", a.theirs);
        out = await runAgensrc(args);
        break;
      }
      case "agensrc_evidence":
        out = await runAgensrc([
          "evidence",
          "--intent",
          a.intent,
          "--command",
          a.command,
        ]);
        break;
      case "agensrc_land": {
        const args = [
          "land",
          "--intent",
          a.intent,
          "--session",
          a.session,
        ];
        if (a.subject) args.push("--subject", a.subject);
        if (a.force) args.push("--force");
        out = await runAgensrc(args);
        break;
      }
      case "agensrc_history_status":
        out = await runAgensrc(["history", "status"]);
        break;
      case "agensrc_serialize": {
        const args = ["serialize", "--agent", a.agent];
        for (const p of a.paths || []) args.push("--path", p);
        out = await runAgensrc(args);
        break;
      }
      case "agensrc_commute_check": {
        const args = ["commute-check"];
        for (const p of a.path_a || []) args.push("--path-a", p);
        for (const p of a.path_b || []) args.push("--path-b", p);
        out = await runAgensrc(args);
        break;
      }
      case "agensrc_repair": {
        const args = ["repair"];
        if (a.theirs) args.push("--theirs", a.theirs);
        out = await runAgensrc(args);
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
