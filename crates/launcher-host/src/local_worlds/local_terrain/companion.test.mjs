import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const SOURCE = readFileSync(new URL("./companion.js", import.meta.url), "utf8").replace(/^import .*$/gm, "");
const CONFIG = {
  nonce: "nonce", prefix: "PREFIX ", event: "sync", partBytes: 2048, maxQueries: 4,
  maxNameBytes: 256, maxStateBytes: 4096, maxMetadataBytes: 131072, unknown: 65535,
  dimensions: ["overworld", "nether", "the_end"], cellsPerTick: 512, reportTicks: 20, syncTicks: 40,
};

/** Milliseconds of server time, which outlive any one run of the script. */
let clock = 1_700_000_000_000;

/** One run of the script in a server whose ticking areas finish loading when `settle` says so. */
function companion(settle = () => Promise.resolve()) {
  const areas = new Set();
  const replies = [];
  let sync, tick;
  const block = { typeId: "minecraft:stone", permutation: { getAllStates: () => ({}) } };
  const world = {
    getDimension: () => ({ getBlock: () => block }),
    tickingAreaManager: {
      createTickingArea(id) {
        if (areas.has(id)) throw new Error("identifier in use");
        areas.add(id);
        return settle(id);
      },
      hasTickingArea: id => areas.has(id),
      removeTickingArea: id => areas.delete(id),
    },
  };
  const system = {
    afterEvents: { scriptEventReceive: { subscribe: handler => { sync = handler; } } },
    runInterval: handler => { tick = handler; },
  };
  const console = { warn: line => replies.push(JSON.parse(line.slice(CONFIG.prefix.length))) };
  new Function("world", "system", "ScriptEventSource", "config", "console", "Date", SOURCE)(
    world, system, { Server: "Server" }, CONFIG, console, { now: () => clock });
  return {
    areas,
    replies,
    /** Lists `ids` as the queries being read, for as many ticks as given. */
    async read(ids, ticks) {
      const queries = ids.map(id => ({ id, dimension: 1, min: [id * 1000, 64, 0], size: [1, 1, 1], load: true }));
      for (let count = 0; count < ticks; ++count) {
        if (count % 5 === 0) sync({ id: "sync", sourceType: "Server", message: JSON.stringify({ nonce: "nonce", queries }) });
        clock += 50;
        tick();
        await new Promise(setImmediate);
      }
    },
    /** Every distinct answer to query `id`, in order. */
    answers: id => [...new Set(replies.filter(reply => reply.id === id)
      .map(({ data }) => data.includes("scanned") ? "scanned" : JSON.parse(data)))],
  };
}

test("replacing every loaded region at once never reports a failure", async () => {
  const server = companion();
  await server.read([1, 2, 3, 4], 10);
  await server.read([5, 6, 7, 8], 30);
  for (const id of [5, 6, 7, 8]) assert.deepEqual(server.answers(id), ["scanned", "working"]);
  assert.equal(server.areas.size, 4, "the replaced regions are released");
});

test("a query waits for areas that are still loading, then runs", async () => {
  const loaded = [];
  const server = companion(id => new Promise(resolve => { if (loaded.push(resolve) > 4) resolve(id); }));
  await server.read([1, 2, 3, 4], 10);
  await server.read([5], 30);
  assert.deepEqual(server.answers(5), ["working"]);
  assert.equal(server.areas.size, 4, "never more areas than queries allowed");
  loaded.forEach(resolve => resolve());
  await server.read([5], 10);
  assert.deepEqual(server.answers(5), ["working", "scanned"]);
});

test("a refused load reports failure until a retry succeeds", async () => {
  let refused = true;
  const server = companion(() => refused ? Promise.reject(new Error("refused")) : Promise.resolve());
  await server.read([1], 30);
  assert.deepEqual(server.answers(1), ["failed"]);
  refused = false;
  server.areas.clear();
  await server.read([1], 50);
  assert.deepEqual(server.answers(1), ["failed", "scanned", "working"]);
});

test("replies after a reload are newer than every earlier one", async () => {
  const before = companion();
  await before.read([1], 200);
  const after = companion();
  await after.read([1], 30);
  const [last, next] = [before.replies.at(-1), after.replies[0]];
  assert.ok(next.sequence > last.sequence, `${next.sequence} follows ${last.sequence}`);
  assert.ok(Number.isSafeInteger(next.sequence));
});
