# Semantic search

Semantic search finds saved artwork by describing what it looks like or the mood
you have in mind, instead of matching only title or tag text. **More like this** on
a post page uses the same local index to find visually similar saved posts. It is
optional; nujijushi works normally without it.

## Set up the local embedder

Run the [local CLIP embedder sidecar](https://github.com/ZZU1U/nujijushi/blob/main/contrib/embedder/README.md)
on the same computer as nujijushi. The sidecar runs the quantized CLIP ViT-B/32
ONNX image and text towers (MIT, 512-dimensional joint embedding space, CPU only)
on `127.0.0.1:8792` by default. Its model files are downloaded separately from
Hugging Face (about 149 MiB) and are not committed to the repository; the sidecar
README has the exact setup and launch commands.

Add this section to `config.toml` and restart nujijushi:

```toml
[embeddings]
enabled = true
port = 8792
```

`nujijushi doctor` reports **Embedder** as `disabled`, `ready on 127.0.0.1:8792`,
or the connection error. Indexing, semantic search and similar posts all use this
local loopback sidecar; no external search service is involved.

## Automatic indexing

When `[embeddings] enabled = true`, the background worker embeds saved-post still
images in bounded batches. There is no manual indexing command: existing still
images are backfilled automatically, and newly imported saved posts enter the same
queue. With embeddings disabled the worker does no indexing work and the search
controls are hidden.

- The indexer prefers the archived thumbnail when one exists, otherwise it reads
  the original image (up to 20 MiB).
- Videos and animated images (GIF, APNG and animated WebP) are skipped. The index
  records skipped animated blobs so they are not retried on every pass.
- Identical images share one vector: embeddings are stored per image blob for the
  sidecar's model and dimensions, and each post references its media as usual.
- Failed requests retry with exponential backoff (30 seconds up to one hour)
  without blocking imports, queueing or publishing. Failures never remove media or
  change post state.
- Changing the sidecar's model or embedding dimension starts indexing into the new
  space. Searches compare vectors only from the current model and dimension, so
  old-space entries are never mixed with new results; remaining images re-embed in
  the background. Switching back to a previously indexed model reuses its stored
  vectors in that same space.
- One post can have several still images. Each is indexed independently; nearest
  results collapse to one card per post using that post's best-matching image.

## Use semantic search

Open **Posts**. When embeddings are enabled, a **Semantic search** field appears
below the normal toolbar. Describe the artwork, for example `warm sunset over the
ocean` or `blue night city`, and choose **Search by meaning**. The sidecar embeds
the text locally and lists the closest saved posts as normal post cards, best match
first. The panel shows a loading message while searching and a clear message when
there are no matches or the sidecar cannot be reached.

**Clear semantic search** restores the regular grid, your current tag filters and
other filters, and normal pagination. Existing keyword search and tag filtering
remain unchanged: changing a tag or filter returns to the regular filtered grid.
Tag links on semantic result cards open the normal filtered Posts view.

The mobile app's **Posts** screen offers the same semantic search field when
embeddings are enabled, with the same result cards and clear behavior.

## More like this

When embeddings are enabled, a post's detail page shows a **More like this** section
on desktop and in the mobile app. It uses the post's first still image in gallery
order that has an embedding for the current model, finds the closest other saved
posts, excludes the post itself, and shows up to six as normal cards. If the post
has no current embedding yet, the section says **Not indexed yet** and fills in
once the background worker embeds it. When there are no close matches, it says so.

## Privacy and local-only operation

The embedder is a loopback-only service. Search text and image bytes go only to
`127.0.0.1` on your machine; the sidecar has no outbound network at runtime and its
ONNX Runtime telemetry is disabled. nujijushi does not call any external semantic
search API or cloud service for indexing, search or similar posts. Normal outbound
proxy configuration is not used for this loopback connection.

Vectors are stored in the archive database as little-endian 32-bit floats tagged
with their model and dimension. The lightweight local CLIP model is a similarity
aid rather than a precise catalogue: it can miss fine details or unusual styles,
and long queries are truncated to the model's token limit. Existing titles, tags
and filters remain available alongside semantic search.

Semantic search and similar posts require the `view` permission. The HTTP endpoints
and response shapes are documented in the [Admin API](admin-api.md#semantic-search).
