import http.client
import io
import json
import math
import os
import socket
import tempfile
import threading
import unittest
from collections.abc import Iterator
from contextlib import contextmanager, redirect_stderr
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import MagicMock, patch

import numpy as np
from PIL import Image

import rating_detector as rd


def image_bytes(
    fmt: str = "PNG",
    *,
    mode: str = "RGB",
    size: tuple[int, int] = (32, 24),
    color: Any = (128, 128, 128),
) -> bytes:
    buffer = io.BytesIO()
    Image.new(mode, size, color).save(buffer, format=fmt)
    return buffer.getvalue()


class StubClassifier:
    model_id = "stub/1"

    def classify(self, data: bytes) -> dict[str, Any]:
        if data == b"not-an-image":
            raise rd.InvalidImage("body is not a supported image")
        if data == b"too-many-pixels":
            raise rd.ImageTooLarge("image exceeds the pixel limit")
        if data == b"boom":
            raise RuntimeError("synthetic classifier failure")
        probabilities = {b"sfw": 0.1, b"questionable": 0.5, b"explicit": 0.9}
        if data not in probabilities:
            raise rd.InvalidImage("body is not a supported image")
        return rd.rating_from_nsfw_probability(
            probabilities[data], model_id=self.model_id
        )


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


def http_request(
    port: int,
    method: str,
    path: str,
    *,
    body: bytes | None = None,
    headers: dict[str, str] | None = None,
) -> tuple[int, dict[str, str], bytes]:
    connection = http.client.HTTPConnection(rd.HOST, port, timeout=5)
    try:
        connection.request(method, path, body=body, headers=headers or {})
        response = connection.getresponse()
        raw = response.read()
        return (
            response.status,
            {key.lower(): value for key, value in response.getheaders()},
            raw,
        )
    finally:
        connection.close()


def raw_request(port: int, payload: bytes) -> tuple[int, dict[str, str], bytes]:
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
    return status, headers, body


def assert_json_error(
    test: unittest.TestCase,
    response: tuple[int, dict[str, str], bytes],
    status: int,
) -> dict[str, Any]:
    actual_status, headers, body = response
    test.assertEqual(actual_status, status)
    test.assertTrue(headers.get("content-type", "").startswith("application/json"))
    payload = json.loads(body)
    test.assertEqual(set(payload), {"error"})
    test.assertIsInstance(payload["error"], str)
    test.assertTrue(payload["error"])
    return payload


class MappingTests(unittest.TestCase):
    def test_defaults_and_constants(self) -> None:
        self.assertEqual(rd.HOST, "127.0.0.1")
        self.assertEqual(rd.DEFAULT_PORT, 8791)
        self.assertEqual(rd.DEFAULT_QUESTIONABLE_AT, 0.35)
        self.assertEqual(rd.DEFAULT_EXPLICIT_AT, 0.70)
        self.assertEqual(rd.MAX_BODY_BYTES, 20 * 1024 * 1024)
        self.assertEqual(rd.MAX_IMAGE_PIXELS, 25_000_000)
        self.assertEqual(rd.IMAGE_SIZE, 384)
        self.assertIn(rd.MODEL_REVISION, rd.MODEL_ID)
        self.assertEqual(len(rd.MODEL_SHA256), 64)
        self.assertEqual(os.environ.get("ORT_DISABLE_TELEMETRY"), "1")

    def test_band_knots_and_interpolation(self) -> None:
        self.assertEqual(
            rd.band_scores(0.0),
            {"sfw": 1.0, "questionable": 0.0, "explicit": 0.0},
        )
        self.assertEqual(
            rd.band_scores(0.35),
            {"sfw": 0.5, "questionable": 0.5, "explicit": 0.0},
        )
        self.assertEqual(
            rd.band_scores(0.70),
            {"sfw": 0.0, "questionable": 0.5, "explicit": 0.5},
        )
        self.assertEqual(
            rd.band_scores(1.0),
            {"sfw": 0.0, "questionable": 0.0, "explicit": 1.0},
        )

        low = rd.band_scores(0.2)
        self.assertAlmostEqual(low["sfw"], 5 / 7)
        self.assertAlmostEqual(low["questionable"], 2 / 7)
        self.assertEqual(low["explicit"], 0.0)

        middle = rd.band_scores(0.5)
        self.assertAlmostEqual(middle["sfw"], 2 / 7)
        self.assertAlmostEqual(middle["questionable"], 0.5)
        self.assertAlmostEqual(middle["explicit"], 3 / 14)

        high = rd.band_scores(0.85)
        self.assertEqual(high["sfw"], 0.0)
        self.assertAlmostEqual(high["questionable"], 0.25)
        self.assertAlmostEqual(high["explicit"], 0.75)

    def test_labels_and_tie_breaks(self) -> None:
        cases = [
            (0.0, "sfw"),
            (0.3499, "sfw"),
            (0.35, "questionable"),
            (0.5, "questionable"),
            (0.6999, "questionable"),
            (0.70, "explicit"),
            (1.0, "explicit"),
        ]
        for probability, expected in cases:
            with self.subTest(probability=probability):
                self.assertEqual(rd.band_label(probability), expected)
        self.assertEqual(
            rd.band_label(0.6, questionable_at=0.6, explicit_at=0.8),
            "questionable",
        )
        self.assertEqual(
            rd.band_label(0.8, questionable_at=0.6, explicit_at=0.8),
            "explicit",
        )

    def test_scores_sum_to_one_and_agree_with_label(self) -> None:
        for step in range(1001):
            probability = step / 1000
            scores = rd.band_scores(probability)
            self.assertAlmostEqual(sum(scores.values()), 1.0, places=12)
            self.assertTrue(all(0.0 <= value <= 1.0 for value in scores.values()))
            label = rd.band_label(probability)
            maximum = max(scores.values())
            tied = [
                name for name, value in scores.items() if abs(value - maximum) < 1e-12
            ]
            self.assertIn(label, tied)

    def test_probability_clamping_and_validation(self) -> None:
        self.assertEqual(
            rd.band_scores(-1.0),
            {"sfw": 1.0, "questionable": 0.0, "explicit": 0.0},
        )
        self.assertEqual(
            rd.band_scores(2.0),
            {"sfw": 0.0, "questionable": 0.0, "explicit": 1.0},
        )
        self.assertEqual(rd.band_label(-0.1), "sfw")
        self.assertEqual(rd.band_label(1.1), "explicit")

        invalid_thresholds = [
            (0.5, 0.5),
            (0.7, 0.3),
            (0.0, 0.5),
            (0.5, 1.0),
            (-0.1, 0.5),
            (0.5, 1.1),
            (math.nan, 0.7),
            (0.3, math.inf),
        ]
        for questionable_at, explicit_at in invalid_thresholds:
            with (
                self.subTest(questionable_at=questionable_at, explicit_at=explicit_at),
                self.assertRaises(ValueError),
            ):
                rd.band_scores(
                    0.5,
                    questionable_at=questionable_at,
                    explicit_at=explicit_at,
                )
        for bad_probability in (math.nan, math.inf, -math.inf):
            with self.assertRaises(ValueError):
                rd.band_label(bad_probability)

    def test_result_shape_and_custom_thresholds(self) -> None:
        payload = rd.rating_from_nsfw_probability(0.5, model_id="model@rev")
        self.assertEqual(list(payload), ["label", "scores", "model"])
        self.assertEqual(list(payload["scores"]), ["sfw", "questionable", "explicit"])
        self.assertEqual(payload["label"], "questionable")
        self.assertEqual(payload["model"], "model@rev")
        self.assertEqual(json.loads(json.dumps(payload)), payload)

        custom = rd.rating_from_nsfw_probability(
            0.5,
            model_id="m",
            questionable_at=0.2,
            explicit_at=0.4,
        )
        self.assertEqual(custom["label"], "explicit")
        self.assertEqual(custom["scores"]["sfw"], 0.0)
        self.assertAlmostEqual(custom["scores"]["questionable"], 5 / 12)
        self.assertAlmostEqual(custom["scores"]["explicit"], 7 / 12)


class PreprocessingTests(unittest.TestCase):
    def setUp(self) -> None:
        self.old_max_pixels = Image.MAX_IMAGE_PIXELS

    def tearDown(self) -> None:
        Image.MAX_IMAGE_PIXELS = self.old_max_pixels

    def test_tensor_shape_dtype_and_channel_order(self) -> None:
        white = rd.preprocess_image(image_bytes(color=(255, 255, 255), size=(16, 8)))
        self.assertEqual(white.shape, (1, 3, 384, 384))
        self.assertEqual(white.dtype, np.float32)
        self.assertTrue(white.flags.c_contiguous)
        np.testing.assert_allclose(white, 1.0, atol=1e-5)

        black = rd.preprocess_image(image_bytes(color=(0, 0, 0), size=(16, 8)))
        np.testing.assert_allclose(black, -1.0, atol=1e-5)

        red = rd.preprocess_image(image_bytes(color=(255, 0, 0)))
        np.testing.assert_allclose(red[0, 0], 1.0, atol=1e-5)
        np.testing.assert_allclose(red[0, 1], -1.0, atol=1e-5)
        np.testing.assert_allclose(red[0, 2], -1.0, atol=1e-5)

        blue = rd.preprocess_image(image_bytes(color=(0, 0, 255)))
        np.testing.assert_allclose(blue[0, 0], -1.0, atol=1e-5)
        np.testing.assert_allclose(blue[0, 1], -1.0, atol=1e-5)
        np.testing.assert_allclose(blue[0, 2], 1.0, atol=1e-5)

    def test_grayscale_and_rgba_compositing(self) -> None:
        gray = rd.preprocess_image(image_bytes(mode="L", color=128))
        expected_gray = (128 / 255.0 - 0.5) / 0.5
        self.assertAlmostEqual(float(gray[0, 0, 0, 0]), expected_gray, places=5)
        np.testing.assert_allclose(gray[0, 0], gray[0, 1], atol=1e-6)
        np.testing.assert_allclose(gray[0, 0], gray[0, 2], atol=1e-6)

        transparent = rd.preprocess_image(
            image_bytes(mode="RGBA", color=(255, 0, 0, 0))
        )
        np.testing.assert_allclose(transparent, 1.0, atol=1e-5)

        opaque = rd.preprocess_image(image_bytes(mode="RGBA", color=(0, 0, 0, 255)))
        np.testing.assert_allclose(opaque, -1.0, atol=1e-5)

        half_alpha = rd.preprocess_image(image_bytes(mode="RGBA", color=(0, 0, 0, 128)))
        self.assertLess(float(np.abs(half_alpha).max()), 0.05)

    def test_supported_formats(self) -> None:
        for fmt in ("PNG", "JPEG", "WEBP", "GIF", "BMP", "TIFF"):
            with self.subTest(fmt=fmt):
                tensor = rd.preprocess_image(
                    image_bytes(fmt=fmt, size=(16, 12), color=(80, 120, 160))
                )
                self.assertEqual(tensor.shape, (1, 3, 384, 384))
                self.assertTrue(np.isfinite(tensor).all())

    def test_exif_orientation_is_applied(self) -> None:
        source = Image.new("RGB", (40, 20), (0, 0, 255))
        source.paste((255, 0, 0), (0, 0, 20, 20))
        exif = Image.Exif()
        exif[0x0112] = 6  # Rotate 90 degrees clockwise for display.
        buffer = io.BytesIO()
        source.save(buffer, format="JPEG", quality=95, exif=exif)
        tensor = rd.preprocess_image(buffer.getvalue())
        top = tensor[0, :, 40, 192]
        bottom = tensor[0, :, 344, 192]
        self.assertGreater(float(top[0]), 0.5)
        self.assertLess(float(top[2]), -0.5)
        self.assertLess(float(bottom[0]), -0.5)
        self.assertGreater(float(bottom[2]), 0.5)

    def test_rejects_non_images_and_unsupported_formats(self) -> None:
        for data in (
            b"",
            b"hello world",
            b'{"not": "an image"}',
            b"\x89PNG\r\n\x1a\nGARBAGE",
        ):
            with self.subTest(data=data), self.assertRaises(rd.InvalidImage):
                rd.preprocess_image(data)
        ico = image_bytes("ICO", size=(16, 16), color=(255, 255, 255))
        with self.assertRaises(rd.InvalidImage):
            rd.preprocess_image(ico)

    def test_pixel_limit(self) -> None:
        with patch.object(rd, "MAX_IMAGE_PIXELS", 100):
            ok = rd.preprocess_image(image_bytes(size=(10, 10)))
            self.assertEqual(ok.shape, (1, 3, 384, 384))
            for size in ((12, 12), (20, 20)):
                with self.subTest(size=size), self.assertRaises(rd.ImageTooLarge):
                    rd.preprocess_image(image_bytes(size=size))


def fake_session(
    *,
    inputs: list[Any] | None = None,
    outputs: list[Any] | None = None,
) -> MagicMock:
    session = MagicMock()
    session.get_inputs.return_value = (
        inputs
        if inputs is not None
        else [
            SimpleNamespace(name="input", shape=[1, 3, 384, 384], type="tensor(float)")
        ]
    )
    session.get_outputs.return_value = (
        outputs
        if outputs is not None
        else [SimpleNamespace(name="logits", shape=[1, 2], type="tensor(float)")]
    )
    return session


@contextmanager
def loaded_classifier(
    session: MagicMock,
    *,
    threads: int = 2,
    **kwargs: Any,
) -> Iterator[tuple[rd.OnnxClassifier, MagicMock, MagicMock]]:
    with tempfile.TemporaryDirectory() as tmp:
        weights = Path(tmp) / "model.onnx"
        weights.write_bytes(b"fake weights")
        with (
            patch.object(rd, "sha256_file", return_value=rd.MODEL_SHA256),
            patch("onnxruntime.InferenceSession", return_value=session) as constructor,
            patch("onnxruntime.disable_telemetry_events") as disable_telemetry,
        ):
            classifier = rd.OnnxClassifier(weights, threads=threads, **kwargs)
            yield classifier, constructor, disable_telemetry


class OnnxClassifierTests(unittest.TestCase):
    def test_session_uses_cpu_contract_and_disables_telemetry(self) -> None:
        session = fake_session()
        with loaded_classifier(session, threads=3) as (
            classifier,
            constructor,
            disable_telemetry,
        ):
            self.assertEqual(classifier.model_id, rd.MODEL_ID)
            self.assertEqual(classifier.input_name, "input")
            self.assertEqual(classifier.output_name, "logits")
            args, kwargs = constructor.call_args
            self.assertTrue(args[0].endswith("model.onnx"))
            self.assertEqual(kwargs["providers"], ["CPUExecutionProvider"])
            options = kwargs["sess_options"]
            self.assertEqual(options.intra_op_num_threads, 3)
            self.assertEqual(options.inter_op_num_threads, 1)
            self.assertEqual(
                options.get_session_config_entry("session.intra_op.allow_spinning"),
                "0",
            )
            session.disable_fallback.assert_called_once()
            disable_telemetry.assert_called_once()
            self.assertEqual(os.environ.get("ORT_DISABLE_TELEMETRY"), "1")

    def test_classify_softmax_and_band_mapping(self) -> None:
        session = fake_session()
        session.run.side_effect = [
            [np.array([[-1000.0, 1000.0]], dtype=np.float32)],
            [np.array([[0.0, 0.0]], dtype=np.float32)],
            [np.array([[1000.0, -1000.0]], dtype=np.float32)],
        ]
        png = image_bytes(size=(12, 8))
        with loaded_classifier(session) as (classifier, _, _):
            sfw = classifier.classify(png)
            self.assertEqual(sfw["label"], "sfw")
            self.assertEqual(sfw["model"], rd.MODEL_ID)
            self.assertAlmostEqual(sfw["scores"]["sfw"], 1.0, places=6)
            self.assertAlmostEqual(sfw["scores"]["questionable"], 0.0, places=6)
            self.assertAlmostEqual(sfw["scores"]["explicit"], 0.0, places=6)

            middle = classifier.classify(png)
            self.assertEqual(middle["label"], "questionable")
            self.assertAlmostEqual(middle["scores"]["sfw"], 2 / 7, places=6)
            self.assertAlmostEqual(middle["scores"]["questionable"], 0.5, places=6)
            self.assertAlmostEqual(middle["scores"]["explicit"], 3 / 14, places=6)
            self.assertAlmostEqual(sum(middle["scores"].values()), 1.0, places=9)

            explicit = classifier.classify(png)
            self.assertEqual(explicit["label"], "explicit")
            self.assertAlmostEqual(explicit["scores"]["explicit"], 1.0, places=6)

            outputs, inputs = session.run.call_args.args
            self.assertEqual(outputs, ["logits"])
            self.assertEqual(list(inputs), ["input"])
            self.assertEqual(inputs["input"].shape, (1, 3, 384, 384))
            self.assertEqual(inputs["input"].dtype, np.float32)
            self.assertTrue(inputs["input"].flags.c_contiguous)

    def test_custom_thresholds_are_used(self) -> None:
        session = fake_session()
        session.run.return_value = [np.array([[0.0, 0.0]], dtype=np.float32)]
        with loaded_classifier(session, questionable_at=0.2, explicit_at=0.4) as (
            classifier,
            _,
            _,
        ):
            result = classifier.classify(image_bytes())
            self.assertEqual(result["label"], "explicit")
            self.assertAlmostEqual(result["scores"]["sfw"], 0.0)
            self.assertAlmostEqual(result["scores"]["questionable"], 5 / 12)
            self.assertAlmostEqual(result["scores"]["explicit"], 7 / 12)

    def test_rejects_bad_model_outputs(self) -> None:
        session = fake_session()
        with loaded_classifier(session) as (classifier, _, _):
            for output in (
                np.zeros((1, 3), dtype=np.float32),
                np.zeros((2, 2), dtype=np.float32),
                np.array([[math.nan, 1.0]], dtype=np.float32),
                np.array([[math.inf, 1.0]], dtype=np.float32),
            ):
                session.run.return_value = [output]
                with self.subTest(output=output), self.assertRaises(rd.ModelError):
                    classifier.classify(image_bytes())

    def test_rejects_invalid_io_contract(self) -> None:
        bad_sessions = [
            fake_session(inputs=[]),
            fake_session(outputs=[]),
            fake_session(
                inputs=[
                    SimpleNamespace(
                        name="input", shape=[1, 3, 224, 224], type="tensor(float)"
                    )
                ]
            ),
            fake_session(
                inputs=[
                    SimpleNamespace(
                        name="input", shape=[1, 3, 384, 384], type="tensor(int8)"
                    )
                ]
            ),
            fake_session(
                outputs=[
                    SimpleNamespace(name="logits", shape=[1, 3], type="tensor(float)")
                ]
            ),
            fake_session(
                outputs=[
                    SimpleNamespace(
                        name="logits", shape=[1, 2, 1], type="tensor(float)"
                    )
                ]
            ),
        ]
        for session in bad_sessions:
            with (
                self.subTest(session=session),
                self.assertRaises(ValueError),
                loaded_classifier(session),
            ):
                pass

        symbolic_session = fake_session(
            inputs=[
                SimpleNamespace(
                    name="input", shape=["batch", 3, 384, 384], type="tensor(float)"
                )
            ],
            outputs=[
                SimpleNamespace(name="logits", shape=["batch", 2], type="tensor(float)")
            ],
        )
        with loaded_classifier(symbolic_session) as (classifier, _, _):
            self.assertEqual(classifier.input_name, "input")
            self.assertEqual(classifier.output_name, "logits")

    def test_file_checksum_and_argument_validation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "missing.onnx"
            with self.assertRaisesRegex(ValueError, "missing model file"):
                rd.OnnxClassifier(missing, threads=1)
            weights = Path(tmp) / "model.onnx"
            weights.write_bytes(b"not the pinned model")
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                rd.OnnxClassifier(weights, threads=1)
        with self.assertRaisesRegex(ValueError, "threads"):
            rd.OnnxClassifier(Path("/nonexistent"), threads=0)
        with self.assertRaisesRegex(ValueError, "threads"):
            rd.OnnxClassifier(Path("/nonexistent"), threads=rd.MAX_THREADS + 1)
        with self.assertRaisesRegex(ValueError, "thresholds"):
            rd.OnnxClassifier(
                Path("/nonexistent"),
                threads=1,
                questionable_at=0.5,
                explicit_at=0.5,
            )


class CliTests(unittest.TestCase):
    def test_parse_args_defaults_and_overrides(self) -> None:
        args = rd.parse_args(["--model-dir", "models/x"])
        self.assertEqual(args.model_dir, Path("models/x"))
        self.assertEqual(args.port, 8791)
        self.assertGreaterEqual(args.threads, 1)
        self.assertLessEqual(args.threads, rd.DEFAULT_THREADS_CAP)
        self.assertEqual(args.questionable_at, 0.35)
        self.assertEqual(args.explicit_at, 0.70)

        overridden = rd.parse_args(
            [
                "--model-dir",
                "m",
                "--port",
                "8792",
                "--threads",
                "3",
                "--questionable-at",
                "0.2",
                "--explicit-at",
                "0.8",
            ]
        )
        self.assertEqual(overridden.port, 8792)
        self.assertEqual(overridden.threads, 3)
        self.assertEqual(overridden.questionable_at, 0.2)
        self.assertEqual(overridden.explicit_at, 0.8)

    def test_parse_args_rejects_invalid_values(self) -> None:
        invalid = [
            ["--port", "0"],
            ["--port", "65536"],
            ["--threads", "0"],
            ["--threads", "33"],
            ["--questionable-at", "0.5", "--explicit-at", "0.5"],
            ["--questionable-at", "0.7", "--explicit-at", "0.3"],
            ["--questionable-at", "nan"],
            ["--explicit-at", "inf"],
        ]
        for extra in invalid:
            with (
                self.subTest(extra=extra),
                redirect_stderr(io.StringIO()),
                self.assertRaises(SystemExit) as context,
            ):
                rd.parse_args(["--model-dir", "m", *extra])
            self.assertEqual(context.exception.code, 2)

    def test_main_rejects_missing_or_mismatched_model(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            stderr = io.StringIO()
            with redirect_stderr(stderr), self.assertRaises(SystemExit) as context:
                rd.main(["--model-dir", str(Path(tmp) / "missing")])
            self.assertEqual(context.exception.code, 2)
            self.assertIn("missing", stderr.getvalue())
            self.assertIn("README.md", stderr.getvalue())

            model_dir = Path(tmp) / "models"
            model_dir.mkdir()
            (model_dir / rd.MODEL_FILE).write_bytes(b"not the pinned model")
            stderr = io.StringIO()
            with redirect_stderr(stderr), self.assertRaises(SystemExit) as context:
                rd.main(["--model-dir", str(model_dir)])
            self.assertEqual(context.exception.code, 2)
            self.assertIn("checksum mismatch", stderr.getvalue())


class HttpServerTests(unittest.TestCase):
    def test_health_and_classify_contract(self) -> None:
        with running_server(StubClassifier()) as (server, port):
            self.assertEqual(server.server_address[0], "127.0.0.1")
            status, headers, body = http_request(port, "GET", "/api/health")
            self.assertEqual(status, 200)
            self.assertTrue(headers["content-type"].startswith("application/json"))
            self.assertEqual(
                json.loads(body), {"status": "ok", "model": StubClassifier.model_id}
            )

            for payload, expected_label in (
                (b"sfw", "sfw"),
                (b"questionable", "questionable"),
                (b"explicit", "explicit"),
            ):
                for content_type in (
                    {"Content-Type": "image/png"},
                    {"Content-Type": "application/octet-stream"},
                    {},
                ):
                    with self.subTest(payload=payload, content_type=content_type):
                        status, _, body = http_request(
                            port,
                            "POST",
                            "/api/classify",
                            body=payload,
                            headers=content_type,
                        )
                        self.assertEqual(status, 200)
                        result = json.loads(body)
                        self.assertEqual(set(result), {"label", "scores", "model"})
                        self.assertEqual(result["label"], expected_label)
                        self.assertEqual(result["model"], StubClassifier.model_id)
                        self.assertEqual(
                            set(result["scores"]),
                            {"sfw", "questionable", "explicit"},
                        )
                        self.assertAlmostEqual(
                            sum(result["scores"].values()), 1.0, places=9
                        )

    def test_error_responses_and_limit_override(self) -> None:
        with running_server(StubClassifier()) as (_, port):
            assert_json_error(
                self,
                http_request(port, "GET", "/missing"),
                404,
            )
            assert_json_error(
                self,
                http_request(port, "POST", "/api/classify/more", body=b"sfw"),
                404,
            )

            status, headers, body = http_request(port, "GET", "/api/classify")
            assert_json_error(self, (status, headers, body), 405)
            self.assertEqual(headers.get("allow"), "POST")

            status, headers, body = http_request(port, "POST", "/api/health", body=b"")
            assert_json_error(self, (status, headers, body), 405)
            self.assertEqual(headers.get("allow"), "GET")

            for headers_in in (
                {"Content-Type": "text/plain"},
                {"Content-Type": "application/json"},
                {"Content-Type": "multipart/form-data; boundary=x"},
            ):
                assert_json_error(
                    self,
                    http_request(
                        port,
                        "POST",
                        "/api/classify",
                        body=b"sfw",
                        headers=headers_in,
                    ),
                    415,
                )

            assert_json_error(
                self,
                http_request(
                    port,
                    "POST",
                    "/api/classify",
                    body=b"not-an-image",
                    headers={"Content-Type": "image/png"},
                ),
                415,
            )
            assert_json_error(
                self,
                http_request(
                    port,
                    "POST",
                    "/api/classify",
                    body=b"too-many-pixels",
                    headers={"Content-Type": "image/png"},
                ),
                413,
            )
            failure = assert_json_error(
                self,
                http_request(
                    port,
                    "POST",
                    "/api/classify",
                    body=b"boom",
                    headers={"Content-Type": "image/png"},
                ),
                500,
            )
            self.assertNotIn("synthetic classifier failure", failure["error"])
            self.assertEqual(http_request(port, "GET", "/api/health")[0], 200)

            prefix = (
                b"POST /api/classify HTTP/1.1\r\n"
                b"Host: 127.0.0.1\r\n"
                b"Connection: close\r\n"
                b"Content-Type: image/png\r\n"
            )
            assert_json_error(self, raw_request(port, prefix + b"\r\n"), 411)
            assert_json_error(
                self,
                raw_request(
                    port,
                    prefix + b"Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
                ),
                411,
            )
            assert_json_error(
                self,
                raw_request(port, prefix + b"Content-Length: abc\r\n\r\n"),
                400,
            )
            assert_json_error(
                self,
                raw_request(
                    port,
                    prefix + b"Content-Length: 3\r\nContent-Length: 3\r\n\r\nsfw",
                ),
                400,
            )
            assert_json_error(
                self,
                raw_request(port, prefix + b"Content-Length: 0\r\n\r\n"),
                400,
            )
            assert_json_error(
                self,
                raw_request(port, prefix + b"Content-Length: 10\r\n\r\nabc"),
                400,
            )
            assert_json_error(
                self,
                raw_request(
                    port,
                    prefix
                    + b"Content-Length: "
                    + str(rd.MAX_BODY_BYTES + 1).encode("ascii")
                    + b"\r\n\r\n",
                ),
                413,
            )
            assert_json_error(
                self,
                raw_request(
                    port,
                    prefix + b"Content-Length: " + b"9" * 5000 + b"\r\n\r\n",
                ),
                413,
            )

        with running_server(StubClassifier(), max_body_bytes=3) as (_, port):
            self.assertEqual(
                http_request(
                    port,
                    "POST",
                    "/api/classify",
                    body=b"sfw",
                    headers={"Content-Type": "image/png"},
                )[0],
                200,
            )
            assert_json_error(
                self,
                http_request(
                    port,
                    "POST",
                    "/api/classify",
                    body=b"sfw!",
                    headers={"Content-Type": "image/png"},
                ),
                413,
            )

        with running_server(StubClassifier(), max_body_bytes=4096) as (_, port):
            assert_json_error(
                self,
                http_request(
                    port,
                    "POST",
                    "/api/classify",
                    body=b"x" * (256 * 1024),
                    headers={"Content-Type": "image/png"},
                ),
                413,
            )


if __name__ == "__main__":
    unittest.main()
