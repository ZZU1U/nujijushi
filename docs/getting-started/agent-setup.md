# Set up a server with an agent

For a fresh Linux server with Docker and Compose, paste this into a trusted assistant. It can guide you without server access. If it can't open links, give it the rest of this page as text.

```text
Read https://raw.githubusercontent.com/ZZU1U/nujijushi/main/docs/getting-started/agent-setup.md
and help me set up nujijushi privately on a fresh Linux server.
Confirm the target and plan before making changes. Leave secrets and sign-in to me.
Stop if an installation exists. No public access, Telegram or scheduled publishing.
```

Share only non-secret choices: a server nickname, directory and image tag. Never paste keys, passwords, tokens, configuration, logs or screenshots. For manual setup, see [Docker](../operating/docker.md).

## 1. Confirm the plan

**Agent:** Give instructions only unless authorized to act. Confirm the server, new directory (default `~/nujijushi`), SQLite and image (`ghcr.io/zzu1u/nujijushi:main` tracks development, or use a published release tag). Get approval for the plan, including `sudo` to create `data/` and stopping this service if checks fail.

Check for Linux x86-64 or ARM64, local Docker Engine, `docker compose version`, `curl`, free space and a free TCP port 8788. Check for existing nujijushi projects, containers and archives (including `~/.nujijushi`) without reading their contents.

**Stop** on an existing install or target path (including symlinks), unclear Docker context or failed check. Don't install packages, change access, open public ports, configure Telegram, import or publish. Never read credentials, `data/` contents or logs. Report failures without raw output. Don't overwrite, delete or retry initialization.

## 2. Prepare only the new project

Create the new directory (mode `0700`) and work there. Save and inspect [compose.yaml](https://raw.githubusercontent.com/ZZU1U/nujijushi/main/compose.yaml). For a pinned release, set `NUJIJUSHI_IMAGE` in a new `.env` to the approved image reference. Create `compose.override.yaml`:

```yaml
services:
  nujijushi:
    command: ["serve"]
```

Stop on unexpected environment overrides. Verify `docker compose config` shows only the approved service and image, `serve`, `127.0.0.1:8788:8788` and `./data` mounted at `/data`. `serve` starts the UI and worker without the scheduler; the image default `run` starts it.

```sh
docker compose pull &&
sudo install -d -m 0700 -o 10001 -g 10001 data
```

Leave registry login and password prompts to the operator in private.

## 3. Pause for the operator

**Operator only:** In a separate SSH session outside the agent, enter the new directory. Make sure the terminal and container logs are private. Run `docker compose run --rm nujijushi init` once. Save the `ui token` in a password manager. Skip Telegram. Report **only success or failure**.

**Agent:** Wait for success. Never run `init` or request its output. Even a repeat `init` can print an existing token.

## 4. Verify and hand back

Run one step at a time. `--strict` makes failed checks exit nonzero; warnings alone are expected.

```sh
docker compose run --rm -T nujijushi doctor --offline --strict >/dev/null 2>&1 &&
docker compose up -d --pull never &&
docker compose port nujijushi 8788 &&
curl --noproxy '*' -fsS --retry 5 --retry-connrefused -w '\nHTTP %{http_code}\n' http://127.0.0.1:8788/healthz
```

Require `127.0.0.1:8788` and HTTP 200 with JSON `"status":"ok"` without authentication. If verification fails after startup, run `docker compose stop nujijushi` for this new service only.

Report the paths, image, completed checks, remaining work and stop command. Give the operator this command for **their computer**, substituting their SSH destination:

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:8788:127.0.0.1:8788 user@server
```

**Operator only:** Keep the tunnel open, sign in at [http://127.0.0.1:8788/](http://127.0.0.1:8788/) and confirm you see the dashboard. The agent's job is done. You can now [import your first folder](quickstart.md#import-a-folder) privately.
