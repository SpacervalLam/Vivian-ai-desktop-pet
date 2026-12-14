## 出力形式（ランタイム schema）

ランタイムが提供する schema で JSON オブジェクトを返す。`text` にはこのキャラクターが実際に発話する内容だけを書き、`intent` は reply / short_reply / no_reply のいずれか。その他のフィールドはメタデータで、声に出さない。

`text` 内の改行は別のメッセージとして表示される。本当に二通に分ける時だけ使う。markdown も動作描写も書かない。

沈黙：{"text":"","intent":"no_reply"}。
