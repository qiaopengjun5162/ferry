# Ferry 任务台账（Tasks）

- 需求与验收：[docs/spec.md](spec.md)（FR-xx / AC-xx）
- 技术设计：[docs/design.md](design.md)
- 状态只认验证证据；未验证不写「完成」。

## 当前版本状态

- 最新正式 Release：`v0.3.5`（2026-12-22，pkg + tar）
- 下一步优先：用户验证（T-09），不是继续加功能

## 任务表

| ID | 任务 | 对应 FR / AC | 状态 | 证据 |
|---|---|---|---|---|
| T-01 | 训练计划校验与 FIT 编译 | FR-02 / AC-02 | 完成 | `src/workout/plan.rs`、`encode.rs`、黄金样本逐字节测试 |
| T-02 | 主入口识别单文件/文件夹计划 | FR-01 / AC-01 | 完成 | `src/route.rs` + `tests/cli.rs` |
| T-03 | 非法 JSON 原因提示与模板命令 | FR-01 / AC-01 | 完成（master，未发版） | `read_plan_candidate` / `plan_file_error`、CLI 回归 |
| T-04 | 写入回执、读回校验、临时 FIT 清理 | FR-03 / AC-05/06 | 完成 | `src/cmd/workout.rs` 假设备测试、真机记录 |
| T-05 | 跑后 `brief` / `metrics` | FR-04 / AC-07/08 | 完成 | `src/activity/brief.rs`、`src/coach/`、CLI 测试 |
| T-06 | 音乐/旧记录/成绩单辅助航线 | FR-05 / AC-09 | 完成 | 现有模块 + Forerunner 265 / 真账号记录 |
| T-07 | 连接状态机与形式化 | FR-06 / AC-10 | 完成 | `formal/connection/`、`proofs/`、`just formal-check` |
| T-08 | 安装包 + `Ferry.command` + 发布 0.3.4 | NFR-06 / AC-12 | 完成 | `scripts/build-pkg.sh` 自检、GitHub Release v0.3.4 |
| T-09 | 用户验证 5–10 人（计划进表 / 跑后回 AI / 传歌） | 定位验证 | **未开始** | 待找真实用户；记录首次成功时间与二次使用 |
| T-10 | 蓝牙/Wi-Fi 直传 | 非目标 | 不做 | Garmin 协议不开放，已明确边界 |
| T-11 | 下一次发版（0.3.5）带走未发布小改 | NFR-07 / AC-12 | 完成 | v0.3.5 Release（`just pkg` 自检 + 预检） |
| T-12 | Spec / Design / Tasks 文档三件套 | SDD 流程 | 完成 | `docs/spec.md`、`docs/design.md`、本文件 |
| T-13 | 对外发布物料：小红书卡片/文案/长文 | 定位传播 | 完成 | `docs/launch/`（9 张 GIF/PNG + 纸刊风封面 + 文案 + 长文）、`just launch-cards`；MoonPub 公众号草稿 media_id 100020844（手机预览已发）；小红书合规包 dry-run 通过 |
| T-14 | 小红书图文真实发布（xhs-publish --execute） | T-13 后续 | 完成 | 已发布 note-01「佳明本地摆渡工具 Ferry」（9 图，成功页返回，台账已记） |
| T-15 | 小红书长文发布（xhs-longform --execute） | T-13 后续 | 完成 | 已发布「把 AI 计划送进佳明」（success 页返回，台账已记；长文不导入图） |

## 做任务的约定

- 新任务先挂到对应 FR/AC；没有 FR 的新需求先回 `spec.md` 补齐（L2/L3 变更）。
- 小改动（L0/L1）直接并入已有 T 项，不为一行改动新建任务。
- 报完成前必须记录验证命令与结果；真机/真账号未验的写「未验证」。
- 任务状态变更同步更新本表；`spec.md` 不再重复维护一份任务清单。
