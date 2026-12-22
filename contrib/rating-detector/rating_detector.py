"""Local CPU NSFW rating sidecar for nujijushi (loopback only)."""

from __future__ import annotations

import argparse
import hashlib
import hmac
import io
import json
import math
import os
import re
import sys
import warnings
from collections.abc import Sequence
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any, Protocol
from urllib.parse import urlsplit

# ONNX Runtime 1.32 can collect telemetry. The environment variable must be set
# before onnxruntime is first imported (it is imported lazily below), so the
# running sidecar makes no outbound network calls.
os.environ["ORT_DISABLE_TELEMETRY"] = "1"

HOST = "127.0.0.1"
DEFAULT_PORT = 8791
DEFAULT_THREADS_CAP = 4
MAX_THREADS = 32
MAX_BODY_BYTES = 20 * 1024 * 1024
MAX_IMAGE_PIXELS = 25_000_000
REQUEST_TIMEOUT_SECONDS = 15.0
MAX_DRAIN_BYTES = 64 * 1024 * 1024
DRAIN_TIMEOUT_SECONDS = 0.5

MODEL_REPO = "KanariKanaru/nsfw-image-detection-384-onnx"
MODEL_REVISION = "8edc47eedf74b30fd379673bc202fe3b754b1538"
MODEL_FILE = "model.onnx"
MODEL_SHA256 = "e9350e576608afe4b57a089ffeb0ebafa1389cdcea4882dd61df28c45f1c24d2"
MODEL_ID = f"{MODEL_REPO}@{MODEL_REVISION}"

IMAGE_SIZE = 384
NSFW_LOGIT_INDEX = 0  # Pinned model output order: [nsfw, safe] (see manifest.json).
DEFAULT_QUESTIONABLE_AT = 0.35
DEFAULT_EXPLICIT_AT = 0.70
LABELS = ("sfw", "questionable", "explicit")
ALLOWED_IMAGE_FORMATS = frozenset({"JPEG", "PNG", "WEBP", "GIF", "BMP", "TIFF"})


class InvalidImage(Exception):
    """The request body is not a supported, readable image."""


class ImageTooLarge(Exception):
    """The decoded image exceeds the pixel budget."""


class ModelError(Exception):
    """The model returned output outside the pinned contract."""


class HttpError(Exception):
    """An HTTP error that is returned as a JSON error response."""

    def __init__(
        self, status: int, message: str, headers: dict[str, str] | None = None
    ) -> None:
        super().__init__(message)
        self.status = status
        self.message = message
        self.headers = headers or {}


def validate_thresholds(questionable_at: float, explicit_at: float) -> None:
    if not (
        math.isfinite(questionable_at)
        and math.isfinite(explicit_at)
        and 0.0 < questionable_at < explicit_at < 1.0
    ):
        raise ValueError(
            "thresholds must satisfy 0 < questionable_at < explicit_at < 1"
        )


def _clamp_probability(value: float) -> float:
    probability = float(value)
    if not math.isfinite(probability):
        raise ValueError("NSFW probability must be finite")
    return min(1.0, max(0.0, probability))


def _scores(sfw: float, questionable: float, explicit: float) -> dict[str, float]:
    return {
        "sfw": float(sfw),
        "questionable": float(questionable),
        "explicit": float(explicit),
    }


def band_scores(
    nsfw_probability: float,
    *,
    questionable_at: float = DEFAULT_QUESTIONABLE_AT,
    explicit_at: float = DEFAULT_EXPLICIT_AT,
) -> dict[str, float]:
    """Map binary P(NSFW) onto three band scores that sum to 1.

    Piecewise-linear knots: p=0 -> (1, 0, 0), p=questionable_at -> (0.5, 0.5, 0),
    p=explicit_at -> (0, 0.5, 0.5), p=1 -> (0, 0, 1). These are heuristic band
    confidences derived from the binary model, not calibrated 3-class posteriors.
    """
    validate_thresholds(questionable_at, explicit_at)
    p = _clamp_probability(nsfw_probability)
    if p < questionable_at:
        ratio = p / questionable_at
        return _scores(1.0 - 0.5 * ratio, 0.5 * ratio, 0.0)
    if p < explicit_at:
        ratio = (p - questionable_at) / (explicit_at - questionable_at)
        return _scores(0.5 * (1.0 - ratio), 0.5, 0.5 * ratio)
    ratio = (p - explicit_at) / (1.0 - explicit_at)
    return _scores(0.0, 0.5 * (1.0 - ratio), 0.5 + 0.5 * ratio)


def band_label(
    nsfw_probability: float,
    *,
    questionable_at: float = DEFAULT_QUESTIONABLE_AT,
    explicit_at: float = DEFAULT_EXPLICIT_AT,
) -> str:
    """Pick the band for binary P(NSFW); exact ties go to the more restrictive band."""
    validate_thresholds(questionable_at, explicit_at)
    p = _clamp_probability(nsfw_probability)
    if p >= explicit_at:
        return "explicit"
    if p >= questionable_at:
        return "questionable"
    return "sfw"


def rating_from_nsfw_probability(
    nsfw_probability: float,
    *,
    model_id: str,
    questionable_at: float = DEFAULT_QUESTIONABLE_AT,
    explicit_at: float = DEFAULT_EXPLICIT_AT,
) -> dict[str, Any]:
    validate_thresholds(questionable_at, explicit_at)
    p = _clamp_probability(nsfw_probability)
    return {
        "label": band_label(
            p, questionable_at=questionable_at, explicit_at=explicit_at
        ),
        "scores": band_scores(
            p, questionable_at=questionable_at, explicit_at=explicit_at
        ),
        "model": model_id,
    }


class Classifier(Protocol):
    model_id: str

    def classify(self, data: bytes) -> dict[str, Any]: ...


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def preprocess_image(data: bytes) -> Any:
    """Decode raw image bytes into the pinned model's [1, 3, 384, 384] tensor."""
    if not data:
        raise InvalidImage("empty image data")
    import numpy as np
    from PIL import Image, ImageOps, UnidentifiedImageError

    Image.MAX_IMAGE_PIXELS = MAX_IMAGE_PIXELS
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("error", Image.DecompressionBombWarning)
            with Image.open(io.BytesIO(data)) as source:
                if source.format not in ALLOWED_IMAGE_FORMATS:
                    raise InvalidImage("unsupported image format")
                if source.width * source.height > MAX_IMAGE_PIXELS:
                    raise ImageTooLarge("image exceeds the pixel limit")
                image = ImageOps.exif_transpose(source)
                if image.mode in ("RGBA", "LA") or (
                    image.mode == "P" and "transparency" in image.info
                ):
                    rgba = image.convert("RGBA")
                    background = Image.new("RGB", rgba.size, (255, 255, 255))
                    background.paste(rgba, mask=rgba.getchannel("A"))
                    image = background
                else:
                    image = image.convert("RGB")
                image = image.resize((IMAGE_SIZE, IMAGE_SIZE), Image.Resampling.BICUBIC)
                pixels = np.asarray(image, dtype=np.float32) / np.float32(255.0)
    except (InvalidImage, ImageTooLarge):
        raise
    except (Image.DecompressionBombWarning, Image.DecompressionBombError) as exc:
        raise ImageTooLarge("image exceeds the pixel limit") from exc
    except (UnidentifiedImageError, OSError, SyntaxError, ValueError) as exc:
        raise InvalidImage("body is not a supported image") from exc
    normalized = (pixels - np.float32(0.5)) / np.float32(0.5)
    return np.ascontiguousarray(normalized.transpose(2, 0, 1)[None, ...])


class OnnxClassifier:
    """Pinned binary ONNX model on ONNX Runtime's CPU provider."""

    def __init__(
        self,
        weights: Path,
        *,
        threads: int,
        model_id: str = MODEL_ID,
        questionable_at: float = DEFAULT_QUESTIONABLE_AT,
        explicit_at: float = DEFAULT_EXPLICIT_AT,
        expected_sha256: str | None = MODEL_SHA256,
    ) -> None:
        if threads < 1 or threads > MAX_THREADS:
            raise ValueError(f"threads must be between 1 and {MAX_THREADS}")
        validate_thresholds(questionable_at, explicit_at)
        if not weights.is_file():
            raise ValueError(f"missing model file: {weights}")
        if expected_sha256 is not None:
            actual = sha256_file(weights)
            if not hmac.compare_digest(actual, expected_sha256):
                raise ValueError(
                    f"model checksum mismatch for {weights}: "
                    f"expected {expected_sha256}, got {actual}"
                )

        os.environ["ORT_DISABLE_TELEMETRY"] = "1"
        import onnxruntime as ort

        if hasattr(ort, "disable_telemetry_events"):
            ort.disable_telemetry_events()
        options = ort.SessionOptions()
        options.intra_op_num_threads = threads
        options.inter_op_num_threads = 1
        options.add_session_config_entry("session.intra_op.allow_spinning", "0")
        self.session = ort.InferenceSession(
            str(weights), sess_options=options, providers=["CPUExecutionProvider"]
        )
        self.session.disable_fallback()

        inputs = self.session.get_inputs()
        outputs = self.session.get_outputs()
        if len(inputs) != 1 or len(outputs) != 1:
            raise ValueError("model must have one image input and one logits output")
        image_input, logits_output = inputs[0], outputs[0]
        expected_shape = [1, 3, IMAGE_SIZE, IMAGE_SIZE]
        input_shape = list(image_input.shape)
        if len(input_shape) != len(expected_shape) or any(
            isinstance(dimension, int) and dimension != expected
            for dimension, expected in zip(input_shape, expected_shape)
        ):
            raise ValueError("model input does not match [1, 3, 384, 384]")
        if image_input.type != "tensor(float)":
            raise ValueError("model input must be float32")
        output_shape = list(logits_output.shape)
        if len(output_shape) != 2 or (
            isinstance(output_shape[-1], int) and output_shape[-1] != 2
        ):
            raise ValueError("model output does not match [1, 2]")
        self.input_name = image_input.name
        self.output_name = logits_output.name
        self.model_id = model_id
        self.questionable_at = questionable_at
        self.explicit_at = explicit_at

    def classify(self, data: bytes) -> dict[str, Any]:
        tensor = preprocess_image(data)
        import numpy as np

        (logits,) = self.session.run([self.output_name], {self.input_name: tensor})
        if not isinstance(logits, np.ndarray) or logits.shape != (1, 2):
            raise ModelError("model returned an unexpected output shape")
        if not np.isfinite(logits).all():
            raise ModelError("model returned non-finite logits")
        row = logits[0].astype(np.float64)
        shifted = row - np.max(row)
        exponentials = np.exp(shifted)
        probabilities = exponentials / np.sum(exponentials)
        nsfw_probability = float(probabilities[NSFW_LOGIT_INDEX])
        return rating_from_nsfw_probability(
            nsfw_probability,
            model_id=self.model_id,
            questionable_at=self.questionable_at,
            explicit_at=self.explicit_at,
        )


class RatingHTTPServer(HTTPServer):
    allow_reuse_address = True
    request_queue_size = 16

    def __init__(
        self,
        address: tuple[str, int],
        classifier: Classifier,
        *,
        max_body_bytes: int = MAX_BODY_BYTES,
        quiet: bool = False,
    ) -> None:
        self.classifier = classifier
        self.max_body_bytes = max_body_bytes
        self.quiet = quiet
        super().__init__(address, RatingRequestHandler)


class RatingRequestHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "nujijushi-rating-detector"
    sys_version = ""
    timeout = REQUEST_TIMEOUT_SECONDS

    server: RatingHTTPServer
    _responded = False
    _unread_body_bytes = 0

    def do_GET(self) -> None:
        self._dispatch(self._get)

    def do_POST(self) -> None:
        self._dispatch(self._post)

    def do_PUT(self) -> None:
        self._dispatch(self._method_not_allowed_any)

    do_PATCH = do_PUT
    do_DELETE = do_PUT
    do_OPTIONS = do_PUT
    do_HEAD = do_PUT

    def _dispatch(self, action: Any) -> None:
        self._responded = False
        self._unread_body_bytes = 0
        try:
            action()
        except HttpError as exc:
            self._send_json(exc.status, {"error": exc.message}, exc.headers)
            self._drain_unread_body()
        # A malformed request or unexpected handler bug must not kill the server.
        except Exception as exc:  # noqa: BLE001
            self.log_error("unhandled error: %s: %s", type(exc).__name__, exc)
            if not self._responded:
                self._send_json(
                    HTTPStatus.INTERNAL_SERVER_ERROR,
                    {"error": "internal server error"},
                )

    def _get(self) -> None:
        path = urlsplit(self.path).path
        if path == "/api/health":
            self._send_json(
                HTTPStatus.OK,
                {"status": "ok", "model": self.server.classifier.model_id},
            )
        elif path == "/api/classify":
            self._method_not_allowed("POST")
        else:
            self._send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})

    def _post(self) -> None:
        path = urlsplit(self.path).path
        if path == "/api/health":
            self._method_not_allowed("GET")
        elif path == "/api/classify":
            self._handle_classify()
        else:
            self._unread_body_bytes = self._peek_declared_length()
            self._send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})

    def _method_not_allowed_any(self) -> None:
        path = urlsplit(self.path).path
        if path == "/api/health":
            self._method_not_allowed("GET")
        elif path == "/api/classify":
            self._method_not_allowed("POST")
        else:
            self._send_json(HTTPStatus.NOT_FOUND, {"error": "not found"})

    def _method_not_allowed(self, allow: str) -> None:
        self._unread_body_bytes = self._peek_declared_length()
        raise HttpError(
            HTTPStatus.METHOD_NOT_ALLOWED,
            "method not allowed",
            {"Allow": allow},
        )

    def _peek_declared_length(self) -> int:
        if self.headers.get("Transfer-Encoding") is not None:
            return 0
        length_headers = self.headers.get_all("Content-Length") or []
        if len(length_headers) != 1:
            return 0
        raw_length = length_headers[0].strip()
        if re.fullmatch(r"[0-9]+", raw_length) is None:
            return 0
        normalized_length = raw_length.lstrip("0") or "0"
        if len(normalized_length) > len(str(MAX_DRAIN_BYTES)):
            return 0
        return int(normalized_length)

    def _drain_unread_body(self) -> None:
        remaining = min(self._unread_body_bytes, MAX_DRAIN_BYTES)
        self._unread_body_bytes = 0
        if remaining <= 0:
            return
        try:
            self.connection.settimeout(DRAIN_TIMEOUT_SECONDS)
            while remaining > 0:
                chunk = self.rfile.read(min(65536, remaining))
                if not chunk:
                    break
                remaining -= len(chunk)
        except (OSError, TimeoutError):
            pass
        finally:
            self.close_connection = True

    def _handle_classify(self) -> None:
        content_type = self.headers.get("Content-Type", "")
        media_type = content_type.split(";", 1)[0].strip().lower()
        if media_type and not (
            media_type.startswith("image/") or media_type == "application/octet-stream"
        ):
            self._unread_body_bytes = self._peek_declared_length()
            raise HttpError(
                HTTPStatus.UNSUPPORTED_MEDIA_TYPE,
                "unsupported Content-Type; send raw image bytes as image/* or application/octet-stream",
            )
        if self.headers.get("Transfer-Encoding") is not None:
            raise HttpError(
                HTTPStatus.LENGTH_REQUIRED,
                "Content-Length is required; chunked transfer encoding is not supported",
            )
        length_headers = self.headers.get_all("Content-Length") or []
        if not length_headers:
            raise HttpError(HTTPStatus.LENGTH_REQUIRED, "Content-Length is required")
        if len(length_headers) != 1:
            raise HttpError(
                HTTPStatus.BAD_REQUEST,
                "multiple Content-Length headers are not allowed",
            )
        raw_length = length_headers[0].strip()
        if re.fullmatch(r"[0-9]+", raw_length) is None:
            raise HttpError(HTTPStatus.BAD_REQUEST, "invalid Content-Length")
        normalized_length = raw_length.lstrip("0") or "0"
        if len(normalized_length) > len(str(self.server.max_body_bytes)):
            raise HttpError(
                HTTPStatus.REQUEST_ENTITY_TOO_LARGE,
                f"request body exceeds the {self.server.max_body_bytes}-byte limit",
            )
        length = int(normalized_length)
        if length > self.server.max_body_bytes:
            if length <= MAX_DRAIN_BYTES:
                self._unread_body_bytes = length
            raise HttpError(
                HTTPStatus.REQUEST_ENTITY_TOO_LARGE,
                f"request body exceeds the {self.server.max_body_bytes}-byte limit",
            )
        if length == 0:
            raise HttpError(HTTPStatus.BAD_REQUEST, "request body is empty")
        try:
            body = self.rfile.read(length)
        except (OSError, TimeoutError) as exc:
            raise HttpError(
                HTTPStatus.REQUEST_TIMEOUT, "timed out reading request body"
            ) from exc
        if len(body) != length:
            raise HttpError(HTTPStatus.BAD_REQUEST, "request body ended early")
        try:
            result = self.server.classifier.classify(body)
        except ImageTooLarge as exc:
            raise HttpError(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, str(exc)) from exc
        except InvalidImage as exc:
            raise HttpError(HTTPStatus.UNSUPPORTED_MEDIA_TYPE, str(exc)) from exc
        except ModelError as exc:
            self.log_error("model error: %s", exc)
            raise HttpError(
                HTTPStatus.INTERNAL_SERVER_ERROR, "classification failed"
            ) from exc
        except Exception as exc:
            self.log_error("classifier error: %s: %s", type(exc).__name__, exc)
            raise HttpError(
                HTTPStatus.INTERNAL_SERVER_ERROR, "classification failed"
            ) from exc
        self._send_json(HTTPStatus.OK, result)

    def _send_json(
        self,
        status: int,
        payload: dict[str, Any],
        headers: dict[str, str] | None = None,
    ) -> None:
        if self._responded:
            return
        body = json.dumps(
            payload, ensure_ascii=True, allow_nan=False, separators=(",", ":")
        ).encode("utf-8")
        self._responded = True
        try:
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Connection", "close")
            for name, value in (headers or {}).items():
                self.send_header(name, value)
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        finally:
            self.close_connection = True

    def log_message(self, fmt: str, *args: object) -> None:
        if getattr(self.server, "quiet", False):
            return
        super().log_message(fmt, *args)


def default_threads() -> int:
    return max(1, min(DEFAULT_THREADS_CAP, os.cpu_count() or 1))


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model-dir",
        required=True,
        type=Path,
        help="directory containing the pinned model.onnx",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"loopback port (default: {DEFAULT_PORT})",
    )
    parser.add_argument(
        "--threads",
        type=int,
        default=default_threads(),
        help=f"ONNX Runtime CPU threads, 1-{MAX_THREADS} (default: min({DEFAULT_THREADS_CAP}, CPU count))",
    )
    parser.add_argument(
        "--questionable-at",
        type=float,
        default=DEFAULT_QUESTIONABLE_AT,
        help=f"NSFW probability where questionable starts (default: {DEFAULT_QUESTIONABLE_AT})",
    )
    parser.add_argument(
        "--explicit-at",
        type=float,
        default=DEFAULT_EXPLICIT_AT,
        help=f"NSFW probability where explicit starts (default: {DEFAULT_EXPLICIT_AT})",
    )
    args = parser.parse_args(argv)
    if not 1 <= args.port <= 65535:
        parser.error("--port must be between 1 and 65535")
    if not 1 <= args.threads <= MAX_THREADS:
        parser.error(f"--threads must be between 1 and {MAX_THREADS}")
    try:
        validate_thresholds(args.questionable_at, args.explicit_at)
    except ValueError as exc:
        parser.error(str(exc))
    return args


def main(argv: Sequence[str] | None = None) -> None:
    args = parse_args(argv)
    weights = args.model_dir / MODEL_FILE
    if not weights.is_file():
        print(
            f"error: missing {weights}. Download the pinned model first; "
            "see contrib/rating-detector/README.md.",
            file=sys.stderr,
        )
        raise SystemExit(2)
    try:
        classifier = OnnxClassifier(
            weights,
            threads=args.threads,
            questionable_at=args.questionable_at,
            explicit_at=args.explicit_at,
        )
    except (OSError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        raise SystemExit(2) from None
    try:
        server = RatingHTTPServer((HOST, args.port), classifier)
    except OSError as exc:
        print(
            f"error: cannot listen on {HOST}:{args.port}: {exc}",
            file=sys.stderr,
        )
        raise SystemExit(1) from None
    print(
        f"rating detector listening on http://{HOST}:{args.port} "
        f"(model: {classifier.model_id}, threads: {args.threads})",
        flush=True,
    )
    try:
        server.serve_forever(poll_interval=0.2)
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
