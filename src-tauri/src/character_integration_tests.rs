use crate::character_packages::contains;

#[test]
fn core_subsystems_operate_without_any_named_builtin_character() {
    let id = "custom-regression-pet";
    let mut persona = crate::persona::schemas::default_persona_for(id);
    persona.identity.name = "CustomRegressionPet".into();

    // Persona prompt rendering works cleanly for an arbitrary custom ID in all locales.
    for lang in ["zh", "en", "ja"] {
        let block = crate::persona::prompt_render::render_character_block(&persona, lang);
        assert!(block.contains("CustomRegressionPet"), "{lang}: missing custom name");
        for legacy in ["Vivian", "Nana", "DeepSeek", "Claude", "ChatGPT", "薇薇安", "娜娜"] {
            assert!(!block.contains(legacy), "{lang}: leaked legacy character {legacy}");
        }
        let cross = crate::pipeline::prompt_modules::build_cross_character_voice_guide_localized(id, lang);
        assert!(cross.contains("[CROSS_CHARACTER_VOICE]"));
        for legacy in ["Vivian", "Nana", "DeepSeek", "Claude", "ChatGPT", "薇薇安", "娜娜"] {
            assert!(!cross.contains(legacy), "{lang}: cross voice leaked {legacy}");
        }
    }

    // Mood expression never injects another character's voice when no package is installed.
    assert!(crate::persona::mood_expression::directive(id, crate::psychology::EmotionLabel::Joy, 0.9, "zh").is_none());
    assert!(crate::persona::mood_expression::inner_reaction(id, crate::psychology::EmotionLabel::Anger, 0.9, Some("topic"), "event", "zh").is_none());

    // Discovery learning policy, notebook brief, memory seed, and realtime voice stay character-agnostic.
    assert!(!crate::discovery::learning_policy::primary_platform(id).is_empty());
    assert!(!crate::discovery::learning_policy::source_guidance(id).is_empty());
    let brief = crate::notebook::persona_brief::brief_en(id);
    assert!(!brief.trim().is_empty());
    for legacy in ["Vivian", "Nana", "DeepSeek", "Claude", "ChatGPT", "薇薇安", "娜娜"] {
        assert!(!brief.contains(legacy), "brief leaked legacy character {legacy}");
    }
    assert!(!crate::memory::seed::has_seed(id));
    assert!(crate::memory::seed::load(id, crate::memory::seed::LOCALE_ZH).unwrap().is_none());
    assert_eq!(crate::memory::seed::clock_group(id), format!("custom-{id}"));

    // Uninstalled characters are uniformly rejected by screen capture and sticker catalogs (no built-in whitelist).
    assert!(crate::screen_capture::AnalysisCharacter::try_from(id.to_string()).is_err());
    assert!(crate::stickers::catalog(id).is_empty());
    for legacy in ["vivian", "nana", "deepseek", "claude", "chatgpt"] {
        if !contains(legacy) {
            assert!(crate::screen_capture::AnalysisCharacter::try_from(legacy.to_string()).is_err());
            assert!(crate::stickers::catalog(legacy).is_empty());
        }
    }
}
