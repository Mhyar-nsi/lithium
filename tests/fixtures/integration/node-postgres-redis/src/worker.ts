import { Worker } from "bullmq";
import {
  QUEUE_NAME,
  bullConnection,
  createPool,
  ensureSchema,
} from "./common";

const pool = createPool();

const worker = new Worker(
  QUEUE_NAME,
  async (job) => {
    await ensureSchema(pool);
    const { jobId, value } = job.data as { jobId: string; value: string };
    const result = `processed:${value.toUpperCase()}`;
    await pool.query(
      `INSERT INTO job_results(job_id, input, result)
       VALUES($1, $2, $3)
       ON CONFLICT (job_id)
       DO UPDATE SET input = EXCLUDED.input, result = EXCLUDED.result, completed_at = now()`,
      [jobId, value, result],
    );
    return { jobId, result };
  },
  { connection: bullConnection(), concurrency: 2 },
);

worker.on("completed", (job) => {
  console.log(`job ${job.id} completed`);
});
worker.on("failed", (job, error) => {
  console.error(`job ${job?.id ?? "unknown"} failed: ${error.message}`);
});

const shutdown = async () => {
  await worker.close();
  await pool.end();
  process.exit(0);
};
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);

console.log("worker started");
