"""Integration fixture: FastAPI service backed by MongoDB."""

import os
from datetime import datetime, timezone
from typing import Any

from bson import ObjectId
from fastapi import FastAPI, Response
from fastapi.responses import JSONResponse
from pymongo import MongoClient
from pymongo.errors import PyMongoError

MONGODB_URL = os.environ.get("MONGODB_URL", "mongodb://127.0.0.1:27017")
MONGODB_DB = os.environ.get("MONGODB_DB", "acceptance")

client = MongoClient(
    MONGODB_URL,
    serverSelectionTimeoutMS=2500,
    connectTimeoutMS=2500,
    socketTimeoutMS=5000,
)
database = client[MONGODB_DB]
items = database["items"]

app = FastAPI(title="Lithium Acceptance Python API", docs_url=None, redoc_url=None)


def ping_database() -> None:
    client.admin.command("ping")


def serialize(document: dict[str, Any]) -> dict[str, Any]:
    return {
        "id": str(document["_id"]),
        "name": document["name"],
        "created_at": document["created_at"],
    }


@app.get("/")
def root() -> dict[str, Any]:
    return {
        "service": "lithium-acceptance-python",
        "strategy": "native",
        "database": "mongodb",
        "endpoints": ["/healthz", "/readyz", "/items"],
    }


@app.get("/healthz")
def healthz() -> dict[str, str]:
    return {"status": "ok"}


@app.get("/readyz")
def readyz(response: Response) -> dict[str, Any]:
    try:
        ping_database()
    except PyMongoError as error:
        response.status_code = 503
        return {"status": "not_ready", "error": str(error)}
    return {"status": "ready", "database": MONGODB_DB}


@app.post("/items", status_code=201)
def create_item(payload: dict[str, Any]) -> Any:
    name = str(payload.get("name", "")).strip()
    if not name or len(name) > 200:
        return JSONResponse(
            status_code=400, content={"error": "name must be a non-empty string"}
        )
    document = {
        "name": name,
        "created_at": datetime.now(timezone.utc).isoformat(),
    }
    try:
        result = items.insert_one(document)
    except PyMongoError as error:
        return JSONResponse(status_code=503, content={"error": str(error)})
    document["_id"] = result.inserted_id
    return {"item": serialize(document)}


@app.get("/items")
def list_items() -> Any:
    try:
        documents = list(items.find().sort("_id", -1).limit(100))
    except PyMongoError as error:
        return JSONResponse(status_code=503, content={"error": str(error)})
    return {"items": [serialize(document) for document in documents]}


@app.get("/items/{item_id}")
def get_item(item_id: str) -> Any:
    try:
        object_id = ObjectId(item_id)
    except Exception:
        return JSONResponse(status_code=404, content={"error": "item not found"})
    try:
        document = items.find_one({"_id": object_id})
    except PyMongoError as error:
        return JSONResponse(status_code=503, content={"error": str(error)})
    if document is None:
        return JSONResponse(status_code=404, content={"error": "item not found"})
    return {"item": serialize(document)}
