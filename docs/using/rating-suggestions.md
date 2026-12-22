# Rating suggestions

Set up the optional [rating detector sidecar](https://github.com/ZZU1U/nujijushi/blob/main/contrib/rating-detector/README.md)
on the machine running `nujijushi`. It runs a small ONNX image classifier locally on
CPU and returns `sfw`, `questionable`, or `explicit` suggestions. Add this section to
`config.toml` and restart `nujijushi`.

```toml
[rating_suggestions]
enabled = true
port = 8791
```

Open a post and, under **Post details** near **Rating** and **Sensitivity**, choose
**Run check**. The check runs as a background `suggest_rating` job; the panel and the
Jobs page show its progress and result. The result shows the suggested label, its
confidence, the three band scores (`sfw`, `questionable`, `explicit`), the model
string, and links to the image positions that support the label.

A rating suggestion is advisory only:

- Running a check never changes the post's rating, sensitivity override, state,
  queue, or publication. It only saves a suggestion for review.
- **Apply as rating** explicitly sets the post's **Rating** to the suggested label
  through the same rating update as editing the field manually, then clears the
  suggestion. It does not change **Sensitivity** (`nsfw_override`). Existing channel
  NSFW policy still decides whether the post is sent, spoiler-blurred, or rejected.
- **Dismiss** removes the stored suggestion without changing the post.

The sidecar analyzes up to 12 still images and skips videos and animated images (GIF,
animated PNG, animated WebP). The post result prefers the highest severity across
images (`explicit` over `questionable` over `sfw`), breaking ties by the highest
confidence for that label; the displayed scores come from that strongest image, and
evidence links point at the analyzed images with the winning label. Results are
cached per post and model. Changing the artwork or source metadata marks the cached
suggestion **stale**: the panel shows a notice, **Apply as rating** is refused, and
running the check again replaces it. If the detector is unreachable or rejects every
image, the job fails with a message and the post is left unchanged.

The bundled sidecar maps a binary NSFW/SFW model into three advisory bands and can
misclassify stylized or ambiguous artwork; see the
[sidecar model notes](https://github.com/ZZU1U/nujijushi/blob/main/contrib/rating-detector/README.md#model)
for the model, license, size, thresholds, and accuracy caveats.

`nujijushi doctor` reports **Rating detector** as `disabled`, `ready on 127.0.0.1:8791`,
or unreachable. Running, applying, and dismissing require the `curate` permission;
viewing a post and its cached suggestion requires `view`. The endpoint and payload
fields are documented in the [Admin API](admin-api.md#rating-suggestions).
