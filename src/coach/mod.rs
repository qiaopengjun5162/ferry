//! AI 教练的「算数层」。
//!
//! 规矩只有一条：**能确定的数先算完，再交给模型说话。**
//! ACWR、CTL、ATL、VDOT 全是纯函数，不联网、不读时钟、不碰文件；
//! 模型只拿结果写解释和计划，不许自己算数——算错了也没法查。
//!
//! 这一层故意不叫 `ai`：这里没有模型、没有 API key，只有可测的数学。
//! 接哪种模型是上层的事，换模型不用动这里。

pub mod metrics;

#[cfg(test)]
mod tests;

pub use metrics::{
    DailyLoad, LoadState, Report, acwr, ewma_loads, load_from_activity, summarize, to_json, vdot,
};
