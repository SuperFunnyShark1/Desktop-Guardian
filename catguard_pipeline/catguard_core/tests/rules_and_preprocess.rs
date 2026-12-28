use catguard_core::preprocess::{
    TextTokenizer, clean_text, extract_first_sentences_cleaned, format_model_text,
    preprocess_rgb_image, preprocess_thumbnail,
};
use catguard_core::rules::{ChannelOverride, RuleSet, normalize_for_rules};
use catguard_core::{ImageLayout, PreprocessingConfig, ResizeMode};
use image::{Rgb, RgbImage};

fn fixture_tokenizer_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/tokenizer.json")
}

fn starter_rules() -> RuleSet {
    let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bundle/rules.toml");
    RuleSet::from_file(p).expect("starter rules.toml must parse")
}

// =========================================================================
// rules.rs tests
// =========================================================================

#[test]
fn rules_exact_phrase_and_fuzzy_phrase() {
    let rules = starter_rules();
    let hit = rules.check_tier1_allowlist("Urgent first aid steps").unwrap();
    assert_eq!(hit.kind, "phrase_exact");
    assert_eq!(hit.rule, "first aid");

    let hit2 = rules
        .check_tier1_allowlist("How to handle an ashtma attak quickly")
        .unwrap();
    assert_eq!(hit2.kind, "phrase_fuzzy");
    assert_eq!(hit2.rule, "asthma attack");
}

#[test]
fn rules_prefixes_and_stems() {
    let rules = starter_rules();
    for text in [
        "sick child overnight",
        "managing sickness at home",
        "repairing a leaky faucet",
        "repair my bike chain",
        "medical advice overview",
        "medicine dosage chart",
        "veterinary clinic hours",
    ] {
        assert!(
            rules.check_tier1_allowlist(text).is_some(),
            "expected Tier-1 match for '{text}'"
        );
    }
}

#[test]
fn rules_loose_damerau_levenshtein_typos() {
    let rules = starter_rules();
    // Note: "ashtma" is also a prefix, while "emrgncy", "symptms", "tutoral",
    // "hospitl", "medcal", "repari", "sicknes" verify fuzzy word edit distances.
    for typo in [
        "ashtma",
        "emrgncy",
        "symptms",
        "tutoral",
        "hospitl",
        "medcal",
        "repari",
        "sicknes",
    ] {
        assert!(
            rules.check_tier1_allowlist(typo).is_some(),
            "expected fuzzy match for typo '{typo}'"
        );
    }
}

#[test]
fn rules_no_false_positives_on_common_youtube_words() {
    let rules = starter_rules();
    let false_friends = [
        "really",
        "real",
        "call",
        "reveal",
        "recap",
        "rick",
        "pick",
        "kick",
        "suck",
        "sit",
        "gamer",
        "dancer",
        "learning",
        "working",
        "walking",
        "morning",
        "would",
        "sound",
        "found",
        "trying",
        "crying",
        "giving",
        "living",
        "boring",
        "going",
        "replay",
        "repeat",
        "pair",
        "fair",
        "hair",
        "mexico",
        "verita",
        "verità",
        "burnout",
        "choked",
        "dangerous",
        "fixie",
        "outrage",
        "stage",
        "party",
        "salty",
        "casual",
        "visual",
        "annual",
        "strike",
        "dishonored",
        "dishonest",
        "dishonesty",
        "dishonor",
        "wishes",
        "fishes",
        "wished",
        "fished",
        "wishing",
        "fishing",
        "wish",
        "fish",
        "diss",
        "recipient",
        "reciprocal",
    ];
    for word in false_friends {
        let hit = rules.check_tier1_allowlist(word);
        assert!(
            hit.is_none(),
            "common word '{word}' must NOT trigger Tier-1 allowlist (matched {hit:?})"
        );
    }
}

#[test]
fn rules_spanish_and_italian_emergencies() {
    let rules = starter_rules();
    for text in [
        "primeros auxilios atragantamiento",
        "ataque de asma qué hacer",
        "fuga de gas en casa",
        "emergencia médica",
        "paro cardíaco rcp",
        "pronto soccorso soffocamento",
        "manovra di heimlich",
        "fuga di gas cosa fare",
        "emergenza medica ustioni",
        "arresto cardiaco rianimazione",
        "ospedale emergenza",
    ] {
        assert!(
            rules.check_tier1_allowlist(text).is_some(),
            "expected ES/IT Tier-1 match for '{text}'"
        );
    }
}

#[test]
fn rules_short_word_guard_vet_and_cpr() {
    let rules = starter_rules();
    for false_friend in ["get", "let", "set", "pet", "yet", "net", "met", "car"] {
        assert!(
            rules.check_tier1_allowlist(false_friend).is_none(),
            "short-word guard must NOT match '{false_friend}'"
        );
    }
    assert!(rules.check_tier1_allowlist("call the vet now").is_some());
    assert!(rules.check_tier1_allowlist("veterinary help").is_some());
    assert!(rules.check_tier1_allowlist("learn cpr basics").is_some());
}

#[test]
fn rules_recipe_dish_and_exercise_derivatives() {
    let rules = starter_rules();
    for text in [
        "easy pasta recipe",
        "quick weeknight recipes",
        "recpie for sourdough bread",
        "traditional italian dish",
        "three summer dishes to try",
        "dished up dinner in 15 minutes",
        "dishing out healthy meals",
        "morning exercise routine",
        "best back exercises for posture",
        "exercising daily for heart health",
        "exercised for 30 minutes",
        "daily exersise plan",
        "receta de tortilla espanola",
        "ricetta della carbonara",
        "ejercicios para la espalda",
        "esercizi di stretching",
    ] {
        assert!(
            rules.check_tier1_allowlist(text).is_some(),
            "expected Tier-1 match for '{text}'"
        );
    }
}

#[test]
fn rules_diacritic_folding() {
    assert_eq!(normalize_for_rules("Médico Clínico!"), "medico clinico");
    let rules = starter_rules();
    assert!(rules.check_tier1_allowlist("Médico de emergencia").is_some());
}

#[test]
fn rules_scoped_to_title_plus_first_two_sentences() {
    let rules = starter_rules();
    let title = "Funny cat compilation";
    let desc = concat!(
        "Watch these silly cats jump around. ",
        "Another relaxing weekend clip. ",
        "Music credits below. ",
        "Sponsored by a cool app. ",
        "Always consult a medical emergency doctor for asthma symptoms."
    );
    let scope = extract_first_sentences_cleaned(desc, 2, 3);
    let combined = format!("{title} {scope}");
    assert!(
        rules.check_tier1_allowlist(&combined).is_none(),
        "keyword in sentence 5 must be ignored; scope was '{combined}'"
    );

    let desc_early = "First sentence. Asthma attack tips here. Third. Fourth. Fifth.";
    let scope_early = extract_first_sentences_cleaned(desc_early, 2, 3);
    let combined_early = format!("{title} {scope_early}");
    assert!(rules.check_tier1_allowlist(&combined_early).is_some());
}

#[test]
fn rules_manual_channel_overrides_and_soft_boost_cap() {
    let toml_str = r#"
        always_allow_channels = ["UC_ALLOW"]
        always_block_channels = ["UC_BLOCK"]

        [[tier2_soft_boost]]
        term = "guide"
        boost = 0.8
        fuzzy = false

        [[tier2_soft_boost]]
        term = "walkthrough"
        boost = 0.7
        fuzzy = true
    "#;
    let rules = RuleSet::from_str_toml(toml_str).unwrap();
    assert_eq!(
        rules.check_channel_override("UC_ALLOW"),
        Some(ChannelOverride::Whitelist)
    );
    assert_eq!(
        rules.check_channel_override("UC_BLOCK"),
        Some(ChannelOverride::Blacklist)
    );
    assert_eq!(rules.check_channel_override("UC_OTHER"), None);

    let (boost, terms) = rules.compute_soft_boost("Complete guide and walkthrugh", 1.0);
    assert!((boost - 1.0).abs() < 1e-6, "boost should be capped at 1.0");
    assert_eq!(terms, vec!["guide", "walkthrough"]);
}

// =========================================================================
// preprocess.rs tests
// =========================================================================

#[test]
fn preprocess_cleaning_order_urls_timestamps_hashtags_emojis() {
    // Emojis replaced with " "
    assert_eq!(clean_text("python🔥guide", 3), "python guide");

    // URLs, decimals/versions preserved, timestamps removed
    let cleaned = clean_text(
        "Python 3.14 v2.0 tutorial 01:23:45 check https://example.com/a?b=1 and www.site.org",
        3,
    );
    assert_eq!(cleaned, "Python 3.14 v2.0 tutorial check and");

    // Hashtag wall (>= 3) dropped; isolated (< 3) stripped of '#'; C# and #1 preserved
    assert_eq!(
        clean_text("C# #rust #1 rating 2*3 #guide end #a #b #c", 3),
        "C# rust #1 rating 2*3 guide end"
    );

    // ZWJ family, variation selector, skin tone, flags, keycap stripped; ASCII 0-9 # * preserved
    assert_eq!(
        clean_text("0123456789 # * 👨‍👩‍👧‍👦 👍🏽 🇺🇸 1️⃣ ⭐", 3),
        "0123456789 # *"
    );
}

#[test]
fn preprocess_format_order_and_truncation_preserves_title() {
    let long_desc = "cat ".repeat(100);
    let formatted = format_model_text("python🔥guide", "Tech Lab", &long_desc, 3);
    assert!(formatted.starts_with("Title: python guide | Channel: Tech Lab | Description: "));

    let tok = TextTokenizer::from_file(fixture_tokenizer_path(), 16).unwrap();
    let encoded = tok.tokenize(&formatted, 0.25).unwrap();
    assert_eq!(encoded.input_ids.len(), 16);
    assert_eq!(encoded.attention_mask.len(), 16);
    assert_eq!(encoded.token_type_ids.len(), 16);
    // [CLS] + "title" (5) + ":" (8) + "python" (41) + "guide" (45) must stay at front.
    assert_eq!(encoded.input_ids[0], 2);
    assert_eq!(encoded.input_ids[1], 5);
    assert_eq!(encoded.input_ids[2], 8);
    assert_eq!(encoded.input_ids[3], 41);
    assert_eq!(encoded.input_ids[4], 45);
}

#[test]
fn preprocess_unk_ratio_and_reliability() {
    let tok = TextTokenizer::from_file(fixture_tokenizer_path(), 32).unwrap();
    let known = tok.tokenize("python guide basics", 0.25).unwrap();
    assert_eq!(known.unk_count, 0);
    assert_eq!(known.unk_ratio, 0.0);
    assert!(known.text_reliable);

    let unknown = tok
        .tokenize("zzzzqxj wwwwkzv qqqqmbp vvvvntr xxxxply", 0.25)
        .unwrap();
    assert!(unknown.unk_count >= 5);
    assert!(unknown.unk_ratio > 0.25);
    assert!(!unknown.text_reliable);
}

#[test]
fn preprocess_letterbox_exact_padding_squash_and_layouts() {
    let mut img = RgbImage::from_pixel(320, 180, Rgb([255, 0, 127]));
    img.put_pixel(160, 90, Rgb([0, 255, 0]));

    let mut cfg = PreprocessingConfig::default();
    cfg.resize_mode = ResizeMode::Letterbox;
    cfg.image_layout = ImageLayout::Nchw;
    cfg.pad_rgb = [128, 128, 128];

    let nchw = preprocess_rgb_image(&img, &cfg).unwrap();
    assert_eq!(nchw.shape(), [1, 3, 224, 224]);
    assert_eq!(nchw.resized_width, 224);
    assert_eq!(nchw.resized_height, 126);
    assert_eq!(nchw.pad_top, 49);
    assert_eq!(nchw.pad_bottom, 49);
    assert_eq!(nchw.pad_left, 0);
    assert_eq!(nchw.pad_right, 0);

    // Top pad pixel (y=0, x=0) must equal ImageNet-normalized pad_rgb = 128.
    let expected_r_pad = (128.0_f32 / 255.0 - 0.485) / 0.229;
    let expected_g_pad = (128.0_f32 / 255.0 - 0.456) / 0.224;
    let expected_b_pad = (128.0_f32 / 255.0 - 0.406) / 0.225;
    let plane = 224 * 224;
    assert!((nchw.data[0] - expected_r_pad).abs() < 1e-5);
    assert!((nchw.data[plane] - expected_g_pad).abs() < 1e-5);
    assert!((nchw.data[2 * plane] - expected_b_pad).abs() < 1e-5);

    // NHWC layout check
    cfg.image_layout = ImageLayout::Nhwc;
    let nhwc = preprocess_rgb_image(&img, &cfg).unwrap();
    assert_eq!(nhwc.shape(), [1, 224, 224, 3]);
    assert!((nhwc.data[0] - expected_r_pad).abs() < 1e-5);
    assert!((nhwc.data[1] - expected_g_pad).abs() < 1e-5);
    assert!((nhwc.data[2] - expected_b_pad).abs() < 1e-5);

    // Squash mode check
    cfg.resize_mode = ResizeMode::Squash;
    cfg.image_layout = ImageLayout::Nchw;
    let squash = preprocess_rgb_image(&img, &cfg).unwrap();
    assert_eq!(squash.pad_top, 0);
    assert_eq!(squash.pad_bottom, 0);
    assert_eq!(squash.resized_width, 224);
    assert_eq!(squash.resized_height, 224);

    // Corrupt bytes must fail cleanly
    assert!(preprocess_thumbnail(b"not an image", &cfg).is_err());
    assert!(preprocess_thumbnail(b"", &cfg).is_err());
}
