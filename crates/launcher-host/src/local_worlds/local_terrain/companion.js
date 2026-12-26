// Answers the launcher's block queries. Queries arrive as script events that only the server
// console can send, and replies leave as marked log lines. Every query is rescanned for as long
// as the launcher keeps listing it, and a scan is sent only when it differs from the last one.
import { world, system, ScriptEventSource } from '@minecraft/server';
import config from './config.js';

const queries = new Map();
// Every ticking area from its creation until it is gone, so slow ones still count to the limit.
const areas = new Set();
let tick = 0;
let synced = 0;

// Escaping keeps one character one byte, whichever way a reply is split.
const ascii = text => text.replace(/[\u007f-\uffff]/g, c => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'));

function report(query, reply) {
    const data = ascii(reply);
    query.reported = tick;
    query.sequence += 1;
    const total = Math.ceil(data.length / config.partBytes);
    for (let part = 0; part < total; ++part) {
        console.warn(config.prefix + JSON.stringify({
            nonce: config.nonce, id: query.id, sequence: query.sequence, part, total,
            data: data.slice(part * config.partBytes, (part + 1) * config.partBytes),
        }));
    }
}

// Starts a query, or retries one that failed. It counts as failed until a retry succeeds.
function begin(query) {
    query.tried = tick;
    try {
        query.blocks = world.getDimension(config.dimensions[query.dimension]);
        if (query.load) load(query);
        else query.failed = false;
    } catch {
        query.failed = true;
    }
}

function load(query) {
    const [x, y, z] = query.min;
    const [sx, sy, sz] = query.size;
    const area = { id: `cinnabar_terrain_${config.nonce}_${query.id}`, settled: false, wanted: true };
    world.tickingAreaManager.createTickingArea(area.id, {
        dimension: query.blocks, from: { x, y, z }, to: { x: x + sx - 1, y: y + sy - 1, z: z + sz - 1 },
    }).then(() => { query.failed = false; }, () => { query.failed = true; area.wanted = false; })
        .then(() => { area.settled = true; });
    areas.add(area);
    query.area = area;
}

function end(query) {
    if (query.area) query.area.wanted = false;
    queries.delete(query.id);
}

// Removes an unwanted area once its creation has settled; a failed removal is retried.
function sweep(area) {
    if (area.wanted || !area.settled) return;
    try {
        const manager = world.tickingAreaManager;
        if (manager.hasTickingArea(area.id)) manager.removeTickingArea(area.id);
        areas.delete(area);
    } catch { }
}

system.afterEvents.scriptEventReceive.subscribe(event => {
    if (event.id !== config.event || event.sourceType !== ScriptEventSource.Server) return;
    let message;
    try { message = JSON.parse(event.message); } catch { return; }
    if (message.nonce !== config.nonce) return;
    synced = tick;
    const listed = new Set(message.queries.map(({ id }) => id));
    for (const query of queries.values()) if (!listed.has(query.id)) end(query);
    for (const request of message.queries) {
        if (queries.has(request.id)) continue;
        // Counting from the clock keeps replies newer than any sent before a /reload.
        queries.set(request.id, { ...request, failed: false, sequence: Date.now(), reported: tick });
    }
});

// Canonical block states name their types, which the script API leaves out.
function typed(value) {
    if (typeof value === 'boolean') return { type: 'byte', value: Number(value) };
    return { type: typeof value === 'number' ? 'int' : 'string', value };
}

// The palette index of one block, or unknown when it is unloaded, out of the world or over a limit.
function sample(query, scan, position) {
    try {
        const block = query.blocks.getBlock(position);
        if (!block) return config.unknown;
        const name = block.typeId;
        const plain = block.permutation.getAllStates();
        const key = name + JSON.stringify(plain);
        const known = scan.indices.get(key);
        if (known !== undefined) return known;
        const states = Object.fromEntries(Object.entries(plain).map(([state, value]) => [state, typed(value)]));
        const nameBytes = ascii(name).length;
        const stateBytes = ascii(JSON.stringify(states)).length;
        const bytes = scan.bytes + nameBytes + stateBytes;
        if (nameBytes > config.maxNameBytes || stateBytes > config.maxStateBytes
            || bytes > config.maxMetadataBytes) return config.unknown;
        scan.bytes = bytes;
        scan.indices.set(key, scan.palette.length);
        return scan.palette.push({ name, states }) - 1;
    } catch {
        return config.unknown;
    }
}

// Samples the next cell, in x, z, y order; true once that completes the region.
function advance(query) {
    const scan = query.scan ??= { cells: [], palette: [], indices: new Map(), bytes: 0 };
    const [x, y, z] = query.min;
    const [sx, sy, sz] = query.size;
    const cell = scan.cells.length;
    const column = Math.floor(cell / sy);
    scan.cells.push(sample(query, scan, {
        x: x + Math.floor(column / sz), y: y + cell % sy, z: z + column % sz,
    }));
    if (scan.cells.length < sx * sy * sz) return false;
    query.scan = undefined;
    const reply = JSON.stringify({ scanned: { palette: scan.palette, cells: scan.cells } });
    if (reply !== query.sent) report(query, reply);
    query.sent = reply;
    return true;
}

system.runInterval(() => {
    tick += 1;
    if (tick - synced > config.syncTicks) queries.forEach(end);
    areas.forEach(sweep);
    for (const query of queries.values()) {
        const loading = query.area?.settled === false;
        if (tick - query.reported >= config.reportTicks) report(query, query.failed ? '"failed"' : '"working"');
        const due = query.tried === undefined
            || query.failed && !loading && tick - query.tried >= config.reportTicks;
        // Ended queries can still hold every ticking area, so a new one waits its turn.
        if (due && !(query.load && areas.size >= config.maxQueries)) begin(query);
    }
    // One budget, spread evenly over the queries that can be scanned.
    const ready = [...queries.values()].filter(query =>
        query.tried !== undefined && !query.failed && query.area?.settled !== false);
    for (let left = config.cellsPerTick; left > 0 && ready.length > 0; --left) {
        const next = left % ready.length;
        if (advance(ready[next])) ready.splice(next, 1);
    }
});
