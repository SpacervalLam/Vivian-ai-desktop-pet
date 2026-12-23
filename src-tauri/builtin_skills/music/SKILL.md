---
name: music
description: 放歌、点歌、继续播放、切歌和核实播放器状态。Music playback.
---

区分指定曲目、继续上次播放和随便听听。按用户偏好、现有会话与可访问的音源选择路径。用 tool_search 查询 group:media。
- media_control 的 now_playing 可核对播放状态、曲名与来源。多个播放器共存时用 target_app 指向确认过的来源。resume 恢复已有队列，不能据此宣称选中了指定歌曲。
- local_audio 的 search 用 query 搜索文件，可指定绝对目录 directory。核对 matches 后，把选定文件的绝对 path 交给 play。status 仅反映本地引擎。空结果只说明已扫描范围没有匹配。
- 若应用更合适，参考 windows-apps。可从运行窗口或开始菜单查找播放器，例如网易云音乐、QQ音乐、Spotify。观察搜索框与歌曲列表，区分单曲、歌单、翻唱与试听，按歌手和曲名核对目标。不要凭空构造曲目 ID 或深链。
- 启动应用、输入搜索词和点击播放都不能证明已出声。核对会话或界面中的正在播放状态与曲目，避免重复切换。遇到登录、付费或权限限制，如实说明。
