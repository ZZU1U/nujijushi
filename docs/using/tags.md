# Tags

Every post can carry tags from several sources: tags reported by the import
source, manual edits, the shared artist tag list, and tags derived from text.
They are combined when browsing, filtering and rendering captions. Removing a
source tag hides it from later imports and from the one-time upgrade backfill;
manual and artist tags remain independent.

## Text tags from posts and artists

At import, nujijushi reads the post title, the post description, and the
artist's bio when the source page metadata provides one. It extracts two kinds
of tag:

* **Explicit hashtags** anywhere in that text, such as `#BlueSky` or `#aiart`,
  even when a site reports only some hashtags through its structured tag
  fields. An ordinary `#` inside a word does not count.
* **A small vocabulary of plain-text creator cues** that commonly label a
  post's status or medium but are not always written as hashtags:

| Text in a post or bio | Archive tag |
|---|---|
| `aiart`, `ai art`, `AI-generated`, `AI generated`, `AI生成`, `AI絵`, `AIイラスト`, `AI繪圖`, `AIGC`, `made with AI`, `Midjourney`, `NijiJourney`, `Stable Diffusion`, `NovelAI`, `DALL·E`, `ComfyUI` | `ai_generated` |
| `wip`, `work in progress`, `進行中`, `进行中`, `製作中`, `制作中`, `描きかけ`, `描き掛け`, `未完成` | `wip` |
| `rkgk`, `rakugaki`, `らくがき`, `ラクガキ`, `落書き` | `rkgk` |
| `sketch`, `sketches` | `sketch` |
| `doodle`, `doodles` | `doodle` |

Matching is case-insensitive and respects word boundaries, so `First Aid` and
`swipe` do not produce tags. Spaces, hyphens and underscores are treated alike
for these cues. URLs and `@mentions` are ignored, so a link path or an
`@aiartist` handle is not evidence. Only the listed cues are extracted this
way; arbitrary words in a description do not become tags.

Common AI-generated spellings in explicit tags and hashtags also normalize to
`ai_generated`, including `aiart`, `ai_art`, `AI art`, `AI-generated`,
`AIGenerated`, `AIGC`, `AI生成作品`, `AI繪圖` and `AIイラスト`. The post then
gets the same **AI-generated** caption disclosure, Browse badge and filter as a
post tagged `ai_generated` by its source.

Creator bios are read when the source exposes one:

* **X**: the description in gallery-dl's author/user metadata or the native
  post response's author `legacy.description`. A repost uses the original
  author's bio, never the reposting account's bio.
* **Patreon**: gallery-dl creator/campaign metadata, or the native post
  bootstrap's campaign summary (falling back to the creator's about text).
* **FANBOX**: the native backend also asks the public `creator.get` endpoint
  for the creator description; if that optional lookup fails, the post still
  imports from its title and description. Gallery-dl creator/user metadata is
  read when present.
* **RedNote**: an author bio is read when the note payload includes one;
  otherwise only the note text is available.
* **Pixiv** artwork responses and **Pawchive** creator profiles do not expose a
  creator bio, so native imports from those sources use post text, source tags
  and the explicit Pixiv AI flag.

The **Private description** on an artist profile in the admin UI is a local
admin note, not a source bio, and is not used for extraction.

Extracted tags are added as ordinary source tags. Existing [tag
aliases](commands.md) apply on the next save, and removing one keeps it hidden
after a re-import. The stored description still has its hashtags and mentions
cleaned so captions do not repeat them.

## Existing posts

Upgrading to schema version 40 runs the same extraction once over stored titles,
descriptions and raw source metadata from earlier imports, for both saved posts
and source snapshots. This recovers tags such as `rkgk`, `wip` and
`ai_generated` from posts that were already archived, and uses author bios that
remain in gallery-dl raw metadata. Recorded source-tag removals stay in effect.
No new background job is needed.
