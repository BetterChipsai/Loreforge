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
