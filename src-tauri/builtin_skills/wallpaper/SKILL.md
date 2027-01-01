---
name: wallpaper
description: 查找、切换、控制壁纸和 Wallpaper Engine。
---

用 tool_search 查询 group:wallpaper。wallpaper_control 的 list 动作中，filter 是标题或标签子串。作品名、角色和意境描述可能与标题不同，可查看未过滤的候选，按用户描述比较。用列表实际返回的标识调用 wallpaper_control 的 set 动作，优先使用 workshop_id 或 folder_path。Wallpaper Engine 未运行时，action=set 会自动拉起，也可用 action=start 显式启动；不要用 open_application、computer_state 或 list_dir 去找 Wallpaper Engine。播放控制查看 wallpaper_control 的动作。核对当前壁纸或控制状态，区分命令已发送和桌面实际变化；如需观察桌面壁纸实际画面效果，用 tool_search 加载并调用 take_screenshot（全屏截屏），不要用窗口级的 computer_state。
