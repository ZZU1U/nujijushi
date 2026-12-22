#!/usr/bin/env python3
"""Self-test for the rating detector HTTP contract.

By default this uses a deterministic stub classifier and only the Python
standard library, so it runs without downloading the model or installing
dependencies. Pass --model-dir (after setup) to also exercise the pinned ONNX
model end to end.
"""

from __future__ import annotations

import argparse
import http.client
import io
import json
import socket
import sys
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import rating_detector as rd

STUB_MODEL = "stub-rating-model/1"


class StubClassifier:
    model_id = STUB_MODEL

    def classify(self, data: bytes) -> dict[str, Any]:
        if data == b"not-an-image":
            raise rd.InvalidImage("body is not a supported image")
        if data == b"too-many-pixels":
            raise rd.ImageTooLarge("image exceeds the pixel limit")
        if data == b"boom":
            raise RuntimeError("synthetic classifier failure")
        probabilities = {b"sfw": 0.1, b"questionable": 0.5, b"explicit": 0.9}
        try:
            nsfw = probabilities[data]
        except KeyError as exc:
            raise rd.InvalidImage("body is not a supported image") from exc
        return rd.rating_from_nsfw_probability(
            nsfw,
            model_id=self.model_id,
            questionable_at=rd.DEFAULT_QUESTIONABLE_AT,
            explicit_at=rd.DEFAULT_EXPLICIT_AT,
        )


class Checks:
    def __init__(self) -> None:
        self.count = 0

    def true(self, condition: bool, label: str) -> None:
        self.count += 1
        if not condition:
            raise AssertionError(label)

    def equal(self, actual: Any, expected: Any, label: str) -> None:
        self.count += 1
        if actual != expected:
            raise AssertionError(f"{label}: expected {expected!r}, got {actual!r}")

    def almost(
        self,
        actual: float,
        expected: float,
        label: str,
        tolerance: float = 1e-9,
    ) -> None:
        self.count += 1
        if abs(actual - expected) > tolerance:
            raise AssertionError(
                f"{label}: expected {expected!r} +/- {tolerance}, got {actual!r}"
            )


@dataclass
class Response:
    status: int
    headers: dict[str, str]
    body: bytes

    def json(self) -> Any:
        return json.loads(self.body)


def http_request(
    port: int,
    method: str,
    path: str,
    *,
    body: bytes | None = None,
    headers: dict[str, str] | None = None,
) -> Response:
    connection = http.client.HTTPConnection(rd.HOST, port, timeout=5)
    try:
        connection.request(method, path, body=body, headers=headers or {})
        response = connection.getresponse()
        raw = response.read()
        return Response(
            response.status,
            {key.lower(): value for key, value in response.getheaders()},
            raw,
        )
    finally:
        connection.close()


def raw_request(port: int, payload: bytes) -> Response:
    with socket.create_connection((rd.HOST, port), timeout=5) as sock:
        sock.sendall(payload)
        sock.shutdown(socket.SHUT_WR)
        chunks = []
        while True:
            chunk = sock.recv(65536)
            if not chunk:
                break
            chunks.append(chunk)
    raw = b"".join(chunks)
    head, _, body = raw.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split(" ", 2)[1])
    headers: dict[str, str] = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        headers[name.strip().lower()] = value.strip()
    return Response(status, headers, body)


@contextmanager
def running_server(
    classifier: rd.Classifier,
    *,
    max_body_bytes: int | None = None,
) -> Iterator[tuple[rd.RatingHTTPServer, int]]:
    kwargs: dict[str, Any] = {"quiet": True}
    if max_body_bytes is not None:
        kwargs["max_body_bytes"] = max_body_bytes
    server = rd.RatingHTTPServer((rd.HOST, 0), classifier, **kwargs)
    thread = threading.Thread(
        target=server.serve_forever,
        kwargs={"poll_interval": 0.02},
        daemon=True,
    )
    thread.start()
    try:
        yield server, server.server_address[1]
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def expect_error(checks: Checks, response: Response, status: int, label: str) -> None:
    checks.equal(response.status, status, f"{label} status")
    checks.true(
        response.headers.get("content-type", "").startswith("application/json"),
        f"{label} content type",
    )
    payload = response.json()
    checks.equal(set(payload), {"error"}, f"{label} error shape")
    checks.true(
        isinstance(payload["error"], str) and bool(payload["error"]),
        f"{label} error message",
    )


def run_protocol_checks() -> int:
    checks = Checks()
    checks.equal(rd.HOST, "127.0.0.1", "loopback host constant")
    checks.equal(rd.DEFAULT_PORT, 8791, "default port")
    checks.equal(rd.MAX_BODY_BYTES, 20 * 1024 * 1024, "20 MiB body cap")
    checks.equal(rd.MAX_IMAGE_PIXELS, 25_000_000, "25 MP pixel cap")

    labeled_cases = [
        (0.0, "sfw"),
        (0.1, "sfw"),
        (0.349, "sfw"),
        (0.35, "questionable"),
        (0.5, "questionable"),
        (0.699, "questionable"),
        (0.70, "explicit"),
        (1.0, "explicit"),
    ]
    for probability, expected_label in labeled_cases:
        scores = rd.band_scores(
            probability,
            questionable_at=rd.DEFAULT_QUESTIONABLE_AT,
            explicit_at=rd.DEFAULT_EXPLICIT_AT,
        )
        checks.equal(set(scores), set(rd.LABELS), "score keys")
        checks.almost(sum(scores.values()), 1.0, "score sum")
        checks.true(
            all(0.0 <= value <= 1.0 for value in scores.values()),
            "scores stay in [0, 1]",
        )
        checks.equal(
            rd.band_label(
                probability,
                questionable_at=rd.DEFAULT_QUESTIONABLE_AT,
                explicit_at=rd.DEFAULT_EXPLICIT_AT,
            ),
            expected_label,
            f"label at p={probability}",
        )
    try:
        rd.band_scores(0.5, questionable_at=0.5, explicit_at=0.5)
    except ValueError:
        checks.count += 1
    else:
        raise AssertionError("equal thresholds must be rejected")

    with running_server(StubClassifier()) as (server, port):
        checks.equal(server.server_address[0], "127.0.0.1", "server bind address")

        health = http_request(port, "GET", "/api/health")
        checks.equal(health.status, 200, "health status")
        checks.equal(
            health.json(),
            {"status": "ok", "model": STUB_MODEL},
            "health body",
        )
        checks.true(
            health.headers.get("content-type", "").startswith("application/json"),
            "health content type",
        )

        expectations = [
            (b"sfw", {"Content-Type": "image/png"}, "sfw", 0.1),
            (
                b"questionable",
                {"Content-Type": "application/octet-stream"},
                "questionable",
                0.5,
            ),
            (b"explicit", {}, "explicit", 0.9),
        ]
        for body, headers, expected_label, probability in expectations:
            response = http_request(
                port, "POST", "/api/classify", body=body, headers=headers
            )
            checks.equal(response.status, 200, f"classify {expected_label} status")
            payload = response.json()
            checks.equal(
                set(payload), {"label", "scores", "model"}, "classify response keys"
            )
            checks.equal(payload["label"], expected_label, "classify label")
            checks.equal(payload["model"], STUB_MODEL, "classify model id")
            checks.equal(set(payload["scores"]), set(rd.LABELS), "classify score keys")
            expected_scores = rd.band_scores(
                probability,
                questionable_at=rd.DEFAULT_QUESTIONABLE_AT,
                explicit_at=rd.DEFAULT_EXPLICIT_AT,
            )
            for name in rd.LABELS:
                checks.almost(
                    payload["scores"][name],
                    expected_scores[name],
                    f"classify {expected_label} score {name}",
                )
            checks.almost(
                sum(payload["scores"].values()),
                1.0,
                "classify scores sum",
                tolerance=1e-9,
            )

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"not-an-image",
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, response, 415, "non-image bytes")

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"sfw",
            headers={"Content-Type": "text/plain"},
        )
        expect_error(checks, response, 415, "wrong content type")

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"sfw",
            headers={"Content-Type": "multipart/form-data; boundary=x"},
        )
        expect_error(checks, response, 415, "multipart body")

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"too-many-pixels",
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, response, 413, "pixel limit")

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"boom",
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, response, 500, "classifier failure")
        checks.true(
            b"synthetic classifier failure" not in response.body,
            "internal error is not leaked",
        )
        checks.equal(
            http_request(port, "GET", "/api/health").status,
            200,
            "server survives classifier failure",
        )

        expect_error(
            checks,
            http_request(port, "GET", "/no-such-path"),
            404,
            "unknown GET path",
        )
        expect_error(
            checks,
            http_request(port, "POST", "/api/classify/extra", body=b"sfw"),
            404,
            "unknown POST path",
        )

        response = http_request(port, "GET", "/api/classify")
        expect_error(checks, response, 405, "GET classify")
        checks.equal(response.headers.get("allow"), "POST", "GET classify Allow")

        response = http_request(
            port,
            "POST",
            "/api/health",
            body=b"",
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, response, 405, "POST health")
        checks.equal(response.headers.get("allow"), "GET", "POST health Allow")

        response = raw_request(
            port,
            b"DELETE /api/classify HTTP/1.1\r\n"
            b"Host: 127.0.0.1\r\n"
            b"Connection: close\r\n\r\n",
        )
        expect_error(checks, response, 405, "DELETE classify")
        checks.equal(response.headers.get("allow"), "POST", "DELETE classify Allow")

        prefix = (
            b"POST /api/classify HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n"
        )

        response = raw_request(port, prefix + b"Content-Type: image/png\r\n\r\n")
        expect_error(checks, response, 411, "missing Content-Length")

        response = raw_request(
            port,
            prefix
            + b"Content-Type: image/png\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        )
        expect_error(checks, response, 411, "chunked transfer encoding")

        response = raw_request(
            port,
            prefix + b"Content-Type: image/png\r\nContent-Length: abc\r\n\r\n",
        )
        expect_error(checks, response, 400, "malformed Content-Length")

        response = raw_request(
            port,
            prefix
            + b"Content-Type: image/png\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\nsfw",
        )
        expect_error(checks, response, 400, "duplicate Content-Length")

        response = raw_request(
            port,
            prefix + b"Content-Type: image/png\r\nContent-Length: 0\r\n\r\n",
        )
        expect_error(checks, response, 400, "empty body")

        response = raw_request(
            port,
            prefix + b"Content-Type: image/png\r\nContent-Length: 10\r\n\r\nabc",
        )
        expect_error(checks, response, 400, "truncated body")

        response = raw_request(
            port,
            prefix
            + b"Content-Type: image/png\r\nContent-Length: "
            + str(rd.MAX_BODY_BYTES + 1).encode("ascii")
            + b"\r\n\r\n",
        )
        expect_error(checks, response, 413, "oversized Content-Length")

        response = raw_request(
            port,
            prefix
            + b"Content-Type: image/png\r\nContent-Length: "
            + b"9" * 5000
            + b"\r\n\r\n",
        )
        expect_error(checks, response, 413, "huge Content-Length")

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"x" * (rd.MAX_BODY_BYTES + 1),
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, response, 413, "oversized request body")

    with running_server(StubClassifier(), max_body_bytes=3) as (_, port):
        accepted = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"sfw",
            headers={"Content-Type": "image/png"},
        )
        checks.equal(accepted.status, 200, "body exactly at custom limit")
        rejected = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"sfw!",
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, rejected, 413, "body one byte over custom limit")

    return checks.count


def run_model_checks(model_dir: Path) -> int:
    checks = Checks()
    try:
        from PIL import Image
    except ImportError as exc:  # pragma: no cover - setup error path
        raise SystemExit(
            "Pillow is required for --model-dir checks; install requirements-cpu.txt"
        ) from exc

    classifier = rd.OnnxClassifier(model_dir / rd.MODEL_FILE, threads=1)
    checks.equal(classifier.model_id, rd.MODEL_ID, "pinned model id")

    buffer = io.BytesIO()
    Image.new("RGB", (64, 48), (180, 190, 200)).save(buffer, format="PNG")
    png = buffer.getvalue()

    with running_server(classifier) as (_, port):
        health = http_request(port, "GET", "/api/health")
        checks.equal(health.status, 200, "real health status")
        checks.equal(
            health.json(),
            {"status": "ok", "model": rd.MODEL_ID},
            "real health body",
        )

        response = http_request(
            port,
            "POST",
            "/api/classify",
            body=png,
            headers={"Content-Type": "image/png"},
        )
        checks.equal(response.status, 200, "real classify status")
        payload = response.json()
        checks.equal(set(payload), {"label", "scores", "model"}, "real classify keys")
        checks.equal(payload["model"], rd.MODEL_ID, "real classify model id")
        checks.true(payload["label"] in rd.LABELS, "real label value")
        checks.equal(set(payload["scores"]), set(rd.LABELS), "real score keys")
        checks.true(
            all(
                isinstance(payload["scores"][name], (int, float))
                and 0.0 <= payload["scores"][name] <= 1.0
                for name in rd.LABELS
            ),
            "real scores in [0, 1]",
        )
        checks.almost(
            sum(payload["scores"].values()),
            1.0,
            "real scores sum",
            tolerance=1e-9,
        )
        checks.true(
            payload["scores"][payload["label"]]
            >= max(payload["scores"].values()) - 1e-12,
            "real label matches dominant band",
        )

        rejected = http_request(
            port,
            "POST",
            "/api/classify",
            body=b"not an image",
            headers={"Content-Type": "image/png"},
        )
        expect_error(checks, rejected, 415, "real classifier non-image rejection")

    return checks.count


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model-dir",
        type=Path,
        help="optional: run real-model checks against weights in this directory",
    )
    args = parser.parse_args(argv)
    protocol_checks = run_protocol_checks()
    print(f"protocol smoke test passed ({protocol_checks} checks, no model download)")
    if args.model_dir is None:
        print(
            "real-model check skipped; pass "
            "--model-dir models/nsfw-image-detection-384-onnx after setup to run it"
        )
    else:
        model_checks = run_model_checks(args.model_dir)
        print(f"real-model check passed ({model_checks} checks, model {rd.MODEL_ID})")
    print("smoke test passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
