# Persona Configuration

Character packages can define tendencies in the `【PERSONA_CONFIG】` block and scene-specific behavior in `【PERSONA_RULES】`. Treat numeric tendencies as preferences and apply each scene rule within its stated scope. Learned scene preferences and explicit character edits are applied by the persona renderer.

Companion dialogue uses `render_dialogue_card_stable` for the character card and `CompanionPrompt` for turn-specific state, evidence, and instructions. Callers that request `render_character_block_growing` receive the structured configuration with the short localized protocol from `presentation/zh.json`, `presentation/en.json`, or `presentation/ja.json`.
