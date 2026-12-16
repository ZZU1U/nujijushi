# FoidFinder for tag suggestions

[AlpinDale's FoidFinder](https://github.com/AlpinDale/foidfinder/tree/212f92a459115d055795ccddebcb88d4e56d43b2)
suggests character and franchise tags for artwork. You decide which tags to keep.
It's optional and runs separately from nujijushi. Start **one** version: CPU below,
[Apple Silicon](#apple-silicon-gpu) or [NVIDIA](#nvidia).

Run it where nujijushi can reach it at `127.0.0.1`. For a normal install that
means the same computer. Inside a container, that address points to the container
itself, not the host.

## Haruka on CPU

No GPU required. Install [uv](https://docs.astral.sh/uv/getting-started/installation/)
on a system with an [ONNX Runtime package for Python 3.12](https://pypi.org/project/onnxruntime/1.32.0/#files).
If you only have the nujijushi binary, unzip **Source code (zip)** from
[Releases](https://github.com/ZZU1U/nujijushi/releases) to get the launcher.

**One-time setup:** Open a terminal in the nujijushi source folder. These commands
use uv-managed Python 3.12, install the [dependencies](requirements-cpu.txt) in a
separate environment and download [KaraKaraWitch's Haruka ONNX model](https://huggingface.co/KaraKaraWitch/haruka-tagger/tree/a65f3de8a32da3a40eec6b41bd45b47ad1a1e7be)
(about 835 MB).

```sh
cd contrib/foidfinder
uv venv --managed-python --python 3.12
.venv/bin/python -c 'import ctypes'
uv pip install --python .venv/bin/python -r requirements-cpu.txt
.venv/bin/hf download KaraKaraWitch/haruka-tagger \
  haruka-tagger.onnx haruka-tagger_metadata.json \
  --revision a65f3de8a32da3a40eec6b41bd45b47ad1a1e7be --local-dir models/haruka-cpu
```

**Start the tagger** from that same `contrib/foidfinder` folder. After setup,
this is the only command you need, and it works offline:

```sh
.venv/bin/python haruka_cpu.py --model-dir models/haruka-cpu
```

Leave this terminal open while using tag suggestions. Press `Ctrl+C` to stop.
The [launcher](haruka_cpu.py) uses up to four CPU threads and port 8790 by
default. Override them with `--threads N` and `--port N`.

## Connect and check

Edit `~/.nujijushi/config.toml` (or `config.toml` in the home set by `--home`
or `NUJIJUSHI_HOME`). Update the existing section or add it once. Match the port
to your tagger (8000 for the NVIDIA setup). Restart nujijushi after saving.

```toml
[tag_suggestions]
enabled = true
tagger_port = 8790
online_fallback = false
```

1. In another terminal, run `nujijushi doctor --offline` using the same archive
   home as the server. Look for **FoidFinder** and `ready on 127.0.0.1:8790`
   (or your chosen port). `disabled` means the check didn't run. If unreachable,
   check the tagger terminal and make sure the ports match.
2. In the admin UI, open a saved post with a still image. Under **Tags**, choose
   **Suggest tags**. Follow the image links to check any suggestions, then use
   **Accept tag** or **Discard**. You can edit a tag before accepting it.

The archive checks `GET /api/health` and sends up to 12 still images per post
(at most 20 MiB each) to `POST /api/tag` locally. **Low confidence** means the
guess fell below the model's threshold. The [optional Danbooru lookup](../../docs/using/tag-suggestions.md)
is off by default. If enabled, it sends character names or IDs, not images.

## Apple Silicon GPU

For Haruka with MLX, install Git, Python 3.12+ and `uv`. Start **outside** the
nujijushi source folder. Use a separate directory for upstream FoidFinder:

```sh
git clone https://github.com/AlpinDale/foidfinder.git
cd foidfinder
git checkout 212f92a459115d055795ccddebcb88d4e56d43b2
uv sync --locked --no-dev --extra mlx
uv pip install safetensors
uv run --no-sync foidfinder convert-haruka models/haruka
uv run --no-sync foidfinder --model-dir models/haruka serve --host 127.0.0.1 --port 8790
```

For PixAI instead, replace the last two commands with `uv run --no-sync foidfinder download`
and `uv run --no-sync foidfinder serve --host 127.0.0.1 --port 8790`.
Only repeat the `serve` command on later starts. [Connect and check](#connect-and-check).

## NVIDIA

For PixAI with CUDA, follow the [upstream Docker instructions](https://github.com/AlpinDale/foidfinder/tree/212f92a459115d055795ccddebcb88d4e56d43b2#docker-nvidia).
Docker Compose publishes to `127.0.0.1:8000` on the host. Use `tagger_port = 8000`
when you [connect and check](#connect-and-check).

## Troubleshooting

- **Missing `_ctypes`:** In `contrib/foidfinder` only, recreate the tagger's
  environment with `uv venv --clear --managed-python --python 3.12`. Resume at
  the `import ctypes` check. This replaces `.venv`, not `models/`.
- **Switching from WD Tagger:** Stop the old service to free port 8790. Existing
  reviews and numeric franchise mappings carry over.
- **Unknown character offline:** Bind the exact label from the review to a known
  character ID with `nujijushi tagger map <character-id> <franchise> --name <foidfinder-label>`.
