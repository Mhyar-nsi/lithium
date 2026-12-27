import crypto from "node:crypto";
import Fastify from "fastify";
import { Queue } from "bullmq";
import {
  PORT,
  QUEUE_NAME,
  bullConnection,
  createPool,
  createRedis,
  ensureSchema,
  runIntegrationChecks,
} from "./common";

const pool = createPool();
const redis = createRedis();
const queue = new Queue(QUEUE_NAME, { connection: bullConnection() });
const app = Fastify({ logger: false });

app.get("/", async () => ({
  service: "lithium-acceptance-node-api",
  strategy: "compose",
  endpoints: [
    "/healthz",
    "/readyz",
    "/integration-check",
    "/records",
    "/jobs",
  ],
}));

app.get("/healthz", async () => ({ status: "ok" }));

app.get("/readyz", async (_request, reply) => {
  const checks = await runIntegrationChecks(pool, redis, false);
  const pg = checks.postgres as { ok: boolean };
  const cache = checks.redis as { ok: boolean };
  if (!pg.ok || !cache.ok) {
    return reply.code(503).send({ status: "not_ready", ...checks });
  }
  return { status: "ready", ...checks };
});

app.get("/integration-check", async (_request, reply) => {
  const checks = await runIntegrationChecks(pool, redis, true);
  const pg = checks.postgres as { ok: boolean };
  const cache = checks.redis as { ok: boolean };
  const ok = pg.ok && cache.ok;
  return reply.code(ok ? 200 : 503).send({ ok, ...checks });
});

app.get("/records", async (_request, reply) => {
  try {
    await ensureSchema(pool);
    const result = await pool.query(
      "SELECT id, name, created_at FROM records ORDER BY id DESC LIMIT 100",
    );
    return { records: result.rows };
  } catch (error) {
    return reply.code(503).send({ error: (error as Error).message });
  }
});

app.post("/records", async (request, reply) => {
  const body = (request.body ?? {}) as { name?: unknown };
  const name = typeof body.name === "string" ? body.name.trim() : "";
  if (!name || name.length > 200) {
    return reply.code(400).send({ error: "name must be a non-empty string" });
  }
  try {
    await ensureSchema(pool);
    const result = await pool.query(
      "INSERT INTO records(name) VALUES($1) RETURNING id, name, created_at",
      [name],
    );
    return reply.code(201).send({ record: result.rows[0] });
  } catch (error) {
    return reply.code(503).send({ error: (error as Error).message });
  }
});

app.post("/jobs", async (request, reply) => {
  const body = (request.body ?? {}) as { value?: unknown };
  const value = typeof body.value === "string" ? body.value.trim() : "";
  if (!value || value.length > 200) {
    return reply.code(400).send({ error: "value must be a non-empty string" });
  }
  try {
    await ensureSchema(pool);
    const id = crypto.randomUUID();
    await pool.query("INSERT INTO queue_jobs(id, input) VALUES($1, $2)", [
      id,
      value,
    ]);
    await queue.add(
      "process",
      { jobId: id, value },
      { jobId: id, removeOnComplete: false, removeOnFail: false },
    );
    return reply.code(202).send({ id, status: "queued" });
  } catch (error) {
    return reply.code(503).send({ error: (error as Error).message });
  }
});

app.get("/jobs/:id", async (request, reply) => {
  const { id } = request.params as { id: string };
  try {
    await ensureSchema(pool);
    const queued = await pool.query(
      "SELECT id, input, created_at FROM queue_jobs WHERE id = $1",
      [id],
    );
    if (queued.rowCount === 0) {
      return reply.code(404).send({ error: "job not found" });
    }
    const done = await pool.query(
      "SELECT job_id, result, completed_at FROM job_results WHERE job_id = $1",
      [id],
    );
    let state = "unknown";
    try {
      const job = await queue.getJob(id);
      if (job) {
        state = await job.getState();
      }
    } catch {
      state = "unknown";
    }
    return {
      id,
      input: queued.rows[0].input,
      state,
      result: done.rows[0]?.result ?? null,
      completed_at: done.rows[0]?.completed_at ?? null,
    };
  } catch (error) {
    return reply.code(503).send({ error: (error as Error).message });
  }
});

app.setErrorHandler((error, _request, reply) => {
  reply.code(500).send({ error: error.message });
});

const shutdown = async () => {
  await app.close();
  await queue.close();
  await redis.quit();
  await pool.end();
  process.exit(0);
};
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);

const start = async () => {
  try {
    await ensureSchema(pool);
  } catch (error) {
    console.error(`schema init deferred: ${(error as Error).message}`);
  }
  await app.listen({ host: "0.0.0.0", port: PORT });
  console.log(`api listening on ${PORT}`);
};

start().catch((error) => {
  console.error(`api failed: ${(error as Error).message}`);
  process.exit(1);
});
