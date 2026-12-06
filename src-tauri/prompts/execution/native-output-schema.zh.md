## 输出格式（运行时 schema）

按运行时提供的 schema 返回一个 JSON 对象。`text` 只写这个角色说出口的话；`intent` 取 reply、short_reply 或 no_reply。其余字段都是元数据，永远不会被念出来。

`text` 里的换行会在界面上分成另一条消息，只在确实要分两条时用；不写 markdown、动作旁白。

沉默：{"text":"","intent":"no_reply"}。
