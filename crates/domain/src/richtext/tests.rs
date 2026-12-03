#![allow(clippy::unwrap_used)]

//! Validator cases and the projection laws (SPEC §11): a projection never contains content whose
//! effective audience excludes the viewer, projecting twice changes nothing, the DM projection is
//! the stored document, and hidden content never influences a viewer's projection.

use proptest::prelude::*;
use serde_json::{Value, json};
use uuid::Uuid;

use super::*;
use crate::accounts::Role;
use crate::audience::Audience;
use crate::viewer::Viewer;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);

fn text(value: &str) -> Value {
    json!({"type": "text", "text": value})
}

fn paragraph(content: Vec<Value>) -> Value {
    json!({"type": "paragraph", "content": content})
}

fn doc(content: Vec<Value>) -> Value {
    json!({"type": "doc", "content": content})
}

fn rejects(value: &Value, code: &str) {
    let err = validate(value, Profile::Full).expect_err("must be rejected");
    assert_eq!(err.code, code, "{value}");
}

#[test]
fn accepts_what_the_editor_emits() {
    // Shapes as TipTap 3 serializes them, including attributes it fills with defaults.
    let value = doc(vec![
        json!({"type": "heading", "attrs": {"level": 2}, "content": [text("Overview")]}),
        paragraph(vec![
            json!({"type": "text", "text": "link", "marks": [{"type": "link", "attrs": {
                "href": "https://example.com/a", "target": "_blank",
                "rel": "noopener noreferrer nofollow", "class": null
            }}, {"type": "bold"}]}),
            json!({"type": "hardBreak"}),
            json!({"type": "text", "text": "mark", "marks": [{"type": "highlight"}]}),
        ]),
        json!({"type": "orderedList", "attrs": {"start": 3, "type": null}, "content": [
            {"type": "listItem", "content": [paragraph(vec![text("item")])]}
        ]}),
        json!({"type": "table", "content": [{"type": "tableRow", "content": [
            {"type": "tableHeader", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": null}, "content": [paragraph(vec![])]},
            {"type": "tableCell", "attrs": {"colspan": 2, "rowspan": 1, "colwidth": [120, 80]}, "content": [paragraph(vec![text("c")])]}
        ]}]}),
        json!({"type": "blockquote", "content": [paragraph(vec![text("q")])]}),
        json!({"type": "horizontalRule"}),
        json!({"type": "secretBlock", "attrs": {"id": null, "audience": {"kind": "dm"}, "label": " Innkeeper "},
               "content": [paragraph(vec![text("s")])]}),
    ]);
    let parsed = validate(&value, Profile::Full).unwrap();
    let secret = parsed.secret_blocks().next().unwrap();
    assert_eq!(secret.label.as_deref(), Some("Innkeeper"));
    assert!(!secret.id.is_nil());
    // The canonical form validates to itself.
    assert_eq!(validate(&parsed.to_json(), Profile::Full).unwrap(), parsed);
}

const ASSET: Uuid = Uuid::from_u128(0xa55e7);

fn image(attrs: Value) -> Value {
    json!({"type": "image", "attrs": attrs})
}

#[test]
fn images_keep_their_asset_alt_caption_and_size() {
    let value = doc(vec![
        image(json!({"assetId": ASSET, "alt": " A tower ", "caption": "", "size": "full"})),
        json!({"type": "bulletList", "content": [{"type": "listItem", "content": [
            paragraph(vec![text("item")]),
            image(json!({"assetId": ASSET, "alt": null, "caption": "Seen from the bay", "size": null})),
        ]}]}),
    ]);
    let parsed = validate(&value, Profile::Full).unwrap();
    let images = parsed.images();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].alt.as_deref(), Some("A tower"));
    assert_eq!(images[0].caption, None);
    assert_eq!(images[0].size, ImageSize::Full);
    assert_eq!(images[1].alt, None);
    assert_eq!(images[1].size, ImageSize::Medium);
    assert_eq!(validate(&parsed.to_json(), Profile::Full).unwrap(), parsed);
    assert_eq!(
        extract_text_units(&parsed),
        vec!["A tower", "item", "Seen from the bay"]
    );
}

#[test]
fn pasted_whitespace_in_image_text_reads_as_one_space() {
    // A tab pasted from a spreadsheet cell, or a line break, must not fail every save.
    let value = doc(vec![image(json!({
        "assetId": ASSET, "alt": "North gate\tat dusk", "caption": " Seen from\r\n the  bay ",
    }))]);
    let parsed = validate(&value, Profile::Full).unwrap();
    let images = parsed.images();
    assert_eq!(images[0].alt.as_deref(), Some("North gate at dusk"));
    assert_eq!(images[0].caption.as_deref(), Some("Seen from the bay"));
    assert_eq!(
        validate(
            &doc(vec![image(json!({"assetId": ASSET, "alt": "\t\n"}))]),
            Profile::Full
        )
        .unwrap()
        .images()[0]
            .alt,
        None
    );
}

#[test]
fn malformed_images_are_rejected() {
    for attrs in [
        json!({"alt": "no asset"}),
        json!({"assetId": "not-a-uuid"}),
        json!({"assetId": Uuid::nil()}),
        json!({"assetId": ASSET, "size": "huge"}),
        json!({"assetId": ASSET, "alt": "bell\u{7}"}),
        json!({"assetId": ASSET, "caption": 3}),
        json!({"assetId": ASSET, "src": "https://example.com/x.png"}),
    ] {
        rejects(&doc(vec![image(attrs)]), "rich_text_invalid");
    }
    rejects(
        &doc(vec![
            json!({"type": "image", "attrs": {"assetId": ASSET}, "content": [text("x")]}),
        ]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![image(json!({"assetId": ASSET, "alt": "x".repeat(501)}))]),
        "rich_text_too_large",
    );
    // Images sit between blocks, never inside a paragraph.
    rejects(
        &doc(vec![paragraph(vec![image(json!({"assetId": ASSET}))])]),
        "rich_text_invalid",
    );
    // Pin descriptions take no images (SPEC §8).
    let err = validate(
        &doc(vec![image(json!({"assetId": ASSET}))]),
        Profile::PinDescription,
    )
    .expect_err("pin descriptions take no images");
    assert_eq!(err.code, "rich_text_invalid");
}

#[test]
fn rejects_unknown_nodes_marks_and_attributes() {
    rejects(
        &doc(vec![json!({"type": "codeBlock", "content": [text("x")]})]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![json!({"type": "image", "attrs": {"src": "x"}})]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![
            json!({"type": "heading", "attrs": {"level": 1}, "content": [text("h")]}),
        ]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![
            json!({"type": "paragraph", "attrs": {"style": "color:red"}}),
        ]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![json!({"type": "paragraph", "html": "<b>x</b>"})]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![paragraph(vec![
            json!({"type": "text", "text": "x", "marks": [{"type": "textStyle"}]}),
        ])]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![paragraph(vec![
            json!({"type": "text", "text": "x", "marks": [
                {"type": "link", "attrs": {"href": "https://a.example", "onclick": "evil()"}}
            ]}),
        ])]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![paragraph(vec![json!({"type": "text", "text": ""})])]),
        "rich_text_invalid",
    );
}

#[test]
fn only_safe_link_schemes_pass() {
    for href in [
        "javascript:alert(1)",
        " JavaScript:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "/relative",
        "//evil.example",
        "file:///etc/passwd",
    ] {
        rejects(
            &doc(vec![paragraph(vec![
                json!({"type": "text", "text": "x", "marks": [
                    {"type": "link", "attrs": {"href": href}}
                ]}),
            ])]),
            "rich_text_unsafe_link",
        );
    }
    let ok = validate(
        &doc(vec![paragraph(vec![
            json!({"type": "text", "text": "x", "marks": [
                {"type": "link", "attrs": {"href": "HTTPS://Example.COM/x", "target": null}}
            ]}),
        ])]),
        Profile::Full,
    )
    .unwrap();
    let Block::Paragraph(content) = &ok.blocks[0] else {
        panic!()
    };
    let Inline::Text { marks, .. } = &content[0] else {
        panic!()
    };
    assert_eq!(marks.link.as_ref().unwrap().href, "https://example.com/x");
}

#[test]
fn secret_blocks_need_an_audience_and_cannot_nest() {
    rejects(
        &doc(vec![
            json!({"type": "secretBlock", "attrs": {"id": null, "audience": null, "label": null},
                         "content": [paragraph(vec![text("x")])]}),
        ]),
        "rich_text_invalid",
    );
    let inner = json!({"type": "secretBlock", "attrs": {"audience": {"kind": "dm"}}, "content": [paragraph(vec![text("x")])]});
    rejects(
        &doc(vec![
            json!({"type": "secretBlock", "attrs": {"audience": {"kind": "dm"}}, "content": [inner.clone()]}),
        ]),
        "rich_text_invalid",
    );
    rejects(
        &doc(vec![json!({"type": "blockquote", "content": [inner]})]),
        "rich_text_invalid",
    );
}

#[test]
fn duplicate_secret_ids_are_replaced() {
    let id = Uuid::now_v7();
    let block = json!({"type": "secretBlock", "attrs": {"id": id, "audience": {"kind": "dm"}}, "content": [paragraph(vec![text("x")])]});
    let parsed = validate(&doc(vec![block.clone(), block]), Profile::Full).unwrap();
    let ids: Vec<Uuid> = parsed.secret_blocks().map(|secret| secret.id).collect();
    assert_eq!(ids[0], id);
    assert_ne!(ids[1], id);
}

#[test]
fn pin_descriptions_allow_only_simple_formatting() {
    let simple = doc(vec![paragraph(vec![
        json!({"type": "text", "text": "x", "marks": [{"type": "italic"}]}),
        json!({"type": "pageMention", "attrs": {"pageId": Uuid::now_v7(), "label": "Somewhere"}}),
    ])]);
    assert!(validate(&simple, Profile::PinDescription).is_ok());
    let heading = doc(vec![
        json!({"type": "heading", "attrs": {"level": 2}, "content": [text("h")]}),
    ]);
    assert!(validate(&heading, Profile::PinDescription).is_err());
    let code = doc(vec![paragraph(vec![
        json!({"type": "text", "text": "x", "marks": [{"type": "code"}]}),
    ])]);
    assert!(validate(&code, Profile::PinDescription).is_err());
}

#[test]
fn mentions_keep_their_formatting_even_when_hidden() {
    let hidden = Uuid::from_u128(0x103);
    let value = doc(vec![paragraph(vec![
        json!({"type": "text", "text": "Ask ", "marks": [{"type": "bold"}]}),
        json!({"type": "pageMention", "attrs": {"pageId": hidden, "label": "the heir"}, "marks": [{"type": "bold"}]}),
    ])]);
    let parsed = validate(&value, Profile::Full).unwrap();
    assert_eq!(validate(&parsed.to_json(), Profile::Full).unwrap(), parsed);
    // For a player who can't see the target, the label reads exactly like bold text typed there.
    let typed = validate(
        &doc(vec![paragraph(vec![
            json!({"type": "text", "text": "Ask the heir", "marks": [{"type": "bold"}]}),
        ])]),
        Profile::Full,
    )
    .unwrap();
    let player = Viewer::new(A, Role::Player);
    assert_eq!(
        project(&parsed, &player, &Audience::AllPlayers, &mention_visible),
        typed
    );
}

#[test]
fn attributes_pasted_from_other_sites_are_dropped() {
    // TipTap copies these verbatim from pasted HTML (<a class target title>, <ol type>).
    let value = doc(vec![
        paragraph(vec![
            json!({"type": "text", "text": "wiki", "marks": [{"type": "link", "attrs": {
                "href": "https://en.wikipedia.org/wiki/Tea", "target": "_self", "rel": null,
                "class": "external text", "title": 2024
            }}]}),
        ]),
        json!({"type": "orderedList", "attrs": {"start": 1, "type": "a"}, "content": [
            {"type": "listItem", "content": [paragraph(vec![text("x")])]}
        ]}),
        json!({"type": "orderedList", "attrs": {"start": 1, "type": 1}, "content": [
            {"type": "listItem", "content": [paragraph(vec![text("y")])]}
        ]}),
    ]);
    let parsed = validate(&value, Profile::Full).unwrap();
    let canonical = parsed.to_json().to_string();
    for dropped in ["external text", "_self", "2024", "\"type\":\"a\""] {
        assert!(!canonical.contains(dropped), "{dropped} kept in {canonical}");
    }
    // Structured values are never accepted, even where strings are dropped.
    rejects(
        &doc(vec![paragraph(vec![
            json!({"type": "text", "text": "x", "marks": [
                {"type": "link", "attrs": {"href": "https://a.example", "class": {"x": 1}}}
            ]}),
        ])]),
        "rich_text_invalid",
    );
}

#[test]
fn the_document_node_takes_no_attributes() {
    rejects(
        &json!({"type": "doc", "attrs": {"x": 1}, "content": [paragraph(vec![text("a")])]}),
        "rich_text_invalid",
    );
}

#[test]
fn secret_block_player_lists_are_capped() {
    let players: Vec<Uuid> = (0..101).map(Uuid::from_u128).collect();
    rejects(
        &doc(vec![
            json!({"type": "secretBlock", "attrs": {"audience": {"kind": "players", "players": players}},
                         "content": [paragraph(vec![text("x")])]}),
        ]),
        "rich_text_too_large",
    );
}

#[test]
fn oversized_documents_are_rejected() {
    let mut value = paragraph(vec![text("deep")]);
    for _ in 0..40 {
        value = json!({"type": "blockquote", "content": [value]});
    }
    rejects(&doc(vec![value]), "rich_text_too_large");
}

// ---- projection laws ----------------------------------------------------------------------

/// Sentinels are unique per generated secret block, so a leak is detectable by substring.
fn sentinel(index: usize) -> String {
    format!("zqsecret{index}zq")
}

fn arb_audience() -> impl Strategy<Value = Audience> {
    prop_oneof![
        Just(Audience::Dm),
        Just(Audience::AllPlayers),
        Just(Audience::players([A])),
        Just(Audience::players([B])),
        Just(Audience::players([A, B])),
    ]
}

/// A plain block with a mention of one of four pages (two of them hidden from players), or an
/// image of one of four assets.
fn arb_plain_block() -> impl Strategy<Value = Block> {
    (0u128..4, "[a-z ]{1,12}", 0u8..7, any::<bool>()).prop_map(|(page, words, shape, bold)| {
        if shape == 6 {
            return Block::Image(Image {
                asset_id: Uuid::from_u128(0x300 + page),
                // Canonical alt text: whitespace runs read as one space, and none when blank.
                alt: Some(words.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|alt| !alt.is_empty()),
                caption: bold.then(|| format!("caption{page}")),
                size: if bold { ImageSize::Full } else { ImageSize::Small },
            });
        }
        let inlines = vec![
            Inline::Text {
                text: words,
                marks: Marks::default(),
            },
            Inline::Mention(Mention {
                page_id: Uuid::from_u128(0x100 + page),
                label: format!("page{page}"),
                marks: Marks {
                    bold,
                    ..Marks::default()
                },
            }),
        ];
        let paragraph = Block::Paragraph(inlines.clone());
        match shape {
            0 => paragraph,
            1 => Block::Heading {
                level: 2,
                content: inlines,
            },
            2 => Block::BulletList(vec![ListItem(vec![paragraph])]),
            3 => Block::OrderedList {
                start: 3,
                items: vec![ListItem(vec![paragraph])],
            },
            4 => Block::Blockquote(vec![paragraph]),
            _ => Block::Table(vec![TableRow(vec![TableCell {
                header: false,
                colspan: 1,
                rowspan: 1,
                colwidth: None,
                content: vec![paragraph],
            }])]),
        }
    })
}

#[derive(Debug, Clone)]
enum Slot {
    Plain(Block),
    Secret(Audience, Block),
}

fn arb_doc() -> impl Strategy<Value = Doc> {
    proptest::collection::vec(
        prop_oneof![
            arb_plain_block().prop_map(Slot::Plain),
            (arb_audience(), arb_plain_block()).prop_map(|(audience, block)| Slot::Secret(audience, block)),
        ],
        0..8,
    )
    .prop_map(|slots| Doc {
        blocks: slots
            .into_iter()
            .enumerate()
            .map(|(index, slot)| match slot {
                Slot::Plain(block) => block,
                Slot::Secret(audience, block) => Block::Secret(SecretBlock {
                    id: Uuid::from_u128(0x1000 + index as u128),
                    audience,
                    label: Some(sentinel(index)),
                    content: vec![
                        block,
                        Block::Paragraph(vec![Inline::Text {
                            text: sentinel(index),
                            marks: Marks::default(),
                        }]),
                        Block::Image(Image {
                            asset_id: secret_image(index),
                            alt: None,
                            caption: None,
                            size: ImageSize::Medium,
                        }),
                    ],
                }),
            })
            .collect(),
    })
}

/// An image only the secret block at `index` uses.
fn secret_image(index: usize) -> Uuid {
    Uuid::from_u128(0x5000 + index as u128)
}

fn arb_player() -> impl Strategy<Value = Viewer> {
    prop_oneof![
        Just(Viewer::new(A, Role::Player)),
        Just(Viewer::new(B, Role::Player))
    ]
}

fn arb_container() -> impl Strategy<Value = Audience> {
    prop_oneof![
        Just(Audience::AllPlayers),
        Just(Audience::players([A])),
        Just(Audience::players([A, B]))
    ]
}

/// Pages 0x100 and 0x101 are visible to players; 0x102 and 0x103 are hidden.
fn mention_visible(page: Uuid) -> bool {
    page.as_u128() < 0x102
}

proptest! {
    #[test]
    fn refs_carry_the_widest_slot_of_each_target(doc in arb_doc()) {
        // Plain content inherits the container (None); otherwise the union of the blocks' audiences.
        let mut plain = std::collections::BTreeSet::new();
        let mut slots: std::collections::BTreeMap<Uuid, Audience> = std::collections::BTreeMap::new();
        for block in &doc.blocks {
            let single = Doc { blocks: vec![block.clone()] };
            for target in mentioned_pages(&single) {
                match block {
                    Block::Secret(secret) => {
                        let merged = slots.get(&target).map_or_else(|| secret.audience.clone(), |slot| slot.union(&secret.audience));
                        slots.insert(target, merged);
                    }
                    _ => {
                        plain.insert(target);
                    }
                }
            }
        }
        for reference in extract_refs(&doc) {
            if plain.contains(&reference.target) {
                prop_assert_eq!(reference.slot, None);
            } else {
                prop_assert_eq!(reference.slot.as_ref(), slots.get(&reference.target));
            }
        }
    }

    #[test]
    fn image_refs_carry_the_widest_slot_of_each_asset(doc in arb_doc()) {
        let mut plain = std::collections::BTreeSet::new();
        let mut slots: std::collections::BTreeMap<Uuid, Audience> = std::collections::BTreeMap::new();
        for block in &doc.blocks {
            let single = Doc { blocks: vec![block.clone()] };
            for image in single.images() {
                match block {
                    Block::Secret(secret) => {
                        let merged = slots.get(&image.asset_id).map_or_else(|| secret.audience.clone(), |slot| slot.union(&secret.audience));
                        slots.insert(image.asset_id, merged);
                    }
                    _ => {
                        plain.insert(image.asset_id);
                    }
                }
            }
        }
        let refs = extract_image_refs(&doc);
        prop_assert_eq!(refs.len(), plain.union(&slots.keys().copied().collect()).count());
        for reference in refs {
            if plain.contains(&reference.asset) {
                prop_assert_eq!(reference.slot, None);
            } else {
                prop_assert_eq!(reference.slot.as_ref(), slots.get(&reference.asset));
            }
        }
    }

    #[test]
    fn canonical_documents_round_trip(doc in arb_doc()) {
        prop_assert_eq!(validate(&doc.to_json(), Profile::Full).unwrap(), doc);
    }

    #[test]
    fn projections_never_contain_excluded_content(
        doc in arb_doc(), viewer in arb_player(), container in arb_container()
    ) {
        prop_assume!(container.admits(&viewer));
        let projected = serde_json::to_string(&project(&doc, &viewer, &container, &mention_visible)).unwrap();
        for (index, block) in doc.blocks.iter().enumerate() {
            if let Block::Secret(secret) = block {
                let visible = Audience::narrow(Some(&secret.audience), &container).admits(&viewer);
                prop_assert_eq!(projected.contains(&sentinel(index)), visible, "block {}", index);
                let image = secret_image(index).to_string();
                prop_assert_eq!(projected.contains(&image), visible, "image in block {}", index);
            }
        }
        for hidden in [0x102u128, 0x103] {
            prop_assert!(!projected.contains(&Uuid::from_u128(hidden).to_string()));
        }
        prop_assert!(!projected.contains("secretBlock"));
        prop_assert!(!projected.contains("audience"));
    }

    #[test]
    fn markdown_of_a_projection_has_no_excluded_content(
        doc in arb_doc(), viewer in arb_player(), container in arb_container()
    ) {
        prop_assume!(container.admits(&viewer));
        let projected = project(&doc, &viewer, &container, &mention_visible);
        let text = to_markdown(&projected, &|_| None);
        for (index, block) in doc.blocks.iter().enumerate() {
            if let Block::Secret(secret) = block {
                let visible = Audience::narrow(Some(&secret.audience), &container).admits(&viewer);
                prop_assert_eq!(text.contains(&sentinel(index)), visible, "block {}", index);
                let image = secret_image(index).to_string();
                prop_assert_eq!(text.contains(&image), visible, "image in block {}", index);
            }
        }
        for hidden in [0x102u128, 0x103] {
            prop_assert!(!text.contains(&Uuid::from_u128(hidden).to_string()));
        }
        prop_assert!(!text.contains(":::secret"));
        prop_assert!(!text.contains("secretBlock"));
        prop_assert_eq!(&text, &to_markdown(&projected, &|_| None));
    }

    #[test]
    fn the_dms_markdown_holds_every_sentinel(doc in arb_doc(), container in arb_audience()) {
        let dm = Viewer::new(Uuid::from_u128(99), Role::Dm);
        let text = to_markdown(&project(&doc, &dm, &container, &mention_visible), &|_| None);
        for (index, block) in doc.blocks.iter().enumerate() {
            if matches!(block, Block::Secret(_)) {
                prop_assert!(text.contains(&sentinel(index)), "block {index}");
                prop_assert!(text.contains(":::secret"));
            }
        }
        prop_assert_eq!(&text, &to_markdown(&doc, &|_| None));
    }

    #[test]
    fn projecting_twice_changes_nothing(doc in arb_doc(), viewer in arb_player(), container in arb_container()) {
        let once = project(&doc, &viewer, &container, &mention_visible);
        prop_assert_eq!(project(&once, &viewer, &container, &mention_visible), once);
    }

    #[test]
    fn the_dm_projection_is_the_stored_document(doc in arb_doc(), container in arb_audience()) {
        let dm = Viewer::new(Uuid::from_u128(99), Role::Dm);
        prop_assert_eq!(project(&doc, &dm, &container, &mention_visible), doc);
    }

    #[test]
    fn hidden_content_never_influences_a_projection(
        doc in arb_doc(), viewer in arb_player(), container in arb_container(),
        replacement in arb_plain_block(), audience in arb_audience(),
    ) {
        // Rewrite every secret block the viewer can't see: new content and another audience that
        // still excludes them. Then drop them entirely. The viewer's projection must not change.
        let before = serde_json::to_string(&project(&doc, &viewer, &container, &mention_visible)).unwrap();
        let excluded = |secret: &SecretBlock| !Audience::narrow(Some(&secret.audience), &container).admits(&viewer);
        let mut rewritten = doc.clone();
        for block in &mut rewritten.blocks {
            if let Block::Secret(secret) = block
                && excluded(secret)
            {
                secret.content = vec![replacement.clone()];
                if !Audience::narrow(Some(&audience), &container).admits(&viewer) {
                    secret.audience = audience.clone();
                }
            }
        }
        let after = serde_json::to_string(&project(&rewritten, &viewer, &container, &mention_visible)).unwrap();
        prop_assert_eq!(&before, &after);
        let mut removed = doc.clone();
        removed.blocks.retain(|block| !matches!(block, Block::Secret(secret) if excluded(secret)));
        let without = serde_json::to_string(&project(&removed, &viewer, &container, &mention_visible)).unwrap();
        prop_assert_eq!(&before, &without);
    }
}

// ---- Lore Markdown input ------------------------------------------------------------------------

mod markdown_input {
    use std::collections::BTreeSet;

    use super::*;
    use crate::richtext::{MarkdownError, MarkdownOptions, NameLookup, ParseOptions, ParsedDoc};
    use crate::richtext::{parse_markdown, to_markdown, to_markdown_with};

    pub const MIRA: Uuid = Uuid::from_u128(0xA);
    pub const TOBIN: Uuid = Uuid::from_u128(0xB);
    pub const COMMA: Uuid = Uuid::from_u128(0xC);

    pub fn lookup(name: &str) -> NameLookup {
        match name.to_lowercase().as_str() {
            "mira" => NameLookup::One(MIRA),
            "tobin" => NameLookup::One(TOBIN),
            "doe, jane" => NameLookup::One(COMMA),
            "twin" => NameLookup::Ambiguous,
            _ => NameLookup::Unknown,
        }
    }

    pub fn names(id: Uuid) -> Option<String> {
        match id {
            MIRA => Some("Mira".to_owned()),
            TOBIN => Some("Tobin".to_owned()),
            COMMA => Some("Doe, Jane".to_owned()),
            _ => None,
        }
    }

    pub fn parse_with(md: &str, profile: Profile) -> Result<ParsedDoc, MarkdownError> {
        parse_markdown(
            md,
            &ParseOptions {
                profile,
                audience_names: &lookup,
            },
        )
    }

    pub fn parse(md: &str) -> Result<ParsedDoc, MarkdownError> {
        parse_with(md, Profile::Full)
    }

    pub fn ok(md: &str) -> Doc {
        parse(md).unwrap_or_else(|err| panic!("{md:?}: {err}")).doc
    }

    /// The document as JSON with secret ids zeroed, for comparisons against hand-written JSON.
    pub fn json_of(doc: &Doc) -> Value {
        fn strip(value: &mut Value) {
            match value {
                Value::Object(map) => {
                    if map.get("type") == Some(&json!("secretBlock")) {
                        map.insert("attrs".to_owned(), {
                            let mut attrs = map["attrs"].clone();
                            attrs["id"] = Value::Null;
                            attrs
                        });
                    }
                    map.values_mut().for_each(strip);
                }
                Value::Array(items) => items.iter_mut().for_each(strip),
                _ => {}
            }
        }
        let mut value = doc.to_json();
        strip(&mut value);
        value
    }

    pub fn expect_json(md: &str, expected: &[Value]) {
        let doc = ok(md);
        let want = validate(&json!({"type": "doc", "content": expected}), Profile::Full).unwrap();
        assert_eq!(json_of(&doc), json_of(&want), "{md:?}");
    }

    pub fn invalid_at(md: &str, line: usize) -> String {
        match parse(md) {
            Err(MarkdownError::Invalid {
                line: at, message, ..
            }) => {
                assert_eq!(at, line, "{md:?}: {message}");
                message
            }
            other => panic!("{md:?}: expected Invalid, got {other:?}"),
        }
    }

    fn p(inlines: Vec<Value>) -> Value {
        paragraph(inlines)
    }

    fn t(value: &str) -> Value {
        text(value)
    }

    fn m(value: &str, marks: &[&str]) -> Value {
        json!({"type": "text", "text": value, "marks": marks.iter().map(|name| json!({"type": name})).collect::<Vec<_>>()})
    }

    #[test]
    fn paragraphs_headings_and_rules() {
        expect_json(
            "## One\n\nfirst line\nsecond line\n\n### Two ###\n\n---\n\n#### Three",
            &[
                json!({"type": "heading", "attrs": {"level": 2}, "content": [t("One")]}),
                p(vec![t("first line second line")]),
                json!({"type": "heading", "attrs": {"level": 3}, "content": [t("Two")]}),
                json!({"type": "horizontalRule"}),
                json!({"type": "heading", "attrs": {"level": 4}, "content": [t("Three")]}),
            ],
        );
        assert!(ok("").blocks.is_empty());
        assert!(ok("\n\n  \n").blocks.is_empty());
        expect_json("***\n\n___\n\n- - -", &vec![json!({"type": "horizontalRule"}); 3]);
        expect_json("#hashtag", &[p(vec![t("#hashtag")])]);
    }

    #[test]
    fn marks_nest_and_combine() {
        expect_json(
            "a **b** *c* ***d*** _e_ __f__ ++g++ ==h== ~~i~~ `j`",
            &[p(vec![
                t("a "),
                m("b", &["bold"]),
                t(" "),
                m("c", &["italic"]),
                t(" "),
                m("d", &["bold", "italic"]),
                t(" "),
                m("e", &["italic"]),
                t(" "),
                m("f", &["bold"]),
                t(" "),
                m("g", &["underline"]),
                t(" "),
                m("h", &["highlight"]),
                t(" "),
                m("i", &["strike"]),
                t(" "),
                m("j", &["code"]),
            ])],
        );
        expect_json(
            "**a *b* c**",
            &[p(vec![
                m("a ", &["bold"]),
                m("b", &["bold", "italic"]),
                m(" c", &["bold"]),
            ])],
        );
        expect_json(
            "**a**b**c**",
            &[p(vec![m("a", &["bold"]), t("b"), m("c", &["bold"])])],
        );
        // Operators and lone delimiters stay text.
        expect_json(
            "2 * 3 == 6, c++ and a_b_c",
            &[p(vec![t("2 * 3 == 6, c++ and a_b_c")])],
        );
        expect_json(
            "***a** b*",
            &[p(vec![m("a", &["bold", "italic"]), m(" b", &["italic"])])],
        );
        expect_json("***a**", &[p(vec![t("*"), m("a", &["bold"])])]);
    }

    #[test]
    fn escapes_and_code_spans() {
        expect_json(
            "\\*not\\* \\# \\\\ \\a & &amp;",
            &[p(vec![t("*not* # \\ \\a & &amp;")])],
        );
        expect_json("`` a`b ``", &[p(vec![m("a`b", &["code"])])]);
        expect_json("` x `", &[p(vec![m("x", &["code"])])]);
        expect_json("``unclosed ` `", &[p(vec![t("``unclosed "), m(" ", &["code"])])]);
        expect_json("`*not bold*`", &[p(vec![m("*not bold*", &["code"])])]);
    }

    #[test]
    fn links_and_mentions() {
        let page = Uuid::from_u128(0x77);
        expect_json(
            &format!(
                "[**site**](https://example.com/a%28b%29 \"title\") and [[The \\[Old\\] Tower\\|x|page:{page}]]"
            ),
            &[p(vec![
                json!({"type": "text", "text": "site", "marks": [
                    {"type": "link", "attrs": {"href": "https://example.com/a%28b%29", "target": null}}, {"type": "bold"}]}),
                t(" and "),
                json!({"type": "pageMention", "attrs": {"pageId": page, "label": "The [Old] Tower|x"}}),
            ])],
        );
        expect_json(
            &format!("[[[Tower|page:{page}]]](mailto:a@example.com)"),
            &[p(vec![
                json!({"type": "pageMention", "attrs": {"pageId": page, "label": "Tower"},
                "marks": [{"type": "link", "attrs": {"href": "mailto:a@example.com", "target": null}}]}),
            ])],
        );
        // Plain brackets and bare URLs stay text.
        expect_json(
            "[sic] and https://example.com",
            &[p(vec![t("[sic] and https://example.com")])],
        );
        assert!(matches!(
            parse("[x](javascript:alert(1))"),
            Err(MarkdownError::UnsafeLink)
        ));
        assert!(matches!(parse("[x](/relative)"), Err(MarkdownError::UnsafeLink)));
        invalid_at("[[Mira|page:not-a-uuid]]", 1);
    }

    #[test]
    fn lists_in_every_style() {
        let item = |text_: &str| json!({"type": "listItem", "content": [p(vec![t(text_)])]});
        expect_json(
            "- a\n* b\n+ c",
            &[
                json!({"type": "bulletList", "content": [item("a")]}),
                json!({"type": "bulletList", "content": [item("b")]}),
                json!({"type": "bulletList", "content": [item("c")]}),
            ],
        );
        expect_json(
            "3) x\n4) y\n\n1. z",
            &[
                json!({"type": "orderedList", "attrs": {"start": 3}, "content": [item("x"), item("y")]}),
                json!({"type": "orderedList", "attrs": {"start": 1}, "content": [item("z")]}),
            ],
        );
        expect_json(
            "- a\n  more\n- b\n  - nested\n\n    para\n- c\n\n- d",
            &[json!({"type": "bulletList", "content": [
                json!({"type": "listItem", "content": [p(vec![t("a more")])]}),
                json!({"type": "listItem", "content": [p(vec![t("b")]),
                    json!({"type": "bulletList", "content": [
                        json!({"type": "listItem", "content": [p(vec![t("nested")]), p(vec![t("para")])]})]})]}),
                item("c"),
                item("d"),
            ]})],
        );
        expect_json(
            "1. a\n   - sub\n10. b",
            &[json!({"type": "orderedList", "attrs": {"start": 1}, "content": [
                json!({"type": "listItem", "content": [p(vec![t("a")]),
                    json!({"type": "bulletList", "content": [item("sub")]})]}),
                item("b"),
            ]})],
        );
        // Lazy continuation, and a list that interrupts a paragraph.
        expect_json(
            "Intro:\n- a\nlazy",
            &[
                p(vec![t("Intro:")]),
                json!({"type": "bulletList", "content": [item("a lazy")]}),
            ],
        );
        // An item that starts with a block gets an empty paragraph first.
        expect_json(
            "- ## Head\n-",
            &[json!({"type": "bulletList", "content": [
                json!({"type": "listItem", "content": [p(vec![]), json!({"type": "heading", "attrs": {"level": 2}, "content": [t("Head")]})]}),
                json!({"type": "listItem", "content": [p(vec![])]}),
            ]})],
        );
        // Ten digits are not a marker.
        expect_json("1234567890. nope", &[p(vec![t("1234567890. nope")])]);
    }

    #[test]
    fn quotes_with_lazy_lines_and_nesting() {
        expect_json(
            "> a\nlazy\n>\n> > b",
            &[json!({"type": "blockquote", "content": [
                p(vec![t("a lazy")]),
                json!({"type": "blockquote", "content": [p(vec![t("b")])]}),
            ]})],
        );
        expect_json(">", &[json!({"type": "blockquote", "content": [p(vec![])]})]);
    }

    #[test]
    fn tables_read_cells_breaks_and_escaped_pipes() {
        let cell = |kind: &str, inlines: Vec<Value>| json!({"type": kind, "content": [p(inlines)]});
        expect_json(
            "| H1 | H\\|2 |\n|:--|--:|\n| a<br>b | `c\\|d` |\nshort",
            &[json!({"type": "table", "content": [
                {"type": "tableRow", "content": [cell("tableHeader", vec![t("H1")]), cell("tableHeader", vec![t("H|2")])]},
                {"type": "tableRow", "content": [
                    cell("tableCell", vec![t("a"), json!({"type": "hardBreak"}), t("b")]),
                    cell("tableCell", vec![m("c|d", &["code"])]),
                ]},
                {"type": "tableRow", "content": [cell("tableCell", vec![t("short")]), json!({"type": "tableCell", "content": [p(vec![])]})]},
            ]})],
        );
        invalid_at("| a | b |\n| --- |", 2);
        invalid_at("| a |\n| --- |\n| x | y |", 3);
        expect_json(
            "a | b\n--|--",
            &[json!({"type": "table", "content": [
                {"type": "tableRow", "content": [cell("tableHeader", vec![t("a")]), cell("tableHeader", vec![t("b")])]}]})],
        );
    }

    #[test]
    fn images_become_blocks() {
        let asset = ASSET;
        let image = |alt: Value, caption: Value| json!({"type": "image", "attrs": {"assetId": asset, "alt": alt, "caption": caption}});
        expect_json(
            &format!("![A \\[tower\\]](asset:{asset} \"Say \\\"hi\\\"\")\n\nbefore ![](asset:{asset}) after"),
            &[
                image(json!("A [tower]"), json!("Say \"hi\"")),
                p(vec![t("before")]),
                image(json!(null), json!(null)),
                p(vec![t("after")]),
            ],
        );
        expect_json(
            &format!("- x\n  ![](asset:{asset})\n-  ![a](asset:{asset})"),
            &[json!({"type": "bulletList", "content": [
                json!({"type": "listItem", "content": [p(vec![t("x")]), image(json!(null), json!(null))]}),
                json!({"type": "listItem", "content": [p(vec![]), image(json!("a"), json!(null))]}),
            ]})],
        );
        invalid_at("![a](https://example.com/x.png)", 1);
        invalid_at("![a](asset:nope)", 1);
        invalid_at("## ![a](asset:00000000-0000-0000-0000-0000000a55e7)", 1);
        // An image can't be a link.
        invalid_at(&format!("[![a](asset:{asset})](https://example.com)"), 1);
        // Not an image: stays text.
        expect_json("wow! [x]", &[p(vec![t("wow! [x]")])]);
    }

    #[test]
    fn secret_fences_carry_audience_label_and_id() {
        let id = Uuid::from_u128(0x5ec);
        let parsed = parse(&format!(
            ":::secret{{label=\"Who \\\"knows\\\"\" id=\"{id}\" audience=\"Players: Mira, \\\"Doe, Jane\\\"\"}}\nhush\n\n- a\n:::\n\n:::secret{{audience=\"all players\"}}\nx\n:::\n\n:::secret{{audience=\"dm\"}}\ny\n:::"
        ))
        .unwrap();
        assert_eq!(parsed.secret_ids, vec![Some(id), None, None]);
        let secrets: Vec<&SecretBlock> = parsed.doc.secret_blocks().collect();
        assert_eq!(secrets.len(), 3);
        assert_eq!(secrets[0].audience, Audience::players([MIRA, COMMA]));
        assert_eq!(secrets[0].label.as_deref(), Some("Who \"knows\""));
        assert_ne!(secrets[0].id, id, "ids are never taken from the input");
        assert_eq!(secrets[1].audience, Audience::AllPlayers);
        assert_eq!(secrets[2].audience, Audience::Dm);
    }

    #[test]
    fn secret_fences_that_fail() {
        assert!(invalid_at(":::secret\nx\n:::", 1).contains("audience"));
        assert!(invalid_at(":::secret{label=\"x\"}\nx\n:::", 1).contains("audience=\"dm\""));
        invalid_at(":::secret{audience=\"dm\"}\nx", 1);
        invalid_at(":::secret{audience=\"dm\"}\n:::", 1);
        invalid_at(
            ":::secret{audience=\"dm\"}\n:::secret{audience=\"dm\"}\nx\n:::\n:::",
            2,
        );
        invalid_at("- :::secret{audience=\"dm\"}\n  x\n  :::", 1);
        invalid_at("> :::secret{audience=\"dm\"}\n> x\n> :::", 1);
        invalid_at(" :::secret{audience=\"dm\"}\nx\n:::", 1);
        invalid_at(":::secret{audience=\"dm\" colour=\"red\"}\nx\n:::", 1);
        invalid_at(":::secret{audience=\"dm\" audience=\"dm\"}\nx\n:::", 1);
        invalid_at(":::secret{audience=\"dm\" id=\"nope\"}\nx\n:::", 1);
        invalid_at(":::note\nx\n:::", 1);
        invalid_at(":::secret{audience=\"everyone\"}\nx\n:::", 1);
        assert!(matches!(
            parse(":::secret{audience=\"players: Nobody\"}\nx\n:::"),
            Err(MarkdownError::UnknownAudience { name, line: 1 }) if name == "Nobody"
        ));
        assert!(matches!(
            parse(":::secret{audience=\"players: Mira, Twin\"}\nx\n:::"),
            Err(MarkdownError::AmbiguousAudience { name, line: 1 }) if name == "Twin"
        ));
        invalid_at(":::secret{audience=\"players:\"}\nx\n:::", 1);
    }

    #[test]
    fn unsupported_syntax_is_refused_with_its_line() {
        invalid_at("ok\n\n```\ncode\n```", 3);
        invalid_at("ok\n\n~~~\ncode\n~~~", 3);
        invalid_at("ok\n\n    indented", 3);
        invalid_at("# Title", 1);
        invalid_at("##### Deep", 1);
        invalid_at("Title\n=====", 2);
        invalid_at("Title\n---", 2);
        invalid_at("fine\n\n<div>x</div>", 3);
        invalid_at("a <https://example.com> b", 1);
        invalid_at("a <b>bold</b>", 1);
        invalid_at("- [ ] todo", 1);
        invalid_at("[ref]: https://example.com", 1);
        invalid_at("[a][ref]", 1);
        invalid_at("[a [b](https://example.com)](https://example.org)", 1);
        // A lone < is text, and \< is how to write one before a letter.
        expect_json("1 < 2 and a \\<b", &[p(vec![t("1 < 2 and a <b")])]);
    }

    #[test]
    fn lenient_sloppy_input_reads_as_intended() {
        expect_json(
            "line one  \nline two\\\nline three\n\n  indented paragraph\ttext",
            &[
                p(vec![
                    t("line one"),
                    json!({"type": "hardBreak"}),
                    t("line two"),
                    json!({"type": "hardBreak"}),
                    t("line three"),
                ]),
                p(vec![t("indented paragraph\ttext")]),
            ],
        );
        expect_json("a\r\nb\r\n\r\nc", &[p(vec![t("a b")]), p(vec![t("c")])]);
        expect_json("\u{feff}x", &[p(vec![t("x")])]);
    }

    #[test]
    fn limits_return_too_large() {
        let long = "a".repeat((256 * 1024) + 1);
        assert_eq!(parse(&long).unwrap_err(), MarkdownError::TooLarge);
        let nested = format!("{}x", "> ".repeat(40));
        assert_eq!(parse(&nested).unwrap_err(), MarkdownError::TooLarge);
        let lists: String = (0..40)
            .map(|depth| format!("{}- x\n", "  ".repeat(depth)))
            .collect();
        assert_eq!(parse(&lists).unwrap_err(), MarkdownError::TooLarge);
        // Pathological inline input is linear enough to finish at once.
        for bomb in [
            "[".repeat(200_000),
            "*a ".repeat(100_000),
            "`a".repeat(100_000),
            "[a](".repeat(50_000),
        ] {
            let _ = parse(&bomb);
        }
    }

    #[test]
    fn profiles_reject_instead_of_stripping() {
        for md in [
            "## H",
            "- a",
            "> q",
            "---",
            "| a |\n| --- |",
            "++u++",
            "`c`",
            "~~s~~",
            "==h==",
        ] {
            assert!(
                matches!(
                    parse_with(md, Profile::PinDescription),
                    Err(MarkdownError::Doc(_))
                ),
                "{md}"
            );
        }
        for md in [
            "plain **bold** *italic* [l](https://example.com)",
            "[[M|page:00000000-0000-0000-0000-000000000001]]",
        ] {
            parse_with(md, Profile::PinDescription).unwrap();
        }
        assert!(matches!(
            parse_with(&format!("![a](asset:{ASSET})"), Profile::MapDescription),
            Err(MarkdownError::Doc(_))
        ));
        assert!(matches!(
            parse_with(":::secret{audience=\"dm\"}\nx\n:::", Profile::PinDescription),
            Err(MarkdownError::Doc(_))
        ));
    }

    #[test]
    fn audience_labels_quote_names_that_need_it() {
        let doc = validate(
            &json!({"type": "doc", "content": [{"type": "secretBlock",
                "attrs": {"audience": {"kind": "players", "players": [MIRA, COMMA]}},
                "content": [paragraph(vec![text("x")])]}]}),
            Profile::Full,
        )
        .unwrap();
        let md = to_markdown(&doc, &names);
        assert_eq!(
            md,
            ":::secret{audience=\"players: Mira, \\\"Doe, Jane\\\"\"}\nx\n:::"
        );
        assert_eq!(
            parse(&md).unwrap().doc.secret_blocks().next().unwrap().audience,
            Audience::players([MIRA, COMMA])
        );
        // Ids on the fence only when asked for.
        let with_ids = to_markdown_with(&doc, &names, &MarkdownOptions { secret_ids: true });
        let id = doc.secret_blocks().next().unwrap().id;
        assert!(with_ids.contains(&format!(" id=\"{id}\"}}")), "{with_ids}");
        assert_eq!(parse(&with_ids).unwrap().secret_ids, vec![Some(id)]);
        let _: BTreeSet<Uuid> = BTreeSet::new();
    }
}

// ---- Lore Markdown round trips -----------------------------------------------------------------

mod markdown_round_trip {
    use super::markdown_input::{COMMA, MIRA, TOBIN, json_of, names, parse, parse_with};
    use super::*;
    use crate::richtext::{MarkdownError, MarkdownOptions, to_markdown, to_markdown_with};

    const HREFS: [&str; 5] = [
        "https://example.com/a",
        "http://example.org/x?y=1&z=2",
        "mailto:a@example.com",
        "https://example.com/p%28q%29",
        "https://example.com/a%7Cb",
    ];

    /// Printable ASCII with a non-space first and last character, every Markdown character
    /// included.
    fn core() -> BoxedStrategy<String> {
        "[!-~]([ -~]{0,6}[!-~])?".boxed()
    }

    /// Code text: no backslash (a backslash before a pipe can't be written in a table cell).
    fn code_core() -> BoxedStrategy<String> {
        "[!-\\[\\]-~]([ -\\[\\]-~]{0,6}[!-\\[\\]-~])?".boxed()
    }

    fn marks_json(bits: u8, link: Option<(usize, bool)>) -> Vec<Value> {
        let mut marks = Vec::new();
        if let Some((href, new_tab)) = link {
            marks.push(json!({"type": "link", "attrs": {"href": HREFS[href], "target": if new_tab { json!("_blank") } else { Value::Null }}}));
        }
        for (bit, name) in ["bold", "italic", "underline", "strike", "highlight", "code"]
            .iter()
            .enumerate()
        {
            if bits & (1 << bit) != 0 {
                marks.push(json!({"type": name}));
            }
        }
        marks
    }

    fn arb_link() -> BoxedStrategy<Option<(usize, bool)>> {
        prop_oneof![3 => Just(None), 1 => (0..HREFS.len(), any::<bool>()).prop_map(Some)].boxed()
    }

    fn arb_piece() -> BoxedStrategy<Value> {
        let plain = (core(), any::<bool>(), any::<bool>()).prop_map(|(core, lead, trail)| {
            let text = format!(
                "{}{core}{}",
                if lead { " " } else { "" },
                if trail { " " } else { "" }
            );
            json!({"type": "text", "text": text})
        });
        let marked = (core(), code_core(), 1u8..64, arb_link()).prop_map(|(core, code, bits, link)| {
            let text = if bits & 32 != 0 { code } else { core };
            json!({"type": "text", "text": text, "marks": marks_json(bits, link)})
        });
        let linked_only = (core(), arb_link())
            .prop_map(|(core, link)| json!({"type": "text", "text": core, "marks": marks_json(0, link)}));
        let mention = (core(), 0u128..3, 0u8..16, arb_link()).prop_map(|(label, page, bits, link)| {
            // No code mark on a mention: the label would be written as code.
            let mut object = json!({"type": "pageMention", "attrs": {"pageId": Uuid::from_u128(0x700 + page), "label": label}});
            let marks = marks_json(bits & 0b1111, link);
            if !marks.is_empty() {
                object["marks"] = Value::Array(marks);
            }
            object
        });
        prop_oneof![5 => plain, 4 => marked, 2 => linked_only, 2 => mention].boxed()
    }

    fn arb_inlines(breaks: bool) -> BoxedStrategy<Vec<Value>> {
        proptest::collection::vec(
            (
                arb_piece(),
                if breaks {
                    any::<bool>().boxed()
                } else {
                    Just(false).boxed()
                },
            ),
            1..5,
        )
        .prop_map(|pieces| {
            let mut out = Vec::new();
            for (piece, break_before) in pieces {
                if break_before {
                    out.push(json!({"type": "hardBreak"}));
                }
                out.push(piece);
            }
            out
        })
        .boxed()
    }

    fn arb_image(lossy: bool) -> BoxedStrategy<Value> {
        (0u128..3, proptest::option::of(core()), proptest::option::of(core()), 0u8..3)
            .prop_map(move |(asset, alt, caption, size)| {
                let size = if lossy { ["small", "medium", "full"][usize::from(size)] } else { "medium" };
                json!({"type": "image", "attrs": {"assetId": Uuid::from_u128(0x300 + asset), "alt": alt, "caption": caption, "size": size}})
            })
            .boxed()
    }

    fn arb_cell(lossy: bool) -> BoxedStrategy<Value> {
        let content = proptest::collection::vec(
            prop_oneof![
                4 => arb_inlines(true).prop_map(|inlines| json!({"type": "paragraph", "content": inlines})),
                1 => Just(json!({"type": "paragraph"})),
                1 => arb_image(lossy),
            ],
            1..3,
        );
        (content, any::<bool>(), 0u8..4).prop_map(move |(content, header, shape)| {
            let attrs = if lossy && shape == 1 {
                json!({"colspan": 2, "rowspan": 1, "colwidth": [100, 50]})
            } else if lossy && shape == 2 {
                json!({"colspan": 1, "rowspan": 2, "colwidth": null})
            } else {
                json!({"colspan": 1, "rowspan": 1, "colwidth": null})
            };
            json!({"type": if header { "tableHeader" } else { "tableCell" }, "attrs": attrs, "content": content})
        })
        .boxed()
    }

    fn arb_table(lossy: bool) -> BoxedStrategy<Value> {
        (1usize..4, 1usize..4)
            .prop_flat_map(move |(rows, columns)| {
                proptest::collection::vec(proptest::collection::vec(arb_cell(lossy), columns), rows)
            })
            .prop_map(|rows| {
                json!({"type": "table", "content": rows.into_iter().map(|row| json!({"type": "tableRow", "content": row})).collect::<Vec<_>>()})
            })
            .boxed()
    }

    fn arb_block(depth: usize, lossy: bool) -> BoxedStrategy<Value> {
        let paragraph = prop_oneof![
            6 => arb_inlines(true).prop_map(|inlines| json!({"type": "paragraph", "content": inlines})),
            1 => Just(json!({"type": "paragraph"})),
        ];
        let heading = (2u8..5, arb_inlines(false)).prop_map(
            |(level, inlines)| json!({"type": "heading", "attrs": {"level": level}, "content": inlines}),
        );
        let leaf = prop_oneof![
            6 => paragraph,
            2 => heading,
            1 => Just(json!({"type": "horizontalRule"})),
            2 => arb_image(lossy),
            2 => arb_table(lossy),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        let inner = proptest::collection::vec(arb_block(depth - 1, lossy), 0..3);
        let item = (arb_inlines(true), inner.clone()).prop_map(|(inlines, rest)| {
            let mut blocks = vec![json!({"type": "paragraph", "content": inlines})];
            blocks.extend(rest);
            json!({"type": "listItem", "content": blocks})
        });
        let items = proptest::collection::vec(item, 1..4);
        prop_oneof![
            6 => leaf,
            2 => items.clone().prop_map(|items| json!({"type": "bulletList", "content": items})),
            2 => (1u32..1000, items).prop_map(|(start, items)| json!({"type": "orderedList", "attrs": {"start": start}, "content": items})),
            2 => proptest::collection::vec(arb_block(depth - 1, lossy), 1..3)
                .prop_map(|blocks| json!({"type": "blockquote", "content": blocks})),
        ]
        .boxed()
    }

    fn arb_secret(lossy: bool) -> BoxedStrategy<Value> {
        let audience = prop_oneof![
            Just(json!({"kind": "dm"})),
            Just(json!({"kind": "allPlayers"})),
            Just(json!({"kind": "players", "players": [MIRA]})),
            Just(json!({"kind": "players", "players": [MIRA, COMMA]})),
            Just(json!({"kind": "players", "players": [TOBIN, MIRA, COMMA]})),
        ];
        (
            audience,
            proptest::option::of("[A-Za-z\"\\\\ ,:]{1,8}[A-Za-z]"),
            arb_inlines(false),
            proptest::collection::vec(arb_block(1, lossy), 0..3),
            0u128..4,
        )
            .prop_map(|(audience, label, inlines, rest, id)| {
                // Never empty: a secret block with nothing to show can't be written.
                let mut content = vec![json!({"type": "paragraph", "content": inlines})];
                content.extend(rest);
                json!({"type": "secretBlock", "attrs": {"id": Uuid::from_u128(0x5000 + id), "audience": audience, "label": label}, "content": content})
            })
            .boxed()
    }

    fn arb_doc_json(lossy: bool) -> BoxedStrategy<Value> {
        proptest::collection::vec(
            prop_oneof![5 => arb_block(2, lossy), 1 => arb_secret(lossy)],
            0..5,
        )
        .prop_map(|blocks| json!({"type": "doc", "content": blocks}))
        .boxed()
    }

    /// A document that prints as its JSON, so a failing case is readable.
    #[derive(Clone)]
    pub(super) struct Show(pub(super) Doc);

    impl std::fmt::Debug for Show {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0.to_json())
        }
    }

    pub(super) fn arb_canonical(lossy: bool) -> impl Strategy<Value = Show> {
        arb_doc_json(lossy).prop_filter_map("the allowlist rejects it", |value| {
            validate(&value, Profile::Full).ok().map(Show)
        })
    }

    // ---- what the Markdown form cannot say ----

    fn norm_inlines(inlines: &[Inline], table: bool) -> Vec<Inline> {
        let mut inlines: Vec<Inline> = inlines.to_vec();
        while matches!(inlines.last(), Some(Inline::HardBreak { .. })) {
            inlines.pop();
        }
        let mut out: Vec<Inline> = Vec::new();
        let mut line_start = true;
        let count = inlines.len();
        for (index, inline) in inlines.into_iter().enumerate() {
            let inline = match inline {
                Inline::Text { mut text, mut marks } => {
                    if let Some(link) = marks.link.as_mut() {
                        link.new_tab = false;
                    }
                    if line_start && !table {
                        text = text.trim_start().to_owned();
                    }
                    if index == 0 && table {
                        text = text.trim_start().to_owned();
                    }
                    if index + 1 == count {
                        text = text.trim_end().to_owned();
                    }
                    if text.is_empty() {
                        continue;
                    }
                    line_start = false;
                    Inline::Text { text, marks }
                }
                Inline::HardBreak { .. } => {
                    line_start = true;
                    Inline::HardBreak {
                        marks: Marks::default(),
                    }
                }
                Inline::Mention(mut mention) => {
                    if let Some(link) = mention.marks.link.as_mut() {
                        link.new_tab = false;
                    }
                    line_start = false;
                    Inline::Mention(mention)
                }
            };
            match (out.last_mut(), &inline) {
                (
                    Some(Inline::Text { text, marks }),
                    Inline::Text {
                        text: next,
                        marks: next_marks,
                    },
                ) if marks == next_marks => {
                    text.push_str(next);
                }
                _ => out.push(inline),
            }
        }
        out
    }

    fn norm_blocks(blocks: &[Block], in_cell: bool) -> Vec<Block> {
        let mut out = Vec::new();
        for block in blocks {
            match block {
                Block::Paragraph(inlines) => {
                    let inlines = norm_inlines(inlines, false);
                    if !inlines.is_empty() {
                        out.push(Block::Paragraph(inlines));
                    }
                }
                Block::Heading { level, content } => {
                    let content = norm_inlines(content, false);
                    if !content.is_empty() {
                        out.push(Block::Heading {
                            level: *level,
                            content,
                        });
                    }
                }
                Block::BulletList(items) => out.push(Block::BulletList(norm_items(items))),
                Block::OrderedList { start, items } => out.push(Block::OrderedList {
                    start: *start,
                    items: norm_items(items),
                }),
                Block::Blockquote(content) => {
                    let content = norm_blocks(content, false);
                    if !content.is_empty() {
                        out.push(Block::Blockquote(content));
                    }
                }
                Block::HorizontalRule => out.push(Block::HorizontalRule),
                Block::Image(image) => out.push(Block::Image(Image {
                    size: ImageSize::Medium,
                    ..image.clone()
                })),
                Block::Table(rows) => out.push(Block::Table(
                    rows.iter()
                        .enumerate()
                        .map(|(row, cells)| {
                            TableRow(
                                cells
                                    .0
                                    .iter()
                                    .map(|cell| TableCell {
                                        header: row == 0,
                                        colspan: 1,
                                        rowspan: 1,
                                        colwidth: None,
                                        content: norm_cell(&cell.content),
                                    })
                                    .collect(),
                            )
                        })
                        .collect(),
                )),
                Block::Secret(secret) => out.push(Block::Secret(SecretBlock {
                    content: norm_blocks(&secret.content, false),
                    ..secret.clone()
                })),
            }
        }
        let _ = in_cell;
        out
    }

    fn norm_items(items: &[ListItem]) -> Vec<ListItem> {
        items
            .iter()
            .map(|item| {
                let mut blocks = norm_blocks(&item.0, false);
                if !matches!(blocks.first(), Some(Block::Paragraph(_))) {
                    blocks.insert(0, Block::Paragraph(Vec::new()));
                }
                ListItem(blocks)
            })
            .collect()
    }

    /// A cell is one paragraph per run of text: paragraphs joined by a line break, images apart.
    fn norm_cell(blocks: &[Block]) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::new();
        let mut run: Vec<Inline> = Vec::new();
        let flush = |run: &mut Vec<Inline>, out: &mut Vec<Block>| {
            let inlines = norm_inlines(&std::mem::take(run), true);
            if !inlines.is_empty() {
                out.push(Block::Paragraph(inlines));
            }
        };
        for block in blocks {
            match block {
                Block::Paragraph(inlines) => {
                    let inlines = norm_inlines(inlines, true);
                    if inlines.is_empty() {
                        continue;
                    }
                    if !run.is_empty() {
                        run.push(Inline::HardBreak {
                            marks: Marks::default(),
                        });
                    }
                    run.extend(inlines);
                }
                Block::Image(image) => {
                    flush(&mut run, &mut out);
                    out.push(Block::Image(Image {
                        size: ImageSize::Medium,
                        ..image.clone()
                    }));
                }
                _ => {}
            }
        }
        flush(&mut run, &mut out);
        if out.is_empty() {
            out.push(Block::Paragraph(Vec::new()));
        }
        out
    }

    fn normalize(doc: &Doc) -> Doc {
        Doc {
            blocks: norm_blocks(&doc.blocks, false),
        }
    }

    /// Cases the property tests found, kept as they were: each must round trip.
    #[test]
    fn found_cases_round_trip() {
        let t = |value: &str, marks: Value| json!({"type": "text", "text": value, "marks": marks});
        let code = json!([{"type": "code"}]);
        let link = |href: &str| json!({"type": "link", "attrs": {"href": href}});
        let page = Uuid::from_u128(0x700);
        let cases: Vec<Vec<Value>> = vec![
            // A backtick in a mention label must not start a code span.
            vec![
                json!({"type": "pageMention", "attrs": {"pageId": page, "label": "`"}}),
                t("!", code.clone()),
            ],
            // Two strikes in a row are `~~~~`, not one marker.
            vec![
                t("0", json!([{"type": "underline"}, {"type": "strike"}])),
                t(
                    "A",
                    json!([{"type": "underline"}, {"type": "strike"}, {"type": "highlight"}]),
                ),
            ],
            // `!` then a link is not an image.
            vec![
                json!({"type": "text", "text": "!"}),
                t("0", json!([link("https://example.com/a")])),
            ],
            // Three backticks that open a code span are not a fence; `]:` in code is not a definition.
            vec![t("a``b", code.clone())],
            vec![t("!]:", json!([link("https://example.com/a"), {"type": "code"}]))],
            // The same link with and without a new tab is one link.
            vec![
                t("!", json!([link("https://example.com/p%28q%29")])),
                t(
                    "0",
                    json!([{"type": "link", "attrs": {"href": "https://example.com/p%28q%29", "target": "_blank"}}]),
                ),
            ],
        ];
        for inlines in cases {
            let doc = validate(&doc(vec![paragraph(inlines)]), Profile::Full).unwrap();
            let md = to_markdown(&doc, &names);
            let parsed = parse(&md).unwrap_or_else(|err| panic!("{err}\n{md}"));
            assert_eq!(to_markdown(&parsed.doc, &names), md);
        }
    }

    fn parse_ok(md: &str) -> Result<crate::richtext::ParsedDoc, TestCaseError> {
        parse(md).map_err(|err| TestCaseError::fail(format!("{err}\n--- markdown ---\n{md}")))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]

        /// Property A: what the renderer writes reads back to something that renders the same.
        #[test]
        fn markdown_is_stable_under_a_round_trip(Show(doc) in arb_canonical(true)) {
            let md = to_markdown(&doc, &names);
            let parsed = parse_ok(&md)?;
            prop_assert_eq!(to_markdown(&parsed.doc, &names), md);
        }

        /// Property B: and the document is the original minus what Markdown can't express.
        #[test]
        fn a_round_trip_keeps_everything_the_markdown_can_say(Show(doc) in arb_canonical(false)) {
            let md = to_markdown(&doc, &names);
            let parsed = parse_ok(&md)?;
            prop_assert_eq!(json_of(&parsed.doc), json_of(&normalize(&doc)), "{}", md);
        }

        /// The same with every unrepresentable attribute present.
        #[test]
        fn a_lossy_round_trip_equals_the_normalized_document(Show(doc) in arb_canonical(true)) {
            let md = to_markdown(&doc, &names);
            let parsed = parse_ok(&md)?;
            let expected = normalize(&doc);
            // Spans leave empty cells behind in the grid, so those tables are compared by rendering.
            let json = doc.to_json().to_string();
            if !json.contains("\"colspan\":2") && !json.contains("\"rowspan\":2") {
                prop_assert_eq!(json_of(&parsed.doc), json_of(&expected), "{}", md);
            }
        }

        /// Ids on the fences come back as claims, in order.
        #[test]
        fn secret_ids_round_trip_as_claims(Show(doc) in arb_canonical(false)) {
            let md = to_markdown_with(&doc, &names, &MarkdownOptions { secret_ids: true });
            let parsed = parse_ok(&md)?;
            let ids: Vec<Option<Uuid>> = doc.secret_blocks().map(|secret| Some(secret.id)).collect();
            prop_assert_eq!(parsed.secret_ids, ids);
            prop_assert_eq!(to_markdown_with(&parsed.doc, &names, &MarkdownOptions { secret_ids: false }),
                            to_markdown(&doc, &names));
        }

        /// Property C: arbitrary text never panics, and what parses is something validate accepts.
        #[test]
        fn parsing_arbitrary_text_never_yields_an_invalid_document(md in "\\PC*") {
            check_parse(&md)?;
        }

        #[test]
        fn parsing_markdown_shaped_text_never_yields_an_invalid_document(
            md in "[*_\\[\\]|`#>~=+<&!:\\\\ 0-9.)(\\n\"{}a-d-]{0,200}"
        ) {
            check_parse(&md)?;
        }

        #[test]
        fn parsing_fenced_text_never_yields_an_invalid_document(
            lines in proptest::collection::vec(
                prop_oneof![
                    Just(":::secret{audience=\"dm\"}".to_owned()),
                    Just(":::secret{audience=\"players: Mira\"}".to_owned()),
                    Just(":::".to_owned()),
                    Just("- item".to_owned()),
                    Just("  - nested".to_owned()),
                    Just("> quote".to_owned()),
                    Just("| a | b |".to_owned()),
                    Just("| --- | --- |".to_owned()),
                    Just("1. one".to_owned()),
                    Just("text **bold** [[x|page:00000000-0000-0000-0000-000000000001]]".to_owned()),
                    Just(String::new()),
                ],
                0..12,
            )
        ) {
            check_parse(&lines.join("\n"))?;
        }

        /// Property D: other profiles reject what they don't allow and keep what they do.
        #[test]
        fn restricted_profiles_never_strip_silently(Show(doc) in arb_canonical(false)) {
            let md = to_markdown(&doc, &names);
            for profile in [Profile::PinDescription, Profile::MapDescription] {
                if let Ok(parsed) = parse_with(&md, profile) {
                    // Whatever went through is valid for that profile and renders the same.
                    prop_assert!(validate(&parsed.doc.to_json(), profile).is_ok());
                    prop_assert_eq!(to_markdown(&parsed.doc, &names), md.clone());
                }
            }
        }
    }

    fn check_parse(md: &str) -> Result<(), TestCaseError> {
        for profile in [Profile::Full, Profile::PinDescription, Profile::MapDescription] {
            match parse_with(md, profile) {
                Ok(parsed) => {
                    let again = validate(&parsed.doc.to_json(), profile);
                    prop_assert!(again.is_ok(), "{:?} for {:?}", again, md);
                    prop_assert_eq!(again.unwrap(), parsed.doc);
                }
                Err(MarkdownError::Doc(_) | MarkdownError::TooLarge)
                | Err(MarkdownError::Invalid { .. })
                | Err(MarkdownError::UnsafeLink)
                | Err(MarkdownError::UnknownAudience { .. })
                | Err(MarkdownError::AmbiguousAudience { .. }) => {}
            }
        }
        Ok(())
    }
}

mod markdown_merge {
    use super::markdown_input::{names, parse};
    use super::*;
    use crate::pages::{WidenKind, doc_widening, merge_preserving};
    use crate::richtext::{MarkdownOptions, to_markdown_with};

    fn read(doc: &Doc, ids: bool) -> (Doc, Vec<Option<Uuid>>) {
        let md = to_markdown_with(doc, &names, &MarkdownOptions { secret_ids: ids });
        let parsed = parse(&md).unwrap_or_else(|err| panic!("{err}\n{md}"));
        (parsed.doc, parsed.secret_ids)
    }

    fn with_audience(doc: &Doc, audience: &Audience) -> Doc {
        Doc {
            blocks: doc
                .blocks
                .iter()
                .map(|block| match block {
                    Block::Secret(secret) => Block::Secret(SecretBlock {
                        audience: audience.clone(),
                        ..secret.clone()
                    }),
                    other => other.clone(),
                })
                .collect(),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// What an agent reads and hands back unchanged merges to the stored document, exactly:
        /// every attribute Markdown can't say comes from the old version.
        #[test]
        fn handing_back_what_was_read_changes_nothing(
            super::markdown_round_trip::Show(doc) in super::markdown_round_trip::arb_canonical(true),
            ids in any::<bool>(),
        ) {
            let (new, claims) = read(&doc, ids);
            let merged = merge_preserving(&doc, new, &claims);
            prop_assert_eq!(&merged, &doc);
            prop_assert!(doc_widening(Some(&doc), &merged, &[]).is_ok());
        }

        /// A paragraph added at the end is the only difference.
        #[test]
        fn an_appended_paragraph_is_the_only_change(
            super::markdown_round_trip::Show(doc) in super::markdown_round_trip::arb_canonical(true),
        ) {
            let md = to_markdown_with(&doc, &names, &MarkdownOptions { secret_ids: true });
            let parsed = parse(&format!("{md}\n\nappended zz")).unwrap();
            let merged = merge_preserving(&doc, parsed.doc, &parsed.secret_ids);
            let mut expected = doc.clone();
            expected.blocks.push(Block::Paragraph(vec![Inline::Text {
                text: "appended zz".to_owned(),
                marks: Marks::default(),
            }]));
            prop_assert_eq!(merged, expected);
        }

        /// Raising every secret block to all players widens exactly the blocks that weren't
        /// already there, with ids; without ids a failed match only adds refusals.
        #[test]
        fn publishing_a_secret_block_is_detected(
            super::markdown_round_trip::Show(doc) in super::markdown_round_trip::arb_canonical(false),
        ) {
            let raised = with_audience(&doc, &Audience::AllPlayers);
            let expected: Vec<WidenKind> = doc
                .secret_blocks()
                .enumerate()
                .filter(|(_, secret)| secret.audience != Audience::AllPlayers)
                .map(|(index, _)| WidenKind::SecretBlock { index })
                .collect();
            let (new, claims) = read(&raised, true);
            let merged = merge_preserving(&doc, new, &claims);
            let found = doc_widening(Some(&doc), &merged, &[]);
            prop_assert_eq!(found.kinds(), expected.as_slice());
            // Claims alone, before merging, say the same.
            let (new, claims) = read(&raised, true);
            let before_merge = doc_widening(Some(&doc), &new, &claims);
            prop_assert_eq!(before_merge.kinds(), expected.as_slice());

            let (new, claims) = read(&raised, false);
            let merged = merge_preserving(&doc, new, &claims);
            let found = doc_widening(Some(&doc), &merged, &[]);
            for kind in &expected {
                prop_assert!(found.kinds().contains(kind), "{:?} missing from {:?}", kind, found);
            }
        }

        /// Narrowing is always allowed.
        #[test]
        fn hiding_every_secret_block_never_widens(
            super::markdown_round_trip::Show(doc) in super::markdown_round_trip::arb_canonical(false),
            ids in any::<bool>(),
        ) {
            let narrowed = with_audience(&doc, &Audience::Dm);
            let (new, claims) = read(&narrowed, ids);
            let merged = merge_preserving(&doc, new, &claims);
            prop_assert!(doc_widening(Some(&doc), &merged, &[]).is_ok());
        }
    }
}

/// Hand-written agent input and what it must read as (`name.md` and `name.json`), and input that
/// must be refused (`reject_*.md` and `reject_*.err`: `kind|line|text the message contains`).
/// Regenerate the `.json` files with `UPDATE_FIXTURES=1` and read the diff.
#[test]
fn markdown_fixtures_read_as_written() {
    use markdown_input::{json_of, parse};

    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/richtext/tests/markdown");
    let update = std::env::var_os("UPDATE_FIXTURES").is_some();
    let mut seen = 0;
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
    {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let input = std::fs::read_to_string(&path).unwrap();
        seen += 1;
        if stem.starts_with("reject_") {
            let expect = std::fs::read_to_string(path.with_extension("err")).unwrap();
            let mut parts = expect.trim_end().splitn(3, '|');
            let (kind, line, fragment) = (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
            );
            let error = parse(&input).expect_err(&stem);
            let shown = error.to_string();
            assert!(shown.contains(fragment), "{stem}: {shown}");
            match (kind, &error) {
                ("invalid", MarkdownError::Invalid { line: at, .. }) => {
                    assert_eq!(at.to_string(), line, "{stem}")
                }
                ("unknown_audience", MarkdownError::UnknownAudience { line: at, .. }) => {
                    assert_eq!(at.to_string(), line, "{stem}");
                }
                ("unsafe_link", MarkdownError::UnsafeLink) => {}
                _ => panic!("{stem}: expected {kind}, got {error:?}"),
            }
        } else {
            let doc = parse(&input).unwrap_or_else(|err| panic!("{stem}: {err}")).doc;
            let actual = serde_json::to_string_pretty(&json_of(&doc)).unwrap() + "\n";
            let expected_path = path.with_extension("json");
            if update {
                std::fs::write(&expected_path, &actual).unwrap();
            }
            let expected = std::fs::read_to_string(&expected_path).unwrap_or_default();
            assert_eq!(
                actual, expected,
                "{stem}: run with UPDATE_FIXTURES=1 and read the diff"
            );
        }
    }
    assert!(seen >= 9, "the fixtures are missing");
}

#[test]
fn set_secret_audience_changes_one_top_level_block_and_nothing_else() {
    let id = uuid::Uuid::now_v7();
    let other = uuid::Uuid::now_v7();
    let block = |id: uuid::Uuid, text: &str| {
        serde_json::json!({"type": "secretBlock", "attrs": {"id": id.to_string(), "audience": {"kind": "dm"}, "label": null},
            "content": [{"type": "paragraph", "content": [{"type": "text", "text": text}]}]})
    };
    let value = serde_json::json!({"type": "doc", "content": [block(id, "one"), block(other, "two")]});
    let doc = validate(&value, Profile::Full).unwrap();
    let changed = doc.set_secret_audience(id, Audience::AllPlayers).unwrap();
    let blocks: Vec<_> = changed.secret_blocks().collect();
    assert_eq!(blocks[0].audience, Audience::AllPlayers);
    assert_eq!(blocks[1].audience, Audience::Dm);
    // Setting it back restores the original, so nothing else moved; unknown ids give nothing.
    assert_eq!(changed.set_secret_audience(id, Audience::Dm).unwrap(), doc);
    assert_eq!(doc.set_secret_audience(id, Audience::Dm).unwrap(), doc);
    assert!(
        doc.set_secret_audience(uuid::Uuid::now_v7(), Audience::Dm)
            .is_none()
    );
}
