# Captions

Rendered with minijinja, HTML parse mode, hard-clipped to 1024 characters (tags are closed if the text is cut). Default layout:

Telegram spoilers — the `spoiler` context flag on a spoiler-policy channel, or `<tg-spoiler>` markup in a template — stay concealed in every caption preview: the text is painted over and out of the accessibility tree until it is activated with a click or the keyboard, and activating it again conceals it, like the Telegram client. The preview's copy action still copies the full text with its markup.

```html
<b>Sample Artist</b> (sample)

A quiet street at dusk, hand painted.

#original #landscape

via <a href="https://www.pixiv.net/artworks/{post_id}">Pixiv</a>
```

Per-channel template (UI → channel → *caption template*, or `--template-file`):

```jinja
<b>{{ author.credit }}</b>{% if author.given and author.handle %} ({{ author.handle }}){% endif %}
{{ post.description | truncate_words(180) }}
{{ hashtags }}
```

Context: `post.{id,source,source_id,url,title,description,rating,date,media_count}`,
`author.{credit,label,name,given,handle,mention,url}`, `channel.{id,title,tg_id}`, `tags`, `hashtags`,
`source_label`, `source_link`, `attribution_inline`, `attribution_footer`, `nsfw`, `spoiler`, `ai_generated`.

## Artist links

Default, Compact and Detailed use `{{ author.credit }}`. It links the artist's name to
their selected main source. If there's no main source, an identified artist can link
to [their gallery in the Telegram Mini App](../getting-started/configuration.md#artist-gallery-links)
instead. Without either destination the name is plain text. The artwork link is
separate: `--attribution none` hides `source_link`, not the artist link.

In custom templates, use `{{ author.credit }}` as-is, without an extra `<a>` tag.
Use `{{ author.label }}` for plain text. `author.url` is the selected main source URL
or the original account URL, not the Mini App link.

`author.label` (also `author.name`) is the artist's chosen name or group name,
then the imported display name, the handle, or "unknown artist". `author.given` is
empty for a standalone handle-only account; a linked group without a chosen name
uses its representative's name or handle as the group name. `author.handle` is
empty when a chosen name or group name replaces the imported one, or the handle
repeats the display name.
`author.handle` has **no** `@`: in Telegram `@name` is a *mention*, which pings whoever owns
that username (and a twitter/pixiv handle is not a Telegram username at all), so the caption
carries the bare word. `author.mention` is the `@handle` form, for a template that really
wants to ping someone.

## Formatting and tags

Filters: `truncate_words(n)`, `hashtags`, `tag_links(base)`, `one_line`.

Generated Telegram hashtags turn punctuation such as brackets into word boundaries. For example, `character_name_(franchise_name)` becomes `#character_name_franchise_name`. Use the `hashtags` template filter for the same formatting in custom captions.
Text values are HTML-escaped. `{{ source_link }}` supplies the prebuilt attribution
link, and `tag_links(base)` renders escaped HTML links for the supplied tags.

Pixiv, FANBOX, Patreon, and Pawchive deliver descriptions as HTML. nujijushi flattens block tags and
links to readable text before templating, so `post.description` contains no markup
and reads the same in a caption, the posts grid and the post editor.

Per-channel options include `--tag-style hashtags|plain|none`, `--max-tags N`,
`--attribution footer|link|none`, `--include-source-tag true`, `--silent true`, and
`--protect true`. Enable the source tag to append tags such as `#twitter` or `#pixiv`.
Posts tagged `ai_generated`, including by inheritance from an artist, start with a bold **AI-generated** label and `#ai_generated`. The disclosure doesn't use a regular tag slot or appear again in the automatic tag list. It's included even with `--tag-style none`, a custom template, or a long caption that needs clipping.
Multiline text is kept, but `#hashtags` and `@mentions` are stripped at import, runs of blank
lines collapse to one, and a body longer than 1000 characters is cut with `…`.
