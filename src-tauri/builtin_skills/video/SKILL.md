---
name: video
description: 视频播放、字幕、转码和音视频文件检查。Video and FFmpeg.
---

区分播放控制与文件处理。已有播放会话可查 group:media，网页视频参考 browser，桌面播放器参考 windows-apps。
文件处理在获准的工作环境中检查 ffprobe 和 ffmpeg 是否存在。用 ffprobe -v error -show_streams -show_format -of json 查看时长、流索引、编码与字幕。按需求选择流，保留原件，用 -n 避免覆盖。重新检查输出的时长、音轨、字幕和关键画面；抽帧不能代表完整观看。
