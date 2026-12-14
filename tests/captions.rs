//! Snapshot tests: the exact text sent to Telegram, per channel configuration.

use nujijushi::db::tags::AI_GENERATED;
use nujijushi::model::{
    ArtistCredit, Attribution, Channel, NsfwPolicy, Post, PostState, Rating, TagStyle,
};
use nujijushi::render::{CAPTION_LIMIT, Renderer, build_context, build_context_with_gallery};

fn post() -> Post {
    use nujijushi::model::{Author, MediaItem};
    Post {
        id: 7,
        source: "pixiv".into(),
        source_id: "123456".into(),
        url: Some("https://www.pixiv.net/artworks/123456".into()),
        caption_url: None,
        author: Some(Author {
            id: 3,
            source: "pixiv".into(),
            source_id: "42".into(),
            name: Some("Nightjar".into()),
            handle: Some("nightjar_".into()),
            url: Some("https://www.pixiv.net/users/42".into()),
            blocked: false,
            credit: None,
        }),
        title: Some("Quiet harbour".into()),
        description: Some(
            "Harbour at 4am, still water, one lamp still burning.\n\
             Painted for the night shift crowd."
                .into(),
        ),
        rating: Rating::Sfw,
        posted_at: None,
        imported_at: chrono::Utc::now(),
        nsfw_override: None,
        state: PostState::Approved,
        notes: None,
        tags: vec![
            "original".into(),
            "landscape".into(),
            "digital_art".into(),
            "harbour".into(),
        ],
        media: (0..3)
            .map(|ordinal| MediaItem {
                id: ordinal as i64 + 1,
                post_id: 7,
                ordinal: ordinal as i64,
                blob_hash: format!("hash{ordinal}"),
                ext: "png".into(),
                mime: Some("image/png".into()),
                width: Some(1400),
                height: Some(900),
                bytes: 2048,
                is_video: false,
                poster_hash: None,
                sensitive: false,
                meta_json: None,
            })
            .collect(),
    }
}

fn render(channel: &Channel, post: &Post, nsfw: bool, spoiler: bool) -> String {
    let renderer = Renderer::new().unwrap();
    let context = build_context(channel, post, nsfw, spoiler, CAPTION_LIMIT);
    renderer.render(channel, &context).unwrap().text
}

#[test]
fn default_caption() {
    let channel = Channel::new("night shift", "@night_shift");
    insta::assert_snapshot!("default_caption", render(&channel, &post(), false, false));
}

fn with_gallery(channel: &Channel, post: &Post) -> String {
    let context = build_context_with_gallery(
        channel,
        post,
        false,
        false,
        CAPTION_LIMIT,
        Some("https://t.me/test_bot/gallery"),
    );
    Renderer::new()
        .unwrap()
        .render(channel, &context)
        .unwrap()
        .text
}

#[test]
fn main_source_wins_without_replacing_artwork_attribution() {
    let mut channel = Channel::new("night shift", "@night_shift");
    channel.id = 8;
    channel.attribution = Attribution::Link;
    let mut post = post();
    post.author.as_mut().unwrap().credit = Some(ArtistCredit {
        id: 1,
        name: Some("Wren & <i>Finch</i>".into()),
        url: Some("https://example.com/artist?x=1&y=\"><b>".into()),
    });
    let caption = with_gallery(&channel, &post);
    insta::assert_snapshot!("artist_main_source", caption);
    for preset in ["default", "compact", "detailed"] {
        channel.template_name = preset.into();
        let text = with_gallery(&channel, &post);
        assert!(
            text.contains(concat!(
                "<a href=\"https://example.com/artist?x=1&amp;y=%22%3E%3Cb%3E\">",
                "Wren &amp; &lt;i&gt;Finch&lt;/i&gt;</a>"
            )),
            "{text}"
        );
        assert!(!text.contains("nightjar_"));
        assert!(!text.contains("startapp"));
        assert!(text.contains(" · <a href=\"https://www.pixiv.net/artworks/123456\">Pixiv</a>"));
    }
}

#[test]
fn gallery_links_use_the_channel_and_original_account_not_the_group() {
    let mut channel = Channel::new("night shift", "@night_shift");
    channel.id = 8;
    channel.attribution = Attribution::None;
    let mut post = post();
    let original = render(&channel, &post, false, false);
    assert_eq!(with_gallery(&channel, &post), original, "unidentified");
    post.author.as_mut().unwrap().credit = Some(ArtistCredit {
        id: 1,
        name: None,
        url: None,
    });
    assert_eq!(render(&channel, &post, false, false), original, "opt-in");
    let caption = with_gallery(&channel, &post);
    insta::assert_snapshot!("artist_mini_app", caption);
    assert!(caption.contains("?startapp=artist_8_3\""));
    for (channel_id, author_id) in [(0, 3), (-8, 3), (8, 0), (8, -3)] {
        channel.id = channel_id;
        post.author.as_mut().unwrap().id = author_id;
        assert_eq!(with_gallery(&channel, &post), original);
    }
}

#[test]
fn custom_template_keeps_unlinked_names_and_profile_urls() {
    let mut channel = Channel::new("night shift", "@night_shift");
    channel.id = 8;
    channel.template = Some("{{ author.label }}|{{ author.credit }}|{{ author.handle }}".into());
    let mut post = post();
    let source = "https://example.com/artist";
    for selected in [None, Some(source)] {
        post.author.as_mut().unwrap().credit = Some(ArtistCredit {
            id: 1,
            name: Some("Wren <&>".into()),
            url: selected.map(str::to_string),
        });
        let context = build_context_with_gallery(
            &channel,
            &post,
            false,
            false,
            CAPTION_LIMIT,
            Some("https://t.me/test_bot"),
        );
        let author = context.value.get_attr("author").unwrap();
        assert_eq!(
            author.get_attr("url").unwrap().as_str(),
            selected.or(Some("https://www.pixiv.net/users/42"))
        );
        let target = selected.unwrap_or("https://t.me/test_bot?startapp=artist_8_3");
        let text = Renderer::new()
            .unwrap()
            .render(&channel, &context)
            .unwrap()
            .text;
        assert_eq!(
            text,
            format!("Wren &lt;&amp;&gt;|<a href=\"{target}\">Wren &lt;&amp;&gt;</a>|")
        );
    }
}

#[test]
fn unsafe_credit_links_never_create_anchors_or_mentions() {
    let mut channel = Channel::new("night shift", "@night_shift");
    channel.attribution = Attribution::None;
    let mut post = post();
    for url in [
        "tg://user?id=1",
        "javascript:alert(1)",
        "//example.com",
        "https://user:secret@example.com",
    ] {
        let author = post.author.as_mut().unwrap();
        author.name = None;
        author.handle = Some("@nightjar".into());
        author.credit = Some(ArtistCredit {
            id: 1,
            name: None,
            url: Some(url.into()),
        });
        let caption = render(&channel, &post, false, false);
        assert_eq!(caption.lines().next(), Some("<b>nightjar</b>"));
        assert!(!caption.contains("<a "));
    }
}

#[test]
fn rednote_attribution_preserves_the_share_query() {
    let channel = Channel::new("night shift", "@night_shift");
    let mut post = post();
    post.source = "rednote".into();
    post.url = Some("https://www.rednote.com/explore/674051740000000007027a15".into());
    post.caption_url = Some("https://www.rednote.com/discovery/item/674051740000000007027a15?xsec_token=sample%3D&xsec_source=pc_feed".into());
    post.description = None;
    post.tags.clear();
    insta::assert_snapshot!("rednote_caption", render(&channel, &post, false, false));
}

#[test]
fn fanbox_attribution_uses_the_site_label() {
    let channel = Channel::new("night shift", "@night_shift");
    let mut post = post();
    post.source = "fanbox".into();
    post.url = Some("https://nightjar.fanbox.cc/posts/123456".into());
    post.author = None;
    post.description = None;
    post.tags.clear();

    let caption = render(&channel, &post, false, false);
    insta::assert_snapshot!("fanbox_caption", caption);

    for host in ["fanbox.cc", "nightjar.fanbox.cc"] {
        post.source = host.into();
        assert_eq!(render(&channel, &post, false, false), caption);
    }
}

#[test]
fn nsfw_caption_with_spoiler_and_plain_tags() {
    let mut channel = Channel::new("after dark", "@after_dark");
    channel.nsfw_policy = NsfwPolicy::Spoil;
    channel.tag_style = TagStyle::Plain;
    channel.attribution = Attribution::Link;
    channel.max_tags = 3;
    let mut post = post();
    post.rating = Rating::Explicit;
    insta::assert_snapshot!("nsfw_caption", render(&channel, &post, true, true));
}

#[test]
fn minimal_caption_without_author_or_description() {
    let mut channel = Channel::new("bare", "@bare");
    channel.include_source_tag = false;
    channel.attribution = Attribution::None;
    let mut post = post();
    post.author = None;
    post.description = None;
    post.title = None;
    post.url = None;
    insta::assert_snapshot!("minimal_caption", render(&channel, &post, false, false));
}

#[test]
fn ai_generated_disclosure_is_independent_of_the_template() {
    let mut channel = Channel::new("night shift", "@night_shift");
    // The disclosure must survive a tag-free style and a template that never
    // prints tags; the AI tag must not appear a second time as a regular tag.
    channel.tag_style = TagStyle::None;
    channel.template = Some("{{ post.description }}".into());
    let mut post = post();
    post.tags.insert(0, AI_GENERATED.to_string());
    let rendered = render(&channel, &post, false, false);
    assert!(
        rendered.starts_with("<b>AI-generated</b> #ai_generated\n\n"),
        "{rendered}"
    );
    assert_eq!(rendered.matches("#ai_generated").count(), 1);
    insta::assert_snapshot!("ai_generated_caption", rendered);
}

#[test]
fn ai_generated_disclosure_survives_truncation() {
    let mut channel = Channel::new("long", "@long");
    channel.template = Some("{{ post.description }}".into());
    let mut post = post();
    post.tags.push(AI_GENERATED.to_string());
    post.description = Some("x".repeat(4000));
    let renderer = Renderer::new().unwrap();
    let caption = renderer
        .render(
            &channel,
            &build_context(&channel, &post, false, false, CAPTION_LIMIT),
        )
        .unwrap();
    assert!(caption.truncated);
    assert!(caption.length <= CAPTION_LIMIT);
    assert!(
        caption
            .text
            .starts_with("<b>AI-generated</b> #ai_generated\n\n"),
        "{}",
        caption.text
    );
    assert!(caption.text.ends_with('…'), "{}", caption.text);
}

#[test]
fn forty_tags_are_capped_and_hashtagged() {
    let mut channel = Channel::new("tagged", "@tagged");
    channel.max_tags = 40;
    // the source tag is off by default now, so ask for it explicitly here
    channel.include_source_tag = true;
    let mut post = post();
    post.tags = (0..40).map(|index| format!("tag{index}")).collect();
    let rendered = render(&channel, &post, false, false);
    let tag_line = rendered
        .lines()
        .find(|line| line.starts_with("#tag0"))
        .expect("tag line");
    assert_eq!(
        tag_line.split_whitespace().count(),
        41,
        "40 tags + source tag"
    );
    insta::assert_snapshot!("many_tags", rendered);
}

#[test]
fn generated_hashtags_keep_character_and_franchise_in_one_link() {
    let mut channel = Channel::new("tagged", "@tagged");
    let mut post = post();
    post.author = None;
    post.description = None;
    post.url = None;
    post.tags = [
        "character_name_(franchise_name)",
        "character_name_franchise_name",
        "fate/stay night",
        "初音ミク",
        "第٢章",
        "2026",
        "(?)",
    ]
    .map(String::from)
    .into();
    let default = render(&channel, &post, false, false);
    insta::assert_snapshot!("telegram_hashtag_variants", default);

    channel.template = Some("{{ tags | hashtags }}".into());
    assert_eq!(render(&channel, &post, false, false), default);

    channel.tag_style = TagStyle::Plain;
    channel.template = Some("{{ hashtags }}".into());
    assert!(render(&channel, &post, false, false).contains("character_name_(franchise_name)"));
}

#[test]
fn very_long_description_is_clipped_to_the_limit() {
    let channel = Channel::new("long", "@long");
    let mut post = post();
    // a single unbroken paragraph defeats the word filter on purpose
    post.description = Some("x".repeat(4000));
    let rendered = render(&channel, &post, false, false);
    assert!(rendered.chars().count() <= CAPTION_LIMIT);
    let first = rendered.chars().take(40).collect::<String>();
    insta::assert_snapshot!(
        "long_description_tail",
        rendered.chars().rev().take(60).collect::<String>()
    );
    assert!(first.starts_with("<b>Nightjar</b>"));
}

#[test]
fn a_handle_only_author_reads_as_the_handle() {
    // a stored row that only has a handle (an older import, or one whose user
    // object carried no display name): the handle is the only name there is
    let channel = Channel::new("x", "@x");
    let mut post = post();
    if let Some(author) = post.author.as_mut() {
        author.source = "twitter".into();
        author.name = None;
        author.handle = Some("asobinin".into());
    }
    let rendered = render(&channel, &post, false, false);
    assert!(rendered.starts_with("<b>asobinin</b>"), "{rendered}");
    assert!(
        !rendered.contains('@'),
        "a handle is plain text, never a Telegram mention: {rendered}"
    );
}

#[test]
fn a_name_that_is_the_handle_is_not_printed_twice() {
    // rows imported before 0.2.0 stored the handle as the name
    let channel = Channel::new("x", "@x");
    let mut post = post();
    if let Some(author) = post.author.as_mut() {
        author.source = "twitter".into();
        author.name = Some("asobinin".into());
        author.handle = Some("asobinin".into());
    }
    let rendered = render(&channel, &post, false, false);
    assert!(rendered.starts_with("<b>asobinin</b>"), "{rendered}");
    assert!(!rendered.contains("(@asobinin)"), "{rendered}");
}

#[test]
fn compact_and_detailed_presets() {
    let mut channel = Channel::new("night shift", "@night_shift");
    channel.template_name = "compact".into();
    insta::assert_snapshot!("compact_caption", render(&channel, &post(), false, false));
    channel.template_name = "detailed".into();
    insta::assert_snapshot!("detailed_caption", render(&channel, &post(), false, false));
}
