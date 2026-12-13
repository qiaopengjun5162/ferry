# 黄金 workout.fit 样本（字节级真相）

`golden-800m.fit`（180 字节）用 Garmin 官方 `garmin-fit-sdk` 的 `Encoder` 生成，
再用官方 `Decoder` 读回验证（解码错误为空）。**不是手写字节、不是凭文档猜**。

## 生成方式（可复现）

```python
from garmin_fit_sdk import Encoder, Profile, FIT_EPOCH_S
enc = Encoder()
# file_id: type=workout, manufacturer=development, product=0, time_created=fit秒
# workout: message_index=0, sport=running, num_valid_steps=3, wkt_name="Ferry 800m x6"
# workout_step ×3: message_index / wkt_step_name / duration_type / duration_value
# workout_session: message_index=0
data = enc.close()
```

## 官方 profile 的字节事实（profile.py 中 workout / workout_step 定义）

- 文件类型 `file.type = 5 (workout)`；官方 profile 写明该类型 `Directory=Workouts`
- 消息号：`file_id=0?`（见 PROFILE），`workout=26`，`workout_step=27`，`workout_session=158`
- `workout_step.duration_type` 枚举：`0=time`, `1=distance`, `28=repetition_time`, `5=open`
- `duration_value` 是 uint32，随 duration_type 变尺度：
  - time：官方 sub_field `duration_time` scale=1000 → 600 秒写成 600000
  - distance：官方 sub_field `duration_distance` scale=100 → 800 米写成 80000
- `wkt_step_name` / `wkt_name` 是 string 类型
- `target_type` 合法枚举是 `speed/heart_rate/open/cadence/power/grade/...`（**没有** `no_target`，不写就是 open/默认）

## 用途

Rust 编译器的字节级断言以这份样本为准；Kani 证明不 panic 与字段范围。
新增任何 workout 字段前先用官方 SDK 生成一份新样本对照，不要凭文档猜。
