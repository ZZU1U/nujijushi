# Docker

Run a private archive on Linux and sign in over SSH. The image includes the admin UI, gallery-dl and FFmpeg. No domain or Telegram bot required.

**New installs only.** For an existing archive, see [backups and upgrades](#back-up-and-move-the-archive). Working with an assistant? Use the [agent setup guide](../getting-started/agent-setup.md).

## Prepare the server

You'll need a current [Docker Engine and Compose plugin](https://docs.docker.com/engine/install/), `curl`, `sudo` and a free port 8788. On the **server**, check `docker compose ls -a`. Stop if a `nujijushi` project already exists or any command fails.

```sh
mkdir -m 700 ~/nujijushi && cd ~/nujijushi &&
  curl -fsSLo compose.yaml https://raw.githubusercontent.com/ZZU1U/nujijushi/main/compose.yaml
```

The image defaults to `run`, which starts the posting scheduler. Add this override beside [compose.yaml](https://github.com/ZZU1U/nujijushi/blob/main/compose.yaml) for the UI and background jobs **without scheduled posts**:

```sh
cat > compose.override.yaml <<'YAML'
services:
  nujijushi:
    command: ["serve"]
YAML
docker compose config
```

Check for `serve` and host IP `127.0.0.1`. Always run Compose here with both files present. Specifying `-f compose.yaml` alone skips the override.

## Create the archive

In a **private terminal**, create `./data` for the image's user (ID `10001`). It appears as `/data` inside the container. If the pull is denied, check [registry access](#choose-an-image).

```sh
docker compose pull &&
sudo install -d -m 0700 -o 10001 -g 10001 data &&
docker compose run --rm nujijushi init
```

Save the `ui token` in a password manager. Don't share the output. Skip the Telegram steps and check the archive offline:

```sh
docker compose run --rm nujijushi doctor --offline --strict
```

Expect zero failures. Warnings about Telegram and unused storage mirrors are normal. The secure-cookie warning refers to `0.0.0.0` **inside** the container, not the host port.

## Start and check the UI

```sh
docker compose up -d --pull never &&
docker compose port nujijushi 8788 &&
curl --noproxy '*' -fsS --retry 5 --retry-connrefused http://127.0.0.1:8788/healthz
```

Expect `127.0.0.1:8788` and JSON containing `"status":"ok"`. Otherwise, run `docker compose stop` and check the mapping. Don't open port 8788 in the firewall.

On **your computer**, replace `user@server` with your SSH destination:

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:8788:127.0.0.1:8788 user@server
```

Keep the tunnel open. Sign in at [http://127.0.0.1:8788/](http://127.0.0.1:8788/) with the UI token. Seeing the [dashboard](../using/admin-ui.md) confirms setup. Closing SSH leaves the service running.

Next, [import your first folder](../getting-started/quickstart.md#import-a-folder). For scheduled publishing later, [preview a post](../getting-started/quickstart.md#publish-to-telegram) before switching to `run`.

Your [settings](../getting-started/configuration.md), including `[web] token`, are in `data/config.toml`. [Site cookies](../importing/cookies.md) go in `data/cookies/`. After changing settings, run `docker compose restart nujijushi`. [Webhooks](webhook.md) require separate setup.

## Choose an image

`ghcr.io/zzu1u/nujijushi:main` tracks development on Linux x86-64 and ARM64. To pin a release, put `NUJIJUSHI_IMAGE=ghcr.io/zzu1u/nujijushi:vX.Y.Z` in `.env` beside `compose.yaml`, substituting a published tag. Use `latest` only once a stable image is available.

For a [private image](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry), run `docker login ghcr.io` privately. At the password prompt, enter a classic GitHub personal access token with `read:packages` and package access.

For a local build, run these in a source checkout. Return to the Compose directory in the same shell and skip `docker compose pull`.

```sh
docker build -t nujijushi:local .
export NUJIJUSHI_IMAGE=nujijushi:local
```

## Back up and move the archive

Stop all processes writing to `data/`. It holds the artwork, configuration, cookies and default SQLite database. Back up any [external database](database.md) separately while stopped.

```sh
docker compose stop &&
(umask 077; sudo tar -C data -czf - . > "nujijushi-$(date +%Y%m%d-%H%M%S).tar.gz")
```

Verify the backup. It contains secrets: store it securely off-site with the Compose files and any `.env`. Resume with `docker compose start` unless upgrading or moving.

**To upgrade**, [select the image](#choose-an-image), run `docker compose pull && docker compose up -d --pull never`, then [check the UI](#start-and-check-the-ui). Opening the database applies migrations, even with `doctor --offline`. Keep the old image and matching backup for rollback.

**To move**, keep the original stopped. Restore the Compose files on the new server. Extract a trusted backup into a fresh `data/` **without running `init`**:

```sh
sudo install -d -m 0700 -o 10001 -g 10001 data &&
sudo tar -xzf /path/to/nujijushi-backup.tar.gz -C data &&
sudo chown -R 10001:10001 data
```

For a native install, copy the whole stopped archive instead of extracting a tarball. Adjust paths in `data/config.toml` for the container. Check pending jobs: `serve` still processes them. Pull the matching image, run `docker compose run --rm nujijushi doctor --offline --strict`, then [start and check the UI](#start-and-check-the-ui). Run only one instance per archive.

To carry one machine's progress into another archive instead of replacing it, use a [progress bundle](merge.md).
