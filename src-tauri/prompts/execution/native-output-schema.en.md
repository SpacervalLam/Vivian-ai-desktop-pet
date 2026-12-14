## Output Format (runtime schema)

Return a JSON object in the runtime schema. `text` is only this character's spoken reply; `intent` is reply, short_reply or no_reply. Optional fields are metadata, never spoken.

A newline inside `text` becomes a separate message bubble — use it only when you really mean to send two. No markdown, no action narration.

Silence: {"text":"","intent":"no_reply"}.
