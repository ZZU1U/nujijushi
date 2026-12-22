# Local CLIP embedder sidecar

An optional **loopback-only** image + text embedding service for nujijushi
semantic search and similar posts. It runs separately from the nujijushi binary,
needs no GPU, and makes **no outbound network connections at runtime**. The HTTP
contract below is the integration surface; the default base URL is
`http://127.0.0.1:8792`.

## Model

- **Model:** CLIP ViT-B/32 — a 512-dimensional joint image + text embedding space.
- **Pinned ONNX export:** [Xenova/clip-vit-base-patch32](https://huggingface.co/Xenova/clip-vit-base-patch32/tree/6b7c523703ae26e39be4b03774966f8571c7f523)
  at revision `6b7c523703ae26e39be4b03774966f8571c7f523`, derived from
  [openai/clip-vit-base-patch32](https://huggingface.co/openai/clip-vit-base-patch32).
  The text encoder uses the pinned `tokenizer.json` from the same revision.
- **License:** MIT (the upstream CLIP weights and the pinned ONNX export are both
  published under MIT; see the model cards linked above).
- **Dimensions:** **512** for both towers. Vectors are L2-normalized into the unit
  sphere and share the same space, so cosine similarity is their dot product.
- **Runtime:** CPU only, via ONNX Runtime's `CPUExecutionProvider` (fallback
  disabled). The quantized image and text towers are loaded once at startup.
- **Image preprocessing:** matches the pinned `preprocessor_config.json` — convert
  to RGB, resize the shortest edge to 224 px with bicubic resampling, center-crop
  to 224×224, rescale by 1/255, and normalize with CLIP mean
  `(0.48145466, 0.4578275, 0.40821073)` and std
  `(0.26862954, 0.26130258, 0.27577711)`.
- **Text preprocessing:** CLIP BPE tokenizer with `<|startoftext|>` /
  `<|endoftext|>`, padded and truncated to **77 tokens**. Longer inputs only use
  the first 77 tokens.

Weights are **not committed**; `models/` is ignored by Git. `fetch_model.py`
downloads exactly these three files into `models/clip-vit-base-patch32/` after
checking each byte count and SHA-256:

| Local file | Pinned repository path | Bytes | SHA-256 |
|---|---|---:|---|
| `vision_model_quantized.onnx` | `onnx/vision_model_quantized.onnx` | 89,117,001 | `583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299` |
| `text_model_quantized.onnx` | `onnx/text_model_quantized.onnx` | 64,504,507 | `73baab855d406190da9faa498cfedf65f15cf309f4cc7385b7b032e6d08e5c3a` |
| `tokenizer.json` | `tokenizer.json` | 2,224,119 | `f7f3b7af117d467b58374797691a6438d3e6b9e9cef800dfd5dced7f697a90cd` |
| **Total** | | **155,845,627** (~148.6 MiB) | |

## Setup (once)

Tested with Python 3.12.13. Pinned runtime dependencies are in
[`requirements.txt`](requirements.txt): `onnxruntime==1.32.0`, `numpy==2.5.5`,
`pillow==13.0.0`, `tokenizers==1.0.0`.

Using [uv](https://docs.astral.sh/uv/getting-started/installation/):

```sh
cd contrib/embedder
uv venv --managed-python --python 3.12
.venv/bin/python -c 'import ctypes'
uv pip install --python .venv/bin/python -r requirements.txt
.venv/bin/python fetch_model.py
```

Or with a regular Python 3.12 virtual environment:

```sh
cd contrib/embedder
python3.12 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
.venv/bin/python fetch_model.py
```

`fetch_model.py` is the **only** script that downloads anything (about 149 MiB
from Hugging Face). It writes each file to a temporary sibling, verifies the
pinned size and SHA-256, then atomically renames it. Useful options:

- `.venv/bin/python fetch_model.py --check` — verify local files offline, no download.
- `.venv/bin/python fetch_model.py --force` — re-download even when a local copy verifies.
- `--dest DIR` — put the model somewhere other than `models/clip-vit-base-patch32`.
- `--endpoint URL` — use a Hugging Face mirror.

After this one-time setup, the sidecar runs fully offline.

## Run

```sh
cd contrib/embedder
.venv/bin/python embedder.py
```

Startup prints the model, dimensions, and listening address:

```text
embedder ready: model=clip-vit-base-patch32 dimensions=512 threads=4 max_connections=4
listening on http://127.0.0.1:8792 (loopback only)
```

Leave the terminal open while embeddings are in use; press `Ctrl+C` to stop.

| Option | Default | Meaning |
|---|---|---|
| `--model-dir DIR` | `models/clip-vit-base-patch32` | Directory containing the three pinned files. |
| `--port N` | `8792` | TCP port on `127.0.0.1` (1–65535). |
| `--threads N` | `min(4, CPU count)` | ONNX Runtime CPU intra-op threads. |
| `--max-connections N` | `4` | Concurrent HTTP requests handled, 1–16; excess connections get `503`. |

There is intentionally no `--host` option: the server always binds
`127.0.0.1` and is not reachable from other hosts. Do not put it behind a public
proxy; it is an unauthenticated local service.

## HTTP contract

All responses, including errors, are JSON. Requests with a body must send a
single `Content-Length`; chunked `Transfer-Encoding` is rejected. The server
closes the connection after each response (`Connection: close`).

### `GET /api/health`

```json
{"status":"ok","model":"clip-vit-base-patch32","dimensions":512}
```

### `POST /api/embed/image`

Send the **raw image bytes** as the request body (not multipart), at most
**20 MiB** (20,971,520 bytes). PNG, JPEG, WebP, and other formats supported by
Pillow are accepted; the `Content-Type` header is not required or validated.
Images are converted to RGB, so transparency is flattened through Pillow's RGB
conversion.

```sh
curl -fsS -X POST -H 'Content-Type: image/jpeg' \
  --data-binary @artwork.jpg http://127.0.0.1:8792/api/embed/image
```

```json
{"model":"clip-vit-base-patch32","dimensions":512,"vector":[0.0113,...]}
```

### `POST /api/embed/text`

Send JSON with `Content-Type: application/json` and a non-empty `"text"` string:

```sh
curl -fsS -X POST -H 'Content-Type: application/json' \
  --data '{"text":"a red fox"}' http://127.0.0.1:8792/api/embed/text
```

```json
{"model":"clip-vit-base-patch32","dimensions":512,"vector":[-0.0167,...]}
```

Both embed endpoints return exactly `model`, `dimensions`, and `vector`.
`vector` contains `dimensions` floats and has L2 norm 1.0 (computed in float64).
Image and text vectors are directly comparable in the same CLIP space. Text
beyond 77 tokens is truncated.

### Errors

Errors use `{"error":"<clear message>"}` with an appropriate status:

| Status | When |
|---:|---|
| `400` | Malformed JSON; JSON is not an object; `"text"` is missing, not a string, blank, or contains invalid Unicode; body is empty; bytes are not a decodable image; invalid, duplicate, or negative `Content-Length`; `Transfer-Encoding` is present. |
| `404` | Unknown path. |
| `405` | Wrong HTTP method for a known path; includes an `Allow` header. |
| `408` | Reading the request body timed out. |
| `411` | `Content-Length` is missing. |
| `413` | Image body exceeds 20 MiB; text body exceeds 64 KiB; or the decoded image exceeds 40,000,000 pixels. |
| `415` | Text endpoint `Content-Type` is not `application/json` (UTF-8 charset only). |
| `500` | Unexpected model or server failure; details are logged server-side and not returned. |
| `503` | All `--max-connections` slots are busy (`{"error":"server busy"}`). |

Oversize `Content-Length` is rejected before the body is read, including before
`100 Continue` for clients using `Expect: 100-continue`.

### Limits and resource bounds

- **Bodies:** ≤20 MiB raw image, ≤64 KiB JSON text (both checked against
  `Content-Length` before reading).
- **Decoded images:** ≤40,000,000 pixels before resizing; Pillow's decompression
  bomb guard is also active. The decoded RGB image is bounded by that pixel
  limit.
- **Threads/concurrency:** at most `--max-connections` request handlers (default
  4) are served at once; extra connections receive `503` immediately rather than
  queuing unbounded work. Each handler has a 30 s socket read/write timeout.
  ONNX Runtime uses `--threads` intra-op threads, one inter-op thread, sequential
  execution, and spinning disabled; it falls back to no other execution provider.
  The tokenizer encode call is serialized with a small lock; ONNX Runtime
  sessions are shared safely across requests.
- **Runtime network:** the server binds only `127.0.0.1` and contains no outbound
  HTTP client. ONNX Runtime's telemetry is disabled by setting
  `ORT_DISABLE_TELEMETRY=1` before importing it and calling
  `onnxruntime.disable_telemetry_events()`, so the process does not contact
  Microsoft's telemetry endpoints.

## Checks and self-test

Run from `contrib/embedder`:

```sh
# 1. Compile every Python file (plain python3 is enough).
.venv/bin/python -m py_compile embedder.py fetch_model.py smoke.py test_embedder.py

# 2. Model-less HTTP contract, validation, limits, and preprocessing tests.
.venv/bin/python -m unittest -v test_embedder.py

# The same suite also runs with plain system Python 3 and no dependencies;
# the six preprocessing/tokenizer checks skip when deps are absent:
python3 -m unittest -v test_embedder.py

# 3. Verify the downloaded weights offline (size and SHA-256).
.venv/bin/python fetch_model.py --check

# 4. Real-model end-to-end smoke test (needs the downloaded weights).
.venv/bin/python smoke.py
```

`test_embedder.py` uses a fake backend so it never downloads or loads a model:
it covers the exact JSON shapes, L2 normalization, raw image bytes, malformed
and oversize inputs, content length rules, routing/methods, busy `503`, and the
telemetry/network invariants. With the venv dependencies installed it also
checks CLIP image preprocessing, pixel limits, tokenizer padding/truncation, and
the fetch manifest.

`smoke.py` loads the real pinned towers, starts the HTTP server on an ephemeral
loopback port, checks the 512-dimensional unit vectors, and verifies that a red
square is closer to `"a red square"` and a blue square is closer to
`"a blue square"`. It prints `smoke test passed` and exits 0 on success.

## Files

- `embedder.py` — CPU ONNX CLIP backend, bounded loopback HTTP server, CLI.
- `fetch_model.py` — pinned, SHA-256-verified model downloader (setup only).
- `requirements.txt` — pinned Python dependencies.
- `test_embedder.py` — model-less unit/contract tests plus dependency-gated
  preprocessing checks.
- `smoke.py` — real-model end-to-end self-test.
- `.gitignore` — excludes `.venv/`, `models/`, and Python caches.
