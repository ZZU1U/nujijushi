#!/usr/bin/env python3
"""Download and verify the pinned CLIP ONNX weights and tokenizer.

This explicit setup step is the only part of the sidecar that uses the
network. The embedder server loads the local files and makes no outbound
requests at runtime.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import ssl
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

REPOSITORY = "Xenova/clip-vit-base-patch32"
REVISION = "6b7c523703ae26e39be4b03774966f8571c7f523"
DEFAULT_ENDPOINT = "https://huggingface.co"
DEFAULT_DEST = Path(__file__).resolve().parent / "models" / "clip-vit-base-patch32"

# Local filename -> (path in the pinned repository, exact size, SHA-256).
FILES: dict[str, tuple[str, int, str]] = {
    "vision_model_quantized.onnx": (
        "onnx/vision_model_quantized.onnx",
        89_117_001,
        "583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299",
    ),
    "text_model_quantized.onnx": (
        "onnx/text_model_quantized.onnx",
        64_504_507,
        "73baab855d406190da9faa498cfedf65f15cf309f4cc7385b7b032e6d08e5c3a",
    ),
    "tokenizer.json": (
        "tokenizer.json",
        2_224_119,
        "f7f3b7af117d467b58374797691a6438d3e6b9e9cef800dfd5dced7f697a90cd",
    ),
}
CHUNK_SIZE = 1024 * 1024


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(CHUNK_SIZE), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify(path: Path, expected_size: int, expected_sha256: str) -> bool:
    """Return True only when a local file has the pinned size and digest."""
    try:
        if not path.is_file() or path.stat().st_size != expected_size:
            return False
    except OSError:
        return False
    return sha256_file(path) == expected_sha256


def download(
    url: str, target: Path, expected_size: int, expected_sha256: str
) -> None:
    """Stream one file to a temporary sibling, then verify and rename it."""
    target.parent.mkdir(parents=True, exist_ok=True)
    descriptor, temporary_name = tempfile.mkstemp(
        prefix=target.name + ".", suffix=".part", dir=target.parent
    )
    temporary = Path(temporary_name)
    digest = hashlib.sha256()
    received = 0
    try:
        request = urllib.request.Request(
            url, headers={"User-Agent": "nujijushi-embedder-fetch/1"}
        )
        with os.fdopen(descriptor, "wb") as output, urllib.request.urlopen(
            request, timeout=60
        ) as response:
            while True:
                chunk = response.read(CHUNK_SIZE)
                if not chunk:
                    break
                received += len(chunk)
                if received > expected_size:
                    raise RuntimeError(
                        f"server sent more than the expected {expected_size} bytes"
                    )
                digest.update(chunk)
                output.write(chunk)
            output.flush()
            os.fsync(output.fileno())
        if received != expected_size:
            raise RuntimeError(
                f"size mismatch: received {received} bytes, expected {expected_size}"
            )
        actual_sha256 = digest.hexdigest()
        if actual_sha256 != expected_sha256:
            raise RuntimeError(
                f"SHA-256 mismatch: received {actual_sha256}, expected {expected_sha256}"
            )
        os.replace(temporary, target)
    finally:
        if temporary.exists():
            temporary.unlink()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--dest",
        type=Path,
        default=DEFAULT_DEST,
        help="model directory (default: models/clip-vit-base-patch32 next to this script)",
    )
    parser.add_argument(
        "--endpoint",
        default=DEFAULT_ENDPOINT,
        help="Hugging Face endpoint or mirror (default: https://huggingface.co)",
    )
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--check",
        action="store_true",
        help="verify existing local files without using the network",
    )
    group.add_argument(
        "--force",
        action="store_true",
        help="re-download files even when the local copy verifies",
    )
    args = parser.parse_args(argv)
    destination: Path = args.dest

    if args.check:
        missing = 0
        for local_name, (_, expected_size, expected_sha256) in FILES.items():
            path = destination / local_name
            if verify(path, expected_size, expected_sha256):
                print(f"ok       {local_name} ({expected_size} bytes)")
            else:
                print(
                    f"missing or invalid: {path}",
                    file=sys.stderr,
                )
                missing += 1
        if missing:
            print(
                f"{missing} model file(s) need `python fetch_model.py`",
                file=sys.stderr,
            )
            return 1
        print(f"all pinned files verified in {destination}")
        return 0

    endpoint = args.endpoint.rstrip("/")
    for local_name, (remote_path, expected_size, expected_sha256) in FILES.items():
        path = destination / local_name
        if not args.force and verify(path, expected_size, expected_sha256):
            print(f"verified {local_name} ({expected_size} bytes)")
            continue
        url = f"{endpoint}/{REPOSITORY}/resolve/{REVISION}/{remote_path}"
        print(
            f"downloading {local_name} ({expected_size / (1024 * 1024):.1f} MiB) ...",
            flush=True,
        )
        try:
            download(url, path, expected_size, expected_sha256)
        except urllib.error.URLError as error:
            print(f"error: failed to download {url}: {error}", file=sys.stderr)
            if isinstance(error.reason, ssl.SSLCertVerificationError):
                print(
                    "hint: TLS certificate verification failed; run this with the "
                    "virtual environment Python from the README or set SSL_CERT_FILE.",
                    file=sys.stderr,
                )
            return 1
        except (OSError, RuntimeError) as error:
            print(f"error: failed to download {url}: {error}", file=sys.stderr)
            return 1
        print(f"verified {local_name} ({expected_size} bytes)")

    print(f"model ready in {destination}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
