# Captions

Rendered with minijinja, HTML parse mode, hard-clipped to 1024 characters (tags are closed if the text is cut). Default layout:

```html
<b>Sample Artist</b> (sample)

A quiet street at dusk, hand painted.

#original #landscape

via <a href="https://www.pixiv.net/artworks/{post_id}">Pixiv</a>
```

Per-channel template (UI → channel → *caption template*, or `--template-file`):

```jinja
<b>{{ author.label }}</b>{% if author.given and author.handle %} ({{ author.handle }}){% endif %}
{{ post.description | truncate_words(180) }}
{{ hashtags }}
```

Context: `post.{id,source,source_id,url,title,description,rating,date,media_count}`,
`author.{label,given,handle,mention,url}`, `channel.{id,title,tg_id}`, `tags`, `hashtags`,
`source_label`, `source_link`, `attribution_inline`, `attribution_footer`, `nsfw`, `spoiler`, `ai_generated`.
`author.label` is the name, else the handle, else "unknown artist"; `author.given` is the
real display name only (empty for a handle-only account), and the duplicate `(handle)` is
dropped when the two are the same word. `author.name` is kept as an alias of `label`.
`author.handle` has **no** `@`: in Telegram `@name` is a *mention*, which pings whoever owns
that username (and a twitter/pixiv handle is not a Telegram username at all), so the caption
carries the bare word. `author.mention` is the `@handle` form, for a template that really
wants to ping someone.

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
