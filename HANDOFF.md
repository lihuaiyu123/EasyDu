# HANDOFF

## 1. 已完成改动
- 最新 commit：`6c32b00`（`main` 分支，本地领先 `origin/main` 5 笔提交，尚未推送；上次推送基准 `eedfa17`；工作区除未跟踪的 `HANDOFF.md` 外干净）。
- 本地验证：`cargo test --offline -- --skip render_four_word_card_screenshots --skip hold_drag_selection_action_bar_and_passage_cards` 38/38 通过；`sh -n kindle/run_easydu.sh` 通过；ARM 静态交叉编译（`armv7-unknown-linux-musleabi`）通过，`file` 校验为 `ELF 32-bit LSB executable, ARM, EABI5 version 1 (SYSV), statically linked, stripped`。
- 已部署至 Kindle（`192.168.0.107:2222`，`easydu` SHA256 `9c32406808c2`，`run_easydu.sh` SHA256 `3ae39b75683e`，5 个文件 SHA256 全部一致）：
  - `6c32b00`：**接管原生自动休眠** — 启动与唤醒时设置 `powerd preventScreenSaver 1`，EasyDu 空闲到期先还原 `0` 再发 `powerButton 1`，正常退出及 `run_easydu.sh` `cleanup()` 兜底还原 `0`，使 `3 / 5 / 10 分钟 / 从不` 生效且不影响原生 Kindle 休眠。
  - `3e6efda`：**固定选段悬浮操作栏** — 固定至右侧下方实体翻页键旁（`x = width - 590 - 24`，`y` 居中于 62% 屏高），方便右手单手操作。
  - `ac036a3`：**关闭正文点按翻页 + 多指防重复翻页** — 正文仅保留实体键与左右滑动翻页；`evdev.rs` 在触摸释放发事件后抑制同帧及剩余活动槽位，确保单指/双指/多指滑动均只翻 1 页且兼容边缘误搭。
  - `96d93d9`：**翻译与查词卡片纵向滚动（原版 Kindle 风格）** — 接入 `VerticalDrag` / `VerticalDragEnd`，正文上下滑松手整屏翻页，右侧滚动条支持拖动按比例跳转。
  - `509580e`：**卡片排版与墨色调整** — 全卡片纯黑墨色、顶部 10 行灰底原文框、段落 40px / 查词 35px 字号与视口步长。

## 2. 未完成 / 卡住的问题
- 本地 5 笔提交（`509580e`..`6c32b00`）尚未推送至 `origin/main`。
- `6c32b00` 休眠接管实机静置验收（设为「从不」/「3 分钟」及退出后原生休眠恢复）待用户确认。
- 既有遗留：目录滑动手感（方案 A 无拖动过程反馈）；`UpdateResult::RedrawRegionFast` 未调用产生 1 条无害 `dead_code` 编译警告；2 个既有截图单测硬编码写入历史脑图目录在受限环境报 `PermissionDenied`（未改）。

## 3. 下一步要做的 3 件事
1. 完成休眠设置实机静置验收，并按需将本地 5 笔提交推送至 `origin/main`。
2. 若确认不再使用实时快刷，清理未使用的 `UpdateResult::RedrawRegionFast` 与 `easydu_fb_draw_y8_region_fast`，恢复 ARM 编译 0 警告。
3. 继续完成其他 EPUB 图书及全量功能实机验收（`3×2` 封面书架、目录滑动体验、顶部菜单/背光、底栏进度切换、Part → Chapter 层级与正文标题效果）。
