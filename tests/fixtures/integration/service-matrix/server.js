"use strict";

const http = require("node:http");
const net = require("node:net");

const PORT = Number(process.env.PORT || "3000");
const SERVICES = {
  mysql: { host: process.env.MYSQL_HOST || "mysql", port: 3306 },
  mongodb: { host: process.env.MONGODB_HOST || "mongo", port: 27017 },
  redis: { host: process.env.REDIS_HOST || "redis", port: 6379 },
  rabbitmq: { host: process.env.RABBITMQ_HOST || "rabbitmq", port: 5672 },
  nats: { host: process.env.NATS_HOST || "nats", port: 4222 },
  minio: { host: process.env.MINIO_HOST || "minio", port: 9000 },
};

function sendJSON(response, status, body) {
  const payload = JSON.stringify(body);
  response.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(payload),
  });
  response.end(payload);
}

function tcpReachable(host, port, timeoutMs = 2500) {
  return new Promise((resolve) => {
    const socket = net.connect({ host, port });
    const done = (ok) => {
      socket.removeAllListeners();
      socket.destroy();
      resolve(ok);
    };
    socket.setTimeout(timeoutMs, () => done(false));
    socket.once("connect", () => done(true));
    socket.once("error", () => done(false));
  });
}

async function checkMySQL() {
  const mysql = require("mysql2/promise");
  const connection = await mysql.createConnection({
    host: SERVICES.mysql.host,
    port: SERVICES.mysql.port,
    user: process.env.MYSQL_USER || "app",
    password: process.env.MYSQL_PASSWORD || "",
    database: process.env.MYSQL_DATABASE || "app",
    connectTimeout: 5000,
  });
  try {
    await connection.query(
      "CREATE TABLE IF NOT EXISTS notes (id INT AUTO_INCREMENT PRIMARY KEY, body VARCHAR(255) NOT NULL)",
    );
    await connection.beginTransaction();
    const marker = `mysql-${Date.now()}`;
    const [inserted] = await connection.query(
      "INSERT INTO notes(body) VALUES (?)",
      [marker],
    );
    await connection.commit();
    const [rows] = await connection.query(
      "SELECT id, body FROM notes WHERE id = ?",
      [inserted.insertId],
    );
    const [[versionRow]] = await connection.query("SELECT VERSION() AS version");
    return {
      ok: rows.length === 1 && rows[0].body === marker,
      transaction: true,
      inserted_id: inserted.insertId,
      server: versionRow.version,
    };
  } finally {
    await connection.end();
  }
}

async function checkMongoDB() {
  const { MongoClient } = require("mongodb");
  const client = new MongoClient(
    process.env.MONGODB_URL || `mongodb://${SERVICES.mongodb.host}:${SERVICES.mongodb.port}`,
    { serverSelectionTimeoutMS: 5000 },
  );
  await client.connect();
  try {
    const collection = client.db("acceptance").collection("matrix");
    const id = `mongo-${Date.now()}`;
    await collection.insertOne({ _id: id, step: "inserted" });
    const update = await collection.updateOne(
      { _id: id },
      { $set: { step: "updated" } },
    );
    const found = await collection.findOne({ _id: id });
    await collection.deleteOne({ _id: id });
    return {
      ok: update.modifiedCount === 1 && found && found.step === "updated",
      inserted: true,
      updated: update.modifiedCount === 1,
      retrieved: Boolean(found),
    };
  } finally {
    await client.close();
  }
}

async function checkRedis() {
  const Redis = require("ioredis");
  const redis = new Redis(
    process.env.REDIS_URL || `redis://${SERVICES.redis.host}:${SERVICES.redis.port}`,
    {
      connectTimeout: 5000,
      maxRetriesPerRequest: 1,
      lazyConnect: true,
      retryStrategy: () => null,
    },
  );
  redis.on("error", () => {});
  try {
    await redis.connect();
    const key = `lithium-acceptance:matrix:${Date.now()}`;
    const value = `redis-${Date.now()}`;
    await redis.set(key, value, "EX", 15);
    const got = await redis.get(key);
    const ttl = await redis.ttl(key);
    await redis.del(key);
    return { ok: got === value && ttl > 0 && ttl <= 15, ttl, roundtrip: got === value };
  } finally {
    await redis.quit().catch(() => {});
  }
}

async function checkRabbitMQ() {
  const amqp = require("amqplib");
  const connection = await amqp.connect({
    protocol: "amqp",
    hostname: SERVICES.rabbitmq.host,
    port: SERVICES.rabbitmq.port,
    username: process.env.RABBITMQ_USER || "app",
    password: process.env.RABBITMQ_PASSWORD || "",
    timeout: 5000,
  });
  try {
    const channel = await connection.createChannel();
    const queue = "lithium-acceptance-matrix";
    await channel.assertQueue(queue, { durable: false });
    await channel.purgeQueue(queue);
    const payload = `rabbit-${Date.now()}`;
    channel.sendToQueue(queue, Buffer.from(payload));
    const message = await channel.get(queue, { noAck: false });
    let received = null;
    if (message) {
      received = message.content.toString();
      channel.ack(message);
    }
    await channel.deleteQueue(queue).catch(() => {});
    await channel.close();
    return { ok: received === payload, published: true, consumed: Boolean(message), acked: Boolean(message) };
  } finally {
    await connection.close();
  }
}

async function checkNATS() {
  const nats = require("nats");
  const connection = await nats.connect({
    servers: process.env.NATS_URL || `nats://${SERVICES.nats.host}:${SERVICES.nats.port}`,
    timeout: 5000,
    reconnect: false,
    maxReconnectAttempts: 0,
  });
  try {
    const subject = `lithium.acceptance.${Date.now()}`;
    const payload = `nats-${Date.now()}`;
    const subscription = connection.subscribe(subject, { max: 1 });
    const received = (async () => {
      for await (const message of subscription) {
        return message.string();
      }
      return null;
    })();
    connection.publish(subject, Buffer.from(payload));
    await connection.flush();
    const timeout = new Promise((resolve) => setTimeout(() => resolve(null), 3000));
    const got = await Promise.race([received, timeout]);
    return { ok: got === payload, published: true, received: got !== null };
  } finally {
    await connection.close();
  }
}

async function checkMinIO() {
  const Minio = require("minio");
  const client = new Minio.Client({
    endPoint: SERVICES.minio.host,
    port: SERVICES.minio.port,
    useSSL: false,
    accessKey: process.env.MINIO_ROOT_USER || "minioadmin",
    secretKey: process.env.MINIO_ROOT_PASSWORD || "",
    region: "us-east-1",
  });
  const bucket = "lithium-acceptance";
  if (!(await client.bucketExists(bucket))) {
    await client.makeBucket(bucket, "us-east-1");
  }
  const object = `object-${Date.now()}.txt`;
  const content = Buffer.from(`minio-${Date.now()}`);
  await client.putObject(bucket, object, content, content.length);
  const stream = await client.getObject(bucket, object);
  const chunks = [];
  for await (const chunk of stream) {
    chunks.push(chunk);
  }
  const downloaded = Buffer.concat(chunks);
  await client.removeObject(bucket, object);
  return {
    ok: downloaded.equals(content),
    uploaded: content.length,
    downloaded: downloaded.length,
  };
}

async function checkReadiness() {
  const entries = await Promise.all(
    Object.entries(SERVICES).map(async ([name, target]) => {
      const ok = await tcpReachable(target.host, target.port);
      return [name, { ok, host: target.host, port: target.port }];
    }),
  );
  return Object.fromEntries(entries);
}

const CHECKS = {
  mysql: checkMySQL,
  mongodb: checkMongoDB,
  redis: checkRedis,
  rabbitmq: checkRabbitMQ,
  nats: checkNATS,
  minio: checkMinIO,
};

async function checkMatrix() {
  const checks = {};
  let allOk = true;
  for (const [name, fn] of Object.entries(CHECKS)) {
    try {
      const result = await fn();
      checks[name] = result;
      if (!result.ok) allOk = false;
    } catch (error) {
      checks[name] = { ok: false, error: error.message };
      allOk = false;
    }
  }
  return { ok: allOk, checks };
}

const server = http.createServer(async (request, response) => {
  const url = new URL(request.url, "http://localhost");
  try {
    if (request.method === "GET" && url.pathname === "/") {
      return sendJSON(response, 200, {
        service: "lithium-acceptance-service-matrix",
        strategy: "compose",
        services: Object.keys(SERVICES),
        endpoints: ["/healthz", "/readyz", "/matrix/check"],
      });
    }
    if (request.method === "GET" && url.pathname === "/healthz") {
      return sendJSON(response, 200, { status: "ok" });
    }
    if (request.method === "GET" && url.pathname === "/readyz") {
      const checks = await checkReadiness();
      const ok = Object.values(checks).every((check) => check.ok);
      return sendJSON(response, ok ? 200 : 503, { status: ok ? "ready" : "not_ready", checks });
    }
    if (request.method === "GET" && url.pathname === "/matrix/check") {
      const result = await checkMatrix();
      return sendJSON(response, result.ok ? 200 : 503, result);
    }
    return sendJSON(response, 404, { error: "not found" });
  } catch (error) {
    return sendJSON(response, 500, { error: error.message });
  }
});

server.listen(PORT, "0.0.0.0", () => {
  console.log(`service-matrix listening on ${PORT}`);
});

const shutdown = () => {
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(0), 3000).unref();
};
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
