import { Pool } from "pg";
import Redis from "ioredis";

export const DATABASE_URL = process.env.DATABASE_URL ?? "";
export const REDIS_URL = process.env.REDIS_URL ?? "";
export const QUEUE_NAME = process.env.QUEUE_NAME ?? "jobs";
export const PORT = Number(process.env.PORT ?? "3000");

export function createPool(): Pool {
  return new Pool({
    connectionString: DATABASE_URL,
    max: 5,
    connectionTimeoutMillis: 3000,
    idleTimeoutMillis: 10000,
  });
}

export function createRedis(): Redis {
  const client = new Redis(REDIS_URL, {
    maxRetriesPerRequest: null,
    connectTimeout: 3000,
  });
  client.on("error", (error) => {
    console.error(`redis error: ${error.message}`);
  });
  return client;
}

export function bullConnection() {
  const url = new URL(REDIS_URL);
  return {
    host: url.hostname,
    port: Number(url.port || "6379"),
    username: url.username || undefined,
    password: url.password ? decodeURIComponent(url.password) : undefined,
    db: Number((url.pathname || "/0").slice(1) || "0"),
    maxRetriesPerRequest: null as null,
  };
}

export async function ensureSchema(pool: Pool): Promise<void> {
  await pool.query(`
    CREATE TABLE IF NOT EXISTS records (
      id BIGSERIAL PRIMARY KEY,
      name TEXT NOT NULL,
      created_at TIMESTAMPTZ NOT NULL DEFAULT now()
    )
  `);
  await pool.query(`
    CREATE TABLE IF NOT EXISTS queue_jobs (
      id TEXT PRIMARY KEY,
      input TEXT NOT NULL,
      created_at TIMESTAMPTZ NOT NULL DEFAULT now()
    )
  `);
  await pool.query(`
    CREATE TABLE IF NOT EXISTS job_results (
      job_id TEXT PRIMARY KEY REFERENCES queue_jobs(id) ON DELETE CASCADE,
      input TEXT NOT NULL,
      result TEXT NOT NULL,
      completed_at TIMESTAMPTZ NOT NULL DEFAULT now()
    )
  `);
}

export async function runIntegrationChecks(pool: Pool, redis: Redis, write: boolean) {
  const postgres: Record<string, unknown> = { ok: false };
  const cache: Record<string, unknown> = { ok: false };

  try {
    await ensureSchema(pool);
    const info = await pool.query("SELECT current_database() AS db, version() AS version");
    let writtenRecord: unknown = null;
    if (write) {
      const inserted = await pool.query(
        "INSERT INTO records(name) VALUES($1) RETURNING id, name, created_at",
        [`integration-${Date.now()}`],
      );
      writtenRecord = inserted.rows[0];
    }
    const count = await pool.query("SELECT count(*)::int AS count FROM records");
    postgres.ok = true;
    postgres.database = info.rows[0].db;
    postgres.server = String(info.rows[0].version).split(" ").slice(0, 2).join(" ");
    postgres.record_count = count.rows[0].count;
    if (write) {
      postgres.written_record = writtenRecord;
    }
  } catch (error) {
    postgres.error = (error as Error).message;
  }

  try {
    const key = "lithium-acceptance:integration";
    const value = `ok-${Date.now()}`;
    await redis.set(key, value, "EX", 30);
    const got = await redis.get(key);
    const ttl = await redis.ttl(key);
    await redis.del(key);
    cache.ok = got === value && ttl > 0 && ttl <= 30;
    cache.ttl = ttl;
    cache.roundtrip = got === value;
  } catch (error) {
    cache.error = (error as Error).message;
  }

  return { postgres, redis: cache };
}
