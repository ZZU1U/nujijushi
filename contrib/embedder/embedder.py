#!/usr/bin/env python3
"""Local CLIP image/text embedding sidecar (loopback only).

Serves the pinned CLIP ViT-B/32 ONNX towers on 127.0.0.1:8792 by default:
GET /api/health, POST /api/embed/image and POST /api/embed/text. All returned
vectors are L2-normalized and share the same 512-dimensional CLIP space.
"""

from __future__ import annotations

import argparse
import io
import json
import math
import os
import sys
import threading
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Iterable
from urllib.parse import urlsplit

# The official ONNX Runtime wheels enable 1DS telemetry by default. Disabling
# it before the first import removes the uploader and persistent device
# identifier for the process lifetime, so the server makes no outbound network
# connections at runtime.
os.environ["ORT_DISABLE_TELEMETRY"] = "1"

MODEL_NAME = "clip-vit-base-patch32"
MODEL_REPOSITORY = "Xenova/clip-vit-base-patch32"
MODEL_REVISION = "6b7c523703ae26e39be4b03774966f8571c7f523"
VISION_MODEL_FILE = "vision_model_quantized.onnx"
TEXT_MODEL_FILE = "text_model_quantized.onnx"
TOKENIZER_FILE = "tokenizer.json"
DEFAULT_MODEL_DIR = Path(__file__).resolve().parent / "models" / "clip-vit-base-patch32"
DEFAULT_PORT = 8792
LOOPBACK_HOST = "127.0.0.1"
DEFAULT_THREADS = min(4, os.cpu_count() or 1)
DEFAULT_MAX_CONNECTIONS = 4
MAX_CONNECTIONS_LIMIT = 16
MAX_IMAGE_BYTES = 20 * 1024 * 1024
MAX_TEXT_BYTES = 64 * 1024
MAX_IMAGE_PIXELS = 40_000_000
IMAGE_SIZE = 224
MAX_TOKENS = 77
PAD_TOKEN_ID = 49407
REQUEST_TIMEOUT_SECONDS = 30.0
CLIP_IMAGE_MEAN = (0.48145466, 0.4578275, 0.40821073)
CLIP_IMAGE_STD = (0.26862954, 0.26130258, 0.27577711)
ROUTES = {
    "/api/health": "GET",
    "/api/embed/image": "POST",
    "/api/embed/text": "POST",
}


class HTTPError(Exception):
    """An error returned to the HTTP client as a JSON object."""

    def __init__(
        self, status: int, message: str, headers: dict[str, str] | None = None
    ) -> None:
        super().__init__(message)
        self.status = status
        self.message = message
        self.headers = headers or {}


class ModelLoadError(RuntimeError):
    """The pinned local model files or the Python runtime dependencies are unusable."""


def normalize_vector(values: Iterable[float], dimensions: int) -> list[float]:
    """Validate a raw embedding and return it with unit L2 norm."""
    try:
        vector = [float(value) for value in values]
    except (TypeError, ValueError) as error:
        raise HTTPError(500, "embedding backend returned a non-numeric vector") from error
    if len(vector) != dimensions:
        raise HTTPError(500, "embedding backend returned an unexpected vector size")
    if not all(math.isfinite(value) for value in vector):
        raise HTTPError(500, "embedding backend returned a non-finite vector")
    norm = math.sqrt(math.fsum(value * value for value in vector))
    if not math.isfinite(norm) or norm <= 1e-12:
        raise HTTPError(500, "embedding backend returned a zero-length vector")
    return [value / norm for value in vector]


class EmbedService:
    """Turns raw backend vectors into the stable JSON contract."""

    def __init__(self, backend: Any) -> None:
        self.backend = backend
        self.model = str(backend.model)
        dimensions = backend.dimensions
        if (
            isinstance(dimensions, bool)
            or not isinstance(dimensions, int)
            or dimensions <= 0
        ):
            raise ValueError("backend.dimensions must be a positive integer")
        self.dimensions = dimensions

    def health(self) -> dict[str, Any]:
        return {"status": "ok", "model": self.model, "dimensions": self.dimensions}

    def embed_image(self, data: bytes) -> dict[str, Any]:
        return self._response(self.backend.embed_image(data))

    def embed_text(self, text: str) -> dict[str, Any]:
        return self._response(self.backend.embed_text(text))

    def _response(self, raw: Iterable[float]) -> dict[str, Any]:
        vector = normalize_vector(raw, self.dimensions)
        return {"model": self.model, "dimensions": self.dimensions, "vector": vector}


def load_clip_tokenizer(tokenizer_path: Path) -> Any:
    """Load the pinned CLIP BPE tokenizer, padded/truncated to 77 tokens."""
    from tokenizers import Padding, Tokenizer, Truncation

    tokenizer = Tokenizer.from_file(str(tokenizer_path))
    tokenizer.truncation = Truncation(max_length=MAX_TOKENS)
    tokenizer.padding = Padding(
        length=MAX_TOKENS, pad_id=PAD_TOKEN_ID, pad_token="<|endoftext|>"
    )
    return tokenizer.compile()


def load_rgb_image(data: bytes) -> Any:
    """Decode untrusted image bytes with a decoded-pixel bound."""
    from PIL import Image, ImageOps, UnidentifiedImageError

    if not data:
        raise HTTPError(400, "request body is empty")
    try:
        with Image.open(io.BytesIO(data)) as opened:
            width, height = opened.size
            if width <= 0 or height <= 0:
                raise HTTPError(400, "image has invalid dimensions")
            if width * height > MAX_IMAGE_PIXELS:
                raise HTTPError(
                    413,
                    f"image has {width * height} pixels; the limit is {MAX_IMAGE_PIXELS}",
                )
            oriented = ImageOps.exif_transpose(opened)
            return oriented.convert("RGB")
    except HTTPError:
        raise
    except Image.DecompressionBombError as error:
        raise HTTPError(413, "image exceeds the decoded pixel limit") from error
    except (
        UnidentifiedImageError,
        OSError,
        ValueError,
        SyntaxError,
    ) as error:
        raise HTTPError(400, "request body is not a supported image") from error


def clip_image_tensor(image: Any) -> Any:
    """Apply the pinned CLIP preprocessing: bicubic shortest-edge 224 resize,
    center crop to 224x224, RGB rescale 1/255 and CLIP mean/std normalization."""
    import numpy as np
    from PIL import Image

    source = image.convert("RGB") if image.mode != "RGB" else image
    width, height = source.size
    if width <= 0 or height <= 0:
        raise HTTPError(400, "image has invalid dimensions")
    short_edge = min(width, height)
    if short_edge != IMAGE_SIZE:
        if width <= height:
            new_size = (IMAGE_SIZE, max(IMAGE_SIZE, int(IMAGE_SIZE * height / width)))
        else:
            new_size = (max(IMAGE_SIZE, int(IMAGE_SIZE * width / height)), IMAGE_SIZE)
        resized = source.resize(new_size, Image.Resampling.BICUBIC)
    else:
        resized = source
    left = (resized.width - IMAGE_SIZE) // 2
    top = (resized.height - IMAGE_SIZE) // 2
    cropped = resized.crop((left, top, left + IMAGE_SIZE, top + IMAGE_SIZE))
    pixels = np.asarray(cropped, dtype=np.float32) / 255.0
    mean = np.asarray(CLIP_IMAGE_MEAN, dtype=np.float32)
    deviation = np.asarray(CLIP_IMAGE_STD, dtype=np.float32)
    normalized = (pixels - mean) / deviation
    return np.ascontiguousarray(normalized.transpose(2, 0, 1)[None, ...], dtype=np.float32)


class ClipOnnxBackend:
    """CPU-only CLIP image and text towers loaded from the pinned ONNX files."""

    model = MODEL_NAME

    def __init__(self, model_dir: Path, threads: int = DEFAULT_THREADS) -> None:
        if threads < 1:
            raise ValueError("threads must be at least 1")
        model_dir = Path(model_dir)
        vision_path = model_dir / VISION_MODEL_FILE
        text_path = model_dir / TEXT_MODEL_FILE
        tokenizer_path = model_dir / TOKENIZER_FILE
        for path in (vision_path, text_path, tokenizer_path):
            if not path.is_file():
                raise ModelLoadError(
                    f"missing model file: {path}. Run `python fetch_model.py` first."
                )
        try:
            import numpy as np
            import onnxruntime as ort
            import PIL  # noqa: F401
            import tokenizers  # noqa: F401
        except ImportError as error:
            raise ModelLoadError(
                f"missing Python dependency {error.name!r}; install requirements.txt first"
            ) from error

        # Defense in depth: the environment switch above must be set before
        # onnxruntime is imported, and the API suppresses non-essential events.
        try:
            ort.disable_telemetry_events()
        except Exception:
            pass

        self._np = np
        self._threads = threads
        try:
            options = self._session_options(ort, threads)
            self._vision_session = ort.InferenceSession(
                str(vision_path),
                sess_options=options,
                providers=["CPUExecutionProvider"],
            )
            self._vision_session.disable_fallback()
            self._text_session = ort.InferenceSession(
                str(text_path),
                sess_options=options,
                providers=["CPUExecutionProvider"],
            )
            self._text_session.disable_fallback()
            self._vision_input, self._vision_output = self._tower_names(
                self._vision_session, "pixel_values", "image_embeds", "image"
            )
            self._text_input, self._text_output = self._tower_names(
                self._text_session, "input_ids", "text_embeds", "text"
            )
            vision_dimensions = self._output_dimensions(
                self._vision_session, self._vision_output, "image"
            )
            text_dimensions = self._output_dimensions(
                self._text_session, self._text_output, "text"
            )
            if vision_dimensions != text_dimensions:
                raise ModelLoadError(
                    "image tower dimension "
                    f"({vision_dimensions}) does not match text tower dimension "
                    f"({text_dimensions})"
                )
            self.dimensions = vision_dimensions
            self._tokenizer = load_clip_tokenizer(tokenizer_path)
            self._tokenizer_lock = threading.Lock()
        except ModelLoadError:
            raise
        except Exception as error:
            raise ModelLoadError(
                f"failed to load model from {model_dir}: {error}"
            ) from error

    @staticmethod
    def _session_options(ort: Any, threads: int) -> Any:
        options = ort.SessionOptions()
        options.intra_op_num_threads = threads
        options.inter_op_num_threads = 1
        options.execution_mode = ort.ExecutionMode.ORT_SEQUENTIAL
        options.log_severity_level = 3
        options.add_session_config_entry("session.intra_op.allow_spinning", "0")
        options.add_session_config_entry("session.inter_op.allow_spinning", "0")
        return options

    @staticmethod
    def _tower_names(
        session: Any, expected_input: str, expected_output: str, label: str
    ) -> tuple[str, str]:
        input_names = [item.name for item in session.get_inputs()]
        output_names = [item.name for item in session.get_outputs()]
        if expected_input not in input_names:
            raise ModelLoadError(
                f"{label} tower inputs are {input_names}; expected {expected_input!r}"
            )
        if expected_output not in output_names:
            raise ModelLoadError(
                f"{label} tower outputs are {output_names}; expected {expected_output!r}"
            )
        return expected_input, expected_output

    @staticmethod
    def _output_dimensions(session: Any, output_name: str, label: str) -> int:
        for output in session.get_outputs():
            if output.name != output_name:
                continue
            shape = output.shape
            if (
                len(shape) != 2
                or isinstance(shape[1], bool)
                or not isinstance(shape[1], int)
                or shape[1] <= 0
            ):
                raise ModelLoadError(
                    f"{label} tower output {output_name!r} has invalid shape {shape}"
                )
            return shape[1]
        raise ModelLoadError(f"{label} tower is missing output {output_name!r}")

    def embed_image(self, data: bytes) -> list[float]:
        image = load_rgb_image(data)
        tensor = clip_image_tensor(image)
        outputs = self._vision_session.run(
            [self._vision_output], {self._vision_input: tensor}
        )
        return self._row(outputs[0], "image")

    def embed_text(self, text: str) -> list[float]:
        try:
            with self._tokenizer_lock:
                encoded = self._tokenizer.encode(text)
            ids = list(encoded.ids)
        except Exception as error:
            raise HTTPError(400, "text could not be tokenized") from error
        if len(ids) != MAX_TOKENS:
            raise HTTPError(500, "tokenizer returned an unexpected sequence length")
        input_ids = self._np.asarray([ids], dtype=self._np.int64)
        outputs = self._text_session.run(
            [self._text_output], {self._text_input: input_ids}
        )
        return self._row(outputs[0], "text")

    def _row(self, raw: Any, label: str) -> list[float]:
        array = self._np.asarray(raw)
        if array.shape != (1, self.dimensions):
            raise HTTPError(
                500, f"{label} tower returned an unexpected embedding shape"
            )
        if not self._np.isfinite(array).all():
            raise HTTPError(500, f"{label} tower returned non-finite values")
        return [float(value) for value in array[0]]


class EmbedRequestHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "nujijushi-embedder"
    sys_version = ""
    timeout = REQUEST_TIMEOUT_SECONDS

    def do_GET(self) -> None:  # noqa: N802
        self._dispatch("GET")

    def do_POST(self) -> None:  # noqa: N802
        self._dispatch("POST")

    def _other_method(self) -> None:
        self._dispatch(self.command)

    do_HEAD = _other_method
    do_PUT = _other_method
    do_PATCH = _other_method
    do_DELETE = _other_method
    do_OPTIONS = _other_method

    def _dispatch(self, method: str) -> None:
        try:
            path = urlsplit(self.path).path
            if path not in ROUTES:
                raise HTTPError(404, "not found")
            allowed = ROUTES[path]
            if method != allowed:
                raise HTTPError(
                    405, "method not allowed", headers={"Allow": allowed}
                )
            if path == "/api/health":
                self._send_json(200, self.server.service.health())  # type: ignore[attr-defined]
            elif path == "/api/embed/image":
                self._handle_image()
            else:
                self._handle_text()
        except HTTPError as error:
            self._send_json(
                error.status, {"error": error.message}, headers=error.headers
            )
        except (BrokenPipeError, ConnectionResetError):
            self.close_connection = True
        except Exception:
            traceback.print_exc()
            try:
                self._send_json(500, {"error": "internal server error"})
            except OSError:
                pass

    def _content_length(self, limit: int) -> int:
        if self.headers.get("Transfer-Encoding") is not None:
            raise HTTPError(
                400, "Transfer-Encoding is not supported; send Content-Length"
            )
        values = self.headers.get_all("Content-Length") or []
        if not values:
            raise HTTPError(411, "Content-Length header is required")
        if len(values) != 1:
            raise HTTPError(400, "exactly one Content-Length header is required")
        raw = values[0].strip()
        if not (raw.isascii() and raw.isdigit()):
            raise HTTPError(400, "Content-Length must be a non-negative integer")
        length = int(raw)
        if length > limit:
            raise HTTPError(413, f"request body exceeds the {limit}-byte limit")
        return length

    def _read_body(self, length: int) -> bytes:
        if length == 0:
            raise HTTPError(400, "request body is empty")
        try:
            data = self.rfile.read(length)
        except TimeoutError as error:
            raise HTTPError(408, "request body timed out") from error
        if len(data) != length:
            raise HTTPError(400, "request body ended before Content-Length bytes arrived")
        return data

    def handle_expect_100(self) -> bool:
        # Reject an oversize declared body before inviting the client to send it.
        if self.command == "POST":
            path = urlsplit(self.path).path
            limits = {"/api/embed/image": MAX_IMAGE_BYTES, "/api/embed/text": MAX_TEXT_BYTES}
            limit = limits.get(path)
            if limit is not None:
                try:
                    self._content_length(limit)
                except HTTPError as error:
                    self._send_json(
                        error.status, {"error": error.message}, headers=error.headers
                    )
                    return False
        return super().handle_expect_100()

    def _handle_image(self) -> None:
        length = self._content_length(MAX_IMAGE_BYTES)
        data = self._read_body(length)
        result = self.server.service.embed_image(data)  # type: ignore[attr-defined]
        self._send_json(200, result)

    def _handle_text(self) -> None:
        length = self._content_length(MAX_TEXT_BYTES)
        media_type = self.headers.get_content_type()
        if media_type != "application/json":
            raise HTTPError(415, "Content-Type must be application/json")
        charset = self.headers.get_content_charset()
        if charset is not None and charset.lower().replace("_", "-") not in (
            "utf-8",
            "utf8",
        ):
            raise HTTPError(415, "Content-Type charset must be UTF-8")
        raw = self._read_body(length)
        try:
            payload = json.loads(raw.decode("utf-8"))
        except UnicodeDecodeError as error:
            raise HTTPError(400, "request body must be UTF-8 JSON") from error
        except (json.JSONDecodeError, RecursionError) as error:
            raise HTTPError(400, "request body must be valid JSON") from error
        if not isinstance(payload, dict):
            raise HTTPError(400, 'JSON body must be an object with a "text" string')
        text = payload.get("text")
        if not isinstance(text, str):
            raise HTTPError(400, '"text" must be a string')
        if not text.strip():
            raise HTTPError(400, '"text" must not be empty')
        try:
            text.encode("utf-8")
        except UnicodeEncodeError as error:
            raise HTTPError(400, '"text" must be valid Unicode') from error
        result = self.server.service.embed_text(text)  # type: ignore[attr-defined]
        self._send_json(200, result)

    def _send_json(
        self,
        status: int,
        payload: dict[str, Any],
        headers: dict[str, str] | None = None,
    ) -> None:
        body = json.dumps(payload, separators=(",", ":"), allow_nan=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Connection", "close")
        if headers:
            for name, value in headers.items():
                self.send_header(name, value)
        self.end_headers()
        self.close_connection = True
        if self.command != "HEAD":
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

    def log_message(self, format: str, *args: Any) -> None:
        sys.stderr.write(f"embedder: {self.address_string()} {format % args}\n")


class EmbedHTTPServer(ThreadingHTTPServer):
    """Threaded HTTP server with a hard cap on concurrently handled requests."""

    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 16

    def __init__(
        self,
        server_address: tuple[str, int],
        service: EmbedService,
        max_connections: int = DEFAULT_MAX_CONNECTIONS,
    ) -> None:
        if (
            isinstance(max_connections, bool)
            or not isinstance(max_connections, int)
            or not 1 <= max_connections <= MAX_CONNECTIONS_LIMIT
        ):
            raise ValueError(
                f"max_connections must be between 1 and {MAX_CONNECTIONS_LIMIT}"
            )
        self.service = service
        self.max_connections = max_connections
        self._connection_slots = threading.BoundedSemaphore(max_connections)
        super().__init__(server_address, EmbedRequestHandler)

    def process_request(self, request: Any, client_address: Any) -> None:
        if not self._connection_slots.acquire(blocking=False):
            self._reject_busy(request)
            return
        try:
            super().process_request(request, client_address)
        except BaseException:
            self._connection_slots.release()
            raise

    def process_request_thread(self, request: Any, client_address: Any) -> None:
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._connection_slots.release()

    def _reject_busy(self, request: Any) -> None:
        body = b'{"error":"server busy"}'
        response = (
            b"HTTP/1.1 503 Service Unavailable\r\n"
            b"Content-Type: application/json\r\n"
            b"Content-Length: " + str(len(body)).encode("ascii") + b"\r\n"
            b"Cache-Control: no-store\r\n"
            b"Connection: close\r\n\r\n" + body
        )
        try:
            request.sendall(response)
        except OSError:
            pass
        finally:
            # Close the accepted socket; no handler thread was started.
            self.shutdown_request(request)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model-dir",
        type=Path,
        default=DEFAULT_MODEL_DIR,
        help="directory with the pinned ONNX towers and tokenizer "
        "(default: models/clip-vit-base-patch32 next to this script)",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"TCP port on {LOOPBACK_HOST} (default: {DEFAULT_PORT})",
    )
    parser.add_argument(
        "--threads",
        type=int,
        default=DEFAULT_THREADS,
        help=f"ONNX Runtime CPU intra-op threads (default: {DEFAULT_THREADS})",
    )
    parser.add_argument(
        "--max-connections",
        type=int,
        default=DEFAULT_MAX_CONNECTIONS,
        help="maximum concurrent HTTP connections, 1-16 "
        f"(default: {DEFAULT_MAX_CONNECTIONS})",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if not 1 <= args.port <= 65535:
        parser.error("--port must be between 1 and 65535")
    if args.threads < 1:
        parser.error("--threads must be at least 1")
    if not 1 <= args.max_connections <= MAX_CONNECTIONS_LIMIT:
        parser.error(
            f"--max-connections must be between 1 and {MAX_CONNECTIONS_LIMIT}"
        )

    try:
        backend = ClipOnnxBackend(args.model_dir, threads=args.threads)
    except ModelLoadError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    service = EmbedService(backend)
    try:
        server = EmbedHTTPServer(
            (LOOPBACK_HOST, args.port),
            service,
            max_connections=args.max_connections,
        )
    except OSError as error:
        print(
            f"error: cannot listen on {LOOPBACK_HOST}:{args.port}: {error}",
            file=sys.stderr,
        )
        return 1

    host, port = server.server_address[0], server.server_address[1]
    print(
        f"embedder ready: model={service.model} dimensions={service.dimensions} "
        f"threads={args.threads} max_connections={args.max_connections}",
        flush=True,
    )
    print(f"listening on http://{host}:{port} (loopback only)", flush=True)
    try:
        server.serve_forever(poll_interval=0.25)
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
