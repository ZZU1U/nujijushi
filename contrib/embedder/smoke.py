#!/usr/bin/env python3
"""End-to-end smoke test against the real pinned CLIP ONNX model.

Requires the virtual environment from requirements.txt and downloaded weights
from fetch_model.py. Starts the real HTTP server on an ephemeral loopback port,
then checks health, image/text embeddings, L2 norms, and image/text alignment.
"""

from __future__ import annotations

import argparse
import http.client
import io
import json
import math
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import embedder


def request(
    port: int,
    method: str,
    path: str,
    body: bytes | None = None,
    headers: dict[str, str] | None = None,
    timeout: float = 60.0,
) -> tuple[int, dict]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        connection.request(method, path, body=body, headers=headers or {})
        response = connection.getresponse()
        raw = response.read()
        return response.status, json.loads(raw.decode("utf-8"))
    finally:
        connection.close()


def check(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def cosine(left: list[float], right: list[float]) -> float:
    return math.fsum(a * b for a, b in zip(left, right))


def check_embedding(payload: dict, dimensions: int, label: str) -> list[float]:
    check(list(payload) == ["model", "dimensions", "vector"], f"{label} keys: {list(payload)}")
    check(payload["model"] == embedder.MODEL_NAME, f"{label} model mismatch")
    check(payload["dimensions"] == dimensions, f"{label} dimensions mismatch")
    vector = payload["vector"]
    check(len(vector) == dimensions, f"{label} vector length mismatch")
    norm = math.sqrt(math.fsum(value * value for value in vector))
    check(math.isclose(norm, 1.0, abs_tol=1e-6), f"{label} norm is {norm}")
    return vector


def run(model_dir: Path, threads: int) -> None:
    backend = embedder.ClipOnnxBackend(model_dir, threads=threads)
    service = embedder.EmbedService(backend)
    server = embedder.EmbedHTTPServer(
        ("127.0.0.1", 0), service, max_connections=2
    )
    port = server.server_address[1]
    thread = threading.Thread(
        target=server.serve_forever,
        kwargs={"poll_interval": 0.05},
        daemon=True,
    )
    thread.start()
    try:
        status, health = request(port, "GET", "/api/health")
        check(status == 200, f"health returned {status}")
        check(
            health
            == {
                "status": "ok",
                "model": embedder.MODEL_NAME,
                "dimensions": backend.dimensions,
            },
            f"unexpected health payload: {health}",
        )
        print(f"health OK: {health}")

        from PIL import Image

        def png(color: tuple[int, int, int]) -> bytes:
            buffer = io.BytesIO()
            Image.new("RGB", (96, 96), color).save(buffer, format="PNG")
            return buffer.getvalue()

        status, red_payload = request(
            port,
            "POST",
            "/api/embed/image",
            body=png((230, 20, 20)),
            headers={"Content-Type": "image/png"},
        )
        check(status == 200, f"red image returned {status}: {red_payload}")
        red_vector = check_embedding(red_payload, backend.dimensions, "red image")

        status, blue_payload = request(
            port,
            "POST",
            "/api/embed/image",
            body=png((20, 20, 230)),
            headers={"Content-Type": "image/png"},
        )
        check(status == 200, f"blue image returned {status}: {blue_payload}")
        blue_vector = check_embedding(blue_payload, backend.dimensions, "blue image")
        print(f"image embeddings OK: {backend.dimensions}-d, unit norm")

        prompts = {}
        for prompt in ("a red square", "a blue square"):
            status, payload = request(
                port,
                "POST",
                "/api/embed/text",
                body=json.dumps({"text": prompt}).encode("utf-8"),
                headers={"Content-Type": "application/json"},
            )
            check(status == 200, f"text {prompt!r} returned {status}: {payload}")
            prompts[prompt] = check_embedding(
                payload, backend.dimensions, f"text {prompt!r}"
            )
        print(f"text embeddings OK: {backend.dimensions}-d, unit norm")

        red_for_red = cosine(red_vector, prompts["a red square"])
        red_for_blue = cosine(red_vector, prompts["a blue square"])
        blue_for_red = cosine(blue_vector, prompts["a red square"])
        blue_for_blue = cosine(blue_vector, prompts["a blue square"])
        print(
            f"cosine red image: red={red_for_red:.4f} blue={red_for_blue:.4f}"
        )
        print(
            f"cosine blue image: red={blue_for_red:.4f} blue={blue_for_blue:.4f}"
        )
        check(
            red_for_red > red_for_blue,
            "red image should be closer to 'a red square' than 'a blue square'",
        )
        check(
            blue_for_blue > blue_for_red,
            "blue image should be closer to 'a blue square' than 'a red square'",
        )

        status, payload = request(
            port, "POST", "/api/embed/image", body=b"not an image"
        )
        check(
            status == 400 and "error" in payload,
            f"invalid image should return 400, got {status}: {payload}",
        )
        status, payload = request(
            port,
            "POST",
            "/api/embed/text",
            body=b'{"text":""}',
            headers={"Content-Type": "application/json"},
        )
        check(
            status == 400 and "error" in payload,
            f"empty text should return 400, got {status}: {payload}",
        )
        print("error handling OK")
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model-dir",
        type=Path,
        default=embedder.DEFAULT_MODEL_DIR,
        help="directory with the pinned ONNX towers and tokenizer",
    )
    parser.add_argument(
        "--threads",
        type=int,
        default=min(2, embedder.DEFAULT_THREADS),
        help="ONNX Runtime CPU intra-op threads",
    )
    args = parser.parse_args(argv)
    if args.threads < 1:
        parser.error("--threads must be at least 1")
    try:
        run(args.model_dir, args.threads)
    except (embedder.ModelLoadError, AssertionError) as error:
        print(f"smoke test failed: {error}", file=sys.stderr)
        return 1
    print("smoke test passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
