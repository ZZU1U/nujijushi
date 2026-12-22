# Local rating detector sidecar

Optional local CPU image classifier that suggests `sfw`, `questionable`, or
`explicit` for nujijushi's optional rating detector. It is a suggestion service
only: it never changes nujijushi's NSFW decision path, and the archive's own
rules remain authoritative. It runs separately from nujijushi.

The server binds **127.0.0.1:8791** only (the port is configurable), reads a
local model file, and makes no outbound network requests at runtime. No GPU is
required.

## Model

| Property | Value |
| --- | --- |
| ONNX package | [KanariKanaru/nsfw-image-detection-384-onnx](https://huggingface.co/KanariKanaru/nsfw-image-detection-384-onnx), pinned revision `8edc47eedf74b30fd379673bc202fe3b754b1538` |
| Upstream model | [Marqo/nsfw-image-detection-384](https://huggingface.co/Marqo/nsfw-image-detection-384) (`vit_tiny_patch16_384`, binary NSFW/SFW) |
| License | Apache-2.0 for the upstream model and this ONNX conversion. The downloaded package includes `LICENSE-APACHE-2.0.txt` and `MODEL_NOTICES.md`. |
| Weights | `model.onnx`, about 22.5 MB, float32, opset 17, not quantized |
| SHA-256 | `e9350e576608afe4b57a089ffeb0ebafa1389cdcea4882dd61df28c45f1c24d2` |
| Input | `input`: float32 `[1, 3, 384, 384]` RGB NCHW, `(pixel / 255 - 0.5) / 0.5` |
| Output | `logits`: float32 `[1, 2]`, class order `[nsfw, safe]`; softmax is applied by the launcher |

The model weights are **not committed** to this repository. The local
[`.gitignore`](.gitignore) excludes `models/` and `.venv/`; download the weights
with the setup command below. At startup the launcher verifies the SHA-256 of
`model.onnx` and refuses to start if it does not match the pinned digest.

### Accuracy and usage caveats

- The upstream model card reports **98.56% accuracy on Marqo's proprietary,
  balanced 20,000-image test set** (10,000 NSFW and 10,000 SFW), after training
  on 200,000 images spanning real photos, drawings, Rule 34, memes, and
  AI-generated images. This repository did not independently benchmark
  accuracy. The ONNX conversion repository only reports numerical agreement
  with the source model on one synthetic input (maximum absolute logit
  difference about `7.15e-7`).
- This is a **binary NSFW/SFW classifier**, not a three-class classifier. It
  cannot inherently distinguish "questionable" from "explicit"; the third band
  and all three scores are derived with the documented threshold mapping below.
  Those band scores are heuristic confidences, not calibrated three-class
  probabilities.
- NSFW is subjective and contextual. Stylized art, anime, ambiguous, cropped,
  or low-resolution images can be misclassified. The model was trained on a
  proprietary dataset and may reflect its labeling choices. Evaluate it on
  your own images and tune the thresholds before relying on the result.
- Treat the output as a suggestion only. The sidecar does not block, hide, or
  publish anything, and does not alter nujijushi's NSFW decision path.

## Setup (CPU, Python 3.12 + uv)

No GPU is required. Install [uv](https://docs.astral.sh/uv/getting-started/installation/)
on a system with an [ONNX Runtime package for Python 3.12](https://pypi.org/project/onnxruntime/1.32.0/#files).
If you only have the nujijushi binary, unzip **Source code (zip)** from
[Releases](https://github.com/ZZU1U/nujijushi/releases) to get the launcher.

**One-time setup:** Open a terminal in the nujijushi source folder. These
commands use uv-managed Python 3.12, install the pinned [dependencies](requirements-cpu.txt)
in a separate environment, download the pinned ONNX model (about 22.5 MB), and
check the downloaded files against the model package's `SHA256SUMS`:

```sh
cd contrib/rating-detector
uv venv --managed-python --python 3.12
.venv/bin/python -c 'import ctypes'
uv pip install --python .venv/bin/python -r requirements-cpu.txt
.venv/bin/hf download KanariKanaru/nsfw-image-detection-384-onnx \
  model.onnx manifest.json SHA256SUMS MODEL_NOTICES.md LICENSE-APACHE-2.0.txt \
  --revision 8edc47eedf74b30fd379673bc202fe3b754b1538 \
  --local-dir models/nsfw-image-detection-384-onnx
(cd models/nsfw-image-detection-384-onnx && shasum -a 256 -c SHA256SUMS)
```

On Linux, use `sha256sum -c SHA256SUMS` in the last command instead.
`requirements-cpu.txt` pins `onnxruntime==1.32.0` (CPU), `numpy==2.5.5`,
`pillow==13.0.0`, and `huggingface-hub==2.8.0`. `huggingface-hub` is used only
by the one-time `hf download` setup command; the launcher never imports it.
The downloaded files live in `models/` and are never committed.

## Run

From the same `contrib/rating-detector` folder. After setup, this is the only
command you need, and it works offline:

```sh
.venv/bin/python rating_detector.py --model-dir models/nsfw-image-detection-384-onnx
```

Leave this terminal open while using rating detection. Press `Ctrl+C` to stop.
The launcher prints the listen address and model id before accepting requests:

```text
rating detector listening on http://127.0.0.1:8791 (model: KanariKanaru/nsfw-image-detection-384-onnx@8edc47eedf74b30fd379673bc202fe3b754b1538, threads: 4)
```

Options:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--model-dir PATH` | required | Directory containing the pinned `model.onnx` |
| `--port N` | `8791` | Loopback port (1-65535) |
| `--threads N` | `min(4, CPU count)` | ONNX Runtime CPU threads (1-32) |
| `--questionable-at F` | `0.35` | NSFW probability where the questionable band starts |
| `--explicit-at F` | `0.70` | NSFW probability where the explicit band starts |

There is deliberately no `--host` option: the server always binds
`127.0.0.1`. It handles one request at a time, limits request bodies to 20 MiB
and decoded images to 25,000,000 pixels, uses only ONNX Runtime's
`CPUExecutionProvider`, and closes each connection after one response.

### Runtime network behavior

At runtime the launcher only reads the local model directory and listens on
loopback. It does not download models or call any external service. ONNX
Runtime 1.32 has opt-out telemetry; the launcher sets
`ORT_DISABLE_TELEMETRY=1` before ONNX Runtime is imported and also calls
`ort.disable_telemetry_events()` before creating the session.

## Connect and check

In another terminal, check the sidecar directly with `curl` (or any HTTP
client):

```sh
curl -sS http://127.0.0.1:8791/api/health
curl -sS -H 'Content-Type: image/jpeg' --data-binary @image.jpg \
  http://127.0.0.1:8791/api/classify
```

This folder only defines the model sidecar and HTTP contract; wiring the
optional feature into nujijushi's configuration and UI is separate.

## HTTP contract

All responses are JSON with `Content-Type: application/json; charset=utf-8`.
The server binds loopback only, sends `Connection: close`, and does not log
request bodies or image bytes.

### `GET /api/health`

`200 OK`:

```json
{"status":"ok","model":"KanariKanaru/nsfw-image-detection-384-onnx@8edc47eedf74b30fd379673bc202fe3b754b1538"}
```

The model string is stable for a given build and is identical in health and
classify responses.

### `POST /api/classify`

Send **raw image bytes** as the entire request body (not `multipart/form-data`,
JSON, or base64). Include `Content-Length`; chunked transfer encoding is not
supported. `Content-Type`, if present, must be `image/*` or
`application/octet-stream` (omitting it is allowed; the bytes are validated by
decoding).

`200 OK`:

```json
{"label":"questionable","scores":{"sfw":0.2857142857142857,"questionable":0.5,"explicit":0.21428571428571427},"model":"KanariKanaru/nsfw-image-detection-384-onnx@8edc47eedf74b30fd379673bc202fe3b754b1538"}
```

- `label` is one of `sfw`, `questionable`, `explicit`.
- `scores` has exactly those three keys, each a number in `[0, 1]`, summing to
  approximately 1. The `label` is the dominant band; at an exact threshold tie
  the more restrictive band wins.
- `model` matches `/api/health`.

Request and decoding limits:

- Body: at most 20 MiB (20,971,520 bytes), enforced from `Content-Length`
  before the body is read.
- Formats: JPEG, PNG, WebP, GIF (first frame), BMP, TIFF. Other formats,
  corrupt images, and non-image bytes are rejected.
- Size: decoded images may have at most 25,000,000 pixels; Pillow's
  decompression-bomb guard is set to this limit.
- Preprocessing: EXIF orientation is applied; alpha is composited onto white;
  grayscale/palette images are converted to RGB; resized to 384x384 with
  bicubic resampling; normalized to `[-1, 1]` as float32 RGB NCHW.
  (The conversion manifest lists a Catmull-Rom resize; the launcher follows
  the model package's Python example, which uses Pillow bicubic resampling.)
- Socket reads time out after 15 seconds.

### Binary model to three bands

The pinned model outputs logits for `[nsfw, safe]`. The launcher computes the
softmax and takes `p = P(NSFW)` in `[0, 1]`. Two thresholds map `p` to the
three bands: `--questionable-at t1` (default `0.35`) and `--explicit-at t2`
(default `0.70`), requiring `0 < t1 < t2 < 1`.

Labels:

| Condition | `label` |
| --- | --- |
| `p < t1` (0.35) | `sfw` |
| `t1 <= p < t2` (0.35 to 0.70) | `questionable` |
| `p >= t2` (0.70) | `explicit` |

Scores are piecewise-linear between these knots and sum to 1:

| `p` | `sfw` | `questionable` | `explicit` |
| --- | --- | --- | --- |
| 0 | 1 | 0 | 0 |
| `t1` (0.35) | 0.5 | 0.5 | 0 |
| `t2` (0.70) | 0 | 0.5 | 0.5 |
| 1 | 0 | 0 | 1 |

Equivalently:

- `p < t1`: `sfw = 1 - p / (2 * t1)`, `questionable = p / (2 * t1)`,
  `explicit = 0`.
- `t1 <= p < t2`: `r = (p - t1) / (t2 - t1)`, `sfw = (1 - r) / 2`,
  `questionable = 0.5`, `explicit = r / 2`.
- `p >= t2`: `r = (p - t2) / (1 - t2)`, `sfw = 0`,
  `questionable = (1 - r) / 2`, `explicit = 0.5 + r / 2`.

At the exact boundary `p = t1` the `sfw` and `questionable` scores tie at 0.5;
the label is `questionable`. At `p = t2` the `questionable` and `explicit`
scores tie at 0.5; the label is `explicit`. Changing the thresholds changes
only the label/score mapping, not the model. These band scores are derived
heuristics, not calibrated three-class probabilities.

### Errors

Error responses are JSON objects shaped like `{"error":"..."}`. Request bodies
and image bytes are never logged; unexpected internal errors are logged
server-side (type and message only) and return a generic 500 while the server
keeps running.

| Status | Meaning |
| --- | --- |
| `400` | Malformed, negative, or duplicate `Content-Length`; empty body; body ended before `Content-Length` |
| `404` | Unknown path |
| `405` | Wrong method for a known path; the `Allow` header names the allowed method |
| `408` | Timed out while reading the request body |
| `411` | Missing `Content-Length`, or chunked `Transfer-Encoding` |
| `413` | Request body larger than 20 MiB, or decoded image larger than 25,000,000 pixels |
| `415` | Unsupported `Content-Type` (when present), unsupported image format, or bytes that are not a readable image |
| `500` | Model or inference failure (generic error; details stay in server logs) |

## Self-test and checks

The [smoke test](smoke_test.py) uses a deterministic stub classifier and only
Python's standard library, so it works without downloading the model or even
creating the virtual environment. Run it from `contrib/rating-detector`:

```sh
python3 smoke_test.py
```

It covers the health/classify JSON contract, band mapping (scores sum to 1 and
labels follow the thresholds), loopback binding, 404/405/411/413/415/500
errors, malformed/duplicate `Content-Length`, empty/truncated bodies, body-size
boundary enforcement, and survival after a classifier failure.

With the virtual environment set up, also run the unit tests, compile check,
and smoke test:

```sh
.venv/bin/python -m py_compile rating_detector.py smoke_test.py test_rating_detector.py
.venv/bin/python -m unittest -v test_rating_detector
.venv/bin/python smoke_test.py
```

After downloading the weights, run the real-model roundtrip as well (it loads
the pinned ONNX model with its checksum, classifies a generated PNG over HTTP,
and checks that non-image bytes are rejected):

```sh
.venv/bin/python smoke_test.py --model-dir models/nsfw-image-detection-384-onnx
```

Optional lint check, if `uvx` is available:

```sh
uvx ruff==0.17.8 check .
uvx ruff==0.17.8 format --check .
```

## Troubleshooting

- **Missing `_ctypes`:** In `contrib/rating-detector` only, recreate the
  environment with `uv venv --clear --managed-python --python 3.12`. Resume at
  the `import ctypes` check. This replaces `.venv`, not `models/`.
- **Checksum mismatch:** Delete only `models/nsfw-image-detection-384-onnx/`
  and rerun the pinned `hf download` command above. The launcher rejects
  weights from other revisions or modified files.
- **Port already in use:** Stop the process using 8791, or pass `--port 8792`
  (and use that port in the nujijushi sidecar configuration).
- **High CPU or slow replies:** Lower `--threads 1` or `--threads 2`. The
  server processes one request at a time by design.
- **Valid image rejected:** Only raw JPEG/PNG/WebP/GIF/BMP/TIFF up to 25 MP
  and 20 MiB are accepted. Send the file bytes directly, not a multipart form
  wrapper, data URL, or JSON object.
- **Container networking:** `127.0.0.1` is loopback inside the sidecar's
  network namespace. The launcher intentionally has no option to listen on a
  public interface; run nujijushi and the sidecar in the same host/network
  namespace if it needs to reach this loopback address.

## Files

- [rating_detector.py](rating_detector.py) — launcher, loopback HTTP server,
  image decoding/preprocessing, ONNX Runtime CPU inference, band mapping.
- [smoke_test.py](smoke_test.py) — stub-based HTTP contract smoke test, with
  optional `--model-dir` real-model roundtrip.
- [test_rating_detector.py](test_rating_detector.py) — unit tests for band
  mapping, preprocessing, ONNX session contract, CLI validation, and HTTP
  error handling.
- [requirements-cpu.txt](requirements-cpu.txt) — pinned Python 3.12 CPU
  dependencies.
- [.gitignore](.gitignore) — excludes `.venv/`, `models/`, and Python caches.
