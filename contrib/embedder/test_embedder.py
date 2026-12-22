#!/usr/bin/env python3
"""Model-less HTTP contract tests plus optional preprocessing checks.

Run from this directory with any Python 3:
    python3 -m unittest -v test_embedder.py

With the embedder virtual environment installed (requirements.txt), the
preprocessing and tokenizer tests also run. Real ONNX weights are exercised by
smoke.py instead, so these tests never download or load a model.
"""

from __future__ import annotations

import contextlib
import hashlib
import http.client
import importlib.util
import io
import json
import math
import os
import socket
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import embedder
import fetch_model
from embedder import (
    HTTPError,
    MAX_IMAGE_BYTES,
    MAX_TEXT_BYTES,
    MODEL_NAME,
    EmbedHTTPServer,
    EmbedService,
    normalize_vector,
)

HAVE_RUNTIME_DEPS = all(
    importlib.util.find_spec(module) is not None
    for module in ("numpy", "PIL", "tokenizers")
)


class FakeBackend:
    model = MODEL_NAME
    dimensions = 3

    def __init__(self) -> None:
        self.image_calls: list[bytes] = []
        self.text_calls: list[str] = []

    def embed_image(self, data: bytes) -> list[float]:
        self.image_calls.append(data)
        if data == b"not-an-image":
            raise HTTPError(400, "request body is not a supported image")
        return [3.0, 4.0, 12.0]  # norm 13

    def embed_text(self, text: str) -> list[float]:
        self.text_calls.append(text)
        if text == "explode":
            raise RuntimeError("sensitive backend detail")
        return [1.0, 2.0, 2.0]  # norm 3


def vector_norm(vector: list[float]) -> float:
    return math.sqrt(math.fsum(value * value for value in vector))


class ServerTestCase(unittest.TestCase):
    max_connections = 2

    def setUp(self) -> None:
        self.backend = FakeBackend()
        self.service = EmbedService(self.backend)
        self.server = EmbedHTTPServer(
            ("127.0.0.1", 0), self.service, max_connections=self.max_connections
        )
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(
            target=self.server.serve_forever,
            kwargs={"poll_interval": 0.02},
            daemon=True,
        )
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def request(
        self,
        method: str,
        path: str,
        body: bytes | None = None,
        headers: dict[str, str] | None = None,
        timeout: float = 5.0,
    ) -> tuple[int, dict[str, str], bytes]:
        connection = http.client.HTTPConnection(
            "127.0.0.1", self.port, timeout=timeout
        )
        try:
            connection.request(method, path, body=body, headers=headers or {})
            response = connection.getresponse()
            raw = response.read()
            response_headers = {
                name.lower(): value for name, value in response.getheaders()
            }
            return response.status, response_headers, raw
        finally:
            connection.close()

    def json_request(
        self,
        method: str,
        path: str,
        payload: object | None = None,
        headers: dict[str, str] | None = None,
    ) -> tuple[int, dict[str, str], dict]:
        body = None if payload is None else json.dumps(payload).encode("utf-8")
        status, response_headers, raw = self.request(
            method, path, body=body, headers=headers
        )
        return status, response_headers, json.loads(raw.decode("utf-8"))

    def raw_request(self, request_bytes: bytes) -> tuple[int, dict[str, str], dict]:
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as sock:
            sock.sendall(request_bytes)
            sock.settimeout(5)
            chunks: list[bytes] = []
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
        raw = b"".join(chunks)
        head, _, body = raw.partition(b"\r\n\r\n")
        lines = head.decode("iso-8859-1").split("\r\n")
        status = int(lines[0].split(" ", 2)[1])
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(":")
            headers[name.strip().lower()] = value.strip()
        return status, headers, json.loads(body.decode("utf-8"))

    def header_only_status(self, path: str, content_length: int) -> tuple[int, dict]:
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as sock:
            request = (
                f"POST {path} HTTP/1.1\r\n"
                "Host: 127.0.0.1\r\n"
                "Content-Type: application/json\r\n"
                f"Content-Length: {content_length}\r\n"
                "Connection: close\r\n\r\n"
            ).encode("ascii")
            sock.sendall(request)
            sock.settimeout(5)
            chunks: list[bytes] = []
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
        raw = b"".join(chunks)
        head, _, body = raw.partition(b"\r\n\r\n")
        status = int(head.split(b"\r\n", 1)[0].split(b" ", 2)[1])
        return status, json.loads(body.decode("utf-8"))


class ContractTests(ServerTestCase):
    def test_health_contract(self) -> None:
        status, headers, payload = self.json_request("GET", "/api/health")
        self.assertEqual(status, 200)
        self.assertEqual(headers["content-type"], "application/json")
        self.assertEqual(headers["cache-control"], "no-store")
        self.assertEqual(headers["connection"], "close")
        self.assertEqual(payload, {"status": "ok", "model": MODEL_NAME, "dimensions": 3})
        self.assertEqual(list(payload), ["status", "model", "dimensions"])
        self.assertEqual(self.backend.image_calls, [])
        self.assertEqual(self.backend.text_calls, [])

    def test_text_embedding_contract_and_l2_normalization(self) -> None:
        status, headers, payload = self.json_request(
            "POST",
            "/api/embed/text",
            {"text": "a red fox"},
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(headers["content-type"], "application/json")
        self.assertEqual(list(payload), ["model", "dimensions", "vector"])
        self.assertEqual(payload["model"], MODEL_NAME)
        self.assertEqual(payload["dimensions"], 3)
        self.assertEqual(len(payload["vector"]), 3)
        self.assertAlmostEqual(vector_norm(payload["vector"]), 1.0, places=12)
        for actual, expected in zip(payload["vector"], [1 / 3, 2 / 3, 2 / 3]):
            self.assertAlmostEqual(actual, expected, places=12)
        self.assertEqual(self.backend.text_calls, ["a red fox"])

    def test_text_accepts_utf8_charset_parameter(self) -> None:
        status, _, payload = self.json_request(
            "POST",
            "/api/embed/text",
            {"text": "café 日本語"},
            headers={"Content-Type": "application/json; charset=utf-8"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(self.backend.text_calls, ["café 日本語"])
        self.assertAlmostEqual(vector_norm(payload["vector"]), 1.0, places=12)

    def test_image_embedding_contract_with_raw_bytes(self) -> None:
        raw_image = b"\x89PNG\r\n\x1a\nnot-really-decoded-by-the-fake"
        status, headers, raw = self.request(
            "POST",
            "/api/embed/image",
            body=raw_image,
            headers={"Content-Type": "image/png"},
        )
        payload = json.loads(raw.decode("utf-8"))
        self.assertEqual(status, 200)
        self.assertEqual(headers["content-type"], "application/json")
        self.assertEqual(list(payload), ["model", "dimensions", "vector"])
        self.assertEqual(payload["model"], MODEL_NAME)
        self.assertEqual(payload["dimensions"], 3)
        self.assertEqual(self.backend.image_calls, [raw_image])
        self.assertAlmostEqual(vector_norm(payload["vector"]), 1.0, places=12)
        for actual, expected in zip(payload["vector"], [3 / 13, 4 / 13, 12 / 13]):
            self.assertAlmostEqual(actual, expected, places=12)

    def test_image_does_not_require_a_particular_content_type(self) -> None:
        for headers in (None, {"Content-Type": "application/octet-stream"}):
            status, _, raw = self.request(
                "POST", "/api/embed/image", body=b"raw-image-bytes", headers=headers
            )
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(raw)["dimensions"], 3)

    def test_invalid_text_inputs_return_clear_errors(self) -> None:
        cases = [
            ("missing content-type", b'{"text":"hi"}', {}, 415),
            ("wrong content-type", b'{"text":"hi"}', {"Content-Type": "text/plain"}, 415),
            (
                "non-utf8 charset",
                b'{"text":"hi"}',
                {"Content-Type": "application/json; charset=latin-1"},
                415,
            ),
            ("malformed json", b"{", {"Content-Type": "application/json"}, 400),
            ("json array", b"[]", {"Content-Type": "application/json"}, 400),
            ("missing text", b"{}", {"Content-Type": "application/json"}, 400),
            (
                "non-string text",
                b'{"text":3}',
                {"Content-Type": "application/json"},
                400,
            ),
            (
                "blank text",
                b'{"text":"   "}',
                {"Content-Type": "application/json"},
                400,
            ),
            ("invalid utf8", b"\xff", {"Content-Type": "application/json"}, 400),
            (
                "lone surrogate",
                b'{"text":"\\ud800"}',
                {"Content-Type": "application/json"},
                400,
            ),
            ("empty body", b"", {"Content-Type": "application/json"}, 400),
        ]
        for label, body, headers, expected_status in cases:
            with self.subTest(label=label):
                status, response_headers, raw = self.request(
                    "POST", "/api/embed/text", body=body, headers=headers
                )
                self.assertEqual(status, expected_status)
                self.assertEqual(response_headers["content-type"], "application/json")
                payload = json.loads(raw.decode("utf-8"))
                self.assertIsInstance(payload.get("error"), str)
                self.assertTrue(payload["error"])
        self.assertEqual(self.backend.text_calls, [])

    def test_invalid_image_inputs_return_clear_errors(self) -> None:
        status, headers, raw = self.request(
            "POST", "/api/embed/image", body=b"not-an-image"
        )
        self.assertEqual(status, 400)
        self.assertEqual(headers["content-type"], "application/json")
        self.assertIn("supported image", json.loads(raw)["error"])
        status, _, raw = self.request("POST", "/api/embed/image", body=b"")
        self.assertEqual(status, 400)
        self.assertTrue(json.loads(raw)["error"])
        self.assertEqual(self.backend.image_calls, [b"not-an-image"])

    def test_oversize_bodies_are_rejected_before_reading(self) -> None:
        status, payload = self.header_only_status(
            "/api/embed/image", MAX_IMAGE_BYTES + 1
        )
        self.assertEqual(status, 413)
        self.assertIn(str(MAX_IMAGE_BYTES), payload["error"])

        status, payload = self.header_only_status(
            "/api/embed/text", MAX_TEXT_BYTES + 1
        )
        self.assertEqual(status, 413)
        self.assertIn(str(MAX_TEXT_BYTES), payload["error"])
        self.assertEqual(self.backend.image_calls, [])
        self.assertEqual(self.backend.text_calls, [])

    def test_content_length_and_transfer_encoding_rules(self) -> None:
        base = (
            "POST /api/embed/text HTTP/1.1\r\n"
            "Host: 127.0.0.1\r\n"
            "Content-Type: application/json\r\n"
        )
        cases = [
            ("missing content-length", base + "Connection: close\r\n\r\n", 411),
            (
                "chunked transfer-encoding",
                base + "Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                400,
            ),
            ("negative content-length", base + "Content-Length: -1\r\n\r\n", 400),
            ("non-numeric content-length", base + "Content-Length: nope\r\n\r\n", 400),
            (
                "duplicate content-length",
                base + "Content-Length: 1\r\nContent-Length: 1\r\n\r\n",
                400,
            ),
        ]
        for label, request, expected_status in cases:
            with self.subTest(label=label):
                status, _, payload = self.raw_request(request.encode("ascii"))
                self.assertEqual(status, expected_status)
                self.assertTrue(payload["error"])

    def test_expect_100_rejects_oversize_without_continue(self) -> None:
        request = (
            "POST /api/embed/image HTTP/1.1\r\n"
            "Host: 127.0.0.1\r\n"
            f"Content-Length: {MAX_IMAGE_BYTES + 1}\r\n"
            "Expect: 100-continue\r\n"
            "Connection: close\r\n\r\n"
        ).encode("ascii")
        status, _, payload = self.raw_request(request)
        self.assertEqual(status, 413)
        self.assertIn(str(MAX_IMAGE_BYTES), payload["error"])

    def test_expect_100_continues_then_embeds(self) -> None:
        body = b'{"text":"hello"}'
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as sock:
            headers = (
                "POST /api/embed/text HTTP/1.1\r\n"
                "Host: 127.0.0.1\r\n"
                "Content-Type: application/json\r\n"
                f"Content-Length: {len(body)}\r\n"
                "Expect: 100-continue\r\n"
                "Connection: close\r\n\r\n"
            ).encode("ascii")
            sock.sendall(headers)
            interim = sock.recv(1024)
            self.assertTrue(interim.startswith(b"HTTP/1.1 100 Continue\r\n\r\n"))
            sock.sendall(body)
            chunks = [interim.partition(b"\r\n\r\n")[2]]
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
        raw = b"".join(chunks)
        head, _, response_body = raw.partition(b"\r\n\r\n")
        self.assertEqual(head.split(b"\r\n", 1)[0], b"HTTP/1.1 200 OK")
        payload = json.loads(response_body.decode("utf-8"))
        self.assertEqual(payload["dimensions"], 3)
        self.assertAlmostEqual(vector_norm(payload["vector"]), 1.0, places=12)
        self.assertEqual(self.backend.text_calls, ["hello"])

    def test_routes_and_methods(self) -> None:
        status, headers, payload = self.json_request("GET", "/api/embed/text")
        self.assertEqual(status, 405)
        self.assertEqual(headers["allow"], "POST")
        self.assertTrue(payload["error"])

        status, headers, payload = self.json_request("POST", "/api/health")
        self.assertEqual(status, 405)
        self.assertEqual(headers["allow"], "GET")
        self.assertTrue(payload["error"])

        for method, path in (
            ("PUT", "/api/health"),
            ("DELETE", "/api/embed/image"),
            ("PATCH", "/api/embed/text"),
        ):
            with self.subTest(method=method, path=path):
                status, headers, payload = self.json_request(method, path)
                self.assertEqual(status, 405)
                self.assertIn("allow", headers)
                self.assertTrue(payload["error"])

        for method in ("GET", "POST"):
            status, _, payload = self.json_request(method, "/nope")
            self.assertEqual(status, 404)
            self.assertTrue(payload["error"])

    def test_internal_errors_do_not_leak_details(self) -> None:
        captured = io.StringIO()
        with contextlib.redirect_stderr(captured):
            status, _, payload = self.json_request(
                "POST",
                "/api/embed/text",
                {"text": "explode"},
                headers={"Content-Type": "application/json"},
            )
        self.assertEqual(status, 500)
        self.assertEqual(payload, {"error": "internal server error"})
        self.assertNotIn("sensitive backend detail", json.dumps(payload))
        self.assertIn("sensitive backend detail", captured.getvalue())


class BusyServerTests(ServerTestCase):
    max_connections = 1

    def test_extra_connection_gets_503_when_slot_is_held(self) -> None:
        slow = socket.create_connection(("127.0.0.1", self.port), timeout=5)
        try:
            slow.sendall(
                b"POST /api/embed/text HTTP/1.1\r\n"
                b"Host: 127.0.0.1\r\n"
                b"Content-Type: application/json\r\n"
                b"Content-Length: 100\r\n\r\n"
                b'{"text":"'
            )
            deadline = time.time() + 2
            while (
                time.time() < deadline
                and self.server._connection_slots._value != 0  # noqa: SLF001
            ):
                time.sleep(0.01)
            self.assertEqual(
                self.server._connection_slots._value, 0
            )  # noqa: SLF001
            status, headers, payload = self.json_request("GET", "/api/health")
            self.assertEqual(status, 503)
            self.assertEqual(headers["content-type"], "application/json")
            self.assertEqual(payload, {"error": "server busy"})
        finally:
            slow.close()
        deadline = time.time() + 2
        while (
            time.time() < deadline
            and self.server._connection_slots._value == 0  # noqa: SLF001
        ):
            time.sleep(0.01)


class NormalizationTests(unittest.TestCase):
    def test_normalize_vector_produces_unit_length(self) -> None:
        self.assertEqual(normalize_vector([3, 4], 2), [0.6, 0.8])
        self.assertEqual(normalize_vector([-3, 4], 2), [-0.6, 0.8])
        result = normalize_vector([1, 2, 2], 3)
        self.assertAlmostEqual(vector_norm(result), 1.0, places=15)

    def test_normalize_vector_rejects_bad_backend_output(self) -> None:
        cases = [
            ([0, 0], 2),
            ([float("nan"), 1], 2),
            ([float("inf"), 1], 2),
            ([1, 2], 3),
            (["bad"], 1),
        ]
        for values, dimensions in cases:
            with self.subTest(values=values, dimensions=dimensions):
                with self.assertRaises(HTTPError) as context:
                    normalize_vector(values, dimensions)
                self.assertEqual(context.exception.status, 500)

    def test_service_rejects_invalid_dimensions_and_short_vectors(self) -> None:
        class ZeroDimensions:
            model = MODEL_NAME
            dimensions = 0

            def embed_text(self, text: str) -> list[float]:
                return []

        with self.assertRaises(ValueError):
            EmbedService(ZeroDimensions())

        class ShortBackend:
            model = MODEL_NAME
            dimensions = 3

            def embed_text(self, text: str) -> list[float]:
                return [1.0, 2.0]

        with self.assertRaises(HTTPError) as context:
            EmbedService(ShortBackend()).embed_text("hi")
        self.assertEqual(context.exception.status, 500)

    def test_runtime_telemetry_is_disabled_before_ort_load(self) -> None:
        self.assertEqual(os.environ.get("ORT_DISABLE_TELEMETRY"), "1")
        source = Path(embedder.__file__).read_text(encoding="utf-8")
        self.assertNotIn("urllib.request", source)
        self.assertNotIn("http.client", source)
        self.assertNotIn("socket.create_connection", source)

    def test_cli_defaults_are_loopback_port_8792(self) -> None:
        self.assertEqual(embedder.DEFAULT_PORT, 8792)
        self.assertEqual(embedder.LOOPBACK_HOST, "127.0.0.1")
        args = embedder.build_parser().parse_args([])
        self.assertEqual(args.port, 8792)
        self.assertFalse(hasattr(args, "host"))


class FetchModelTests(unittest.TestCase):
    def test_manifest_is_pinned_to_three_hashed_files(self) -> None:
        self.assertEqual(fetch_model.REPOSITORY, "Xenova/clip-vit-base-patch32")
        self.assertEqual(len(fetch_model.REVISION), 40)
        self.assertEqual(set(fetch_model.FILES), {
            "vision_model_quantized.onnx",
            "text_model_quantized.onnx",
            "tokenizer.json",
        })
        total = 0
        for remote_path, size, digest in fetch_model.FILES.values():
            self.assertTrue(remote_path)
            self.assertGreater(size, 0)
            self.assertEqual(len(digest), 64)
            int(digest, 16)
            total += size
        self.assertEqual(total, 155_845_627)
        self.assertLess(total, 160 * 1024 * 1024)

    def test_verify_checks_size_and_sha256(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "blob.bin"
            path.write_bytes(b"abc")
            digest = hashlib.sha256(b"abc").hexdigest()
            self.assertTrue(fetch_model.verify(path, 3, digest))
            self.assertFalse(fetch_model.verify(path, 4, digest))
            self.assertFalse(fetch_model.verify(path, 3, "0" * 64))
            self.assertFalse(
                fetch_model.verify(Path(directory) / "missing.bin", 3, digest)
            )

    def test_check_mode_needs_no_network(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            captured = io.StringIO()
            with contextlib.redirect_stderr(captured):
                result = fetch_model.main(["--dest", directory, "--check"])
            self.assertEqual(result, 1)
            self.assertIn("need `python fetch_model.py`", captured.getvalue())


@unittest.skipUnless(HAVE_RUNTIME_DEPS, "install requirements.txt to run preprocessing checks")
class PreprocessingTests(unittest.TestCase):
    def test_clip_image_tensor_solid_color_shape_and_normalization(self) -> None:
        import numpy as np
        from PIL import Image

        image = Image.new("RGB", (64, 64), (255, 0, 0))
        tensor = embedder.clip_image_tensor(image)
        self.assertEqual(tensor.shape, (1, 3, 224, 224))
        self.assertEqual(tensor.dtype, np.float32)
        self.assertTrue(tensor.flags.c_contiguous)
        expected = (
            np.array([1.0, 0.0, 0.0], dtype=np.float32)
            - np.array(embedder.CLIP_IMAGE_MEAN, dtype=np.float32)
        ) / np.array(embedder.CLIP_IMAGE_STD, dtype=np.float32)
        np.testing.assert_allclose(tensor[0, :, 112, 112], expected, atol=1e-6)
        np.testing.assert_allclose(tensor[0, :, 0, 0], expected, atol=1e-5)

    def test_clip_image_tensor_center_crops_a_wide_image(self) -> None:
        import numpy as np
        from PIL import Image

        image = Image.new("RGB", (448, 224), (255, 0, 0))
        image.paste((0, 0, 255), (224, 0, 448, 224))
        tensor = embedder.clip_image_tensor(image)
        self.assertEqual(tensor.shape, (1, 3, 224, 224))
        mean = np.array(embedder.CLIP_IMAGE_MEAN, dtype=np.float32)
        std = np.array(embedder.CLIP_IMAGE_STD, dtype=np.float32)
        red = (np.array([1.0, 0.0, 0.0], np.float32) - mean) / std
        blue = (np.array([0.0, 0.0, 1.0], np.float32) - mean) / std
        np.testing.assert_allclose(tensor[0, :, 112, 20], red, atol=1e-6)
        np.testing.assert_allclose(tensor[0, :, 112, 200], blue, atol=1e-6)

    def test_clip_image_tensor_resizes_shortest_edge_and_converts_rgba(self) -> None:
        import numpy as np
        from PIL import Image

        image = Image.new("RGBA", (800, 400), (0, 255, 0, 128))
        tensor = embedder.clip_image_tensor(image)
        self.assertEqual(tensor.shape, (1, 3, 224, 224))
        expected = (
            np.array([0.0, 1.0, 0.0], dtype=np.float32)
            - np.array(embedder.CLIP_IMAGE_MEAN, dtype=np.float32)
        ) / np.array(embedder.CLIP_IMAGE_STD, dtype=np.float32)
        np.testing.assert_allclose(tensor[0, :, 112, 112], expected, atol=1e-6)

    def test_load_rgb_image_decodes_png_and_rejects_bad_bytes(self) -> None:
        from PIL import Image

        buffer = io.BytesIO()
        Image.new("RGB", (32, 16), (10, 20, 30)).save(buffer, format="PNG")
        decoded = embedder.load_rgb_image(buffer.getvalue())
        self.assertEqual(decoded.mode, "RGB")
        self.assertEqual(decoded.size, (32, 16))

        for bad in (b"", b"not an image"):
            with self.subTest(data=bad):
                with self.assertRaises(HTTPError) as context:
                    embedder.load_rgb_image(bad)
                self.assertEqual(context.exception.status, 400)

    def test_load_rgb_image_enforces_decoded_pixel_limit(self) -> None:
        class HugeImage:
            size = (10_000, 10_000)

            def __enter__(self) -> "HugeImage":
                return self

            def __exit__(self, *args: object) -> bool:
                return False

        with mock.patch("PIL.Image.open", return_value=HugeImage()):
            with self.assertRaises(HTTPError) as context:
                embedder.load_rgb_image(b"fake-image")
        self.assertEqual(context.exception.status, 413)

    def test_clip_tokenizer_pads_truncates_and_handles_unicode(self) -> None:
        tokenizer_path = embedder.DEFAULT_MODEL_DIR / embedder.TOKENIZER_FILE
        if not tokenizer_path.is_file():
            self.skipTest("run fetch_model.py to download tokenizer.json")
        tokenizer = embedder.load_clip_tokenizer(tokenizer_path)

        short = tokenizer.encode("a red fox")
        self.assertEqual(len(short.ids), 77)
        self.assertEqual(short.ids[0], 49406)  # <|startoftext|>
        self.assertEqual(short.ids[-1], 49407)  # padded <|endoftext|>
        self.assertGreater(short.ids.count(49407), 1)
        self.assertEqual(len(short.attention_mask), 77)
        self.assertIn(0, short.attention_mask)

        long = tokenizer.encode("fox " * 200)
        self.assertEqual(len(long.ids), 77)
        self.assertEqual(long.ids[0], 49406)
        self.assertEqual(long.ids[-1], 49407)

        unicode_ids = tokenizer.encode("café 日本語").ids
        self.assertEqual(len(unicode_ids), 77)
        self.assertEqual(unicode_ids[-1], 49407)


if __name__ == "__main__":
    unittest.main()
