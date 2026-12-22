// MCP wrapper tests against a fake AGENSRC_BIN: no Rust build, no repository needed.
// The fake records its argv so we can assert exactly what each tool would run.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const server = path.join(here, "..", "src", "index.js");

function makeFake(dir) {
  const bin = path.join(dir, "fake-agensrc");
  fs.writeFileSync(
    bin,
    `#!/usr/bin/env node
const fs = require("node:fs");
fs.appendFileSync(process.env.FAKE_LOG, JSON.stringify(process.argv.slice(2)) + "\\n");
const args = process.argv.slice(2);
if (args.includes("--agent") && args.includes("conflicted")) {
  process.stdout.write(JSON.stringify({ error: "lease_conflict", conflict: { suggestion: "serialize" } }));
  process.stderr.write("error: lease conflict with agent X\\n");
  process.exit(1);
}
process.stdout.write(JSON.stringify({ ok: true, argv: args }));
`,
    { mode: 0o755 }
  );
  return bin;
}

async function connect() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "agensrc-mcp-"));
  const log = path.join(dir, "calls.log");
  fs.writeFileSync(log, "");
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [server],
    env: { ...process.env, AGENSRC_BIN: makeFake(dir), FAKE_LOG: log },
  });
  const client = new Client({ name: "test", version: "0" });
  await client.connect(transport);
  const calls = () =>
    fs
      .readFileSync(log, "utf8")
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l));
  return { client, calls, close: () => client.close() };
}

test("lists the mobile/Codex tools with read-only vs mutating annotations", async () => {
  const { client, close } = await connect();
  const { tools } = await client.listTools();
  const by = Object.fromEntries(tools.map((t) => [t.name, t]));
  for (const n of [
    "agensrc_worktree_status",
    "agensrc_worktree_conflicts",
    "agensrc_leases_list",
    "agensrc_agents_heartbeat",
    "agensrc_session_recover",
    "agensrc_languages",
    "agensrc_codex_status",
  ]) {
    assert.ok(by[n], `missing tool ${n}`);
  }
  assert.equal(by.agensrc_worktree_status.annotations.readOnlyHint, false);
  assert.ok(by.agensrc_schema_diff, "missing tool agensrc_schema_diff");
  assert.ok(by.agensrc_status, "missing tool agensrc_status");
  assert.ok(by.agensrc_codex_doctor, "missing tool agensrc_codex_doctor");
  assert.equal(by.agensrc_leases_list.annotations.readOnlyHint, true);
  assert.equal(by.agensrc_claim.annotations.readOnlyHint, false);
  assert.equal(by.agensrc_land.annotations.destructiveHint, true);
  // every tool declares its intent
  for (const t of tools) assert.ok(t.annotations, `${t.name} has no annotations`);
  await close();
});

test("claim forwards mode, resource kind and reclaim flag", async () => {
  const { client, calls, close } = await connect();
  await client.callTool({
    name: "agensrc_claim",
    arguments: {
      agent: "a",
      intent: "i",
      paths: ["x.swift"],
      mode: "shared_read",
      resource_kind: "path",
      reclaim_stale: true,
    },
  });
  const argv = calls().at(-1);
  assert.deepEqual(argv.slice(0, 1), ["--json"]);
  for (const f of ["claim", "--mode", "shared_read", "--resource-kind", "--reclaim-stale", "--path", "x.swift"]) {
    assert.ok(argv.includes(f), `${f} missing from ${argv}`);
  }
  await close();
});

test("conflict output (stdout JSON + stderr) reaches the model with isError", async () => {
  const { client, close } = await connect();
  const r = await client.callTool({
    name: "agensrc_claim",
    arguments: { agent: "conflicted", intent: "i", paths: ["x"] },
  });
  assert.equal(r.isError, true);
  const text = r.content[0].text;
  assert.match(text, /lease conflict/);
  assert.match(text, /"suggestion"/);
  await close();
});

test("recover: read-only scan by default, resume/abandon are explicit and exclusive", async () => {
  const { client, calls, close } = await connect();
  await client.callTool({ name: "agensrc_session_recover", arguments: {} });
  assert.deepEqual(calls().at(-1), ["--json", "session", "recover"]);
  await client.callTool({ name: "agensrc_session_recover", arguments: { resume: "abc", reclaim: true } });
  assert.deepEqual(calls().at(-1), ["--json", "session", "recover", "--resume", "abc", "--reclaim"]);
  const both = await client.callTool({
    name: "agensrc_session_recover",
    arguments: { resume: "a", abandon: "b" },
  });
  assert.equal(both.isError, true);
  await close();
});

test("ask diagnostics, begin harness, worktree and heartbeat map to CLI args", async () => {
  const { client, calls, close } = await connect();
  await client.callTool({ name: "agensrc_ask", arguments: { kind: "diagnostics", path: "A.swift" } });
  assert.deepEqual(calls().at(-1), ["--json", "ask", "diagnostics", "--path", "A.swift"]);
  await client.callTool({ name: "agensrc_begin", arguments: { goal: "g", harness: "codex" } });
  assert.ok(calls().at(-1).includes("--harness"));
  await client.callTool({ name: "agensrc_worktree_conflicts", arguments: {} });
  assert.deepEqual(calls().at(-1), ["--json", "worktree", "conflicts"]);
  await client.callTool({
    name: "agensrc_agents_heartbeat",
    arguments: { agent: "a", extend_secs: 600 },
  });
  assert.deepEqual(calls().at(-1), ["--json", "agents", "heartbeat", "--agent", "a", "--extend-secs", "600"]);
  await close();
});

test("evidence provider tools map to CLI args and validate provider/kind", async () => {
  const { client, calls, close } = await connect();
  await client.callTool({
    name: "agensrc_evidence_provider",
    arguments: { provider: "xcode", kind: "test", scheme: "App", destination: "platform=macOS", intent: "i" },
  });
  assert.deepEqual(calls().at(-1), [
    "--json", "evidence", "xcode", "test", "--intent", "i",
    "--scheme", "App", "--destination", "platform=macOS",
  ]);
  await client.callTool({
    name: "agensrc_evidence_provider",
    arguments: { provider: "gradle", kind: "connected-test", project_dir: "android", no_record: true },
  });
  assert.deepEqual(calls().at(-1), [
    "--json", "evidence", "gradle", "connected-test", "--no-record", "--project-dir", "android",
  ]);
  const before = calls().length;
  const bad = await client.callTool({
    name: "agensrc_evidence_provider",
    arguments: { provider: "xcode", kind: "lint" },
  });
  assert.equal(bad.isError, true);
  assert.equal(calls().length, before, "invalid kind must not reach the CLI");
  await client.callTool({ name: "agensrc_evidence_list", arguments: { intent: "i" } });
  assert.deepEqual(calls().at(-1), ["--json", "evidence", "list", "--intent", "i"]);
  await client.callTool({ name: "agensrc_evidence_status", arguments: { provider: "gradle" } });
  assert.deepEqual(calls().at(-1), ["--json", "evidence", "gradle", "status"]);
  const { tools } = await client.listTools();
  const by = Object.fromEntries(tools.map((t) => [t.name, t]));
  assert.equal(by.agensrc_evidence_list.annotations.readOnlyHint, true);
  assert.equal(by.agensrc_evidence_status.annotations.readOnlyHint, true);
  assert.equal(by.agensrc_evidence_provider.annotations.readOnlyHint, false);
  await close();
});

test("schema tools are read-only and map to CLI args", async () => {
  const { client, calls, close } = await connect();
  const { tools } = await client.listTools();
  const by = Object.fromEntries(tools.map((t) => [t.name, t]));
  for (const n of ["agensrc_schema_discover", "agensrc_schema_validate", "agensrc_schema_compatibility", "agensrc_schema_impact"]) {
    assert.equal(by[n].annotations.readOnlyHint, true, n);
  }
  await client.callTool({ name: "agensrc_schema_discover", arguments: {} });
  assert.deepEqual(calls().at(-1), ["--json", "schema", "discover"]);
  await client.callTool({ name: "agensrc_schema_validate", arguments: { schema: "s.json", instances: ["a.json", "b.json"] } });
  assert.deepEqual(calls().at(-1), ["--json", "schema", "validate", "s.json", "--instance", "a.json", "--instance", "b.json"]);
  await client.callTool({
    name: "agensrc_schema_compatibility",
    arguments: { path: "s.json", base: "main", direction: "forward" },
  });
  assert.deepEqual(calls().at(-1), ["--json", "schema", "compatibility", "--path", "s.json", "--base", "main", "--direction", "forward"]);
  await client.callTool({ name: "agensrc_schema_impact", arguments: { path: "s.json" } });
  assert.deepEqual(calls().at(-1), ["--json", "schema", "impact", "--path", "s.json"]);
  await close();
});

test("parity tools: read-only except init, and map to CLI args", async () => {
  const { client, calls, close } = await connect();
  const { tools } = await client.listTools();
  const by = Object.fromEntries(tools.map((t) => [t.name, t]));
  for (const n of ["agensrc_parity_status", "agensrc_parity_check", "agensrc_parity_diff", "agensrc_parity_report"]) {
    assert.equal(by[n].annotations.readOnlyHint, true, n);
  }
  assert.equal(by.agensrc_parity_init.annotations.readOnlyHint, false);
  await client.callTool({ name: "agensrc_parity_status", arguments: { feature: "login" } });
  assert.deepEqual(calls().at(-1), ["--json", "parity", "status", "--feature", "login"]);
  await client.callTool({ name: "agensrc_parity_check", arguments: { strict: true } });
  assert.deepEqual(calls().at(-1), ["--json", "parity", "check", "--strict"]);
  await client.callTool({ name: "agensrc_parity_diff", arguments: { base: "main" } });
  assert.deepEqual(calls().at(-1), ["--json", "parity", "diff", "--base", "main"]);
  await client.callTool({ name: "agensrc_parity_report", arguments: { format: "markdown" } });
  assert.deepEqual(calls().at(-1), ["--json", "parity", "report", "--format", "markdown"]);
  const bad = await client.callTool({ name: "agensrc_parity_report", arguments: { format: "pdf" } });
  assert.equal(bad.isError, true);
  await close();
});

test("policy explain is read-only and forwards the intent", async () => {
  const { client, calls, close } = await connect();
  const { tools } = await client.listTools();
  assert.equal(tools.find((t) => t.name === "agensrc_policy_explain").annotations.readOnlyHint, true);
  await client.callTool({ name: "agensrc_policy_explain", arguments: { intent: "i" } });
  assert.deepEqual(calls().at(-1), ["--json", "policy", "explain", "--intent", "i"]);
  await close();
});
